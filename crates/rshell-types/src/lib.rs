//! Shared data types and error codes for RShell.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROTOCOL_VERSION: u32 = 1;
pub const DEFAULT_COLS: u16 = 120;
pub const DEFAULT_ROWS: u16 = 30;
pub const DEFAULT_TTL_SECONDS: u64 = 3600;
pub const MIN_TTL_SECONDS: u64 = 60;
pub const MAX_TTL_SECONDS: u64 = 7 * 24 * 3600;
pub const MAX_SESSIONS: usize = 64;
pub const MAX_SHELL_DIM: u16 = 1000;
pub const FRAME_LIMIT: usize = 16 * 1024 * 1024;
pub const CAPTURE_LIMIT: usize = 4 * 1024 * 1024;
pub const RUN_CAPTURE_LIMIT: usize = 8 * 1024 * 1024;

/// Structured RPC error. `code` is from the stable error code table in DESIGN docs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RpcError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl RpcError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(codes::INVALID_ARGUMENT, message)
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for RpcError {}

pub type RpcResult<T> = Result<T, RpcError>;

/// Stable error codes (see docs/design/12-packaging-nfr-testing.md §12.7).
pub mod codes {
    pub const AGENT_UNAVAILABLE: &str = "AGENT_UNAVAILABLE";
    pub const ALREADY_EXISTS: &str = "ALREADY_EXISTS";
    pub const AUTH_CANCELLED: &str = "AUTH_CANCELLED";
    pub const AUTH_FAILED: &str = "AUTH_FAILED";
    pub const AUTH_INTERACTIVE_REQUIRED: &str = "AUTH_INTERACTIVE_REQUIRED";
    pub const AUTH_TIMEOUT: &str = "AUTH_TIMEOUT";
    pub const CONFIG_ERROR: &str = "CONFIG_ERROR";
    pub const CONNECTION_REFUSED: &str = "CONNECTION_REFUSED";
    pub const CONNECT_FAILED: &str = "CONNECT_FAILED";
    pub const CREDENTIAL_ERROR: &str = "CREDENTIAL_ERROR";
    pub const CREDENTIAL_REENTRY_REQUIRED: &str = "CREDENTIAL_REENTRY_REQUIRED";
    pub const CREDENTIAL_TOO_LARGE: &str = "CREDENTIAL_TOO_LARGE";
    pub const DAEMON_START_FAILED: &str = "DAEMON_START_FAILED";
    pub const DAEMON_UNAVAILABLE: &str = "DAEMON_UNAVAILABLE";
    pub const DNS_FAILED: &str = "DNS_FAILED";
    pub const ENCODING_UNREPRESENTABLE: &str = "ENCODING_UNREPRESENTABLE";
    pub const FILE_IO_ERROR: &str = "FILE_IO_ERROR";
    pub const FWD_BIND_FAILED: &str = "FWD_BIND_FAILED";
    pub const FWD_LOCAL_DISPLAY_FAILED: &str = "FWD_LOCAL_DISPLAY_FAILED";
    pub const FWD_REMOTE_REJECTED: &str = "FWD_REMOTE_REJECTED";
    pub const FWD_SOCKS_AUTH_CONFIG: &str = "FWD_SOCKS_AUTH_CONFIG";
    pub const FWD_X11_UNAVAILABLE: &str = "FWD_X11_UNAVAILABLE";
    pub const GUI_UNAVAILABLE: &str = "GUI_UNAVAILABLE";
    pub const HOST_KEY_CHANGED: &str = "HOST_KEY_CHANGED";
    pub const HOST_KEY_REVOKED: &str = "HOST_KEY_REVOKED";
    pub const HOST_KEY_UNKNOWN: &str = "HOST_KEY_UNKNOWN";
    pub const IMPORT_BUSY: &str = "IMPORT_BUSY";
    pub const INTERNAL_ERROR: &str = "INTERNAL_ERROR";
    pub const INVALID_ARGUMENT: &str = "INVALID_ARGUMENT";
    pub const INVALID_PATH: &str = "INVALID_PATH";
    pub const INVALID_PORT: &str = "INVALID_PORT";
    pub const KEY_ERROR: &str = "KEY_ERROR";
    pub const KEY_NOT_FOUND: &str = "KEY_NOT_FOUND";
    pub const KEY_PARSE_ERROR: &str = "KEY_PARSE_ERROR";
    pub const KEY_PASSPHRASE_INVALID: &str = "KEY_PASSPHRASE_INVALID";
    pub const KEY_PASSPHRASE_REQUIRED: &str = "KEY_PASSPHRASE_REQUIRED";
    pub const KEY_SELECT_REQUIRED: &str = "KEY_SELECT_REQUIRED";
    pub const KEY_UNSUPPORTED_FORMAT: &str = "KEY_UNSUPPORTED_FORMAT";
    pub const LOCAL_SHELL_UNAVAILABLE: &str = "LOCAL_SHELL_UNAVAILABLE";
    pub const LOCK_NO_MASTER_PASSWORD: &str = "LOCK_NO_MASTER_PASSWORD";
    pub const LOCK_RATE_LIMITED: &str = "LOCK_RATE_LIMITED";
    pub const LOGGING_NOT_SUPPORTED: &str = "LOGGING_NOT_SUPPORTED";
    pub const LOG_OPEN_FAILED: &str = "LOG_OPEN_FAILED";
    pub const LOG_OVERFLOW: &str = "LOG_OVERFLOW";
    pub const LOG_WRITE_FAILED: &str = "LOG_WRITE_FAILED";
    pub const MISSING_HOST: &str = "MISSING_HOST";
    pub const PARSE_ERROR: &str = "PARSE_ERROR";
    pub const PARTIAL_IMPORT: &str = "PARTIAL_IMPORT";
    pub const PERMISSION_DENIED: &str = "PERMISSION_DENIED";
    pub const PROTOCOL_ERROR: &str = "PROTOCOL_ERROR";
    pub const PROXY_FAILED: &str = "PROXY_FAILED";
    pub const RESOURCE_LIMIT: &str = "RESOURCE_LIMIT";
    pub const SESSION_BUSY: &str = "SESSION_BUSY";
    pub const SESSION_CLOSED: &str = "SESSION_CLOSED";
    pub const SESSION_GONE: &str = "SESSION_GONE";
    pub const SESSION_NOT_FOUND: &str = "SESSION_NOT_FOUND";
    pub const SFTP_CONFLICT: &str = "SFTP_CONFLICT";
    pub const SFTP_EXTERNAL_MODIFIED: &str = "SFTP_EXTERNAL_MODIFIED";
    pub const SFTP_IO_ERROR: &str = "SFTP_IO_ERROR";
    pub const SFTP_NOT_AVAILABLE: &str = "SFTP_NOT_AVAILABLE";
    pub const SFTP_NOT_FOUND: &str = "SFTP_NOT_FOUND";
    pub const SFTP_PERMISSION_DENIED: &str = "SFTP_PERMISSION_DENIED";
    pub const SFTP_UNSUPPORTED: &str = "SFTP_UNSUPPORTED";
    pub const TIMEOUT: &str = "TIMEOUT";
    pub const UNKNOWN_OP: &str = "UNKNOWN_OP";
    pub const UNSUPPORTED: &str = "UNSUPPORTED";
    pub const UNSUPPORTED_AUTH_METHOD: &str = "UNSUPPORTED_AUTH_METHOD";
    pub const UNSUPPORTED_ENCODING: &str = "UNSUPPORTED_ENCODING";
    pub const UNSUPPORTED_FORWARD: &str = "UNSUPPORTED_FORWARD";
    pub const UNSUPPORTED_PROTOCOL: &str = "UNSUPPORTED_PROTOCOL";
    pub const WAIT_TIMEOUT: &str = "WAIT_TIMEOUT";
    pub const ZMODEM_NOT_PENDING: &str = "ZMODEM_NOT_PENDING";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SessionOwnerKind {
    #[default]
    Cli,
    Gui,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionOwner {
    pub kind: SessionOwnerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_conn_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<String>,
}

impl Default for SessionOwner {
    fn default() -> Self {
        Self {
            kind: SessionOwnerKind::Cli,
            owner_conn_id: None,
            window_id: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    #[default]
    Active,
    Disconnecting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitReason {
    UserKill,
    IdleTimeout,
    SshDisconnected,
    LocalExit,
    DaemonShutdown,
    GuiDisconnected,
}

impl ExitReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            ExitReason::UserKill => "user_kill",
            ExitReason::IdleTimeout => "idle_timeout",
            ExitReason::SshDisconnected => "ssh_disconnected",
            ExitReason::LocalExit => "local_exit",
            ExitReason::DaemonShutdown => "daemon_shutdown",
            ExitReason::GuiDisconnected => "gui_disconnected",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShellKind {
    Bash,
    Zsh,
    Sh,
    Ksh,
    PowerShell,
    Cmd,
    Wsl,
    #[default]
    Unknown,
}

impl ShellKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ShellKind::Bash => "bash",
            ShellKind::Zsh => "zsh",
            ShellKind::Sh => "sh",
            ShellKind::Ksh => "ksh",
            ShellKind::PowerShell => "powershell",
            ShellKind::Cmd => "cmd",
            ShellKind::Wsl => "wsl",
            ShellKind::Unknown => "auto",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "bash" => Some(ShellKind::Bash),
            "zsh" => Some(ShellKind::Zsh),
            "sh" => Some(ShellKind::Sh),
            "ksh" => Some(ShellKind::Ksh),
            "powershell" | "pwsh" => Some(ShellKind::PowerShell),
            "cmd" | "cmd.exe" => Some(ShellKind::Cmd),
            "wsl" => Some(ShellKind::Wsl),
            "unknown" | "auto" => Some(ShellKind::Unknown),
            _ => None,
        }
    }

    pub fn is_posix(&self) -> bool {
        matches!(
            self,
            ShellKind::Bash | ShellKind::Zsh | ShellKind::Sh | ShellKind::Ksh | ShellKind::Wsl
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LocalShellSpec {
    #[default]
    Auto,
    #[serde(rename = "powershell", alias = "power_shell")]
    PowerShell,
    Cmd,
    Wsl {
        #[serde(default)]
        distro: Option<String>,
    },
    Custom(String),
}

impl LocalShellSpec {
    pub fn label(&self) -> String {
        match self {
            LocalShellSpec::Auto => "auto".into(),
            LocalShellSpec::PowerShell => "powershell".into(),
            LocalShellSpec::Cmd => "cmd".into(),
            LocalShellSpec::Wsl { distro } => match distro {
                Some(d) => format!("wsl:{d}"),
                None => "wsl".into(),
            },
            LocalShellSpec::Custom(p) => p.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HostKeyPolicy {
    #[default]
    Strict,
    AcceptNew,
    GuiConfirm,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermSize {
    pub cols: u16,
    pub rows: u16,
}

impl TermSize {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self { cols, rows }
    }
}

impl Default for TermSize {
    fn default() -> Self {
        Self {
            cols: DEFAULT_COLS,
            rows: DEFAULT_ROWS,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct KeyAuth {
    pub key_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyConfig {
    /// `http`, `socks4`, `socks5` (or `socks`)
    pub kind: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JumpHop {
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub user: String,
    #[serde(default)]
    pub auth: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_passphrase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert_path: Option<String>,
    #[serde(default)]
    pub use_agent: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RootSwitchConfig {
    /// `su` or `sudo su`
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

impl std::fmt::Debug for RootSwitchConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RootSwitchConfig")
            .field("method", &self.method)
            .field("password", &self.password.as_ref().map(|_| "***"))
            .finish()
    }
}

impl Drop for RootSwitchConfig {
    fn drop(&mut self) {
        if let Some(password) = self.password.as_mut() {
            zeroize::Zeroize::zeroize(password);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SshCreateParams {
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    pub user: String,
    #[serde(default)]
    pub auth: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<KeyAuth>,
    #[serde(default)]
    pub host_key_policy: HostKeyPolicy,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<ProxyConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jump_hops: Vec<JumpHop>,
    #[serde(default)]
    pub use_agent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keepalive_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub term_type: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub login_commands: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_switch: Option<RootSwitchConfig>,
}

fn default_port() -> u16 {
    22
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalCreateParams {
    #[serde(default)]
    pub shell: LocalShellSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionCreateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshCreateParams>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<LocalCreateParams>,
    #[serde(default)]
    pub cols: u16,
    #[serde(default)]
    pub rows: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<u64>,
    #[serde(default)]
    pub show: Option<bool>,
    /// Optional shell adapter override (`bash`, `zsh`, `sh`, `ksh`, `powershell`, `cmd`, `auto`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// GUI profile id (resolved by daemon against SQLite/CredMan).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    /// Extra client-supplied context for GUI sessions (e.g. security prompts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<String>,
    /// Initial terminal encoding (profile/session level).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<String>,
}

impl SessionCreateParams {
    pub fn size(&self) -> TermSize {
        let cols = if self.cols == 0 {
            DEFAULT_COLS
        } else {
            self.cols
        };
        let rows = if self.rows == 0 {
            DEFAULT_ROWS
        } else {
            self.rows
        };
        TermSize::new(cols, rows)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionCreateResult {
    pub session_id: String,
    pub name: Option<String>,
    pub status: String,
    pub local: bool,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub shell: String,
    pub cols: u16,
    pub rows: u16,
    pub ttl_seconds: u64,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_shell: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub session_id: String,
    pub name: Option<String>,
    pub state: String,
    pub shell: String,
    pub local: bool,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub cols: u16,
    pub rows: u16,
    pub last_activity: String,
    pub ttl_seconds: u64,
    pub idle_remaining_seconds: u64,
    pub created_at: String,
    pub busy: bool,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Completed,
    Timeout,
    Closed,
}

impl RunStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            RunStatus::Completed => "completed",
            RunStatus::Timeout => "timeout",
            RunStatus::Closed => "closed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunResult {
    pub session_id: String,
    pub run_id: String,
    pub status: RunStatus,
    pub exit_code: Option<i32>,
    pub output: String,
    pub truncated: bool,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthPromptPayload {
    pub request_id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hop_index: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub echo: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompts: Option<Vec<PromptItem>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptItem {
    pub label: String,
    pub echo: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostkeyConfirmPayload {
    pub request_id: String,
    pub host: String,
    pub port: u16,
    pub key_type: String,
    pub fingerprint_sha256: String,
    pub known: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hop_index: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownHostKey {
    pub key_type: String,
    pub public_key: String,
    pub fingerprint_sha256: String,
}

/// Aggregate of observable terminal metadata used in status/query.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ShellQueryResult {
    pub shell: String,
    pub ready: bool,
    pub busy: bool,
    pub current_run: Option<String>,
    pub cwd: Option<String>,
    pub prompt: Option<String>,
    pub prompt_confidence: String,
    pub last_exit_code: Option<i32>,
    pub cols: u16,
    pub rows: u16,
    pub size: TermSize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_display_and_serialization() {
        let e = RpcError::new(codes::SESSION_NOT_FOUND, "missing")
            .with_details(serde_json::json!({"id": 1}));
        assert_eq!(e.code, "SESSION_NOT_FOUND");
        assert!(e.to_string().contains("SESSION_NOT_FOUND"));
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.contains("\"details\""));
        let e2: RpcError = serde_json::from_str(&s).unwrap();
        assert_eq!(e, e2);
    }

    #[test]
    fn shell_kind_roundtrip() {
        for (s, k) in [
            ("bash", ShellKind::Bash),
            ("zsh", ShellKind::Zsh),
            ("sh", ShellKind::Sh),
            ("ksh", ShellKind::Ksh),
            ("powershell", ShellKind::PowerShell),
            ("cmd", ShellKind::Cmd),
            ("wsl", ShellKind::Wsl),
            ("auto", ShellKind::Unknown),
        ] {
            assert_eq!(ShellKind::parse(s), Some(k));
            assert_eq!(k.as_str(), s);
        }
        assert_eq!(ShellKind::parse("nope"), None);
        assert!(ShellKind::Bash.is_posix());
        assert!(ShellKind::Wsl.is_posix());
        assert!(!ShellKind::Cmd.is_posix());
    }

    #[test]
    fn create_params_defaults() {
        let p = SessionCreateParams {
            name: None,
            ssh: None,
            local: Some(LocalCreateParams {
                shell: LocalShellSpec::Auto,
                cwd: None,
            }),
            cols: 0,
            rows: 0,
            ttl_seconds: None,
            show: None,
            shell: None,
            profile_id: None,
            window_id: None,
            encoding: None,
        };
        assert_eq!(p.size(), TermSize::new(DEFAULT_COLS, DEFAULT_ROWS));
        assert_eq!(p.ttl_seconds.unwrap_or(DEFAULT_TTL_SECONDS), 3600);
        assert_eq!(
            LocalShellSpec::Wsl {
                distro: Some("Ubuntu".into())
            }
            .label(),
            "wsl:Ubuntu"
        );
        assert_eq!(LocalShellSpec::Wsl { distro: None }.label(), "wsl");
    }

    #[test]
    fn exit_reason_strings() {
        assert_eq!(ExitReason::IdleTimeout.as_str(), "idle_timeout");
        assert_eq!(ExitReason::GuiDisconnected.as_str(), "gui_disconnected");
        assert_eq!(RunStatus::Timeout.as_str(), "timeout");
    }

    #[test]
    fn root_switch_config_redacts_debug() {
        let cfg = RootSwitchConfig {
            method: "sudo su".into(),
            password: Some("canary-root-secret".into()),
        };
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("canary-root-secret"));
        assert!(dbg.contains("***"));
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(json.contains("canary-root-secret"));
    }
}
