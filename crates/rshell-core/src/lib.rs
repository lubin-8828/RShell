//! RShell daemon core: connection handling, request dispatch, session registry,
//! prompt brokerage and shutdown coordination.

pub mod config_ops;
mod keys_ops;
mod m3;
pub mod observer;
pub mod session;
mod zmodem;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use futures::FutureExt;
use rshell_config::ConfigStore;
use rshell_proto::{encode_line, parse_request_line, EventFrame, Request, Response};
use rshell_ssh::{
    connect_shell, prompt_payload, HostKeyConfirmer, PromptBroker, PromptRequest, SshConnectRequest,
};
use rshell_terminal::ShadowTerminal;
use rshell_types::{
    codes, AuthPromptPayload, HostKeyPolicy, JumpHop, KeyAuth, LocalShellSpec, PromptItem,
    ProxyConfig, RootSwitchConfig, RpcError, RpcResult, SessionCreateParams, SessionInfo,
    SessionOwner, SessionOwnerKind, ShellKind, SshCreateParams, PROTOCOL_VERSION,
};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::{mpsc, oneshot, Notify, Semaphore};
use tokio::task::JoinSet;

use crate::observer::ObserverCoordinator;
use crate::session::{
    detect_shell_kind, iso_time, session_not_found, spawn_actor, spawn_local_actor, SessionCmd,
    SessionHandle, SessionMeta, SpawnParams,
};

const MAX_SESSIONS: usize = 64;
const MAX_INFLIGHT: usize = 64;
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const AUTH_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug)]
pub enum AuthReply {
    Answers(Vec<String>),
    Cancel,
}

struct Registry {
    sessions: HashMap<String, SessionHandle>,
    names: HashMap<String, String>,
    reserved_names: HashSet<String>,
    creating: usize,
}

struct CoreInner {
    config: Arc<Mutex<ConfigStore>>,
    registry: Mutex<Registry>,
    auth_pending: Arc<Mutex<HashMap<String, (String, oneshot::Sender<AuthReply>)>>>,
    hostkey_pending: Arc<Mutex<HashMap<String, (String, oneshot::Sender<bool>)>>>,
    /// window_id -> owning connection id (GUI main windows registered via ui.window_opened)
    gui_windows: Mutex<HashMap<String, String>>,
    /// 顶层窗口 HWND（十进制字符串）-> window_id；用于跨窗口拖拽命中
    gui_hwnds: Mutex<HashMap<String, String>>,
    shutdown: Notify,
    shutdown_flag: AtomicBool,
    started_at: SystemTime,
    pid: u32,
    conn_seq: AtomicU64,
    observer: Arc<ObserverCoordinator>,
    m3: Arc<m3::M3Manager>,
}

#[derive(Clone)]
pub struct Core {
    inner: Arc<CoreInner>,
}

/// Per-subscriber outbound queue with byte/event accounting for backpressure.
#[derive(Clone)]
pub struct SubscriberSink {
    pub sub_id: u64,
    pub tx: mpsc::UnboundedSender<EventFrame>,
    pub queued_bytes: Arc<AtomicUsize>,
    pub queued_events: Arc<AtomicUsize>,
}

impl SubscriberSink {
    pub fn push(&self, ev: EventFrame) {
        let size = serde_json::to_string(&ev).map(|s| s.len()).unwrap_or(0);
        self.queued_bytes.fetch_add(size, Ordering::Relaxed);
        self.queued_events.fetch_add(1, Ordering::Relaxed);
        let _ = self.tx.send(ev);
    }
}

/// 出站帧：JSON 行 + 可选的订阅计数扣减信息 (sub_id, 序列化字节数)。
/// 计数在真正写进管道并 flush 后才扣减，慢客户端会让订阅队列累积并触发背压重同步。
type OutMsg = (String, Option<(u64, usize)>);

#[derive(Clone)]
struct ConnHandle {
    id: String,
    client_kind: String,
    window_id: Option<String>,
    event_tx: mpsc::UnboundedSender<EventFrame>,
    out_tx: mpsc::UnboundedSender<OutMsg>,
    counters: Arc<Mutex<HashMap<u64, (Arc<AtomicUsize>, Arc<AtomicUsize>)>>>,
    sub_seq: Arc<AtomicU64>,
    subs: Arc<Mutex<HashMap<u64, String>>>,
}

impl ConnHandle {
    fn is_cli(&self) -> bool {
        self.client_kind == "cli"
    }
    fn is_gui(&self) -> bool {
        self.client_kind == "gui" || self.client_kind == "observer"
    }
    fn is_observer(&self) -> bool {
        self.client_kind == "observer"
    }
    /// Main GUI connection (may own user sessions and invoke config writes).
    fn is_gui_main(&self) -> bool {
        self.is_gui() && !self.is_observer()
    }
    fn conn_num(&self) -> Option<u64> {
        self.id.trim_start_matches('c').parse::<u64>().ok()
    }
    fn send_response(&self, resp: &Response) {
        if let Ok(line) = encode_line(resp) {
            let _ = self.out_tx.send((line, None));
        }
    }
}

impl Core {
    pub fn new(config: Arc<Mutex<ConfigStore>>) -> Self {
        let observer = Arc::new(ObserverCoordinator::new(config.clone()));
        Self {
            inner: Arc::new(CoreInner {
                config,
                registry: Mutex::new(Registry {
                    sessions: HashMap::new(),
                    names: HashMap::new(),
                    reserved_names: HashSet::new(),
                    creating: 0,
                }),
                auth_pending: Arc::new(Mutex::new(HashMap::new())),
                hostkey_pending: Arc::new(Mutex::new(HashMap::new())),
                gui_windows: Mutex::new(HashMap::new()),
                gui_hwnds: Mutex::new(HashMap::new()),
                shutdown: Notify::new(),
                shutdown_flag: AtomicBool::new(false),
                started_at: SystemTime::now(),
                pid: std::process::id(),
                conn_seq: AtomicU64::new(0),
                observer,
                m3: Arc::new(m3::M3Manager::default()),
            }),
        }
    }

    pub fn started_at(&self) -> SystemTime {
        self.inner.started_at
    }

    pub fn pid(&self) -> u32 {
        self.inner.pid
    }

    pub fn is_shutdown(&self) -> bool {
        self.inner.shutdown_flag.load(Ordering::SeqCst)
    }

    pub fn request_shutdown(&self) {
        self.inner.shutdown_flag.store(true, Ordering::SeqCst);
        self.inner.shutdown.notify_one();
    }

    pub async fn wait_shutdown(&self) {
        if self.is_shutdown() {
            return;
        }
        self.inner.shutdown.notified().await;
    }

    pub fn session_count(&self) -> usize {
        self.inner
            .registry
            .lock()
            .map(|r| r.sessions.len())
            .unwrap_or(0)
    }

    pub(crate) fn remove_session(&self, id: &str) {
        if let Ok(mut reg) = self.inner.registry.lock() {
            if let Some(handle) = reg.sessions.remove(id) {
                if let Some(name) = &handle.name {
                    if reg.names.get(name).map(|x| x == id).unwrap_or(false) {
                        reg.names.remove(name);
                    }
                }
            }
        }
    }

    fn lookup_session(&self, target: &str) -> Option<SessionHandle> {
        let reg = self.inner.registry.lock().ok()?;
        if let Some(h) = reg.sessions.get(target) {
            return Some(h.clone());
        }
        if let Some(id) = reg.names.get(target) {
            return reg.sessions.get(id).cloned();
        }
        None
    }

    // -----------------------------------------------------------------------
    // Pipe connection
    // -----------------------------------------------------------------------

