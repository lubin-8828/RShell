//! Session actor: owns the SSH transport, shadow terminal, subscriptions,
//! run records, waiters and TTL state for one session.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, SecondsFormat, Utc};
use rand::RngCore;
use regex::Regex;
use rshell_terminal::{
    key_sequence, EncodingKind, Marker, OutputFilter, Segment, ShadowTerminal,
    DEFAULT_SCROLLBACK_LINES,
};
use rshell_types::{
    codes, ExitReason, LocalShellSpec, RpcError, RpcResult, RunResult, RunStatus,
    SessionCreateResult, SessionInfo, SessionOwner, SessionOwnerKind, SessionState, ShellKind,
    ShellQueryResult, TermSize,
};
use russh::ChannelMsg;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{sleep_until, Instant};
use zeroize::Zeroizing;

use crate::{Core, SubscriberSink};

fn meta_is_local(meta: &Arc<Mutex<SessionMeta>>) -> bool {
    meta.lock().map(|m| m.local).unwrap_or(false)
}

pub const RUN_CAPTURE_LIMIT: usize = 8 * 1024 * 1024;
pub const CAPTURE_LIMIT: usize = 4 * 1024 * 1024;
pub const RUN_TOTAL_BUDGET: usize = 32 * 1024 * 1024;
pub const MAX_RUN_RECORDS: usize = 16;
pub const MAX_QUEUE: usize = 16;
pub const DEFAULT_RUN_TIMEOUT_MS: u64 = 120_000;
pub const DEFAULT_WAIT_TIMEOUT_MS: u64 = 30_000;
pub const MIN_TIMEOUT_MS: u64 = 100;
pub const MAX_TIMEOUT_MS: u64 = 86_400_000;
pub const PATTERN_WINDOW: usize = 64 * 1024;
pub const MAX_COMMAND_BYTES: usize = 1024 * 1024;

const ROOT_SWITCH_SHELL_TIMEOUT: Duration = Duration::from_secs(20);
const ROOT_SWITCH_PROMPT_TIMEOUT: Duration = Duration::from_secs(30);
const ROOT_SWITCH_PASSWORD_TIMEOUT: Duration = Duration::from_secs(15);
const ROOT_SWITCH_MANUAL_PASSWORD_TIMEOUT: Duration = Duration::from_secs(120);
const LOGIN_COMMANDS_SHELL_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, PartialEq, Eq)]
enum RootSwitchPhase {
    AwaitShellPrompt,
    AwaitPasswordPrompt,
    AwaitRootPrompt,
}

struct RootSwitchState {
    method: String,
    password: Option<Zeroizing<String>>,
    phase: RootSwitchPhase,
    deadline: Instant,
}

impl RootSwitchState {
    fn from_config(mut cfg: rshell_types::RootSwitchConfig) -> Option<Self> {
        let method = cfg.method.trim().to_string();
        if !matches!(method.as_str(), "su" | "sudo su") {
            return None;
        }
        let password = cfg
            .password
            .take()
            .filter(|p| !p.is_empty())
            .map(Zeroizing::new);
        Some(Self {
            method,
            password,
            phase: RootSwitchPhase::AwaitShellPrompt,
            deadline: Instant::now() + ROOT_SWITCH_SHELL_TIMEOUT,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginCommandsPhase {
    PausedForRootSwitch,
    AwaitShellPrompt,
}

struct LoginCommandsState {
    commands: Vec<String>,
    phase: LoginCommandsPhase,
    deadline: Option<Instant>,
}

impl LoginCommandsState {
    fn from_commands(commands: Vec<String>, wait_for_root_switch: bool) -> Option<Self> {
        let commands: Vec<String> = commands
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if commands.is_empty() {
            return None;
        }
        if wait_for_root_switch {
            Some(Self {
                commands,
                phase: LoginCommandsPhase::PausedForRootSwitch,
                deadline: None,
            })
        } else {
            Some(Self {
                commands,
                phase: LoginCommandsPhase::AwaitShellPrompt,
                deadline: Some(Instant::now() + LOGIN_COMMANDS_SHELL_TIMEOUT),
            })
        }
    }

    fn release_after_root_switch(&mut self) {
        if self.phase == LoginCommandsPhase::PausedForRootSwitch {
            self.phase = LoginCommandsPhase::AwaitShellPrompt;
            self.deadline = Some(Instant::now() + LOGIN_COMMANDS_SHELL_TIMEOUT);
        }
    }

    fn payload(&self) -> Vec<u8> {
        let mut payload = Vec::new();
        for command in &self.commands {
            payload.extend_from_slice(command.as_bytes());
            payload.push(b'\r');
        }
        payload
    }
}

pub(crate) enum SessionCmd {
    Request {
        op: String,
        params: Value,
        reply: oneshot::Sender<RpcResult<Value>>,
    },
    Subscribe {
        include_scrollback: bool,
        sub_id: u64,
        sink: SubscriberSink,
        reply: oneshot::Sender<RpcResult<Value>>,
    },
    Unsubscribe {
        sub_id: u64,
        reply: oneshot::Sender<RpcResult<Value>>,
    },
    ActivateSubscription {
        sub_id: u64,
    },
    Close {
        reason: ExitReason,
        exit_code: Option<i32>,
    },
}

#[derive(Clone)]
pub struct SessionHandle {
    pub id: String,
    pub name: Option<String>,
    pub meta: Arc<Mutex<SessionMeta>>,
    pub(crate) cmd_tx: mpsc::Sender<SessionCmd>,
    pub(crate) ssh_handle: Option<Arc<Mutex<Option<rshell_ssh::ClientHandle>>>>,
    pub(crate) forward_rx:
        Arc<tokio::sync::Mutex<Option<mpsc::UnboundedReceiver<rshell_ssh::IncomingForward>>>>,
}

impl SessionHandle {
    pub async fn request(&self, op: &str, params: Value) -> RpcResult<Value> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SessionCmd::Request {
                op: op.to_string(),
                params,
                reply: tx,
            })
            .await
            .map_err(|_| session_closed())?;
        rx.await.map_err(|_| session_closed())?
    }
}

pub struct SessionMeta {
    pub id: String,
    pub name: Option<String>,
    pub owner: SessionOwner,
    pub state: SessionState,
    pub shell: ShellKind,
    pub local: bool,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub local_shell: Option<String>,
    pub cols: u16,
    pub rows: u16,
    pub ttl_seconds: u64,
    pub created_at: SystemTime,
    pub last_activity: SystemTime,
    pub busy: bool,
    pub current_run: Option<String>,
    pub cwd: Option<String>,
    pub prompt: Option<String>,
    pub prompt_confidence: String,
    pub last_exit_code: Option<i32>,
    pub ready: bool,
    pub host_key_fingerprint: Option<String>,
    pub ttl_paused: bool,
}

pub fn iso_time(t: SystemTime) -> String {
    DateTime::<Utc>::from(t).to_rfc3339_opts(SecondsFormat::Millis, true)
}

impl SessionMeta {
    pub fn to_create_result(&self) -> SessionCreateResult {
        SessionCreateResult {
            session_id: self.id.clone(),
            name: self.name.clone(),
            status: "active".to_string(),
            local: self.local,
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            shell: self.shell.as_str().to_string(),
            cols: self.cols,
            rows: self.rows,
            ttl_seconds: self.ttl_seconds,
            created_at: iso_time(self.created_at),
            local_shell: self.local_shell.clone(),
        }
    }

    pub fn to_info(&self, include_status: bool) -> SessionInfo {
        let now = SystemTime::now();
        let elapsed = now
            .duration_since(self.last_activity)
            .unwrap_or_default()
            .as_secs();
        let remaining = if self.ttl_paused || self.ttl_seconds == 0 {
            self.ttl_seconds
        } else {
            self.ttl_seconds.saturating_sub(elapsed)
        };
        let mut extra = serde_json::Map::new();
        extra.insert(
            "owner_kind".into(),
            json!(match self.owner.kind {
                SessionOwnerKind::Cli => "cli",
                SessionOwnerKind::Gui => "gui",
            }),
        );
        extra.insert("owner_conn_id".into(), json!(self.owner.owner_conn_id));
        extra.insert("window_id".into(), json!(self.owner.window_id));
        extra.insert(
            "host_key_fingerprint".into(),
            json!(self.host_key_fingerprint),
        );
        extra.insert("local_shell".into(), json!(self.local_shell));
        if include_status {
            extra.insert("current_run".into(), json!(self.current_run));
            extra.insert("cwd".into(), json!(self.cwd));
            extra.insert("prompt".into(), json!(self.prompt));
            extra.insert("prompt_confidence".into(), json!(self.prompt_confidence));
            extra.insert("last_exit_code".into(), json!(self.last_exit_code));
            extra.insert("shell_ready".into(), json!(self.ready));
        }
        SessionInfo {
            session_id: self.id.clone(),
            name: self.name.clone(),
            state: match self.state {
                SessionState::Active => "active".to_string(),
                SessionState::Disconnecting => "disconnecting".to_string(),
            },
            shell: self.shell.as_str().to_string(),
            local: self.local,
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            cols: self.cols,
            rows: self.rows,
            last_activity: iso_time(self.last_activity),
            ttl_seconds: self.ttl_seconds,
            idle_remaining_seconds: remaining,
            created_at: iso_time(self.created_at),
            busy: self.busy,
            extra,
        }
    }
}

enum TransportCmd {
    Write(Vec<u8>),
    /// 敏感内容（如自动切换 root 的密码）：写入后由 `Zeroizing` 清零。
    WriteSecret(Zeroizing<Vec<u8>>),
    Resize(u16, u16),
    Close,
}

enum TransportEvent {
    Data(Vec<u8>),
    Closed,
    /// 本地 PTY 子进程已退出（携带可选退出码，用于 local_exit）。
    Exited(Option<i32>),
}

pub(crate) fn session_closed() -> RpcError {
    RpcError::new(codes::SESSION_CLOSED, "会话已关闭")
}

pub(crate) fn session_not_found() -> RpcError {
    RpcError::new(codes::SESSION_NOT_FOUND, "会话不存在")
}

fn wait_timeout_error() -> RpcError {
    RpcError::new(codes::WAIT_TIMEOUT, "等待超时")
}

fn invalid(msg: impl Into<String>) -> RpcError {
    RpcError::invalid(msg)
}

fn now_iso() -> String {
    iso_time(SystemTime::now())
}

/// Heuristically detect the remote interactive shell from the first prompt bytes.
/// Mirrors design 04 §4.4.1: PowerShell markers, drive-letter `>` for cmd, otherwise
/// the POSIX adapter (bash/zsh/sh/ksh all share the same wrapper).
pub fn detect_shell_kind(bytes: &[u8]) -> ShellKind {
    let text = String::from_utf8_lossy(bytes);
    let lower = text.to_ascii_lowercase();
    if lower.contains("powershell") {
        return ShellKind::PowerShell;
    }
    for line in text.lines().rev() {
        let t = line.trim();
        if t.starts_with("PS ") || t == "PS" {
            return ShellKind::PowerShell;
        }
        let b = t.as_bytes();
        if b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && (b[2] == b'\\' || b[2] == b'/')
            && t.ends_with('>')
            && !t.contains('$')
            && !t.contains('#')
        {
            return ShellKind::Cmd;
        }
    }
    ShellKind::Bash
}

/// Shell wrapper command line for run.* (without trailing CR).
pub fn build_run_command(shell: ShellKind, nonce: &str, command: &str) -> String {
    match shell {
        ShellKind::PowerShell => format!(
            "Write-Output \"__RSHELL_START_{nonce}__\"; & {{ {command} }} *>&1 | Out-Host; $ec = $LASTEXITCODE; if ($null -eq $ec) {{ $ec = 0 }}; Write-Output \"__RSHELL_DONE_{nonce}__ $ec $($PWD.Path)\""
        ),
        ShellKind::Cmd => format!(
            // `%^errorlevel%` / `%^cd%` expand during CALL's re-parse, so they
            // reflect the command's actual status and directory.
            "echo __RSHELL_START_{nonce}__ & {command} & call echo __RSHELL_DONE_{nonce}__ %^errorlevel% %^cd%"
        ),
        _ => format!(
            "printf '\\033]6973;S;{nonce};%s\\033\\\\' \"$PWD\"; {{ {command}\n}}; __rshell_ec=$?; printf '\\033]6973;D;{nonce};%s;%s\\033\\\\' \"$__rshell_ec\" \"$PWD\""
        ),
    }
}

// ---------------------------------------------------------------------------
// Output cleaning helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum EscState {
    Normal,
    Esc,
    Csi,
    Osc,
    OscEsc,
}

struct AnsiStripper {
    state: EscState,
}

impl AnsiStripper {
    fn new() -> Self {
        Self {
            state: EscState::Normal,
        }
    }