    pub async fn handle_connection(self, stream: NamedPipeServer) {
        let conn_id = format!(
            "c{}",
            self.inner.conn_seq.fetch_add(1, Ordering::SeqCst) + 1
        );
        let (read_half, mut write_half) = tokio::io::split(stream);
        let mut reader = BufReader::new(read_half);
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<OutMsg>();
        let counters_writer: Arc<Mutex<HashMap<u64, (Arc<AtomicUsize>, Arc<AtomicUsize>)>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let counters_for_writer = counters_writer.clone();
        let writer_task = tokio::spawn(async move {
            while let Some((line, meta)) = out_rx.recv().await {
                if write_half.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                if write_half.write_all(b"\n").await.is_err() {
                    break;
                }
                if write_half.flush().await.is_err() {
                    break;
                }
                if let Some((id, size)) = meta {
                    if let Ok(map) = counters_for_writer.lock() {
                        if let Some((bytes, events)) = map.get(&id) {
                            let cur = bytes.load(Ordering::Relaxed);
                            bytes.fetch_sub(size.min(cur), Ordering::Relaxed);
                            let ev = events.load(Ordering::Relaxed);
                            events.fetch_sub(1.min(ev), Ordering::Relaxed);
                        }
                    }
                }
            }
        });

        // Handshake: first frame must be hello with a valid token.
        let mut line = String::new();
        let hello_read =
            tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line)).await;
        let mut hello_req = match hello_read {
            Ok(Ok(n)) if n > 0 => match parse_request_line(&line) {
                Ok(req) => req,
                Err(e) => {
                    let resp = Response::err(0, e);
                    if let Ok(l) = encode_line(&resp) {
                        let _ = out_tx.send((l, None));
                    }
                    drop(out_tx);
                    let _ = writer_task.await;
                    return;
                }
            },
            _ => {
                drop(out_tx);
                let _ = writer_task.await;
                return;
            }
        };
        if hello_req.op != "hello" {
            let resp = Response::err(
                hello_req.id,
                RpcError::new(codes::PROTOCOL_ERROR, "首帧必须是 hello"),
            );
            if let Ok(l) = encode_line(&resp) {
                let _ = out_tx.send((l, None));
            }
            drop(out_tx);
            let _ = writer_task.await;
            return;
        }
        let expected_token = rshell_proto::read_token().unwrap_or_default();
        if expected_token.is_empty()
            || !rshell_proto::constant_time_eq(&hello_req.token, &expected_token)
        {
            let resp = Response::err(
                hello_req.id,
                RpcError::new(codes::PERMISSION_DENIED, "认证 token 无效"),
            );
            if let Ok(l) = encode_line(&resp) {
                let _ = out_tx.send((l, None));
            }
            drop(out_tx);
            let _ = writer_task.await;
            return;
        }
        if hello_req.v != PROTOCOL_VERSION {
            let resp = Response::err(
                hello_req.id,
                RpcError::new(
                    codes::PROTOCOL_ERROR,
                    format!("不支持的协议版本：{}", hello_req.v),
                ),
            );
            if let Ok(l) = encode_line(&resp) {
                let _ = out_tx.send((l, None));
            }
            drop(out_tx);
            let _ = writer_task.await;
            return;
        }
        let proto = hello_req.params.get("protocol").and_then(|v| v.as_u64());
        if let Some(p) = proto {
            if p != PROTOCOL_VERSION as u64 {
                let resp = Response::err(
                    hello_req.id,
                    RpcError::new(codes::PROTOCOL_ERROR, format!("不支持的协议版本：{p}")),
                );
                if let Ok(l) = encode_line(&resp) {
                    let _ = out_tx.send((l, None));
                }
                drop(out_tx);
                let _ = writer_task.await;
                return;
            }
        }
        let client_kind = hello_req
            .params
            .get("client")
            .and_then(|v| v.as_str())
            .unwrap_or("cli")
            .to_string();
        if !matches!(client_kind.as_str(), "cli" | "gui" | "observer") {
            let resp = Response::err(
                hello_req.id,
                RpcError::new(codes::INVALID_ARGUMENT, "未知 client 类型"),
            );
            if let Ok(l) = encode_line(&resp) {
                let _ = out_tx.send((l, None));
            }
            drop(out_tx);
            let _ = writer_task.await;
            return;
        }
        let mut window_id = hello_req
            .params
            .get("window_id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        if client_kind == "observer" && window_id.is_none() {
            window_id = Some("observer".to_string());
        }

        let (event_tx, mut event_rx) = mpsc::unbounded_channel::<EventFrame>();
        let counters = counters_writer.clone();
        let out_fwd = out_tx.clone();
        let forwarder = tokio::spawn(async move {
            while let Some(ev) = event_rx.recv().await {
                let sub_id = ev.sub_id;
                let line = match encode_line(&ev) {
                    Ok(l) => l,
                    Err(_) => continue,
                };
                let size = line.len();
                let meta = sub_id.map(|id| (id, size));
                if out_fwd.send((line, meta)).is_err() {
                    break;
                }
            }
        });

        let conn = ConnHandle {
            id: conn_id.clone(),
            client_kind,
            window_id,
            event_tx,
            out_tx: out_tx.clone(),
            counters,
            sub_seq: Arc::new(AtomicU64::new(1)),
            subs: Arc::new(Mutex::new(HashMap::new())),
        };
        let hello_resp = Response::ok(
            hello_req.id,
            json!({
                "daemon_version": env!("CARGO_PKG_VERSION"),
                "protocol_version": PROTOCOL_VERSION,
                "pid": self.pid(),
                "started_at": iso_time(self.started_at()),
                "features": ["ssh", "observer", "gui", "local", "hostkey-confirm"],
                "max_sessions": MAX_SESSIONS,
            }),
        );
        conn.send_response(&hello_resp);
        if conn.is_gui() {
            self.inner.observer.register_gui(
                conn_id.clone(),
                conn.event_tx.clone(),
                conn.is_observer(),
            );
        }
        hello_req.params = Value::Null;

        let mut tasks: JoinSet<()> = JoinSet::new();
        let permits = Arc::new(Semaphore::new(MAX_INFLIGHT));
        loop {
            line.clear();
            let n = match reader.read_line(&mut line).await {
                Ok(n) => n,
                Err(_) => break,
            };
            if n == 0 {
                break;
            }
            if line.len() > MAX_FRAME_BYTES {
                conn.send_response(&Response::err(
                    0,
                    RpcError::new(codes::INVALID_ARGUMENT, "请求帧超过 16 MiB 上限"),
                ));
                break;
            }
            let req = match parse_request_line(&line) {
                Ok(r) => r,
                Err(e) => {
                    conn.send_response(&Response::err(0, e));
                    continue;
                }
            };
            if !rshell_proto::constant_time_eq(&req.token, &expected_token) {
                conn.send_response(&Response::err(
                    req.id,
                    RpcError::new(codes::PERMISSION_DENIED, "认证 token 无效"),
                ));
                break;
            }
            if req.v != PROTOCOL_VERSION {
                conn.send_response(&Response::err(
                    req.id,
                    RpcError::new(
                        codes::PROTOCOL_ERROR,
                        format!("不支持的协议版本：{}", req.v),
                    ),
                ));
                continue;
            }
            let permit = match permits.clone().acquire_owned().await {
                Ok(p) => p,
                Err(_) => break,
            };
            let core = self.clone();
            let conn_clone = conn.clone();
            let parsed = req.clone();
            tasks.spawn(async move {
                let _permit = permit;
                if parsed.op == "session.subscribe"
                    || parsed.op == "observer.subscribe"
                    || parsed.op == "session.attach"
                {
                    core.op_subscribe_respond(&conn_clone, parsed.id, &parsed.op, parsed.params)
                        .await;
                    return;
                }
                let result = if parsed.op == "hello" {
                    Err(RpcError::new(codes::ALREADY_EXISTS, "连接已完成 hello"))
                } else {
                    core.dispatch(&conn_clone, &parsed.op, parsed.params).await
                };
                let resp = match result {
                    Ok(v) => Response::ok(parsed.id, v),
                    Err(e) => Response::err(parsed.id, e),
                };
                conn_clone.send_response(&resp);
            });
            while tasks.try_join_next().is_some() {}
        }

        // Connection closed: cancel in-flight work and clean up pending auth prompts.
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        if let Ok(mut pending) = self.inner.auth_pending.lock() {
            pending.retain(|_, (cid, _)| cid != &conn_id);
        }
        if let Ok(mut pending) = self.inner.hostkey_pending.lock() {
            pending.retain(|_, (cid, _)| cid != &conn_id);
        }
        if conn.is_gui_main() {
            self.close_gui_sessions(&conn, None, rshell_types::ExitReason::GuiDisconnected);
            let mut removed = Vec::new();
            if let Ok(mut wins) = self.inner.gui_windows.lock() {
                wins.retain(|wid, cid| {
                    if cid == &conn_id {
                        removed.push(wid.clone());
                        false
                    } else {
                        true
                    }
                });
            }
            if !removed.is_empty() {
                if let Ok(mut hwnds) = self.inner.gui_hwnds.lock() {
                    hwnds.retain(|_, wid| !removed.contains(wid));
                }
            }
        }
        let subs: Vec<u64> = conn
            .subs
            .lock()
            .map(|m| m.keys().copied().collect())
            .unwrap_or_default();
        let sub_sessions: Vec<(u64, String)> = conn
            .subs
            .lock()
            .map(|m| m.iter().map(|(k, v)| (*k, v.clone())).collect())
            .unwrap_or_default();
        for (sub_id, sid) in sub_sessions {
            if let Some(handle) = self.lookup_session(&sid) {
                let (tx, rx) = oneshot::channel();
                let _ = handle
                    .cmd_tx
                    .send(SessionCmd::Unsubscribe { sub_id, reply: tx })
                    .await;
                let _ = rx.await;
            }
        }
        let _ = subs;
        if conn.is_gui() {
            self.inner.observer.unregister_gui(&conn.id);
        }
        drop(conn);
        drop(out_tx);
        drop(forwarder);
        let _ = writer_task.await;
    }

    // -----------------------------------------------------------------------
    // Dispatch
    // -----------------------------------------------------------------------

    fn op_daemon_status(&self) -> Value {
        let uptime_seconds = SystemTime::now()
            .duration_since(self.inner.started_at)
            .unwrap_or_default()
            .as_secs();
        json!({
            "daemon_version": env!("CARGO_PKG_VERSION"),
            "protocol_version": PROTOCOL_VERSION,
            "pid": self.pid(),
            "started_at": iso_time(self.started_at()),
            "uptime_seconds": uptime_seconds,
            "sessions": self.session_count(),
            "shutting_down": self.is_shutdown(),
            "observer_open": self.inner.observer.status().0,
            "observer_suppressed": self.inner.observer.status().1,
        })
    }

    fn op_auth_answer(&self, params: Value) -> RpcResult<Value> {
        let request_id = params
            .get("request_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| RpcError::invalid("缺少 request_id"))?
            .to_string();
        let answers_val = params
            .get("answers")
            .and_then(|v| v.as_array())
            .ok_or_else(|| RpcError::invalid("缺少 answers 数组"))?;
        let mut answers = Vec::with_capacity(answers_val.len());
        for a in answers_val {
            let s = a
                .as_str()
                .ok_or_else(|| RpcError::invalid("answers 元素必须为字符串"))?;
            answers.push(s.to_string());
        }
        let entry = self
            .inner
            .auth_pending
            .lock()
            .ok()
            .and_then(|mut m| m.remove(&request_id));
        if let Some((_, tx)) = entry {
            let _ = tx.send(AuthReply::Answers(answers));
            Ok(json!({"accepted": true}))
        } else {
            Err(RpcError::invalid("认证请求不存在或已过期"))
        }
    }

    fn op_auth_cancel(&self, params: Value) -> RpcResult<Value> {
        let request_id = params
            .get("request_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| RpcError::invalid("缺少 request_id"))?
            .to_string();
        let entry = self
            .inner
            .auth_pending
            .lock()
            .ok()
            .and_then(|mut m| m.remove(&request_id));
        if let Some((_, tx)) = entry {
            let _ = tx.send(AuthReply::Cancel);
            Ok(json!({"cancelled": true}))
        } else {
            Err(RpcError::invalid("认证请求不存在或已过期"))
        }
    }

    async fn op_session_create(&self, conn: &ConnHandle, params: Value) -> RpcResult<Value> {
        if !conn.is_cli() && !conn.is_gui_main() {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有 CLI 或 GUI 主窗口连接可以创建会话",
            ));
        }
        let is_gui = conn.is_gui_main();
        let p: SessionCreateParams = serde_json::from_value(params)
            .map_err(|e| RpcError::invalid(format!("session.create 参数无效：{e}")))?;
        let allow_auto_launch = p.show != Some(false);
        let name = match p.name.clone() {
            Some(raw) => {
                let t = raw.trim();
                if t.is_empty() {
                    return Err(RpcError::invalid("name 不能为空"));
                }
                if t.chars().count() > 64 {
                    return Err(RpcError::invalid("name 长度不能超过 64 字符"));
                }
                if t.chars().any(|c| c.is_control()) {
                    return Err(RpcError::invalid("name 不能包含控制字符"));
                }
                Some(t.to_string())
            }
            None => None,
        };
        let default_ttl = if is_gui {
            0
        } else {
            self.inner
                .config
                .lock()
                .map(|c| c.default_ttl_seconds())
                .unwrap_or(rshell_types::DEFAULT_TTL_SECONDS)
        };
        let ttl = p.ttl_seconds.unwrap_or(default_ttl);
        if ttl > 604_800 || (ttl != 0 && ttl < 60) {
            return Err(RpcError::invalid(
                "ttl_seconds 必须为 0（禁用）或 60..=604800 秒",
            ));
        }
        let mut size = p.size();
        if size.cols == 0 || size.rows == 0 || size.cols > 1000 || size.rows > 1000 {
            return Err(RpcError::invalid("终端行列必须在 1..=1000 之间"));
        }
        let owner_window = if is_gui {
            let wid = match p.window_id.clone().or_else(|| conn.window_id.clone()) {
                Some(w) if !w.trim().is_empty() && w != "observer" => w,
                _ => {
                    return Err(RpcError::invalid(
                        "GUI 创建会话需要 window_id，且须先调用 ui.window_opened",
                    ));
                }
            };
            let registered = self
                .inner
                .gui_windows
                .lock()
                .map(|w| w.get(&wid).map(|c| c == &conn.id).unwrap_or(false))
                .unwrap_or(false);
            if !registered {
                return Err(RpcError::new(
                    codes::PERMISSION_DENIED,
                    "window_id 尚未登记或不属于当前连接",
                ));
            }
            Some(wid)
        } else {
            None
        };

        // Resolve inline parameters or GUI profile.
        let profile_id = p.profile_id.clone().filter(|s| !s.trim().is_empty());
        let inline = p.ssh.is_some() || p.local.is_some();
        let source: CreateSource = if inline {
            if let Some(local) = p.local.clone() {
                CreateSource::Local {
                    spec: local.shell,
                    cwd: local.cwd,
                }
            } else {
                CreateSource::Ssh(p.ssh.clone().unwrap())
            }
        } else if let Some(pid) = profile_id.clone() {
            let (src, host, port, user, dims) = self.resolve_profile_source(&pid)?;
            if let Some((c, r)) = dims {
                if p.cols == 0 && p.rows == 0 {
                    size.cols = c;
                    size.rows = r;
                }
            }
            let _ = (host, port, user);
            src
        } else {
            return Err(RpcError::new(
                codes::MISSING_HOST,
                "缺少 ssh/local 连接参数或 profile_id",
            ));
        };
        let raw_encoding = if let Some(e) = p.encoding.clone().filter(|s| !s.trim().is_empty()) {
            Some(e)
        } else if let Some(pid) = profile_id.as_ref() {
            let cfg = self
                .inner
                .config
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "config poisoned"))?;
            cfg.profile_get(pid).ok().flatten().and_then(|rec| {
                let v = config_ops::profile_value(rec);
                v.get("terminal")
                    .and_then(|t| t.get("encoding"))
                    .and_then(|x| x.as_str())
                    .map(String::from)
            })
        } else {
            None
        };
        let initial_encoding = match raw_encoding
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(enc) => Some(rshell_terminal::EncodingKind::parse(enc).ok_or_else(|| {
                RpcError::new(codes::UNSUPPORTED_ENCODING, format!("不支持的编码：{enc}"))
            })?),
            None => None,
        };
        let profile_name = profile_id
            .as_ref()
            .and_then(|id| self.profile_name(id).ok().flatten());

        let requested_shell = match p.shell.as_deref() {
            None | Some("") | Some("auto") => None,
            Some(s) => {
                let k = ShellKind::parse(s)
                    .filter(|k| !matches!(k, ShellKind::Unknown))
                    .ok_or_else(|| RpcError::invalid(format!("未知 shell：{s}")))?;
                Some(k)
            }
        };

        match &source {
            CreateSource::Ssh(ssh) => {
                if ssh.host.trim().is_empty() {
                    return Err(RpcError::new(codes::MISSING_HOST, "host 不能为空"));
                }
                if ssh.port == 0 {
                    return Err(RpcError::new(
                        codes::INVALID_PORT,
                        "port 必须在 1..=65535 之间",
                    ));
                }
                if ssh.user.trim().is_empty() {
                    return Err(RpcError::invalid("user 不能为空"));
                }
            }
            CreateSource::Local { .. } => {}
        }

        // Reserve name + slot atomically.
        {
            let mut reg = self
                .inner
                .registry
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "registry poisoned"))?;
            if reg.sessions.len() + reg.creating >= MAX_SESSIONS {
                return Err(RpcError::new(
                    codes::RESOURCE_LIMIT,
                    format!("会话数量已达上限 {MAX_SESSIONS}"),
                ));
            }
            if let Some(n) = &name {
                if reg.names.contains_key(n) || reg.reserved_names.contains(n) {
                    return Err(RpcError::new(
                        codes::ALREADY_EXISTS,
                        format!("会话名已存在：{n}"),
                    ));
                }
                reg.reserved_names.insert(n.clone());
            }
            reg.creating += 1;
        }
        let cleanup_reservation = |core: &Core, name: &Option<String>| {
            if let Ok(mut reg) = core.inner.registry.lock() {
                reg.creating = reg.creating.saturating_sub(1);
                if let Some(n) = name {
                    reg.reserved_names.remove(n);
                }
            }
        };

        let session_id = uuid::Uuid::now_v7().to_string();
        let created_at = SystemTime::now();
        let owner_kind = if is_gui {
            SessionOwnerKind::Gui
        } else {
            SessionOwnerKind::Cli
        };
        let owner = SessionOwner {
            kind: owner_kind,
            owner_conn_id: conn.conn_num(),
            window_id: owner_window.clone(),
        };

        let (shell_kind, local, host, port, user, local_shell, meta_arc, handle) = match source {
            CreateSource::Local { spec, cwd } => {
                let sk = match &spec {
                    LocalShellSpec::PowerShell => ShellKind::PowerShell,
                    LocalShellSpec::Cmd => ShellKind::Cmd,
                    LocalShellSpec::Wsl { .. } => ShellKind::Wsl,
                    _ => ShellKind::Unknown,
                };
                let label = spec.label();
                let meta = Arc::new(Mutex::new(SessionMeta {
                    id: session_id.clone(),
                    name: name.clone(),
                    owner: owner.clone(),
                    state: rshell_types::SessionState::Active,
                    shell: sk,
                    local: true,
                    host: None,
                    port: None,
                    user: None,
                    local_shell: Some(label.clone()),
                    cols: size.cols,
                    rows: size.rows,
                    ttl_seconds: ttl,
                    created_at,
                    last_activity: created_at,
                    busy: false,
                    current_run: None,
                    cwd: None,
                    prompt: None,
                    prompt_confidence: "none".to_string(),
                    last_exit_code: None,
                    ready: true,
                    host_key_fingerprint: None,
                    ttl_paused: false,
                }));
                let spawn_params = SpawnParams {
                    core: self.clone(),
                    shell_kind: sk,
                    cols: size.cols,
                    rows: size.rows,
                    ttl_seconds: ttl,
                    created_at,
                    host_key_fingerprint: None,
                    pending: Vec::new(),
                    initial_encoding,
                    ssh_handle: None,
                    forward_rx: Arc::new(tokio::sync::Mutex::new(None)),
                    root_switch: None,
                    login_commands: Vec::new(),
                };
                let meta_arc = meta.clone();
                let handle = match spawn_local_actor(meta, spawn_params, spec, cwd) {
                    Ok(h) => h,
                    Err(e) => {
                        cleanup_reservation(self, &name);
                        return Err(e);
                    }
                };
                (sk, true, None, None, None, Some(label), meta_arc, handle)
            }
            CreateSource::Ssh(mut ssh) => {
                if is_gui {
                    ssh.host_key_policy = HostKeyPolicy::GuiConfirm;
                }
                let root_switch = ssh.root_switch.take();
                let login_commands = std::mem::take(&mut ssh.login_commands);
                let broker: Arc<dyn PromptBroker> = Arc::new(BrokerImpl {
                    conn: conn.clone(),
                    pending: self.inner.auth_pending.clone(),
                });
                let hostkey_confirmer: Option<HostKeyConfirmer> =
                    if ssh.host_key_policy == HostKeyPolicy::GuiConfirm {
                        Some(self.make_hostkey_confirmer(conn))
                    } else {
                        None
                    };
                let keepalive_secs = ssh.keepalive_secs;
                let (forward_tx, forward_rx) = tokio::sync::mpsc::unbounded_channel();
                let req = SshConnectRequest {
                    params: ssh.clone(),
                    cols: size.cols,
                    rows: size.rows,
                    terminal_type: ssh
                        .term_type
                        .clone()
                        .unwrap_or_else(|| "xterm-256color".to_string()),
                    known_hosts: self.inner.config.clone(),
                    prompt_broker: Some(broker),
                    hostkey_confirmer,
                    keepalive_secs,
                    forward_tx: Some(forward_tx),
                };
                let mut shell = match connect_shell(req).await {
                    Ok(s) => s,
                    Err(e) => {
                        cleanup_reservation(self, &name);
                        return Err(e);
                    }
                };
                let initial_pending = shell.take_pending();
                let sk = requested_shell.unwrap_or_else(|| detect_shell_kind(&initial_pending));
                let fp = shell.host_key_fingerprint.clone();
                let host_key_fingerprint = fp.clone();
                let host = Some(ssh.host.clone());
                let port = Some(ssh.port);
                let user = Some(ssh.user.clone());
                let meta = Arc::new(Mutex::new(SessionMeta {
                    id: session_id.clone(),
                    name: name.clone(),
                    owner: owner.clone(),
                    state: rshell_types::SessionState::Active,
                    shell: sk,
                    local: false,
                    host: host.clone(),
                    port,
                    user: user.clone(),
                    local_shell: None,
                    cols: size.cols,
                    rows: size.rows,
                    ttl_seconds: ttl,
                    created_at,
                    last_activity: created_at,
                    busy: false,
                    current_run: None,
                    cwd: None,
                    prompt: None,
                    prompt_confidence: "none".to_string(),
                    last_exit_code: None,
                    ready: true,
                    host_key_fingerprint,
                    ttl_paused: false,
                }));
                let spawn_params = SpawnParams {
                    core: self.clone(),
                    shell_kind: sk,
                    cols: size.cols,
                    rows: size.rows,
                    ttl_seconds: ttl,
                    created_at,
                    host_key_fingerprint: fp,
                    pending: initial_pending,
                    initial_encoding,
                    ssh_handle: Some(Arc::new(Mutex::new(Some(shell.handle.clone())))),
                    forward_rx: Arc::new(tokio::sync::Mutex::new(Some(forward_rx))),
                    root_switch,
                    login_commands,
                };
                let handle = spawn_actor(meta.clone(), spawn_params, shell);
                let meta_arc = meta.clone();
                (sk, false, host, port, user, None, meta_arc, handle)
            }
        };

        let create_result = meta_arc
            .lock()
            .map(|m| m.to_create_result())
            .unwrap_or_else(|_| rshell_types::SessionCreateResult {
                session_id: session_id.clone(),
                name: name.clone(),
                status: "active".to_string(),
                local,
                host: host.clone(),
                port,
                user: user.clone(),
                shell: shell_kind.as_str().to_string(),
                cols: size.cols,
                rows: size.rows,
                ttl_seconds: ttl,
                created_at: iso_time(created_at),
                local_shell: local_shell.clone(),
            });
        {
            let mut reg = match self.inner.registry.lock() {
                Ok(r) => r,
                Err(_) => {
                    let _ = handle.cmd_tx.try_send(SessionCmd::Close {
                        reason: rshell_types::ExitReason::UserKill,
                        exit_code: None,
                    });
                    return Err(RpcError::new(codes::INTERNAL_ERROR, "registry poisoned"));
                }
            };
            reg.creating = reg.creating.saturating_sub(1);
            if let Some(n) = &name {
                reg.reserved_names.remove(n);
                reg.names.insert(n.clone(), session_id.clone());
            }
            reg.sessions.insert(session_id.clone(), handle);
        }
        if !is_gui {
            self.inner
                .observer
                .on_agent_session_created(&session_id, allow_auto_launch);
        }
        let _ = (local_shell, host, user);
        let mut value = serde_json::to_value(create_result)
            .map_err(|e| RpcError::new(codes::INTERNAL_ERROR, e.to_string()))?;
        if let Some(v) = value.as_object_mut() {
            if let Some(pid) = profile_id.clone() {
                v.insert("profile_id".into(), json!(pid));
            }
            if let Some(pn) = profile_name {
                v.insert("profile_name".into(), json!(pn));
            }
        }
        Ok(value)
    }

    fn op_session_list(&self, conn: &ConnHandle) -> RpcResult<Value> {
        let reg = self
            .inner
            .registry
            .lock()
            .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "registry poisoned"))?;
        let mut list: Vec<SessionInfo> = reg
            .sessions
            .values()
            .filter_map(|h| {
                let meta = h.meta.lock().ok()?;
                if meta.owner.kind != SessionOwnerKind::Cli {
                    return None;
                }
                if conn.is_cli() || conn.is_gui() {
                    Some(meta.to_info(false))
                } else {
                    None
                }
            })
            .collect();
        list.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        serde_json::to_value(list).map_err(|e| RpcError::new(codes::INTERNAL_ERROR, e.to_string()))
    }

    fn op_session_status(&self, conn: &ConnHandle, params: Value) -> RpcResult<Value> {
        let target = target_param(&params)?;
        let handle = self.lookup_session(&target).ok_or_else(|| {
            if conn.is_gui() {
                RpcError::new(codes::PERMISSION_DENIED, "会话不存在或无权访问")
            } else {
                session_not_found()
            }
        })?;
        let meta = handle
            .meta
            .lock()
            .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "meta poisoned"))?;
        let allowed = if conn.is_cli() {
            meta.owner.kind == SessionOwnerKind::Cli
        } else if conn.is_gui_main() {
            meta.owner.kind == SessionOwnerKind::Cli
                || (meta.owner.kind == SessionOwnerKind::Gui
                    && meta.owner.owner_conn_id == conn.conn_num())
        } else {
            meta.owner.kind == SessionOwnerKind::Cli
        };
        if !allowed {
            return Err(session_not_found());
        }
        let info = meta.to_info(true);
        serde_json::to_value(info).map_err(|e| RpcError::new(codes::INTERNAL_ERROR, e.to_string()))
    }

    async fn op_ui_show(&self, conn: &ConnHandle, params: Value) -> RpcResult<Value> {
        if !conn.is_cli() {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有 CLI 连接可以显示观察窗口",
            ));
        }
        let target = target_param(&params)?;
        let handle = self.lookup_session(&target).ok_or_else(session_not_found)?;
        let session_id = {
            let meta = handle
                .meta
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "meta poisoned"))?;
            if meta.owner.kind != SessionOwnerKind::Cli {
                return Err(session_not_found());
            }
            meta.id.clone()
        };
        drop(handle);
        self.inner.observer.show_session(&session_id).await
    }
}

enum CreateSource {
    Ssh(SshCreateParams),
    Local {
        spec: LocalShellSpec,
        cwd: Option<String>,
    },
}

fn json_string(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(|x| x.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

fn map_auth_methods(raw: &[String], default_order: &[&str]) -> (Vec<String>, bool) {
    let mut out: Vec<String> = Vec::new();
    let mut use_agent = false;
    for m in raw {
        let mapped = match m.trim().to_ascii_lowercase().as_str() {
            "publickey" | "public-key" | "cert" | "certificate" => "publickey",
            "agent" | "ssh-agent" => {
                use_agent = true;
                "agent"
            }
            "password" => "password",
            "keyboard-interactive" | "keyboardinteractive" | "kbd-interactive" => {
                "keyboard-interactive"
            }
            _ => continue,
        };
        if !out.iter().any(|x| x == mapped) {
            out.push(mapped.to_string());
        }
    }
    if out.is_empty() {
        for d in default_order {
            out.push((*d).to_string());
        }
    }
    (out, use_agent)
}

fn resolve_secret_ref(
    reference: Option<&Value>,
    inline: Option<&str>,
) -> RpcResult<Option<String>> {
    if let Some(r) = reference
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        return match rshell_secrets::get_secret(r)? {
            Some(sec) if !sec.is_empty() => Ok(Some(sec)),
            _ => Ok(None),
        };
    }
    if let Some(p) = inline.filter(|p| !p.is_empty()) {
        return Ok(Some(p.to_string()));
    }
    Ok(None)
}

impl Core {
    fn profile_name(&self, id: &str) -> RpcResult<Option<String>> {
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "config poisoned"))?;
        Ok(cfg.profile_get(id)?.map(|r| r.name))
    }

    fn resolve_profile_source(
        &self,
        profile_id: &str,
    ) -> RpcResult<(
        CreateSource,
        Option<String>,
        Option<u16>,
        Option<String>,
        Option<(u16, u16)>,
    )> {
        let rec = {
            let cfg = self
                .inner
                .config
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "config poisoned"))?;
            cfg.profile_get(profile_id)?
                .ok_or_else(|| RpcError::invalid(format!("配置档案不存在：{profile_id}")))?
        };
        let data = config_ops::profile_value(rec);
        let kind = data.get("kind").and_then(|v| v.as_str()).unwrap_or("ssh");
        if kind == "local" {
            let local = data.get("local").cloned().unwrap_or(Value::Null);
            let shell = local
                .get("shell")
                .and_then(|v| v.as_str())
                .unwrap_or("powershell");
            let spec = match shell {
                "auto" => LocalShellSpec::Auto,
                "powershell" | "pwsh" => LocalShellSpec::PowerShell,
                "cmd" => LocalShellSpec::Cmd,
                "wsl" => LocalShellSpec::Wsl {
                    distro: json_string(&local, "distro"),
                },
                other => LocalShellSpec::Custom(other.to_string()),
            };
            let cwd = json_string(&local, "cwd");
            return Ok((CreateSource::Local { spec, cwd }, None, None, None, None));
        }

        let conn = data.get("connection").cloned().unwrap_or(Value::Null);
        let host = json_string(&conn, "host")
            .ok_or_else(|| RpcError::new(codes::MISSING_HOST, "配置档案缺少主机地址"))?;
        let port = conn.get("port").and_then(|v| v.as_u64()).unwrap_or(22);
        if !(1..=65535).contains(&port) {
            return Err(RpcError::new(
                codes::INVALID_PORT,
                "配置档案端口必须在 1..=65535 之间",
            ));
        }
        let user =
            json_string(&conn, "user").ok_or_else(|| RpcError::invalid("配置档案缺少用户名"))?;
        let timeout_secs = conn
            .get("connectTimeoutSecs")
            .and_then(|v| v.as_u64())
            .unwrap_or(15)
            .clamp(1, 600);
        let keepalive = conn
            .get("serverAliveIntervalSecs")
            .and_then(|v| v.as_u64())
            .unwrap_or(30);
        let cols = conn
            .get("initialCols")
            .and_then(|v| v.as_u64())
            .unwrap_or(120)
            .clamp(1, 1000) as u16;
        let rows = conn
            .get("initialRows")
            .and_then(|v| v.as_u64())
            .unwrap_or(30)
            .clamp(1, 1000) as u16;
        let term_type = json_string(&conn, "termType");

        let login_commands = conn
            .get("loginCommands")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let auth = data.get("auth").cloned().unwrap_or(Value::Null);
        let raw_methods: Vec<String> = auth
            .get("methods")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let (mut auth_methods, mut use_agent) = map_auth_methods(
            &raw_methods,
            &["publickey", "keyboard-interactive", "password"],
        );
        if auth
            .get("useAgent")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            use_agent = true;
            if !auth_methods.iter().any(|m| m == "agent") {
                auth_methods.push("agent".to_string());
            }
        }
        let password_ref = auth.get("passwordCredentialRef");
        let password = resolve_secret_ref(password_ref, None)?;
        let passphrase = resolve_secret_ref(auth.get("passphraseCredentialRef"), None)?;
        let root_switch = if user.trim() == "root" {
            None
        } else {
            let method = auth
                .get("rootSwitchMethod")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match method {
                Some(m) if matches!(m, "su" | "sudo su") => Some(RootSwitchConfig {
                    method: m.to_string(),
                    password: resolve_secret_ref(auth.get("rootPasswordCredentialRef"), None)?,
                }),
                _ => None,
            }
        };

        let key_path_for = |key_id: &str| -> RpcResult<String> {
            let cfg = self
                .inner
                .config
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "config poisoned"))?;
            match cfg.key_get(key_id)? {
                Some(rec) => Ok(rshell_proto::data_dir()
                    .join("keys")
                    .join(&rec.file_name)
                    .to_string_lossy()
                    .into_owned()),
                None => Err(RpcError::new(
                    codes::KEY_NOT_FOUND,
                    format!("密钥不存在：{key_id}"),
                )),
            }
        };
        let mut keys = Vec::new();
        if let Some(key_id) = json_string(&auth, "keyId") {
            keys.push(KeyAuth {
                key_path: key_path_for(&key_id)?,
                passphrase,
                cert_path: json_string(&auth, "certPath"),
            });
        }

        let advanced = data.get("advanced").cloned().unwrap_or(Value::Null);
        let proxy = if let Some(px) = advanced.get("proxy").filter(|v| v.is_object()) {
            if let Some(ph) = json_string(px, "host") {
                let pk = json_string(px, "kind")
                    .unwrap_or_else(|| "http".to_string())
                    .to_ascii_lowercase();
                let pp = px.get("port").and_then(|v| v.as_u64()).unwrap_or(0);
                if !(1..=65535).contains(&pp) {
                    return Err(RpcError::invalid("代理端口必须在 1..=65535 之间"));
                }
                Some(ProxyConfig {
                    kind: pk,
                    host: ph,
                    port: pp as u16,
                    username: json_string(px, "username"),
                    password: resolve_secret_ref(
                        px.get("passwordCredentialRef"),
                        px.get("password").and_then(|v| v.as_str()),
                    )?,
                })
            } else {
                None
            }
        } else {
            None
        };

        let mut jump_hops = Vec::new();
        if let Some(hops) = advanced.get("jumpHops").and_then(|v| v.as_array()) {
            for hop in hops {
                let hh =
                    json_string(hop, "host").ok_or_else(|| RpcError::invalid("跳板机缺少 host"))?;
                let hp = hop.get("port").and_then(|v| v.as_u64()).unwrap_or(22);
                if !(1..=65535).contains(&hp) {
                    return Err(RpcError::new(
                        codes::INVALID_PORT,
                        "跳板机端口必须在 1..=65535 之间",
                    ));
                }
                let hu =
                    json_string(hop, "user").ok_or_else(|| RpcError::invalid("跳板机缺少 user"))?;
                let mut hop_raw_methods: Vec<String> = Vec::new();
                if let Some(a) = hop.get("auth") {
                    if let Some(arr) = a.as_array() {
                        hop_raw_methods = arr
                            .iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect();
                    } else if let Some(obj) = a.as_object() {
                        if let Some(arr) = obj.get("methods").and_then(|v| v.as_array()) {
                            hop_raw_methods = arr
                                .iter()
                                .filter_map(|x| x.as_str().map(String::from))
                                .collect();
                        }
                    }
                }
                if hop_raw_methods.is_empty() {
                    if let Some(arr) = hop.get("methods").and_then(|v| v.as_array()) {
                        hop_raw_methods = arr
                            .iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect();
                    }
                }
                let (hop_methods, hop_agent) = map_auth_methods(
                    &hop_raw_methods,
                    &["publickey", "keyboard-interactive", "password"],
                );
                let hop_password = resolve_secret_ref(
                    hop.get("passwordCredentialRef"),
                    hop.get("password").and_then(|v| v.as_str()),
                )?;
                let hop_passphrase = resolve_secret_ref(
                    hop.get("passphraseCredentialRef"),
                    hop.get("keyPassphrase").and_then(|v| v.as_str()),
                )?;
                let hop_key_path = if let Some(kid) = json_string(hop, "keyId").or_else(|| {
                    hop.get("auth")
                        .and_then(|a| a.get("keyId"))
                        .and_then(|v| v.as_str())
                        .map(String::from)
                }) {
                    Some(key_path_for(&kid)?)
                } else {
                    json_string(hop, "keyPath")
                };
                let hop_cert = json_string(hop, "certPath").or_else(|| {
                    hop.get("auth")
                        .and_then(|a| a.get("certPath"))
                        .and_then(|v| v.as_str())
                        .map(String::from)
                });
                let hop_use_agent = hop_agent
                    || hop
                        .get("useAgent")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                    || hop_methods.iter().any(|m| m == "agent");
                jump_hops.push(JumpHop {
                    host: hh,
                    port: hp as u16,
                    user: hu,
                    auth: hop_methods,
                    password: hop_password,
                    key_path: hop_key_path,
                    key_passphrase: hop_passphrase,
                    cert_path: hop_cert,
                    use_agent: hop_use_agent,
                });
            }
        }

        let params = SshCreateParams {
            host: host.clone(),
            port: port as u16,
            user: user.clone(),
            auth: auth_methods,
            password,
            keys,
            host_key_policy: HostKeyPolicy::GuiConfirm,
            timeout_ms: Some(timeout_secs * 1000),
            proxy,
            jump_hops,
            use_agent,
            keepalive_secs: Some(keepalive),
            term_type,
            login_commands,
            root_switch,
        };
        Ok((
            CreateSource::Ssh(params),
            Some(host),
            Some(port as u16),
            Some(user),
            Some((cols, rows)),
        ))
    }

    fn make_hostkey_confirmer(&self, conn: &ConnHandle) -> HostKeyConfirmer {
        let core = self.clone();
        let conn = conn.clone();
        Arc::new(move |host, port, key_type, fingerprint, hop_index| {
            let core = core.clone();
            let conn = conn.clone();
            async move {
                let request_id = uuid::Uuid::new_v4().to_string();
                let (tx, rx) = oneshot::channel::<bool>();
                {
                    let mut map = core.inner.hostkey_pending.lock().map_err(|_| {
                        RpcError::new(codes::INTERNAL_ERROR, "hostkey pending poisoned")
                    })?;
                    map.insert(request_id.clone(), (conn.id.clone(), tx));
                }
                let payload = json!({
                    "request_id": request_id,
                    "host": host,
                    "port": port,
                    "key_type": key_type,
                    "fingerprint_sha256": fingerprint,
                    "known": false,
                    "hop_index": hop_index,
                });
                let frame = EventFrame::new("hostkey.confirm", None, payload);
                if conn.event_tx.send(frame).is_err() {
                    if let Ok(mut map) = core.inner.hostkey_pending.lock() {
                        map.remove(&request_id);
                    }
                    return Err(RpcError::new(codes::AUTH_CANCELLED, "客户端连接已关闭"));
                }
                match tokio::time::timeout(AUTH_TIMEOUT, rx).await {
                    Ok(Ok(accepted)) => Ok(accepted),
                    Ok(Err(_)) => Err(RpcError::new(codes::AUTH_CANCELLED, "主机密钥确认已取消")),
                    Err(_) => {
                        if let Ok(mut map) = core.inner.hostkey_pending.lock() {
                            map.remove(&request_id);
                        }
                        Err(RpcError::new(codes::AUTH_TIMEOUT, "等待主机密钥确认超时"))
                    }
                }
            }
            .boxed()
        })
    }

    fn op_hostkey_reply(&self, conn: &ConnHandle, params: Value) -> RpcResult<Value> {
        let request_id = params
            .get("request_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| RpcError::invalid("缺少 request_id"))?
            .to_string();
        let accept = params
            .get("accept")
            .and_then(|v| v.as_bool())
            .ok_or_else(|| RpcError::invalid("缺少 accept 布尔值"))?;
        let entry = self
            .inner
            .hostkey_pending
            .lock()
            .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "hostkey pending poisoned"))?
            .remove(&request_id);
        let Some((cid, tx)) = entry else {
            return Err(RpcError::invalid("主机密钥确认请求不存在或已过期"));
        };
        if cid != conn.id {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "无权回应其他连接的主机密钥确认",
            ));
        }
        let _ = tx.send(accept);
        Ok(json!({"accepted": true}))
    }
}