    fn feed(&mut self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for ch in text.chars() {
            match self.state {
                EscState::Normal => {
                    if ch == '\x1b' {
                        self.state = EscState::Esc;
                    } else if ch == '\r' {
                        // keep CR out of pattern text; newline is preserved
                    } else if ch.is_control() && ch != '\n' && ch != '\t' {
                        // drop other control chars
                    } else {
                        out.push(ch);
                    }
                }
                EscState::Esc => match ch {
                    '[' => self.state = EscState::Csi,
                    ']' => self.state = EscState::Osc,
                    'P' | '^' | '_' => self.state = EscState::Osc,
                    _ => self.state = EscState::Normal,
                },
                EscState::Csi => {
                    if ('@'..='~').contains(&ch) {
                        self.state = EscState::Normal;
                    }
                }
                EscState::Osc => {
                    if ch == '\x07' {
                        self.state = EscState::Normal;
                    } else if ch == '\x1b' {
                        self.state = EscState::OscEsc;
                    }
                }
                EscState::OscEsc => {
                    if ch == '\\' {
                        self.state = EscState::Normal;
                    } else if ch != '\x1b' {
                        self.state = EscState::Osc;
                    }
                }
            }
        }
        out
    }
}

/// Clean captured text: strip ANSI/OSC/control escapes, resolve carriage
/// returns to the last effective line, normalize CRLF to LF and bound the
/// buffer to the tail `limit` bytes.
struct CaptureFilter {
    state: EscState,
    pending_cr: bool,
    line: String,
    output: String,
    truncated: bool,
    limit: usize,
}

impl CaptureFilter {
    fn new(limit: usize) -> Self {
        Self {
            state: EscState::Normal,
            pending_cr: false,
            line: String::new(),
            output: String::new(),
            truncated: false,
            limit,
        }
    }

    fn feed(&mut self, text: &str) {
        for ch in text.chars() {
            match self.state {
                EscState::Normal => match ch {
                    '\x1b' => self.state = EscState::Esc,
                    '\r' => self.pending_cr = true,
                    '\n' => {
                        self.commit_line(true);
                    }
                    '\x08' => {
                        if self.pending_cr {
                            self.pending_cr = false;
                        } else {
                            self.line.pop();
                        }
                    }
                    '\t' => {
                        if self.pending_cr {
                            self.line.clear();
                            self.pending_cr = false;
                        }
                        self.line.push('\t');
                    }
                    c if c.is_control() => {}
                    c => {
                        if self.pending_cr {
                            self.line.clear();
                            self.pending_cr = false;
                        }
                        self.line.push(c);
                    }
                },
                EscState::Esc => match ch {
                    '[' => self.state = EscState::Csi,
                    ']' => self.state = EscState::Osc,
                    'P' | '^' | '_' => self.state = EscState::Osc,
                    _ => self.state = EscState::Normal,
                },
                EscState::Csi => {
                    if ('@'..='~').contains(&ch) {
                        self.state = EscState::Normal;
                    }
                }
                EscState::Osc => {
                    if ch == '\x07' {
                        self.state = EscState::Normal;
                    } else if ch == '\x1b' {
                        self.state = EscState::OscEsc;
                    }
                }
                EscState::OscEsc => {
                    if ch == '\\' {
                        self.state = EscState::Normal;
                    } else if ch != '\x1b' {
                        self.state = EscState::Osc;
                    }
                }
            }
        }
    }

    fn commit_line(&mut self, newline: bool) {
        self.pending_cr = false;
        let line = std::mem::take(&mut self.line);
        self.output.push_str(&line);
        if newline {
            self.output.push('\n');
        }
        self.trim_tail();
    }

    fn finish(&mut self) {
        if !self.line.is_empty() {
            self.commit_line(false);
        }
        self.pending_cr = false;
    }

    fn trim_tail(&mut self) {
        if self.output.len() <= self.limit {
            return;
        }
        let mut cut = self.output.len() - self.limit;
        while cut < self.output.len() && !self.output.is_char_boundary(cut) {
            cut += 1;
        }
        self.output.drain(..cut);
        self.truncated = true;
    }