fn target_param(params: &Value) -> RpcResult<String> {
    let v = params
        .get("session_id")
        .or_else(|| params.get("target"))
        .or_else(|| params.get("name"))
        .or_else(|| params.get("id"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| RpcError::invalid("缺少目标会话 session_id/name"))?;
    let t = v.trim();
    if t.is_empty() {
        return Err(RpcError::invalid("目标会话不能为空"));
    }
    Ok(t.to_string())
}

impl Core {
    async fn dispatch(self: &Core, conn: &ConnHandle, op: &str, params: Value) -> RpcResult<Value> {
        tracing::debug!(op, conn = %conn.id, kind = %conn.client_kind, "request");
        if let Some(res) = self.op_config_family(conn, op, params.clone()).await {
            return res;
        }
        if let Some(res) = self.op_keys_family(conn, op, params.clone()).await {
            return res;
        }
        if let Some(res) = self.op_m3_family(conn, op, params.clone()).await {
            return res;
        }
        match op {
            "daemon.status" | "daemon.ping" => Ok(self.op_daemon_status()),
            "ui.show_session" => self.op_ui_show(conn, params).await,
            "ui.observer_opened" => {
                if !conn.is_observer() {
                    return Err(RpcError::new(
                        codes::PERMISSION_DENIED,
                        "只有观察窗口连接可以上报观察窗口状态",
                    ));
                }
                self.inner.observer.observer_opened(&conn.id)
            }
            "ui.observer_closed" => {
                if !conn.is_observer() {
                    return Err(RpcError::new(
                        codes::PERMISSION_DENIED,
                        "只有观察窗口连接可以上报观察窗口状态",
                    ));
                }
                self.inner.observer.observer_closed(&conn.id)
            }
            "daemon.shutdown" | "daemon.stop" => {
                let core = self.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    core.request_shutdown();
                });
                Ok(json!({"ok": true}))
            }
            "auth.answer" => self.op_auth_answer(params),
            "auth.cancel" => self.op_auth_cancel(params),
            "hostkey.reply" => self.op_hostkey_reply(conn, params),
            "ui.window_opened" => self.op_ui_window_opened(conn, params),
            "ui.window_closed" => self.op_ui_window_closed(conn, params),
            "ui.window_locate" => self.op_ui_window_locate(conn, params),
            "ui.drag_hover" => self.op_ui_drag_hover(conn, params),
            "ui.drag_drop" => self.op_ui_drag_drop(conn, params),
            "ui.session_move_window" => self.op_ui_session_move_window(conn, params),
            "session.create" => self.op_session_create(conn, params).await,
            "session.list" => self.op_session_list(conn),
            "session.status" => self.op_session_status(conn, params),
            "session.subscribe" | "observer.subscribe" => Err(RpcError::new(
                codes::INTERNAL_ERROR,
                "订阅请求必须经 op_subscribe_respond 处理",
            )),
            "observer.unsubscribe" => self.op_unsubscribe_async(conn, params).await,
            "session.attach" => Err(RpcError::new(
                codes::INTERNAL_ERROR,
                "session.attach 必须经 op_subscribe_respond 处理",
            )),
            "session.input"
            | "session.send"
            | "session.signal"
            | "session.resize"
            | "session.set_encoding"
            | "session.set_ttl"
            | "session.clear_scrollback"
            | "session.capture"
            | "session.kill"
            | "session.close"
            | "shell.query"
            | "zmodem.accept"
            | "zmodem.cancel"
            | "run.exec"
            | "run.start"
            | "wait.run"
            | "wait.pattern"
            | "wait.idle"
            | "wait.exit" => self.op_session_forward_async(conn, op, params).await,
            other => Err(RpcError::new(
                codes::UNKNOWN_OP,
                format!("未知操作：{other}"),
            )),
        }
    }

    async fn op_session_forward_async(
        self: &Core,
        conn: &ConnHandle,
        op: &str,
        params: Value,
    ) -> RpcResult<Value> {
        if conn.is_observer() {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "观察窗口只读，禁止会话操作",
            ));
        }
        if conn.client_kind != "cli" && !conn.is_gui_main() {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "当前连接无权操作会话",
            ));
        }
        let target = target_param(&params)?;
        let handle = self.lookup_session(&target).ok_or_else(|| {
            if conn.is_gui_main() {
                RpcError::new(codes::PERMISSION_DENIED, "会话不存在或无权访问")
            } else {
                session_not_found()
            }
        })?;
        {
            let meta = handle
                .meta
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "meta poisoned"))?;
            if conn.is_cli() {
                if meta.owner.kind != SessionOwnerKind::Cli {
                    return Err(session_not_found());
                }
            } else if meta.owner.kind != SessionOwnerKind::Gui
                || meta.owner.owner_conn_id != conn.conn_num()
            {
                return Err(RpcError::new(
                    codes::PERMISSION_DENIED,
                    "会话不存在或无权访问",
                ));
            }
        }
        if conn.is_gui_main() && (op.starts_with("run.") || op.starts_with("wait.")) {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "run/wait 仅限 Agent 会话",
            ));
        }
        handle.request(op, params).await
    }

    fn close_gui_sessions(
        &self,
        conn: &ConnHandle,
        window_id: Option<&str>,
        reason: rshell_types::ExitReason,
    ) {
        let handles: Vec<SessionHandle> = {
            let Ok(reg) = self.inner.registry.lock() else {
                return;
            };
            reg.sessions
                .values()
                .filter(|h| {
                    let Ok(meta) = h.meta.lock() else {
                        return false;
                    };
                    meta.owner.kind == SessionOwnerKind::Gui
                        && meta.owner.owner_conn_id == conn.conn_num()
                        && window_id
                            .map(|w| meta.owner.window_id.as_deref() == Some(w))
                            .unwrap_or(true)
                })
                .cloned()
                .collect()
        };
        for h in handles {
            let _ = h.cmd_tx.try_send(SessionCmd::Close {
                reason: reason.clone(),
                exit_code: None,
            });
        }
    }

    fn op_ui_window_opened(&self, conn: &ConnHandle, params: Value) -> RpcResult<Value> {
        if !conn.is_gui_main() {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有 GUI 主窗口连接可以登记窗口",
            ));
        }
        let wid =
            json_string(&params, "window_id").ok_or_else(|| RpcError::invalid("缺少 window_id"))?;
        if wid == "observer" {
            return Err(RpcError::invalid("window_id 不能为 observer"));
        }
        {
            let mut wins = self
                .inner
                .gui_windows
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "windows poisoned"))?;
            if let Some(owner) = wins.get(&wid) {
                if owner != &conn.id {
                    return Err(RpcError::new(
                        codes::ALREADY_EXISTS,
                        "window_id 已被其他连接登记",
                    ));
                }
            } else {
                wins.insert(wid.clone(), conn.id.clone());
            }
        }
        let hwnd = json_string(&params, "hwnd").unwrap_or_default();
        if let Ok(mut hwnds) = self.inner.gui_hwnds.lock() {
            hwnds.retain(|_, w| w != &wid);
            if !hwnd.is_empty() && hwnd != "0" {
                hwnds.insert(hwnd, wid.clone());
            }
        }
        let owned: Vec<SessionInfo> = {
            let reg = self
                .inner
                .registry
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "registry poisoned"))?;
            reg.sessions
                .values()
                .filter_map(|h| {
                    let meta = h.meta.lock().ok()?;
                    if meta.owner.kind == SessionOwnerKind::Gui
                        && meta.owner.owner_conn_id == conn.conn_num()
                        && meta.owner.window_id.as_deref() == Some(wid.as_str())
                    {
                        Some(meta.to_info(true))
                    } else {
                        None
                    }
                })
                .collect()
        };
        Ok(json!({"window_id": wid, "owned_sessions": owned}))
    }

    fn op_ui_window_closed(&self, conn: &ConnHandle, params: Value) -> RpcResult<Value> {
        if !conn.is_gui_main() {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有 GUI 主窗口连接可以注销窗口",
            ));
        }
        let wid =
            json_string(&params, "window_id").ok_or_else(|| RpcError::invalid("缺少 window_id"))?;
        {
            let mut wins = self
                .inner
                .gui_windows
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "windows poisoned"))?;
            if let Some(owner) = wins.get(&wid) {
                if owner != &conn.id {
                    return Err(RpcError::new(
                        codes::PERMISSION_DENIED,
                        "无权注销其他连接的窗口",
                    ));
                }
                wins.remove(&wid);
            }
        }
        if let Ok(mut hwnds) = self.inner.gui_hwnds.lock() {
            hwnds.retain(|_, w| w != &wid);
        }
        self.close_gui_sessions(conn, Some(wid.as_str()), rshell_types::ExitReason::UserKill);
        Ok(json!({"closed": true}))
    }

    fn op_ui_window_locate(&self, conn: &ConnHandle, params: Value) -> RpcResult<Value> {
        if !conn.is_gui_main() {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有 GUI 主窗口连接可以定位窗口",
            ));
        }
        let hwnd = json_string(&params, "hwnd").unwrap_or_default();
        let wid = if hwnd.is_empty() || hwnd == "0" {
            None
        } else {
            self.inner
                .gui_hwnds
                .lock()
                .ok()
                .and_then(|h| h.get(&hwnd).cloned())
                .filter(|w| {
                    self.inner
                        .gui_windows
                        .lock()
                        .map(|wins| wins.contains_key(w))
                        .unwrap_or(false)
                })
        };
        let is_self = match &wid {
            Some(w) => {
                let own = conn.window_id.as_deref() == Some(w.as_str());
                let owned = self
                    .inner
                    .gui_windows
                    .lock()
                    .ok()
                    .and_then(|wins| wins.get(w).cloned())
                    .map(|cid| cid == conn.id)
                    .unwrap_or(false);
                own || owned
            }
            None => false,
        };
        Ok(json!({"window_id": wid, "is_self": is_self}))
    }

    fn op_ui_drag_hover(&self, conn: &ConnHandle, params: Value) -> RpcResult<Value> {
        if !conn.is_gui_main() {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有 GUI 主窗口连接可以发送拖拽悬停",
            ));
        }
        let target_wid = json_string(&params, "target_window_id")
            .ok_or_else(|| RpcError::invalid("缺少 target_window_id"))?;
        let own_wid = conn.window_id.clone().unwrap_or_default();
        let source_wid =
            json_string(&params, "source_window_id").unwrap_or_else(|| own_wid.clone());
        if !own_wid.is_empty() && source_wid != own_wid {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "source_window_id 与当前连接不匹配",
            ));
        }
        let target_conn = {
            let wins = self
                .inner
                .gui_windows
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "windows poisoned"))?;
            wins.get(&target_wid).cloned()
        }
        .ok_or_else(|| RpcError::invalid("target_window_id 未登记"))?;
        let session_id = json_string(&params, "session_id").unwrap_or_default();
        let x = params.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let y = params.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let active = params
            .get("active")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let payload = json!({
            "source_window_id": source_wid,
            "session_id": session_id,
            "x": x,
            "y": y,
            "active": active,
        });
        self.inner
            .observer
            .send_to_gui(&target_conn, EventFrame::new("ui.drag_over", None, payload));
        Ok(json!({"ok": true}))
    }

    fn op_ui_drag_drop(&self, conn: &ConnHandle, params: Value) -> RpcResult<Value> {
        if !conn.is_gui_main() {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有 GUI 主窗口连接可以发送跨窗口放置",
            ));
        }
        let target_wid = json_string(&params, "target_window_id")
            .ok_or_else(|| RpcError::invalid("缺少 target_window_id"))?;
        let own_wid = conn.window_id.clone().unwrap_or_default();
        let source_wid =
            json_string(&params, "source_window_id").unwrap_or_else(|| own_wid.clone());
        if !own_wid.is_empty() && source_wid != own_wid {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "source_window_id 与当前连接不匹配",
            ));
        }
        let target_conn = {
            let wins = self
                .inner
                .gui_windows
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "windows poisoned"))?;
            wins.get(&target_wid).cloned()
        }
        .ok_or_else(|| RpcError::invalid("target_window_id 未登记"))?;
        let session_id = json_string(&params, "session_id")
            .ok_or_else(|| RpcError::invalid("缺少 session_id"))?;
        {
            let handle = self
                .lookup_session(&session_id)
                .ok_or_else(session_not_found)?;
            let meta = handle
                .meta
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "meta poisoned"))?;
            if meta.owner.kind != SessionOwnerKind::Gui
                || meta.owner.owner_conn_id != conn.conn_num()
            {
                return Err(RpcError::new(codes::PERMISSION_DENIED, "无权拖拽该会话"));
            }
        }
        let x = params.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let y = params.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let payload = json!({
            "source_window_id": source_wid,
            "session_id": session_id,
            "x": x,
            "y": y,
        });
        self.inner
            .observer
            .send_to_gui(&target_conn, EventFrame::new("ui.drag_drop", None, payload));
        Ok(json!({"ok": true}))
    }

    fn op_ui_session_move_window(&self, conn: &ConnHandle, params: Value) -> RpcResult<Value> {
        if !conn.is_gui_main() {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有 GUI 主窗口连接可以迁移会话",
            ));
        }
        let target = target_param(&params)?;
        let target_wid = json_string(&params, "target_window_id")
            .ok_or_else(|| RpcError::invalid("缺少 target_window_id"))?;
        if target_wid == "observer" {
            return Err(RpcError::invalid("target_window_id 不能为 observer"));
        }
        // 每个主窗口是独立 GUI 进程/连接：允许把当前连接拥有的会话迁移到
        // 任意已登记的 GUI 主窗口，也允许目标窗口主动认领会话。
        let target_conn_id = {
            let wins = self
                .inner
                .gui_windows
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "windows poisoned"))?;
            wins.get(&target_wid).cloned()
        }
        .ok_or_else(|| RpcError::invalid("target_window_id 未登记"))?;
        let target_conn_num = target_conn_id
            .trim_start_matches('c')
            .parse::<u64>()
            .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "无效的目标连接标识"))?;
        let caller_is_target = conn.window_id.as_deref() == Some(target_wid.as_str());
        let handle = self.lookup_session(&target).ok_or_else(session_not_found)?;
        let old_owner_conn_id;
        let (old_window_id, info) = {
            let mut meta = handle
                .meta
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "meta poisoned"))?;
            if meta.owner.kind != SessionOwnerKind::Gui {
                return Err(RpcError::new(codes::PERMISSION_DENIED, "只能迁移用户会话"));
            }
            let caller_is_owner = meta.owner.owner_conn_id == conn.conn_num();
            if !caller_is_owner && !caller_is_target {
                return Err(RpcError::new(codes::PERMISSION_DENIED, "无权迁移该会话"));
            }
            old_owner_conn_id = meta.owner.owner_conn_id;
            let old_window_id = meta.owner.window_id.clone().unwrap_or_default();
            meta.owner.owner_conn_id = Some(target_conn_num);
            meta.owner.window_id = Some(target_wid.clone());
            (old_window_id, meta.to_info(true))
        };
        // 通知原窗口移除标签；已建立的旧订阅由旧窗口随后自行退订。
        let moved = EventFrame::new(
            "ui.session_moved",
            None,
            json!({
                "session_id": target,
                "from_window_id": old_window_id,
                "target_window_id": target_wid,
            }),
        );
        if let Some(old_conn) = old_owner_conn_id {
            self.inner
                .observer
                .send_to_gui(&format!("c{}", old_conn), moved);
        }
        Ok(json!({"moved": true, "window_id": target_wid, "session": info}))
    }

    async fn op_subscribe_respond(
        self: &Core,
        conn: &ConnHandle,
        req_id: u64,
        op: &str,
        params: Value,
    ) {
        let mode = match op {
            "observer.subscribe" => 1u8,
            "session.attach" => 2u8,
            _ => 0u8,
        };
        match self.subscribe_inner(conn, params, mode).await {
            Ok((sub_id, target, handle)) => {
                conn.send_response(&Response::ok(req_id, json!({"sub_id": sub_id})));
                if let Ok(mut subs) = conn.subs.lock() {
                    subs.insert(sub_id, target);
                }
                let _ = handle
                    .cmd_tx
                    .send(SessionCmd::ActivateSubscription { sub_id })
                    .await;
            }
            Err(e) => {
                conn.send_response(&Response::err(req_id, e));
            }
        }
    }

    async fn subscribe_inner(
        self: &Core,
        conn: &ConnHandle,
        params: Value,
        mode: u8,
    ) -> RpcResult<(u64, String, SessionHandle)> {
        let observer = mode == 1;
        let attach = mode == 2;
        if attach {
            if !conn.is_gui_main() {
                return Err(RpcError::new(
                    codes::PERMISSION_DENIED,
                    "只有 GUI 主窗口连接可以 attach 用户会话",
                ));
            }
        } else if observer {
            if !conn.is_gui() {
                return Err(RpcError::new(
                    codes::PERMISSION_DENIED,
                    "只有 GUI 连接可以观察会话",
                ));
            }
        } else if !conn.is_cli() {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有 CLI 连接可以订阅控制流",
            ));
        }
        let target = target_param(&params)?;
        let include_scrollback = if attach {
            true
        } else {
            params
                .get("include_scrollback")
                .and_then(|v| v.as_bool())
                .unwrap_or(observer)
        };
        let handle = self.lookup_session(&target).ok_or_else(|| {
            if observer || attach {
                RpcError::new(codes::PERMISSION_DENIED, "会话不存在或无权访问")
            } else {
                session_not_found()
            }
        })?;
        {
            let meta = handle
                .meta
                .lock()
                .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "meta poisoned"))?;
            if attach {
                let wid = json_string(&params, "window_id")
                    .or_else(|| conn.window_id.clone())
                    .unwrap_or_default();
                if meta.owner.kind != SessionOwnerKind::Gui
                    || meta.owner.owner_conn_id != conn.conn_num()
                    || meta.owner.window_id.as_deref() != Some(wid.as_str())
                {
                    return Err(RpcError::new(
                        codes::PERMISSION_DENIED,
                        "无权 attach 该会话或窗口不匹配",
                    ));
                }
                let registered = self
                    .inner
                    .gui_windows
                    .lock()
                    .map(|w| w.get(&wid).map(|c| c == &conn.id).unwrap_or(false))
                    .unwrap_or(false);
                if !registered {
                    return Err(RpcError::new(codes::PERMISSION_DENIED, "window_id 未登记"));
                }
            } else if meta.owner.kind != SessionOwnerKind::Cli {
                return Err(if observer {
                    RpcError::new(codes::PERMISSION_DENIED, "无权访问该会话")
                } else {
                    session_not_found()
                });
            }
        }
        let sub_id = conn.sub_seq.fetch_add(1, Ordering::SeqCst);
        let bytes = Arc::new(AtomicUsize::new(0));
        let events = Arc::new(AtomicUsize::new(0));
        if let Ok(mut map) = conn.counters.lock() {
            map.insert(sub_id, (bytes.clone(), events.clone()));
        }
        let sink = SubscriberSink {
            sub_id,
            tx: conn.event_tx.clone(),
            queued_bytes: bytes,
            queued_events: events,
        };
        let (tx, rx) = oneshot::channel();
        if handle
            .cmd_tx
            .send(SessionCmd::Subscribe {
                include_scrollback,
                sub_id,
                sink,
                reply: tx,
            })
            .await
            .is_err()
        {
            if let Ok(mut map) = conn.counters.lock() {
                map.remove(&sub_id);
            }
            return Err(session_not_found());
        }
        match rx.await {
            Ok(Ok(_)) => Ok((sub_id, target, handle)),
            Ok(Err(e)) => {
                if let Ok(mut map) = conn.counters.lock() {
                    map.remove(&sub_id);
                }
                Err(e)
            }
            Err(_) => {
                if let Ok(mut map) = conn.counters.lock() {
                    map.remove(&sub_id);
                }
                Err(session_not_found())
            }
        }
    }

    async fn op_unsubscribe_async(
        self: &Core,
        conn: &ConnHandle,
        params: Value,
    ) -> RpcResult<Value> {
        if !conn.is_gui() {
            return Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有 GUI 连接可以取消观察订阅",
            ));
        }
        let sub_id = params
            .get("sub_id")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| RpcError::invalid("缺少 sub_id"))?;
        let target = match conn.subs.lock() {
            Ok(mut m) => m.remove(&sub_id),
            Err(_) => None,
        };
        let Some(target) = target else {
            return Ok(json!({"unsubscribed": false}));
        };
        if let Ok(mut map) = conn.counters.lock() {
            map.remove(&sub_id);
        }
        if let Some(handle) = self.lookup_session(&target) {
            let (tx, rx) = oneshot::channel();
            if handle
                .cmd_tx
                .send(SessionCmd::Unsubscribe { sub_id, reply: tx })
                .await
                .is_ok()
            {
                let _ = rx.await;
            }
        }
        Ok(json!({"unsubscribed": true}))
    }
}

struct BrokerImpl {
    conn: ConnHandle,
    pending: Arc<Mutex<HashMap<String, (String, oneshot::Sender<AuthReply>)>>>,
}

impl PromptBroker for BrokerImpl {
    fn ask(
        &self,
        request: PromptRequest,
    ) -> futures::future::BoxFuture<'static, RpcResult<Vec<String>>> {
        let event_tx = self.conn.event_tx.clone();
        let conn_id = self.conn.id.clone();
        let pending = self.pending.clone();
        async move {
            let request_id = uuid::Uuid::new_v4().to_string();
            let (tx, rx) = oneshot::channel::<AuthReply>();
            {
                let mut map = pending
                    .lock()
                    .map_err(|_| RpcError::new(codes::INTERNAL_ERROR, "auth pending poisoned"))?;
                map.insert(request_id.clone(), (conn_id, tx));
            }
            let payload: AuthPromptPayload = prompt_payload(request_id.clone(), &request);
            let frame = EventFrame::new(
                "auth.prompt",
                None,
                serde_json::to_value(payload)
                    .map_err(|e| RpcError::new(codes::INTERNAL_ERROR, e.to_string()))?,
            );
            if event_tx.send(frame).is_err() {
                if let Ok(mut map) = pending.lock() {
                    map.remove(&request_id);
                }
                return Err(RpcError::new(codes::AUTH_CANCELLED, "客户端连接已关闭"));
            }
            match tokio::time::timeout(AUTH_TIMEOUT, rx).await {
                Ok(Ok(AuthReply::Answers(a))) => Ok(a),
                Ok(Ok(AuthReply::Cancel)) => {
                    Err(RpcError::new(codes::AUTH_CANCELLED, "用户取消认证"))
                }
                Ok(Err(_)) => Err(RpcError::new(codes::AUTH_CANCELLED, "认证请求已取消")),
                Err(_) => {
                    if let Ok(mut map) = pending.lock() {
                        map.remove(&request_id);
                    }
                    Err(RpcError::new(codes::AUTH_TIMEOUT, "等待认证输入超时"))
                }
            }
        }
        .boxed()
    }
}

// Keep a few imported types referenced for future milestones / docs links.
#[allow(dead_code)]
fn _keep_types(
    _: Option<ShadowTerminal>,
    _: Option<HostKeyPolicy>,
    _: Option<PromptItem>,
    _: Option<Request>,
) {
}