    fn peek(&self) -> (String, bool) {
        let mut tmp = self.output.clone();
        if !self.line.is_empty() {
            tmp.push_str(&self.line);
            if tmp.len() > self.limit {
                let mut cut = tmp.len() - self.limit;
                while cut < tmp.len() && !tmp.is_char_boundary(cut) {
                    cut += 1;
                }
                tmp.drain(..cut);
            }
        }
        (tmp, self.truncated)
    }
}

fn truncate_head_utf8(mut s: String, limit: usize) -> (String, bool) {
    if s.len() <= limit {
        return (s, false);
    }
    let mut cut = limit;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    s.truncate(cut);
    (s, true)
}

// ---------------------------------------------------------------------------
// Actor state
// ---------------------------------------------------------------------------

struct SubscriberEntry {
    sink: SubscriberSink,
    stale: bool,
}

struct RunRecord {
    run_id: String,
    nonce: String,
    started_at: Instant,
    finished_at: Option<Instant>,
    completed: bool,
    status: RunStatus,
    exit_code: Option<i32>,
    capture: CaptureFilter,
    capturing: bool,
    /// Output received after Ctrl-C froze normal capture. Merged into `capture` when
    /// the wrapper still emits its Done marker (command ignored SIGINT); discarded
    /// when the prompt-return fallback completes the run.
    post_interrupt: Option<CaptureFilter>,
    deadline: Option<Instant>,
    timeout_ms: Option<u64>,
    evicted: bool,
}

impl RunRecord {
    fn result(&self, session_id: &str, status: RunStatus, exit_code: Option<i32>) -> RunResult {
        let (output, truncated) = if self.evicted {
            (String::new(), self.capture.truncated)
        } else {
            self.capture.peek()
        };
        let duration_ms = self
            .finished_at
            .map(|f| f.duration_since(self.started_at).as_millis() as u64)
            .unwrap_or_else(|| self.started_at.elapsed().as_millis() as u64);
        RunResult {
            session_id: session_id.to_string(),
            run_id: self.run_id.clone(),
            status,
            exit_code: match status {
                RunStatus::Completed => exit_code.or(self.exit_code),
                _ => None,
            },
            output,
            truncated,
            duration_ms,
        }
    }
}

fn partial_zmodem_suffix(data: &[u8]) -> usize {
    let max = data.len().min(5);
    for k in (1..=max).rev() {
        let tail = &data[data.len() - k..];
        let ok = if k <= 3 {
            tail == &b"**\x18"[..k]
        } else if tail[0] == b'*' && tail[1] == b'*' && tail[2] == 0x18 {
            match tail[3] {
                b'B' => k == 4 || crate::zmodem::hex_digit(tail[4]),
                b'A' | b'C' => true,
                _ => false,
            }
        } else {
            false
        };
        if ok {
            return k;
        }
    }
    0
}

struct ExecWaiter {
    run_id: String,
    tx: oneshot::Sender<RpcResult<Value>>,
}

struct QueuedRun {
    command: String,
    timeout_ms: Option<u64>,
    is_exec: bool,
    reply: Option<oneshot::Sender<RpcResult<Value>>>,
}

enum WaiterKind {
    Pattern { regex: Regex, buf: String },
    Idle { idle_ms: u64, trigger_at: Instant },
    Exit,
    Run { run_id: String },
}

struct Waiter {
    kind: WaiterKind,
    started: Instant,
    timeout_at: Option<Instant>,
    reply: oneshot::Sender<RpcResult<Value>>,
}

struct SessionActor {
    core: Core,
    id: String,
    name: Option<String>,
    owner: SessionOwner,
    meta: Arc<Mutex<SessionMeta>>,
    cmd_rx: mpsc::Receiver<SessionCmd>,
    transport_tx: mpsc::Sender<TransportCmd>,
    transport_rx: mpsc::Receiver<TransportEvent>,
    shadow: ShadowTerminal,
    filter: OutputFilter,
    stripper: AnsiStripper,
    shell: ShellKind,
    local: bool,
    cols: u16,
    rows: u16,
    ttl_seconds: u64,
    created_at: SystemTime,
    last_activity: Instant,
    last_output_at: Instant,
    ttl_paused_prev: bool,
    seq: u64,
    subscribers: Vec<SubscriberEntry>,
    pending_subs: HashMap<u64, (bool, SubscriberSink)>,
    ready: bool,
    cwd: Option<String>,
    prompt: Option<String>,
    prompt_confidence: String,
    last_exit_code: Option<i32>,
    host_key_fingerprint: Option<String>,
    runs: HashMap<String, RunRecord>,
    run_order: VecDeque<String>,
    current_run: Option<String>,
    exec_waiter: Option<ExecWaiter>,
    queued_runs: VecDeque<QueuedRun>,
    waiters: Vec<Waiter>,
    logger: Option<crate::m3::SessionLogger>,
    log_meta: crate::m3::LogMeta,
    trigger_runtime: crate::m3::TriggerRuntime,
    zmodem: Option<crate::zmodem::ZmodemRuntime>,
    zmodem_probe_tail: Vec<u8>,
    terminated: bool,
    exit_after_reply: Option<(ExitReason, Option<i32>)>,
    initial_pending: Vec<u8>,
    /// Set when Ctrl-C is injected during a run: POSIX interactive shells abort the
    /// wrapper list before the trailing D marker, so we detect the prompt returning
    /// and finish the run with exit code 130.
    interrupt_fallback: Option<(String, Instant)>,
    prompt_before_run: Option<String>,
    root_switch: Option<RootSwitchState>,
    login_commands: Option<LoginCommandsState>,
}

pub(crate) struct SpawnParams {
    pub core: Core,
    pub shell_kind: ShellKind,
    pub cols: u16,
    pub rows: u16,
    pub ttl_seconds: u64,
    pub created_at: SystemTime,
    pub host_key_fingerprint: Option<String>,
    pub pending: Vec<u8>,
    pub initial_encoding: Option<EncodingKind>,
    pub ssh_handle: Option<Arc<Mutex<Option<rshell_ssh::ClientHandle>>>>,
    pub forward_rx:
        Arc<tokio::sync::Mutex<Option<mpsc::UnboundedReceiver<rshell_ssh::IncomingForward>>>>,
    pub root_switch: Option<rshell_types::RootSwitchConfig>,
    pub login_commands: Vec<String>,
}

pub(crate) fn spawn_actor(
    meta: Arc<Mutex<SessionMeta>>,
    params: SpawnParams,
    shell: rshell_ssh::SshShell,
) -> SessionHandle {
    let (cmd_tx, cmd_rx) = mpsc::channel(128);
    let (transport_tx, transport_rx) = mpsc::channel(64);
    let (ev_tx, ev_rx) = mpsc::channel(64);
    tokio::spawn(transport_task(
        shell,
        params.pending.clone(),
        transport_rx,
        ev_tx,
    ));
    let SpawnParams {
        core,
        shell_kind,
        cols,
        rows,
        ttl_seconds,
        created_at,
        host_key_fingerprint,
        pending,
        initial_encoding,
        ssh_handle,
        forward_rx,
        root_switch,
        login_commands,
    } = params;
    let root_switch_state = root_switch.and_then(RootSwitchState::from_config);
    let wait_for_root_switch = root_switch_state.is_some();
    let mut shadow = ShadowTerminal::new(cols, rows, DEFAULT_SCROLLBACK_LINES);
    if let Some(kind) = initial_encoding {
        shadow.set_encoding(kind);
    }
    let id = meta.lock().map(|m| m.id.clone()).unwrap_or_default();
    let name = meta.lock().ok().and_then(|m| m.name.clone());
    let owner = meta
        .lock()
        .map(|m| m.owner.clone())
        .unwrap_or(SessionOwner {
            kind: SessionOwnerKind::Cli,
            owner_conn_id: None,
            window_id: None,
        });
    let now = Instant::now();
    let log_meta = {
        let m = meta.lock().ok();
        let host = m.as_ref().and_then(|x| x.host.clone()).unwrap_or_default();
        let port = m.as_ref().and_then(|x| x.port).unwrap_or(22);
        let user = m.as_ref().and_then(|x| x.user.clone()).unwrap_or_default();
        crate::m3::LogMeta {
            session_id: id.clone(),
            name: name.clone().unwrap_or_default(),
            host,
            port,
            user,
            local: false,
        }
    };
    let logger = crate::m3::open_session_logger(&core, &log_meta, false)
        .ok()
        .flatten();
    let actor = SessionActor {
        core,
        id: id.clone(),
        name: name.clone(),
        owner,
        meta: meta.clone(),
        cmd_rx,
        transport_tx,
        transport_rx: ev_rx,
        shadow,
        filter: OutputFilter::new(shell_kind == ShellKind::Cmd),
        stripper: AnsiStripper::new(),
        shell: shell_kind,
        local: meta_is_local(&meta),
        cols,
        rows,
        ttl_seconds,
        created_at,
        last_activity: now,
        last_output_at: now,
        ttl_paused_prev: false,
        seq: 0,
        subscribers: Vec::new(),
        pending_subs: HashMap::new(),
        ready: true,
        cwd: None,
        prompt: None,
        prompt_confidence: "none".into(),
        last_exit_code: None,
        host_key_fingerprint,
        runs: HashMap::new(),
        run_order: VecDeque::new(),
        current_run: None,
        exec_waiter: None,
        queued_runs: VecDeque::new(),
        waiters: Vec::new(),
        logger,
        log_meta,
        trigger_runtime: Default::default(),
        zmodem: None,
        zmodem_probe_tail: Vec::new(),
        terminated: false,
        exit_after_reply: None,
        initial_pending: pending,
        interrupt_fallback: None,
        prompt_before_run: None,
        root_switch: root_switch_state,
        login_commands: LoginCommandsState::from_commands(login_commands, wait_for_root_switch),
    };
    tokio::spawn(actor.run());
    SessionHandle {
        id,
        name,
        meta,
        cmd_tx,
        ssh_handle,
        forward_rx,
    }
}

fn which_exe(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

pub(crate) fn resolve_local_shell(
    spec: &LocalShellSpec,
) -> RpcResult<(String, Vec<String>, ShellKind, String)> {
    let label = spec.label();
    match spec {
        LocalShellSpec::Auto => {
            if let Some(p) = which_exe("pwsh.exe").or_else(|| which_exe("powershell.exe")) {
                Ok((
                    p.to_string_lossy().to_string(),
                    Vec::new(),
                    ShellKind::PowerShell,
                    label,
                ))
            } else {
                Ok(("cmd.exe".to_string(), Vec::new(), ShellKind::Cmd, label))
            }
        }
        LocalShellSpec::PowerShell => {
            let p = which_exe("pwsh.exe")
                .or_else(|| which_exe("powershell.exe"))
                .ok_or_else(|| {
                    RpcError::new(
                        codes::LOCAL_SHELL_UNAVAILABLE,
                        "未找到 PowerShell（pwsh.exe/powershell.exe）",
                    )
                })?;
            Ok((
                p.to_string_lossy().to_string(),
                Vec::new(),
                ShellKind::PowerShell,
                label,
            ))
        }
        LocalShellSpec::Cmd => {
            let p = which_exe("cmd.exe")
                .ok_or_else(|| RpcError::new(codes::LOCAL_SHELL_UNAVAILABLE, "未找到 cmd.exe"))?;
            Ok((
                p.to_string_lossy().to_string(),
                Vec::new(),
                ShellKind::Cmd,
                label,
            ))
        }
        LocalShellSpec::Wsl { distro } => {
            let p = which_exe("wsl.exe")
                .ok_or_else(|| RpcError::new(codes::LOCAL_SHELL_UNAVAILABLE, "未找到 wsl.exe"))?;
            let mut args = Vec::new();
            if let Some(d) = distro.as_deref().filter(|s| !s.is_empty()) {
                args.push("-d".to_string());
                args.push(d.to_string());
            }
            Ok((p.to_string_lossy().to_string(), args, ShellKind::Wsl, label))
        }
        LocalShellSpec::Custom(path) => {
            if path.trim().is_empty() {
                return Err(RpcError::new(
                    codes::LOCAL_SHELL_UNAVAILABLE,
                    "本地 Shell 路径为空",
                ));
            }
            let kind = ShellKind::parse(path).unwrap_or(ShellKind::Unknown);
            Ok((path.clone(), Vec::new(), kind, label))
        }
    }
}

struct LocalShellHandle {
    master: Box<dyn portable_pty::MasterPty + Send>,
    reader: Box<dyn std::io::Read + Send>,
    writer: Box<dyn std::io::Write + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
}

async fn local_transport_task(
    local: LocalShellHandle,
    mut transport_rx: mpsc::Receiver<TransportCmd>,
    ev_tx: mpsc::Sender<TransportEvent>,
    _shell_kind: ShellKind,
) {
    use std::io::{Read, Write};
    let LocalShellHandle {
        mut master,
        mut reader,
        mut writer,
        child,
    } = local;
    let _ = &mut master;
    let mut killer = child.clone_killer();
    // 独立线程等待本地子进程退出：Windows ConPTY 的 reader 在子进程退出后可能继续阻塞，
    // 仅靠 reader EOF 无法及时发现 PowerShell 输入 exit / 进程退出。
    let (exit_tx, mut exit_rx) = mpsc::channel::<Option<i32>>(1);
    std::thread::spawn(move || {
        let mut child = child;
        let code = match child.wait() {
            Ok(status) => Some(status.exit_code() as i32),
            Err(_) => None,
        };
        let _ = exit_tx.send(code);
    });
    let (data_tx, mut data_rx) = mpsc::channel::<TransportEvent>(64);
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => {
                    let _ = data_tx.blocking_send(TransportEvent::Closed);
                    break;
                }
                Ok(n) => {
                    if data_tx
                        .blocking_send(TransportEvent::Data(buf[..n].to_vec()))
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
    });
    loop {
        tokio::select! {
            ev = data_rx.recv() => {
                match ev {
                    Some(TransportEvent::Data(bytes)) => {
                        let _ = ev_tx.send(TransportEvent::Data(bytes)).await;
                    }
                    Some(TransportEvent::Closed) | None => {
                        // reader 先于等待线程感知到 EOF 时，给它一小段时间取回真实退出码。
                        let code = match exit_rx.try_recv() {
                            Ok(code) => code,
                            Err(_) => tokio::time::timeout(std::time::Duration::from_millis(200), exit_rx.recv())
                                .await
                                .ok()
                                .flatten()
                                .flatten(),
                        };
                        let _ = ev_tx.send(TransportEvent::Exited(code)).await;
                        break;
                    }
                    Some(TransportEvent::Exited(code)) => {
                        let _ = ev_tx.send(TransportEvent::Exited(code)).await;
                        break;
                    }
                }
            }
            exit = exit_rx.recv() => {
                let code = exit.flatten();
                let _ = ev_tx.send(TransportEvent::Exited(code)).await;
                break;
            }
            cmd = transport_rx.recv() => {
                match cmd {
                    Some(TransportCmd::Write(data)) => {
                        if let Err(e) = writer.write_all(&data) {
                            tracing::debug!("local pty write failed: {e}");
                            let _ = ev_tx.send(TransportEvent::Closed).await;
                            break;
                        }
                        let _ = writer.flush();
                    }
                    Some(TransportCmd::WriteSecret(data)) => {
                        if let Err(e) = writer.write_all(&data) {
                            tracing::debug!("local pty write failed: {e}");
                            let _ = ev_tx.send(TransportEvent::Closed).await;
                            break;
                        }
                        let _ = writer.flush();
                    }
                    Some(TransportCmd::Resize(cols, rows)) => {
                        let _ = master.resize(portable_pty::PtySize {
                            rows,
                            cols,
                            pixel_width: 0,
                            pixel_height: 0,
                        });
                    }
                    Some(TransportCmd::Close) | None => {
                        let _ = killer.kill();
                        drop(master);
                        drop(writer);
                        let _ = ev_tx.send(TransportEvent::Closed).await;
                        break;
                    }
                }
            }
        }
    }
}

pub(crate) fn spawn_local_actor(
    meta: Arc<Mutex<SessionMeta>>,
    params: SpawnParams,
    spec: LocalShellSpec,
    cwd: Option<String>,
) -> RpcResult<SessionHandle> {
    use portable_pty::{native_pty_system, CommandBuilder, PtySize};
    let (program, args, shell_kind, _label) = resolve_local_shell(&spec)?;
    let cols = params.cols.max(2);
    let rows = params.rows.max(2);
    let pair = native_pty_system()
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| {
            RpcError::new(
                codes::LOCAL_SHELL_UNAVAILABLE,
                format!("创建本地 PTY 失败：{e}"),
            )
        })?;
    let mut cmd = CommandBuilder::new(&program);
    for a in &args {
        cmd.arg(a);
    }
    if let Some(dir) = cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.cwd(dir);
    }
    cmd.env("TERM", "xterm-256color");
    let child = pair.slave.spawn_command(cmd).map_err(|e| {
        RpcError::new(
            codes::LOCAL_SHELL_UNAVAILABLE,
            format!("启动本地 Shell 失败：{e}"),
        )
    })?;
    drop(pair.slave);
    let master = pair.master;
    let reader = master.try_clone_reader().map_err(|e| {
        RpcError::new(
            codes::LOCAL_SHELL_UNAVAILABLE,
            format!("读取本地 PTY 失败：{e}"),
        )
    })?;
    let writer = master.take_writer().map_err(|e| {
        RpcError::new(
            codes::LOCAL_SHELL_UNAVAILABLE,
            format!("写入本地 PTY 失败：{e}"),
        )
    })?;
    let local = LocalShellHandle {
        master,
        reader,
        writer,
        child,
    };

    let (cmd_tx, cmd_rx) = mpsc::channel(128);
    let (transport_tx, transport_rx) = mpsc::channel(64);
    let (ev_tx, ev_rx) = mpsc::channel(64);
    tokio::spawn(local_transport_task(local, transport_rx, ev_tx, shell_kind));
    let SpawnParams {
        core,
        cols,
        rows,
        ttl_seconds,
        created_at,
        host_key_fingerprint,
        initial_encoding,
        ..
    } = params;
    let mut shadow = ShadowTerminal::new(cols, rows, DEFAULT_SCROLLBACK_LINES);
    if let Some(kind) = initial_encoding {
        shadow.set_encoding(kind);
    }
    let id = meta.lock().map(|m| m.id.clone()).unwrap_or_default();
    let name = meta.lock().ok().and_then(|m| m.name.clone());
    let owner = meta
        .lock()
        .map(|m| m.owner.clone())
        .unwrap_or(SessionOwner {
            kind: SessionOwnerKind::Cli,
            owner_conn_id: None,
            window_id: None,
        });
    let now = Instant::now();
    let log_meta = {
        let m = meta.lock().ok();
        crate::m3::LogMeta {
            session_id: id.clone(),
            name: name.clone().unwrap_or_default(),
            host: "local".into(),
            port: 0,
            user: m
                .as_ref()
                .and_then(|x| x.user.clone())
                .or_else(|| std::env::var("USERNAME").ok())
                .unwrap_or_else(|| "local".into()),
            local: true,
        }
    };
    let logger = crate::m3::open_session_logger(&core, &log_meta, false)
        .ok()
        .flatten();
    let actor = SessionActor {
        core,
        id: id.clone(),
        name: name.clone(),
        owner,
        meta: meta.clone(),
        cmd_rx,
        transport_tx,
        transport_rx: ev_rx,
        shadow,
        // Windows ConPTY (both cmd and PowerShell local sessions) can emit cursor
        // positioning immediately after a marker without a trailing newline, and
        // reorders OSC markers ahead of buffered text; use plain-text sentinel
        // lines and the ConPTY-safe line/escape scanner for all local shells.
        filter: OutputFilter::new(true),
        stripper: AnsiStripper::new(),
        shell: shell_kind,
        local: true,
        cols,
        rows,
        ttl_seconds,
        created_at,
        last_activity: now,
        last_output_at: now,
        ttl_paused_prev: false,
        seq: 0,
        subscribers: Vec::new(),
        pending_subs: HashMap::new(),
        ready: true,
        cwd,
        prompt: None,
        prompt_confidence: "none".into(),
        last_exit_code: None,
        host_key_fingerprint,
        runs: HashMap::new(),
        run_order: VecDeque::new(),
        current_run: None,
        exec_waiter: None,
        queued_runs: VecDeque::new(),
        waiters: Vec::new(),
        logger,
        log_meta,
        trigger_runtime: Default::default(),
        zmodem: None,
        zmodem_probe_tail: Vec::new(),
        terminated: false,
        exit_after_reply: None,
        initial_pending: Vec::new(),
        interrupt_fallback: None,
        prompt_before_run: None,
        root_switch: None,
        login_commands: None,
    };
    tokio::spawn(actor.run());
    Ok(SessionHandle {
        id,
        name,
        meta,
        cmd_tx,
        ssh_handle: None,
        forward_rx: Arc::new(tokio::sync::Mutex::new(None)),
    })
}

async fn transport_task(
    shell: rshell_ssh::SshShell,
    pending: Vec<u8>,
    mut cmd_rx: mpsc::Receiver<TransportCmd>,
    ev_tx: mpsc::Sender<TransportEvent>,
) {
    // Keep the russh handle alive for the lifetime of the shell channel.
    let rshell_ssh::SshShell {
        handle,
        mut read,
        write,
        ..
    } = shell;
    if !pending.is_empty() {
        let _ = ev_tx.send(TransportEvent::Data(pending)).await;
    }
    loop {
        tokio::select! {
            msg = read.wait() => {
                match msg {
                    Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                        if ev_tx.send(TransportEvent::Data(data.to_vec())).await.is_err() {
                            break;
                        }
                    }
                    Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => {
                        let _ = ev_tx.send(TransportEvent::Closed).await;
                        break;
                    }
                    _ => {}
                }
            }
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(TransportCmd::Write(data)) => {
                        if let Err(e) = write.data_bytes(data).await {
                            tracing::debug!("ssh write failed: {e}");
                            let _ = ev_tx.send(TransportEvent::Closed).await;
                            break;
                        }
                    }
                    Some(TransportCmd::WriteSecret(data)) => {
                        if let Err(e) = write.data_bytes(data.to_vec()).await {
                            tracing::debug!("ssh write failed: {e}");
                            let _ = ev_tx.send(TransportEvent::Closed).await;
                            break;
                        }
                    }
                    Some(TransportCmd::Resize(cols, rows)) => {
                        let _ = write.window_change(cols as u32, rows as u32, 0, 0).await;
                    }
                    Some(TransportCmd::Close) | None => {
                        let _ = tokio::time::timeout(Duration::from_secs(2), async {
                            let _ = write.eof().await;
                            let _ = write.close().await;
                            let _ = handle
                                .disconnect(russh::Disconnect::ByApplication, "rshell session closed", "en")
                                .await;
                        })
                        .await;
                        let _ = ev_tx.send(TransportEvent::Closed).await;
                        break;
                    }
                }
            }
        }
    }
}

impl SessionActor {
    fn touch(&mut self) {
        self.last_activity = Instant::now();
        if let Ok(mut m) = self.meta.lock() {
            m.last_activity = SystemTime::now();
        }
    }

    fn sync_meta(&mut self) {
        if let Ok(mut m) = self.meta.lock() {
            m.busy = self.is_busy();
            m.current_run = self.current_run.clone();
            m.cwd = self.cwd.clone();
            m.prompt = self.prompt.clone();
            m.prompt_confidence = self.prompt_confidence.clone();
            m.last_exit_code = self.last_exit_code;
            m.ready = self.ready;
            m.shell = self.shell;
            m.cols = self.cols;
            m.rows = self.rows;
            m.ttl_paused = self.is_ttl_paused();
        }
    }

    fn is_busy(&self) -> bool {
        self.current_run.is_some() || self.root_switch.is_some() || self.login_commands.is_some()
    }

    fn is_ttl_paused(&self) -> bool {
        self.is_busy()
            || !self.waiters.is_empty()
            || self.exec_waiter.is_some()
            || !self.queued_runs.is_empty()
            || self.zmodem.is_some()
    }

    fn next_deadline(&self) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let mut consider = |t: Option<Instant>| {
            if let Some(t) = t {
                next = Some(match next {
                    Some(cur) => cur.min(t),
                    None => t,
                });
            }
        };
        if let Some(cur) = &self.current_run {
            if let Some(run) = self.runs.get(cur) {
                consider(run.deadline);
            }
        }
        if let Some((rid, sent_at)) = &self.interrupt_fallback {
            if self.current_run.as_deref() == Some(rid.as_str()) {
                let due = (*sent_at + Duration::from_millis(200))
                    .max(self.last_output_at + Duration::from_millis(400));
                consider(Some(due));
            }
        }
        if let Some(rs) = &self.root_switch {
            consider(Some(rs.deadline));
        }
        if let Some(lc) = &self.login_commands {
            consider(lc.deadline);
        }
        for w in &self.waiters {
            consider(w.timeout_at);
            if let WaiterKind::Idle { trigger_at, .. } = &w.kind {
                consider(Some(*trigger_at));
            }
        }
        if !self.is_ttl_paused() && self.ttl_seconds > 0 {
            consider(Some(
                self.last_activity + Duration::from_secs(self.ttl_seconds),
            ));
        }
        next
    }

    async fn run(mut self) {
        let pending = std::mem::take(&mut self.initial_pending);
        if !pending.is_empty() {
            self.handle_raw_data(pending);
        }
        loop {
            self.process_deadlines();
            if self.terminated {
                break;
            }
            let paused = self.is_ttl_paused();
            if self.ttl_paused_prev && !paused {
                self.touch();
            }
            self.ttl_paused_prev = paused;
            self.sync_meta();
            if !paused
                && self.ttl_seconds > 0
                && Instant::now() >= self.last_activity + Duration::from_secs(self.ttl_seconds)
            {
                self.terminate(ExitReason::IdleTimeout, None).await;
                break;
            }
            let next = self.next_deadline();
            enum Ev {
                Cmd(Option<SessionCmd>),
                Tr(Option<TransportEvent>),
                Tick,
            }
            let ev = {
                let sleep_fut = async move {
                    match next {
                        Some(t) => sleep_until(t).await,
                        None => std::future::pending::<()>().await,
                    }
                };
                tokio::pin!(sleep_fut);
                tokio::select! {
                    c = self.cmd_rx.recv() => Ev::Cmd(c),
                    t = self.transport_rx.recv() => Ev::Tr(t),
                    _ = &mut sleep_fut => Ev::Tick,
                }
            };
            match ev {
                Ev::Cmd(Some(cmd)) => {
                    self.handle_cmd(cmd);
                    if let Some((reason, code)) = self.exit_after_reply.take() {
                        self.terminate(reason, code).await;
                        break;
                    }
                }
                Ev::Cmd(None) => {
                    self.terminate(ExitReason::UserKill, None).await;
                    break;
                }
                Ev::Tr(Some(TransportEvent::Data(bytes))) => {
                    self.touch();
                    self.handle_raw_data(bytes);
                }
                Ev::Tr(Some(TransportEvent::Closed)) => {
                    let reason = if self.local {
                        ExitReason::LocalExit
                    } else {
                        ExitReason::SshDisconnected
                    };
                    self.terminate(reason, None).await;
                    break;
                }
                Ev::Tr(Some(TransportEvent::Exited(code))) => {
                    let reason = if self.local {
                        ExitReason::LocalExit
                    } else {
                        ExitReason::SshDisconnected
                    };
                    self.terminate(reason, code).await;
                    break;
                }
                Ev::Tr(None) => {
                    let reason = if self.local {
                        ExitReason::LocalExit
                    } else {
                        ExitReason::SshDisconnected
                    };
                    self.terminate(reason, None).await;
                    break;
                }
                Ev::Tick => {}
            }
        }
    }

    fn process_deadlines(&mut self) {
        let now = Instant::now();
        let root_switch_expired = self
            .root_switch
            .as_ref()
            .map(|rs| now >= rs.deadline)
            .unwrap_or(false);
        if root_switch_expired {
            self.fail_root_switch("等待提示符超时");
        }
        let login_commands_expired = self
            .login_commands
            .as_ref()
            .and_then(|lc| lc.deadline)
            .map(|d| now >= d)
            .unwrap_or(false);
        if login_commands_expired {
            self.fail_login_commands("等待 shell 提示符超时");
        }
        // run.exec timeout: reply timeout, keep command running.
        if let Some(cur) = self.current_run.clone() {
            let expired = self
                .runs
                .get(&cur)
                .and_then(|r| r.deadline)
                .map(|d| now >= d)
                .unwrap_or(false);
            if expired {
                let result_value = if let Some(run) = self.runs.get_mut(&cur) {
                    run.deadline = None;
                    let res = run.result(&self.id, RunStatus::Timeout, None);
                    let mut v = serde_json::to_value(res).unwrap_or(Value::Null);
                    if let Some(obj) = v.as_object_mut() {
                        obj.insert(
                            "duration_ms".into(),
                            json!(run.timeout_ms.unwrap_or(DEFAULT_RUN_TIMEOUT_MS)),
                        );
                    }
                    Some(v)
                } else {
                    None
                };
                if let Some(ew) = self.exec_waiter.take() {
                    if ew.run_id == cur {
                        if let Some(v) = result_value {
                            let _ = ew.tx.send(Ok(v));
                        }
                    } else {
                        self.exec_waiter = Some(ew);
                    }
                }
            }
        }
        // Ctrl-C fallback: the interactive shell aborted the wrapper list before the D
        // marker. Only complete once the screen actually shows a prompt again; if the
        // foreground program ignored SIGINT, leave the run active instead of falsely
        // completing it while the command is still running.
        if let Some((rid, sent_at)) = self.interrupt_fallback.clone() {
            if self.current_run.as_deref() != Some(rid.as_str()) {
                self.interrupt_fallback = None;
            } else {
                let due = (sent_at + Duration::from_millis(200))
                    .max(self.last_output_at + Duration::from_millis(400));
                if now >= due && self.screen_at_prompt() {
                    self.complete_current_run(Some(130));
                }
            }
        }
        // Waiters: idle triggers and timeouts.
        let waiters = std::mem::take(&mut self.waiters);
        let mut kept = Vec::with_capacity(waiters.len());
        for w in waiters {
            if w.reply.is_closed() {
                continue;
            }
            let mut done: Option<RpcResult<Value>> = None;
            if let WaiterKind::Idle {
                idle_ms,
                trigger_at,
            } = &w.kind
            {
                if now >= *trigger_at {
                    done = Some(Ok(json!({"idle": true, "idle_ms": idle_ms})));
                }
            }
            if done.is_none() {
                if let Some(t) = w.timeout_at {
                    if now >= t {
                        done = Some(Err(wait_timeout_error()));
                    }
                }
            }
            match done {
                Some(res) => {
                    let _ = w.reply.send(res);
                }
                None => kept.push(w),
            }
        }
        self.waiters = kept;
    }

    fn handle_raw_data(&mut self, bytes: Vec<u8>) {
        self.last_output_at = Instant::now();
        if self.zmodem.is_some() {
            self.feed_zmodem(bytes);
            return;
        }
        if !self.local && self.owner.kind == rshell_types::SessionOwnerKind::Gui {
            let data = if self.zmodem_probe_tail.is_empty() {
                bytes
            } else {
                let mut merged = std::mem::take(&mut self.zmodem_probe_tail);
                merged.extend_from_slice(&bytes);
                merged
            };
            if let Some((idx, direction)) = crate::zmodem::detect(&data) {
                if idx > 0 {
                    self.handle_terminal_data(data[..idx].to_vec());
                }
                self.start_zmodem(&data[idx..], direction);
                return;
            }
            // 保留可能是 Zmodem 帧头前缀的尾部字节，避免网络/PTY 分包把 "**\x18B0x"
            // 截断后永远无法识别（例如 rz 先输出提示文本再发送 ZRINIT）。
            let keep = partial_zmodem_suffix(&data);
            let split = data.len() - keep;
            if split > 0 {
                self.handle_terminal_data(data[..split].to_vec());
            }
            if keep > 0 {
                self.zmodem_probe_tail = data[split..].to_vec();
            }
            return;
        }
        self.handle_terminal_data(bytes);
    }

    fn handle_terminal_data(&mut self, bytes: Vec<u8>) {
        let decoded = self.shadow.decode_bytes(&bytes);
        if decoded.is_empty() {
            return;
        }
        let filtered = self.filter.process(&decoded);
        self.handle_filtered(filtered);
        self.advance_root_switch();
        self.maybe_complete_interrupt_prompt();
        self.advance_login_commands();
    }

    fn advance_root_switch(&mut self) {
        let Some(state) = self.root_switch.as_ref() else {
            return;
        };
        let phase = state.phase;
        let screen = self.shadow.plain_text("screen");
        let lines: Vec<String> = screen
            .lines()
            .map(|l| l.trim_end().to_string())
            .filter(|l| !l.trim().is_empty())
            .collect();
        let last = lines.last().map(String::as_str).unwrap_or("");
        if phase != RootSwitchPhase::AwaitShellPrompt {
            if let Some(reason) = root_switch_failure_reason(&lines) {
                self.fail_root_switch(reason);
                return;
            }
            if looks_like_root_prompt(last) {
                self.root_switch = None;
                if let Some(state) = self.login_commands.as_mut() {
                    state.release_after_root_switch();
                }
                self.touch();
                return;
            }
        }
        let now = Instant::now();
        let mut pending_write: Option<Vec<u8>> = None;
        let mut pending_secret: Option<Zeroizing<Vec<u8>>> = None;
        let mut next_phase: Option<RootSwitchPhase> = None;
        let mut next_deadline: Option<Instant> = None;
        let mut consume_password = false;
        if let Some(state) = self.root_switch.as_mut() {
            match phase {
                RootSwitchPhase::AwaitShellPrompt => {
                    if looks_like_shell_prompt(last) {
                        pending_write = Some(format!("{}\r", state.method).into_bytes());
                        next_phase = Some(RootSwitchPhase::AwaitPasswordPrompt);
                        next_deadline = Some(now + ROOT_SWITCH_PROMPT_TIMEOUT);
                    }
                }
                RootSwitchPhase::AwaitPasswordPrompt => {
                    if is_root_switch_password_prompt(last) {
                        if let Some(pw) = state.password.as_ref() {
                            let mut bytes = Vec::with_capacity(pw.len() + 1);
                            bytes.extend_from_slice(pw.as_bytes());
                            bytes.push(b'\r');
                            pending_secret = Some(Zeroizing::new(bytes));
                            consume_password = true;
                            next_phase = Some(RootSwitchPhase::AwaitRootPrompt);
                            next_deadline = Some(now + ROOT_SWITCH_PASSWORD_TIMEOUT);
                        } else {
                            // 未保存密码：等待用户在终端手动输入。
                            next_deadline = Some(now + ROOT_SWITCH_MANUAL_PASSWORD_TIMEOUT);
                        }
                    }
                }
                RootSwitchPhase::AwaitRootPrompt => {}
            }
        }
        if consume_password {
            if let Some(state) = self.root_switch.as_mut() {
                state.password = None;
            }
        }
        if let Some(bytes) = pending_write {
            if self.send_transport(TransportCmd::Write(bytes)).is_err() {
                self.fail_root_switch("会话传输通道不可用");
                return;
            }
        }
        if let Some(bytes) = pending_secret {
            if self
                .send_transport(TransportCmd::WriteSecret(bytes))
                .is_err()
            {
                self.fail_root_switch("会话传输通道不可用");
                return;
            }
        }
        if let Some(state) = self.root_switch.as_mut() {
            if let Some(p) = next_phase {
                state.phase = p;
            }
            if let Some(d) = next_deadline {
                state.deadline = d;
            }
        }
    }

    fn fail_root_switch(&mut self, reason: &str) {
        if self.root_switch.take().is_none() {
            return;
        }
        let skipped_login_commands = self.login_commands.take().is_some();
        let suffix = if skipped_login_commands {
            "，登录后预设命令已跳过"
        } else {
            ""
        };
        self.emit_system_notice(&format!(
            "自动切换 root 失败：{reason}（可手动执行 su 或 sudo su）{suffix}"
        ));
        self.touch();
    }

    fn advance_login_commands(&mut self) {
        let Some(state) = self.login_commands.as_ref() else {
            return;
        };
        if state.phase == LoginCommandsPhase::PausedForRootSwitch {
            return;
        }
        let screen = self.shadow.plain_text("screen");
        let last = screen
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .map(|l| l.trim_end())
            .unwrap_or("");
        if !looks_like_shell_prompt(last) {
            return;
        }
        let payload = state.payload();
        if self.send_transport(TransportCmd::Write(payload)).is_err() {
            self.fail_login_commands("会话传输通道不可用");
            return;
        }
        self.login_commands = None;
        self.touch();
    }

    fn fail_login_commands(&mut self, reason: &str) {
        if self.login_commands.take().is_none() {
            return;
        }
        self.emit_system_notice(&format!("登录后预设命令未执行：{reason}"));
        self.touch();
    }

    fn emit_system_notice(&mut self, message: &str) {
        let text = format!("\r\n[RSHELL] {message}\r\n");
        let _ = self.shadow.write_clean(&text);
        self.seq += 1;
        let seq = self.seq;
        self.broadcast("term.output", json!({"seq": seq, "data": text}), false);
        if let Some(logger) = self.logger.as_mut() {
            logger.write_clean(&format!("[RSHELL] {message}"));
        }
    }

    fn start_zmodem(&mut self, wire: &[u8], direction: &'static str) {
        let transfer_id = uuid::Uuid::new_v4().to_string();
        let runtime = if direction == "download" {
            crate::zmodem::ZmodemRuntime::receiver(self.id.clone(), transfer_id)
        } else {
            crate::zmodem::ZmodemRuntime::sender(self.id.clone(), transfer_id)
        };
        match runtime {
            Ok(mut rt) => {
                if let Err(e) = rt.feed_wire(wire) {
                    let _ = e;
                }
                self.zmodem = Some(rt);
                self.flush_zmodem();
            }
            Err(e) => {
                self.broadcast(
                    "term.output",
                    json!({"seq": self.seq, "data": format!("\r\n[Zmodem] {e}\r\n")}),
                    false,
                );
            }
        }
    }

    fn feed_zmodem(&mut self, bytes: Vec<u8>) {
        let mut passthrough = Vec::new();
        let result = if let Some(rt) = self.zmodem.as_mut() {
            let res = rt.feed_wire(&bytes).map_err(|e| e.to_string());
            passthrough = rt.take_passthrough();
            res
        } else {
            Ok(())
        };
        if let Err(e) = result {
            if let Some(rt) = self.zmodem.as_mut() {
                rt.cancel().ok();
                let _ = e;
            }
        }
        self.flush_zmodem();
        if !passthrough.is_empty() {
            if let Some(rt) = self.zmodem.as_mut() {
                passthrough.extend(rt.take_passthrough());
            }
            if !passthrough.is_empty() {
                self.handle_terminal_data(passthrough);
            }
        }
    }

    fn flush_zmodem(&mut self) {
        let mut done = false;
        if let Some(rt) = self.zmodem.as_mut() {
            for chunk in rt.drain_outbox() {
                let _ = self.transport_tx.try_send(TransportCmd::Write(chunk));
            }
            for (event, payload) in rt.take_events() {
                self.core.broadcast_gui(event, payload);
            }
            done = rt.is_finished();
        }
        if done {
            self.zmodem = None;
        }
    }

    fn handle_filtered(&mut self, filtered: rshell_terminal::FilterOutput) {
        for seg in filtered.segments {
            match seg {
                Segment::Text(text) => {
                    if text.is_empty() {
                        continue;
                    }
                    let title = self.shadow.write_clean(&text);
                    let replies = self.shadow.take_pty_replies();
                    if !replies.is_empty() {
                        let _ = self.transport_tx.try_send(TransportCmd::Write(replies));
                    }
                    self.seq += 1;
                    let seq = self.seq;
                    self.broadcast("term.output", json!({"seq": seq, "data": text}), false);
                    if let Some(t) = title {
                        self.seq += 1;
                        let seq = self.seq;
                        self.broadcast("term.title", json!({"seq": seq, "title": t}), false);
                    }
                    if let Some(cur) = self.current_run.clone() {
                        if let Some(run) = self.runs.get_mut(&cur) {
                            if run.capturing {
                                run.capture.feed(&text);
                            } else if let Some(post) = run.post_interrupt.as_mut() {
                                post.feed(&text);
                            }
                        }
                    }
                    let clean = self.stripper.feed(&text);
                    if let Some(logger) = self.logger.as_mut() {
                        logger.write_clean(&clean);
                    }
                    if !clean.is_empty() {
                        self.on_pattern_output(&clean);
                        if self.owner.kind == rshell_types::SessionOwnerKind::Gui {
                            let sends = crate::m3::process_trigger_output(
                                &self.core,
                                &self.id,
                                self.name.as_deref(),
                                true,
                                &clean,
                                &mut self.trigger_runtime,
                            );
                            for s in sends {
                                let _ = self
                                    .transport_tx
                                    .try_send(TransportCmd::Write(s.into_bytes()));
                            }
                        }
                    }
                    self.on_idle_output();
                }
                Segment::Marker(marker) => self.handle_marker(marker),
            }
        }
    }

    fn handle_marker(&mut self, marker: Marker) {
        match marker {
            Marker::Start { nonce, cwd } => {
                if let Some(cur) = self.current_run.clone() {
                    let matched = self
                        .runs
                        .get(&cur)
                        .map(|r| !r.completed && r.nonce == nonce)
                        .unwrap_or(false);
                    if matched {
                        if let Some(run) = self.runs.get_mut(&cur) {
                            run.capturing = true;
                        }
                        if !cwd.is_empty() {
                            self.cwd = Some(cwd);
                        }
                        self.touch();
                    }
                }
            }
            Marker::Done {
                nonce,
                exit_code,
                cwd,
            } => {
                if let Some(cur) = self.current_run.clone() {
                    let matched = self
                        .runs
                        .get(&cur)
                        .map(|r| !r.completed && r.nonce == nonce)
                        .unwrap_or(false);
                    if matched {
                        if !cwd.is_empty() {
                            self.cwd = Some(cwd);
                        }
                        // If the command ignored SIGINT and finished normally, merge the
                        // output produced after the interrupt into the run capture.
                        let post_text = self.runs.get_mut(&cur).and_then(|run| {
                            run.post_interrupt.take().map(|mut post| {
                                post.finish();
                                post.peek().0
                            })
                        });
                        if let (Some(run), Some(text)) = (self.runs.get_mut(&cur), post_text) {
                            if !text.is_empty() {
                                run.capture.feed(&text);
                            }
                        }
                        self.last_exit_code = Some(exit_code);
                        self.complete_current_run(Some(exit_code));
                    }
                }
            }
        }
    }

    fn complete_current_run(&mut self, exit_code: Option<i32>) {
        let Some(cur) = self.current_run.take() else {
            return;
        };
        self.interrupt_fallback = None;
        let now = Instant::now();
        let result = if let Some(run) = self.runs.get_mut(&cur) {
            run.post_interrupt = None;
            run.capture.finish();
            run.completed = true;
            run.status = RunStatus::Completed;
            run.exit_code = exit_code;
            run.finished_at = Some(now);
            run.deadline = None;
            Some(run.result(&self.id, RunStatus::Completed, exit_code))
        } else {
            None
        };
        let exec_waiter = self.exec_waiter.take();
        self.last_exit_code = exit_code.or(self.last_exit_code);
        self.touch();
        if let Some(res) = result {
            let value = serde_json::to_value(res).unwrap_or(Value::Null);
            if let Some(ew) = exec_waiter {
                if ew.run_id == cur {
                    let _ = ew.tx.send(Ok(value.clone()));
                } else {
                    self.exec_waiter = Some(ew);
                }
            }
            let mut kept = Vec::with_capacity(self.waiters.len());
            for w in std::mem::take(&mut self.waiters) {
                if let WaiterKind::Run { run_id } = &w.kind {
                    if *run_id == cur {
                        let _ = w.reply.send(Ok(value.clone()));
                        continue;
                    }
                }
                kept.push(w);
            }
            self.waiters = kept;
        }
        self.prune_runs();
        self.sync_meta();
        self.start_next_queued();
    }

    fn prune_runs(&mut self) {
        // Budget: 32 MiB total output for completed runs; clear oldest output first.
        loop {
            let total: usize = self
                .runs
                .values()
                .filter(|r| r.completed && !r.evicted)
                .map(|r| r.capture.output.len())
                .sum();
            if total <= RUN_TOTAL_BUDGET {
                break;
            }
            let victim = self.run_order.iter().find_map(|id| {
                self.runs.get(id).and_then(|r| {
                    if r.completed && !r.evicted && !r.capture.output.is_empty() {
                        Some(id.clone())
                    } else {
                        None
                    }
                })
            });
            match victim {
                Some(id) => {
                    if let Some(run) = self.runs.get_mut(&id) {
                        run.capture.output.clear();
                        run.evicted = true;
                    }
                }
                None => break,
            }
        }
        // Keep at most 16 records: remove oldest completed records.
        while self.runs.len() > MAX_RUN_RECORDS {
            let victim = self.run_order.iter().find_map(|id| {
                self.runs.get(id).and_then(|r| {
                    if r.completed && Some(id) != self.current_run.as_ref() {
                        Some(id.clone())
                    } else {
                        None
                    }
                })
            });
            match victim {
                Some(id) => {
                    self.runs.remove(&id);
                    self.run_order.retain(|x| x != &id);
                }
                None => break,
            }
        }
    }

    fn start_next_queued(&mut self) {
        while self.current_run.is_none() {
            let Some(q) = self.queued_runs.pop_front() else {
                break;
            };
            let reply_for_queued = q.reply;
            if q.is_exec {
                let (deferred_tx, deferred_rx) = oneshot::channel::<RpcResult<Value>>();
                // Forward the eventual response receiver back to the original caller.
                if let Some(orig) = reply_for_queued {
                    tokio::spawn(async move {
                        if let Ok(res) = deferred_rx.await {
                            let _ = orig.send(res);
                        }
                    });
                }
                match self.start_run(&q.command, q.timeout_ms, Some(deferred_tx)) {
                    Ok(_) => break,
                    Err(e) => {
                        // start_run 已通过 deferred_tx 回送错误。
                        tracing::debug!("queued run failed to start: {e}");
                        continue;
                    }
                }
            } else {
                match self.start_run(&q.command, q.timeout_ms, None) {
                    Ok(run_id) => {
                        if let Some(tx) = reply_for_queued {
                            let _ = tx.send(Ok(json!({"run_id": run_id})));
                        }
                        break;
                    }
                    Err(e) => {
                        if let Some(tx) = reply_for_queued {
                            let _ = tx.send(Err(e));
                        }
                    }
                }
            }
        }
    }

    fn handle_cmd(&mut self, cmd: SessionCmd) {
        match cmd {
            SessionCmd::Request { op, params, reply } => match op.as_str() {
                "run.exec" => self.cmd_run_exec(&params, reply),
                "run.start" => self.cmd_run_start(&params, reply),
                "wait.run" => self.cmd_wait_run(&params, reply),
                "wait.pattern" => self.cmd_wait_pattern(&params, reply),
                "wait.idle" => self.cmd_wait_idle(&params, reply),
                "wait.exit" => self.cmd_wait_exit(&params, reply),
                _ => {
                    let res = self.handle_sync(&op, &params);
                    let _ = reply.send(res);
                }
            },
            SessionCmd::Subscribe {
                include_scrollback,
                sub_id,
                sink,
                reply,
            } => {
                let res = self.handle_subscribe();
                if res.is_ok() {
                    self.pending_subs.insert(sub_id, (include_scrollback, sink));
                }
                let _ = reply.send(res);
            }
            SessionCmd::ActivateSubscription { sub_id } => {
                if let Some((include_scrollback, sink)) = self.pending_subs.remove(&sub_id) {
                    self.activate_subscription(include_scrollback, sub_id, sink);
                }
            }
            SessionCmd::Unsubscribe { sub_id, reply } => {
                let before = self.subscribers.len();
                self.subscribers.retain(|s| s.sink.sub_id != sub_id);
                let res = json!({"unsubscribed": self.subscribers.len() < before});
                let _ = reply.send(Ok(res));
            }
            SessionCmd::Close { reason, exit_code } => {
                self.exit_after_reply = Some((reason, exit_code));
            }
        }
    }

    fn handle_subscribe(&mut self) -> RpcResult<Value> {
        if self.terminated {
            return Err(session_closed());
        }
        Ok(json!({}))
    }

    fn activate_subscription(
        &mut self,
        include_scrollback: bool,
        sub_id: u64,
        sink: SubscriberSink,
    ) {
        let snapshot_id = uuid::Uuid::new_v4().to_string();
        let text = self.shadow.snapshot_ansi(include_scrollback);
        let (line, col, visible) = self.shadow.cursor();
        let cursor_row = line.clamp(0, self.rows.saturating_sub(1) as i32);
        let cursor_col = col.min(self.cols.saturating_sub(1) as usize);
        let modes = self.shadow.modes();
        let has_alt = modes.contains(rshell_terminal::TermMode::ALT_SCREEN);
        let truncated = include_scrollback
            && !has_alt
            && self.shadow.history_size() >= self.shadow.scrollback_limit();
        let shape = self.shadow.cursor_shape();
        let begin = json!({
            "snapshot_id": snapshot_id,
            "seq": self.seq,
            "cols": self.cols,
            "rows": self.rows,
            "title": self.shadow.title(),
            "cursor": {"row": cursor_row, "col": cursor_col, "visible": visible, "shape": shape},
            "modes": {
                "alt_screen": has_alt,
                "app_cursor_keys": modes.contains(rshell_terminal::TermMode::APP_CURSOR),
                "bracketed_paste": modes.contains(rshell_terminal::TermMode::BRACKETED_PASTE),
                "mouse_mode": modes.intersects(
                    rshell_terminal::TermMode::MOUSE_REPORT_CLICK
                        | rshell_terminal::TermMode::MOUSE_DRAG
                        | rshell_terminal::TermMode::MOUSE_MOTION
                ),
                "show_cursor": modes.contains(rshell_terminal::TermMode::SHOW_CURSOR),
                "sgr_mouse": modes.contains(rshell_terminal::TermMode::SGR_MOUSE),
                "focus_in_out": modes.contains(rshell_terminal::TermMode::FOCUS_IN_OUT),
            },
            "history_lines": self.shadow.history_size(),
            "truncated": truncated,
        });
        sink.push(rshell_proto::EventFrame::new(
            "snapshot.begin",
            Some(sub_id),
            begin,
        ));
        let mut data = text.as_str();
        while !data.is_empty() {
            let mut cut = data.len().min(64 * 1024);
            while cut > 0 && !data.is_char_boundary(cut) {
                cut -= 1;
            }
            if cut == 0 {
                break;
            }
            sink.push(rshell_proto::EventFrame::new(
                "snapshot.chunk",
                Some(sub_id),
                json!({"snapshot_id": snapshot_id, "data": &data[..cut]}),
            ));
            data = &data[cut..];
        }
        sink.push(rshell_proto::EventFrame::new(
            "snapshot.end",
            Some(sub_id),
            json!({"snapshot_id": snapshot_id, "seq": self.seq}),
        ));
        self.subscribers
            .push(SubscriberEntry { sink, stale: false });
    }

    fn broadcast(&mut self, event: &str, payload: Value, force: bool) {
        if self.subscribers.is_empty() {
            return;
        }
        let size = serde_json::to_string(&payload)
            .map(|s| s.len())
            .unwrap_or(0)
            + 64;
        let mut resync: Vec<(u64, SubscriberSink, String)> = Vec::new();
        let mut to_remove = Vec::new();
        for (idx, sub) in self.subscribers.iter_mut().enumerate() {
            if sub.sink.tx.is_closed() {
                to_remove.push(idx);
                continue;
            }
            if !force {
                if sub.stale {
                    continue;
                }
                let queued_bytes = sub
                    .sink
                    .queued_bytes
                    .load(std::sync::atomic::Ordering::Relaxed);
                let queued_events = sub
                    .sink
                    .queued_events
                    .load(std::sync::atomic::Ordering::Relaxed);
                if queued_bytes + size > 4 * 1024 * 1024 || queued_events + 1 > 2048 {
                    sub.stale = true;
                    resync.push((sub.sink.sub_id, sub.sink.clone(), "slow_consumer".into()));
                    continue;
                }
            }
            sub.sink.push(rshell_proto::EventFrame::new(
                event,
                Some(sub.sink.sub_id),
                payload.clone(),
            ));
        }
        for idx in to_remove.into_iter().rev() {
            self.subscribers.remove(idx);
        }
        for (sub_id, sink, reason) in resync {
            sink.push(rshell_proto::EventFrame::new(
                "sub.resync_required",
                Some(sub_id),
                json!({"reason": reason}),
            ));
        }
    }

    fn on_pattern_output(&mut self, clean: &str) {
        let waiters = std::mem::take(&mut self.waiters);
        let mut kept = Vec::with_capacity(waiters.len());
        for mut w in waiters {
            if w.reply.is_closed() {
                continue;
            }
            let started = w.started;
            let mut matched: Option<String> = None;
            if let WaiterKind::Pattern { regex, buf } = &mut w.kind {
                buf.push_str(clean);
                if buf.len() > PATTERN_WINDOW {
                    let mut cut = buf.len() - PATTERN_WINDOW;
                    while cut < buf.len() && !buf.is_char_boundary(cut) {
                        cut += 1;
                    }
                    buf.drain(..cut);
                }
                if let Some(m) = regex.find(buf) {
                    matched = Some(m.as_str().to_string());
                }
            }
            if let Some(m) = matched {
                let elapsed = started.elapsed().as_millis() as u64;
                let _ = w.reply.send(Ok(
                    json!({"matched": true, "match": m, "elapsed_ms": elapsed}),
                ));
            } else {
                kept.push(w);
            }
        }
        self.waiters = kept;
    }

    fn on_idle_output(&mut self) {
        let now = Instant::now();
        for w in &mut self.waiters {
            if let WaiterKind::Idle {
                idle_ms,
                trigger_at,
            } = &mut w.kind
            {
                *trigger_at = now + Duration::from_millis(*idle_ms);
            }
        }
    }

    fn handle_sync(&mut self, op: &str, params: &Value) -> RpcResult<Value> {
        match op {
            "session.input" | "session.send" => self.op_input(params),
            "zmodem.accept" => {
                let transfer_id = params
                    .get("transfer_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let res = match self.zmodem.as_mut() {
                    Some(rt) if rt.transfer_id == transfer_id => rt.accept(params),
                    Some(_) => Err(rshell_types::RpcError::new(
                        rshell_types::codes::ZMODEM_NOT_PENDING,
                        "transfer_id 不匹配",
                    )),
                    None => Err(rshell_types::RpcError::new(
                        rshell_types::codes::ZMODEM_NOT_PENDING,
                        "没有待处理的 Zmodem 传输",
                    )),
                };
                self.flush_zmodem();
                res.map(|_| json!({"accepted": true}))
            }
            "zmodem.cancel" => {
                let transfer_id = params
                    .get("transfer_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let res = match self.zmodem.as_mut() {
                    Some(rt) if rt.transfer_id == transfer_id => rt.cancel(),
                    Some(_) => Err(rshell_types::RpcError::new(
                        rshell_types::codes::ZMODEM_NOT_PENDING,
                        "transfer_id 不匹配",
                    )),
                    None => Err(rshell_types::RpcError::new(
                        rshell_types::codes::ZMODEM_NOT_PENDING,
                        "没有待处理的 Zmodem 传输",
                    )),
                };
                self.flush_zmodem();
                res.map(|_| json!({"cancelled": true}))
            }
            "session.signal" => self.op_signal(params),
            "session.resize" => self.op_resize(params),
            "session.set_encoding" => self.op_set_encoding(params),
            "session.set_ttl" => {
                let ttl = params
                    .get("ttl_seconds")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| invalid("缺少 ttl_seconds"))?;
                if ttl != 0 && !(60..=604_800).contains(&ttl) {
                    return Err(invalid("ttl_seconds 必须为 0（禁用）或 60..=604800 秒"));
                }
                self.ttl_seconds = ttl;
                if let Ok(mut m) = self.meta.lock() {
                    m.ttl_seconds = ttl;
                }
                Ok(json!({"ttl_seconds": ttl}))
            }
            "logs.session_toggle" => {
                if !matches!(self.owner.kind, SessionOwnerKind::Gui) {
                    return Err(RpcError::new(
                        codes::LOGGING_NOT_SUPPORTED,
                        "Agent/CLI 会话不支持日志记录",
                    ));
                }
                let want = params
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(self.logger.is_none());
                if want {
                    if self.logger.is_none() {
                        let opened =
                            crate::m3::open_session_logger(&self.core, &self.log_meta, true)?;
                        match opened {
                            Some(l) => self.logger = Some(l),
                            None => {
                                return Err(RpcError::new(
                                    codes::LOG_OPEN_FAILED,
                                    "无法打开日志文件",
                                ))
                            }
                        }
                    }
                } else if let Some(mut l) = self.logger.take() {
                    l.flush();
                }
                let enabled = self.logger.is_some();
                let path = self
                    .logger
                    .as_ref()
                    .map(|l| l.path.to_string_lossy().to_string());
                let payload = json!({"session_id": self.id, "enabled": enabled, "path": path});
                self.core.broadcast_gui("log.status", payload.clone());
                Ok(payload)
            }
            "logs.session_status" => {
                if !matches!(self.owner.kind, SessionOwnerKind::Gui) {
                    return Err(RpcError::new(
                        codes::LOGGING_NOT_SUPPORTED,
                        "Agent/CLI 会话不支持日志记录",
                    ));
                }
                let enabled = self.logger.is_some();
                let path = self
                    .logger
                    .as_ref()
                    .map(|l| l.path.to_string_lossy().to_string());
                Ok(json!({"session_id": self.id, "enabled": enabled, "path": path}))
            }
            "session.clear_scrollback" => {
                self.shadow.clear_scrollback();
                Ok(json!({}))
            }
            "session.capture" => self.op_capture(params),
            "session.kill" | "session.close" => {
                self.exit_after_reply = Some((ExitReason::UserKill, None));
                let mut v = json!({"killed": true, "session_id": self.id});
                if let Some(n) = &self.name {
                    v["name"] = json!(n);
                }
                Ok(v)
            }
            "shell.query" => self.op_query(),
            _ => Err(RpcError::new(
                codes::UNKNOWN_OP,
                format!("未知会话操作：{op}"),
            )),
        }
    }

    fn op_input(&mut self, params: &Value) -> RpcResult<Value> {
        if self.zmodem.is_some() {
            return Err(rshell_types::RpcError::new(
                rshell_types::codes::SESSION_BUSY,
                "Zmodem 传输进行中，终端输入已暂停",
            ));
        }
        let mode = params
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("text");
        let bytes = match mode {
            "text" => {
                let data = params
                    .get("data")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| invalid("mode=text 需要字符串 data"))?;
                let append_newline = params
                    .get("append_newline")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let mut buf = data.as_bytes().to_vec();
                if append_newline {
                    buf.push(b'\r');
                }
                buf
            }
            "keys" => {
                let keys = params
                    .get("keys")
                    .and_then(|v| v.as_array())
                    .ok_or_else(|| invalid("mode=keys 需要数组 keys"))?;
                let app_cursor = self
                    .shadow
                    .modes()
                    .contains(rshell_terminal::TermMode::APP_CURSOR);
                let mut buf = Vec::new();
                for k in keys {
                    let name = k.as_str().ok_or_else(|| invalid("keys 元素必须为字符串"))?;
                    let seq = key_sequence(name, app_cursor)
                        .ok_or_else(|| invalid(format!("未知按键：{name}")))?;
                    buf.extend_from_slice(&seq);
                }
                if buf.is_empty() {
                    return Err(invalid("keys 不能为空"));
                }
                buf
            }
            other => return Err(invalid(format!("未知 input mode：{other}"))),
        };
        if bytes.len() > MAX_COMMAND_BYTES {
            return Err(RpcError::new(codes::RESOURCE_LIMIT, "输入超过 1 MiB 上限"));
        }
        self.send_transport(TransportCmd::Write(bytes.clone()))?;
        if bytes.contains(&0x03) {
            self.arm_interrupt_fallback();
        }
        self.touch();
        Ok(json!({"written": bytes.len()}))
    }

    fn op_signal(&mut self, params: &Value) -> RpcResult<Value> {
        let signal = params
            .get("signal")
            .and_then(|v| v.as_str())
            .ok_or_else(|| invalid("缺少 signal"))?;
        let byte = match signal {
            "interrupt" => 0x03u8,
            "eof" => 0x04,
            "suspend" => 0x1a,
            "quit" => 0x1c,
            other => return Err(invalid(format!("未知信号：{other}"))),
        };
        self.send_transport(TransportCmd::Write(vec![byte]))?;
        if byte == 0x03 {
            self.arm_interrupt_fallback();
        }
        self.touch();
        Ok(json!({"sent": true, "signal": signal}))
    }

    fn op_resize(&mut self, params: &Value) -> RpcResult<Value> {
        let cols = params
            .get("cols")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| invalid("缺少 cols"))?;
        let rows = params
            .get("rows")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| invalid("缺少 rows"))?;
        if cols == 0 || rows == 0 || cols > 1000 || rows > 1000 {
            return Err(invalid("终端行列必须在 1..=1000 之间"));
        }
        let (cols, rows) = (cols as u16, rows as u16);
        self.cols = cols;
        self.rows = rows;
        self.shadow.resize(cols, rows);
        self.send_transport(TransportCmd::Resize(cols, rows))?;
        self.seq += 1;
        let seq = self.seq;
        self.broadcast(
            "term.resized",
            json!({"seq": seq, "cols": cols, "rows": rows}),
            false,
        );
        self.touch();
        Ok(json!({"cols": cols, "rows": rows}))
    }

    fn op_set_encoding(&mut self, params: &Value) -> RpcResult<Value> {
        let encoding = params
            .get("encoding")
            .and_then(|v| v.as_str())
            .ok_or_else(|| invalid("缺少 encoding"))?;
        let kind = EncodingKind::parse(encoding).ok_or_else(|| {
            RpcError::new(
                codes::UNSUPPORTED_ENCODING,
                format!("不支持的编码：{encoding}"),
            )
        })?;
        self.shadow.set_encoding(kind);
        self.seq += 1;
        let seq = self.seq;
        self.broadcast(
            "term.encoding",
            json!({"seq": seq, "encoding": kind.as_str()}),
            false,
        );
        Ok(json!({"encoding": kind.as_str()}))
    }

    fn op_capture(&mut self, params: &Value) -> RpcResult<Value> {
        let scope = params
            .get("scope")
            .and_then(|v| v.as_str())
            .unwrap_or("all");
        let ansi = params
            .get("ansi")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let text = if ansi {
            self.shadow.ansi_text(scope)
        } else {
            self.shadow.plain_text(scope)
        };
        let (text, truncated) = truncate_head_utf8(text, CAPTURE_LIMIT);
        self.touch();
        Ok(json!({"text": text, "truncated": truncated}))
    }

    fn op_query(&mut self) -> RpcResult<Value> {
        if self.prompt.is_none() {
            self.refresh_prompt();
        }
        let q = ShellQueryResult {
            shell: self.shell.as_str().to_string(),
            ready: self.ready,
            busy: self.is_busy(),
            current_run: self.current_run.clone(),
            cwd: self.cwd.clone(),
            prompt: self.prompt.clone(),
            prompt_confidence: self.prompt_confidence.clone(),
            last_exit_code: self.last_exit_code,
            cols: self.cols,
            rows: self.rows,
            size: TermSize::new(self.cols, self.rows),
        };
        serde_json::to_value(q).map_err(|e| RpcError::new(codes::INTERNAL_ERROR, e.to_string()))
    }

    fn refresh_prompt(&mut self) {
        let screen = self.shadow.plain_text("screen");
        let last = screen
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .map(|l| l.trim_end().to_string());
        if let Some(mut p) = last {
            if p.chars().count() > 256 {
                p = p.chars().take(256).collect();
                p.push('…');
            }
            self.prompt = Some(p);
            self.prompt_confidence = "low".into();
        }
    }

    /// Arm the Ctrl-C completion fallback for the currently active run.
    ///
    /// POSIX interactive shells abort the whole wrapper command list on SIGINT, so the
    /// trailing `; __rshell_ec=$?; printf D...` never runs and D is never emitted. We freeze
    /// capture at the interrupt point and finish the run (exit 130) once the prompt returns
    /// (or after a short quiet period if the prompt style is unusual).
    fn arm_interrupt_fallback(&mut self) {
        let Some(rid) = self.current_run.clone() else {
            return;
        };
        if let Some(run) = self.runs.get_mut(&rid) {
            if run.completed {
                return;
            }
            run.capturing = false;
            if run.post_interrupt.is_none() {
                run.post_interrupt = Some(CaptureFilter::new(RUN_CAPTURE_LIMIT));
            }
        }
        self.interrupt_fallback = Some((rid, Instant::now()));
    }

    fn screen_at_prompt(&self) -> bool {
        let screen = self.shadow.plain_text("screen");
        let Some(last) = screen
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .map(|l| l.trim_end().to_string())
        else {
            return false;
        };
        let matches_before = self
            .prompt_before_run
            .as_deref()
            .map(|p| p.trim_end() == last)
            .unwrap_or(false);
        matches_before || looks_like_shell_prompt(&last)
    }

    fn maybe_complete_interrupt_prompt(&mut self) {
        let Some((rid, _)) = self.interrupt_fallback.clone() else {
            return;
        };
        if self.current_run.as_deref() != Some(rid.as_str()) {
            self.interrupt_fallback = None;
            return;
        }
        if self.screen_at_prompt() {
            self.interrupt_fallback = None;
            self.complete_current_run(Some(130));
        }
    }

    fn send_transport(&self, cmd: TransportCmd) -> RpcResult<()> {
        self.transport_tx
            .try_send(cmd)
            .map_err(|_| RpcError::new(codes::SESSION_CLOSED, "会话传输通道已关闭"))
    }

    fn parse_run_params(params: &Value) -> RpcResult<(String, Option<u64>, bool)> {
        let command = params
            .get("command")
            .and_then(|v| v.as_str())
            .ok_or_else(|| invalid("缺少 command"))?;
        if command.is_empty() {
            return Err(invalid("command 不能为空"));
        }
        if command.len() > MAX_COMMAND_BYTES {
            return Err(RpcError::new(
                codes::RESOURCE_LIMIT,
                "command 超过 1 MiB 上限",
            ));
        }
        if command.contains('\0') {
            return Err(invalid("command 不能包含 NUL 字符"));
        }
        let timeout_ms = params.get("timeout_ms").and_then(|v| v.as_u64());
        if let Some(t) = timeout_ms {
            if !(1000..=MAX_TIMEOUT_MS).contains(&t) {
                return Err(invalid("timeout_ms 必须在 1s..=24h 之间"));
            }
        }
        let queue = params
            .get("queue")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        Ok((command.to_string(), timeout_ms, queue))
    }

    fn validate_command(&self, command: &str) -> RpcResult<()> {
        if command.is_empty() {
            return Err(invalid("command 不能为空"));
        }
        if command.len() > MAX_COMMAND_BYTES {
            return Err(RpcError::new(
                codes::RESOURCE_LIMIT,
                "command 超过 1 MiB 上限",
            ));
        }
        if command.contains('\0') {
            return Err(invalid("command 不能包含 NUL 字符"));
        }
        if self.shell == ShellKind::Cmd && (command.contains('\n') || command.contains('\r')) {
            return Err(invalid("cmd 会话不支持多行命令"));
        }
        Ok(())
    }

    fn cmd_run_exec(&mut self, params: &Value, reply: oneshot::Sender<RpcResult<Value>>) {
        let parsed = (|| -> RpcResult<(String, Option<u64>, bool)> {
            let (command, timeout_ms, queue) = Self::parse_run_params(params)?;
            let timeout = timeout_ms.unwrap_or(DEFAULT_RUN_TIMEOUT_MS);
            if !(1000..=MAX_TIMEOUT_MS).contains(&timeout) {
                return Err(invalid("timeout_ms 必须在 1s..=24h 之间"));
            }
            self.validate_command(&command)?;
            Ok((command, Some(timeout), queue))
        })();
        let (command, timeout_ms, queue) = match parsed {
            Ok(v) => v,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        if self.root_switch.is_some() {
            let _ = reply.send(Err(self.root_switch_busy_error()));
            return;
        }
        if self.login_commands.is_some() {
            let _ = reply.send(Err(self.login_commands_busy_error()));
            return;
        }
        if self.is_busy() {
            if queue {
                if self.queued_runs.len() >= MAX_QUEUE {
                    let _ = reply.send(Err(RpcError::new(
                        codes::RESOURCE_LIMIT,
                        format!("排队 run 数量已达上限 {MAX_QUEUE}"),
                    )));
                    return;
                }
                self.queued_runs.push_back(QueuedRun {
                    command,
                    timeout_ms,
                    is_exec: true,
                    reply: Some(reply),
                });
            } else {
                let _ = reply.send(Err(RpcError::new(
                    codes::SESSION_BUSY,
                    "会话有正在运行的 run",
                )
                .with_details(
                    json!({"current_run": self.current_run, "queued": self.queued_runs.len()}),
                )));
            }
            return;
        }
        if let Err(e) = self.start_run(&command, timeout_ms, Some(reply)) {
            // start_run sends errors itself only when it holds the reply; ensure caller gets error.
            tracing::debug!("run.exec start failed: {e}");
        }
    }

    fn cmd_run_start(&mut self, params: &Value, reply: oneshot::Sender<RpcResult<Value>>) {
        let parsed = (|| -> RpcResult<String> {
            let (command, _timeout, _queue) = Self::parse_run_params(params)?;
            self.validate_command(&command)?;
            Ok(command)
        })();
        let command = match parsed {
            Ok(c) => c,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        if self.root_switch.is_some() {
            let _ = reply.send(Err(self.root_switch_busy_error()));
            return;
        }
        if self.login_commands.is_some() {
            let _ = reply.send(Err(self.login_commands_busy_error()));
            return;
        }
        if self.is_busy() {
            let _ = reply.send(Err(RpcError::new(
                codes::SESSION_BUSY,
                "会话有正在运行的 run",
            )
            .with_details(
                json!({"current_run": self.current_run, "queued": self.queued_runs.len()}),
            )));
            return;
        }
        match self.start_run(&command, None, None) {
            Ok(run_id) => {
                let _ = reply.send(Ok(json!({"run_id": run_id})));
            }
            Err(e) => {
                let _ = reply.send(Err(e));
            }
        }
    }

    fn start_run(
        &mut self,
        command: &str,
        timeout_ms: Option<u64>,
        exec_reply: Option<oneshot::Sender<RpcResult<Value>>>,
    ) -> RpcResult<String> {
        let fail = |mut tx: Option<oneshot::Sender<RpcResult<Value>>>, e: RpcError| -> RpcError {
            if let Some(tx) = tx.take() {
                let _ = tx.send(Err(e.clone()));
            }
            e
        };
        if self.terminated {
            return Err(fail(exec_reply, session_closed()));
        }
        if self.root_switch.is_some() {
            return Err(fail(exec_reply, self.root_switch_busy_error()));
        }
        if self.login_commands.is_some() {
            return Err(fail(exec_reply, self.login_commands_busy_error()));
        }
        if let Err(e) = self.validate_command(command) {
            return Err(fail(exec_reply, e));
        }
        let run_id = uuid::Uuid::now_v7().to_string();
        let mut nonce_bytes = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut nonce_bytes);
        let nonce: String = nonce_bytes.iter().map(|b| format!("{b:02x}")).collect();
        // Remember the current prompt line so the Ctrl-C fallback can recognize its return.
        self.refresh_prompt();
        self.prompt_before_run = self.prompt.clone();
        let line = build_run_command(self.shell, &nonce, command);
        let mut bytes = line.into_bytes();
        bytes.push(b'\r');
        let now = Instant::now();
        let deadline = timeout_ms.map(|t| now + Duration::from_millis(t));
        if let Err(e) = self.send_transport(TransportCmd::Write(bytes)) {
            return Err(fail(exec_reply, e));
        }
        let record = RunRecord {
            run_id: run_id.clone(),
            nonce,
            started_at: now,
            finished_at: None,
            completed: false,
            status: RunStatus::Completed,
            exit_code: None,
            capture: CaptureFilter::new(RUN_CAPTURE_LIMIT),
            capturing: false,
            post_interrupt: None,
            deadline,
            timeout_ms,
            evicted: false,
        };
        self.runs.insert(run_id.clone(), record);
        self.run_order.push_back(run_id.clone());
        self.current_run = Some(run_id.clone());
        if let Some(tx) = exec_reply {
            self.exec_waiter = Some(ExecWaiter {
                run_id: run_id.clone(),
                tx,
            });
        }
        self.ready = true;
        self.touch();
        self.sync_meta();
        Ok(run_id)
    }

    fn root_switch_busy_error(&self) -> RpcError {
        RpcError::new(codes::SESSION_BUSY, "会话正在切换 root，请稍后再试")
            .with_details(json!({"switching_root": true}))
    }

    fn login_commands_busy_error(&self) -> RpcError {
        RpcError::new(
            codes::SESSION_BUSY,
            "会话正在等待登录后预设命令，请稍后再试",
        )
        .with_details(json!({"running_login_commands": true}))
    }

    fn timeout_ms_from(
        params: &Value,
        default_ms: u64,
        min_ms: u64,
        max_ms: u64,
    ) -> RpcResult<u64> {
        let raw = params
            .get("timeout_ms")
            .or_else(|| params.get("timeout"))
            .and_then(|v| v.as_u64())
            .unwrap_or(default_ms);
        if raw < min_ms || raw > max_ms {
            return Err(invalid(format!(
                "timeout_ms 必须在 {min_ms}..={max_ms} 之间"
            )));
        }
        Ok(raw)
    }

    fn cmd_wait_run(&mut self, params: &Value, reply: oneshot::Sender<RpcResult<Value>>) {
        let run_id = params
            .get("run_id")
            .or_else(|| params.get("run"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if run_id.is_empty() {
            let _ = reply.send(Err(invalid("缺少 run_id")));
            return;
        }
        let timeout_ms = match Self::timeout_ms_from(
            params,
            DEFAULT_WAIT_TIMEOUT_MS,
            MIN_TIMEOUT_MS,
            MAX_TIMEOUT_MS,
        ) {
            Ok(t) => t,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        if let Some(run) = self.runs.get(&run_id) {
            if run.completed {
                let v = serde_json::to_value(run.result(&self.id, run.status, run.exit_code))
                    .unwrap_or(Value::Null);
                let _ = reply.send(Ok(v));
                return;
            }
            self.waiters.push(Waiter {
                kind: WaiterKind::Run { run_id },
                started: Instant::now(),
                timeout_at: Some(Instant::now() + Duration::from_millis(timeout_ms)),
                reply,
            });
        } else {
            let _ = reply.send(Err(invalid(format!("run_id 不存在或已淘汰：{run_id}"))));
        }
    }

    fn cmd_wait_pattern(&mut self, params: &Value, reply: oneshot::Sender<RpcResult<Value>>) {
        let regex_str = params.get("regex").and_then(|v| v.as_str()).unwrap_or("");
        if regex_str.is_empty() {
            let _ = reply.send(Err(invalid("缺少 regex")));
            return;
        }
        if regex_str.len() > 4096 {
            let _ = reply.send(Err(invalid("regex 长度不能超过 4 KiB")));
            return;
        }
        let regex = match Regex::new(regex_str) {
            Ok(r) => r,
            Err(e) => {
                let _ = reply.send(Err(invalid(format!("无效正则：{e}"))));
                return;
            }
        };
        let timeout_ms = match Self::timeout_ms_from(
            params,
            DEFAULT_WAIT_TIMEOUT_MS,
            MIN_TIMEOUT_MS,
            MAX_TIMEOUT_MS,
        ) {
            Ok(t) => t,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let include_current = params
            .get("include_current")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if include_current {
            let current = self.shadow.plain_text("screen");
            if let Some(m) = regex.find(&current) {
                let _ = reply.send(Ok(json!({
                    "matched": true,
                    "match": m.as_str(),
                    "elapsed_ms": 0
                })));
                return;
            }
        }
        let now = Instant::now();
        self.waiters.push(Waiter {
            kind: WaiterKind::Pattern {
                regex,
                buf: String::new(),
            },
            started: now,
            timeout_at: Some(now + Duration::from_millis(timeout_ms)),
            reply,
        });
    }

    fn cmd_wait_idle(&mut self, params: &Value, reply: oneshot::Sender<RpcResult<Value>>) {
        let idle_ms = match params.get("idle_ms").and_then(|v| v.as_u64()) {
            Some(v) if (1..=MAX_TIMEOUT_MS).contains(&v) => v,
            _ => {
                let _ = reply.send(Err(invalid("idle_ms 必须在 1..=86400000 之间")));
                return;
            }
        };
        let timeout_ms = match Self::timeout_ms_from(
            params,
            DEFAULT_WAIT_TIMEOUT_MS,
            MIN_TIMEOUT_MS,
            MAX_TIMEOUT_MS,
        ) {
            Ok(t) => t,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let now = Instant::now();
        let since = now.duration_since(self.last_output_at);
        if since >= Duration::from_millis(idle_ms) {
            let _ = reply.send(Ok(json!({"idle": true, "idle_ms": idle_ms})));
            return;
        }
        self.waiters.push(Waiter {
            kind: WaiterKind::Idle {
                idle_ms,
                trigger_at: self.last_output_at + Duration::from_millis(idle_ms),
            },
            started: now,
            timeout_at: Some(now + Duration::from_millis(timeout_ms)),
            reply,
        });
    }

    fn cmd_wait_exit(&mut self, params: &Value, reply: oneshot::Sender<RpcResult<Value>>) {
        let timeout_ms = match Self::timeout_ms_from(
            params,
            DEFAULT_WAIT_TIMEOUT_MS,
            MIN_TIMEOUT_MS,
            MAX_TIMEOUT_MS,
        ) {
            Ok(t) => t,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        let now = Instant::now();
        self.waiters.push(Waiter {
            kind: WaiterKind::Exit,
            started: now,
            timeout_at: Some(now + Duration::from_millis(timeout_ms)),
            reply,
        });
    }

    async fn terminate(&mut self, reason: ExitReason, exit_code: Option<i32>) {
        if self.terminated {
            return;
        }
        self.terminated = true;
        self.interrupt_fallback = None;
        self.root_switch = None;
        self.login_commands = None;
        self.core.remove_session(&self.id);
        if let Ok(mut m) = self.meta.lock() {
            m.state = SessionState::Disconnecting;
            m.busy = false;
            m.current_run = None;
            m.ttl_paused = false;
        }
        self.refresh_prompt();
        self.sync_meta();

        // Finalize current run capture and build closed result.
        if let Some(cur) = &self.current_run {
            if let Some(run) = self.runs.get_mut(cur) {
                if !run.completed {
                    run.capture.finish();
                    run.completed = true;
                    run.status = RunStatus::Closed;
                    run.finished_at = Some(Instant::now());
                }
            }
        }
        let closed_run_values: HashMap<String, Value> = self
            .runs
            .values()
            .filter(|r| r.status == RunStatus::Closed || r.completed)
            .map(|r| {
                let res = r.result(&self.id, RunStatus::Closed, None);
                (
                    r.run_id.clone(),
                    serde_json::to_value(res).unwrap_or(Value::Null),
                )
            })
            .collect();

        let mut payload = json!({"reason": reason.as_str()});
        if let Some(code) = exit_code {
            payload["exit_code"] = json!(code);
        }
        self.broadcast("session.closed", payload.clone(), true);
        self.subscribers.clear();

        if let Some(ew) = self.exec_waiter.take() {
            let v = closed_run_values
                .get(&ew.run_id)
                .cloned()
                .unwrap_or(Value::Null);
            let _ = ew.tx.send(Ok(v));
        }

        let exit_value = {
            let mut v = json!({"exited": true, "reason": reason.as_str()});
            if let Some(code) = exit_code {
                v["exit_code"] = json!(code);
            }
            v
        };
        for w in std::mem::take(&mut self.waiters) {
            if w.reply.is_closed() {
                continue;
            }
            match &w.kind {
                WaiterKind::Exit => {
                    let _ = w.reply.send(Ok(exit_value.clone()));
                }
                WaiterKind::Run { run_id } => {
                    let v = closed_run_values
                        .get(run_id)
                        .cloned()
                        .unwrap_or(Value::Null);
                    let _ = w.reply.send(Ok(v));
                }
                WaiterKind::Pattern { .. } | WaiterKind::Idle { .. } => {
                    let _ = w.reply.send(Err(session_closed()));
                }
            }
        }
        for q in self.queued_runs.drain(..) {
            if let Some(tx) = q.reply {
                let _ = tx.send(Err(session_closed()));
            }
        }
        self.current_run = None;
        self.exec_waiter = None;
        let _ = self.transport_tx.try_send(TransportCmd::Close);
        // Nudge unused warnings for fields kept for future milestones.
        let _ = (
            &self.name,
            &self.owner,
            &self.created_at,
            &self.host_key_fingerprint,
            now_iso(),
        );
    }
}

fn looks_like_shell_prompt(line: &str) -> bool {
    let t = line.trim_end();
    if t.is_empty() || t.chars().count() > 256 {
        return false;
    }
    if t == "^C" || t == "^D" || t == "^Z" {
        return false;
    }
    matches!(t.chars().last(), Some('#' | '$' | '%' | '>'))
}

fn looks_like_root_prompt(line: &str) -> bool {
    looks_like_shell_prompt(line) && line.trim_end().ends_with('#')
}

fn is_root_switch_password_prompt(line: &str) -> bool {
    let t = line.trim_end();
    if t.is_empty() || t.chars().count() > 256 {
        return false;
    }
    if !(t.ends_with(':') || t.ends_with('：')) {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    lower.contains("password") || t.contains("密码") || t.contains("口令")
}

fn root_switch_failure_reason(lines: &[String]) -> Option<&'static str> {
    let tail = lines
        .iter()
        .rev()
        .take(4)
        .map(|l| l.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
    const AUTH_PATTERNS: &[&str] = &[
        "authentication failure",
        "incorrect password",
        "sorry, try again",
        "认证失败",
        "密码错误",
        "密码不正确",
        "验证失败",
        "口令错误",
    ];
    if AUTH_PATTERNS.iter().any(|p| tail.contains(p)) {
        return Some("认证失败，请检查 root 密码");
    }
    const EXEC_PATTERNS: &[&str] = &[
        "command not found",
        "not permitted",
        "not in the sudoers",
        "no password",
        "permission denied",
        "su: ",
        "sudo: ",
        "不允许",
        "无权限",
    ];
    if EXEC_PATTERNS.iter().any(|p| tail.contains(p)) {
        return Some("切换命令无法执行或权限不足");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_shell_kind_heuristics() {
        assert_eq!(
            detect_shell_kind(b"PS C:\\Users\\admin> "),
            ShellKind::PowerShell
        );
        assert_eq!(
            detect_shell_kind(b"Windows PowerShell\r\n"),
            ShellKind::PowerShell
        );
        assert_eq!(
            detect_shell_kind(b"Microsoft Windows [Version 10.0]\r\nC:\\Users\\a>"),
            ShellKind::Cmd
        );
        assert_eq!(detect_shell_kind(b"[root@host ~]# "), ShellKind::Bash);
        assert_eq!(detect_shell_kind(b"user@host:~$ "), ShellKind::Bash);
        assert_eq!(detect_shell_kind(b""), ShellKind::Bash);
    }

    #[test]
    fn run_wrapper_variants() {
        let bash = build_run_command(ShellKind::Bash, "abc", "echo 'hi';");
        assert!(bash.contains("6973;S;abc;"));
        assert!(bash.contains("{ echo 'hi';\n};"));
        assert!(bash.contains("__rshell_ec=$?"));
        assert!(bash.contains("6973;D;abc;"));

        let ps = build_run_command(ShellKind::PowerShell, "n1", "Write-Output hi");
        assert!(ps.contains("__RSHELL_START_n1__"));
        assert!(ps.contains("$LASTEXITCODE"));
        assert!(ps.contains("& { Write-Output hi }"));
        assert!(ps.contains("__RSHELL_DONE_n1__ $ec"));

        let cmd = build_run_command(ShellKind::Cmd, "n2", "dir");
        assert!(cmd.contains("__RSHELL_START_n2__"));
        assert!(cmd.contains("call echo __RSHELL_DONE_n2__"));
        assert!(cmd.contains("%^errorlevel%"));
    }

    #[test]
    fn capture_filter_ansis_cr_and_control() {
        let mut f = CaptureFilter::new(1024);
        f.feed("\x1b]0;title\x07\x1b[31mred\x1b[0m\r\n");
        f.feed("abc\rXY\n");
        f.feed("ab\x08c\n");
        let (out, truncated) = f.peek();
        assert_eq!(out, "red\nXY\nac\n");
        assert!(!truncated);
    }

    #[test]
    fn capture_filter_cr_split_and_no_newline() {
        let mut f = CaptureFilter::new(1024);
        f.feed("abc\r");
        f.feed("XY");
        f.finish();
        let (out, truncated) = f.peek();
        assert_eq!(out, "XY");
        assert!(!truncated);
    }

    #[test]
    fn capture_filter_keeps_tail_and_flags_truncation() {
        let mut f = CaptureFilter::new(5);
        f.feed("123456789\n");
        f.finish();
        let (out, truncated) = f.peek();
        assert_eq!(out, "6789\n");
        assert!(truncated);
    }

    #[test]
    fn head_truncate_is_utf8_safe() {
        let (out, truncated) = truncate_head_utf8("ab中文".to_string(), 4);
        assert_eq!(out, "ab");
        assert!(truncated);
        let (out, truncated) = truncate_head_utf8("ab".to_string(), 4);
        assert_eq!(out, "ab");
        assert!(!truncated);
    }

    #[test]
    fn root_switch_prompt_detection() {
        assert!(looks_like_root_prompt("[root@host ~]# "));
        assert!(!looks_like_root_prompt("[user@host ~]$"));
        assert!(!looks_like_root_prompt("# comment"));
        assert!(is_root_switch_password_prompt("Password:"));
        assert!(is_root_switch_password_prompt("[sudo] password for alice:"));
        assert!(is_root_switch_password_prompt("密码："));
        assert!(!is_root_switch_password_prompt("[root@host ~]#"));
        assert!(!is_root_switch_password_prompt("user@host:~$ "));
    }

    #[test]
    fn root_switch_failure_detection() {
        let lines = vec![
            "Password:".to_string(),
            "su: Authentication failure".to_string(),
            "user@host:~$".to_string(),
        ];
        assert!(root_switch_failure_reason(&lines).is_some());
        let lines = vec![
            "sudo: a password is required".to_string(),
            "user@host:~$".to_string(),
        ];
        assert!(root_switch_failure_reason(&lines).is_some());
        assert!(root_switch_failure_reason(&["Password:".to_string()]).is_none());
        assert!(root_switch_failure_reason(&["[root@host ~]#".to_string()]).is_none());
    }

    #[test]
    fn login_commands_state_parsing_and_payload() {
        let mut state = LoginCommandsState::from_commands(
            vec!["  echo one ".into(), "".into(), "\techo two\r".into()],
            true,
        )
        .unwrap();
        assert_eq!(state.phase, LoginCommandsPhase::PausedForRootSwitch);
        assert!(state.deadline.is_none());
        state.release_after_root_switch();
        assert_eq!(state.phase, LoginCommandsPhase::AwaitShellPrompt);
        assert!(state.deadline.is_some());
        assert_eq!(state.payload(), b"echo one\recho two\r");
        assert!(LoginCommandsState::from_commands(vec!["   ".into()], false).is_none());
    }

    #[test]
    fn root_switch_state_config() {
        let valid = RootSwitchState::from_config(rshell_types::RootSwitchConfig {
            method: "sudo su".into(),
            password: Some("secret".into()),
        })
        .unwrap();
        assert_eq!(valid.method, "sudo su");
        assert_eq!(
            valid.password.as_deref().map(String::as_str),
            Some("secret")
        );
        assert!(
            RootSwitchState::from_config(rshell_types::RootSwitchConfig {
                method: "bash".into(),
                password: None,
            })
            .is_none()
        );
    }
}
