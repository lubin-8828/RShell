//! Local IPC protocol: JSON Lines over a per-user Windows Named Pipe.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use rshell_types::{codes, RpcError, RpcResult, FRAME_LIMIT, PROTOCOL_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, Mutex};

pub const PIPE_PREFIX: &str = "rshell";
pub const PIPE_VERSION: &str = "v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub v: u32,
    pub id: u64,
    pub token: String,
    pub op: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub v: u32,
    pub id: u64,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl Response {
    pub fn ok(id: u64, result: Value) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id,
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: u64, error: RpcError) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id,
            ok: false,
            result: None,
            error: Some(error),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventFrame {
    pub v: u32,
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_id: Option<u64>,
    pub payload: Value,
}

impl EventFrame {
    pub fn new(event: impl Into<String>, sub_id: Option<u64>, payload: Value) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            event: event.into(),
            sub_id,
            payload,
        }
    }
}

pub fn encode_line<T: Serialize>(value: &T) -> RpcResult<String> {
    serde_json::to_string(value)
        .map_err(|e| RpcError::new(codes::INTERNAL_ERROR, format!("serialize frame: {e}")))
}

pub fn parse_request_line(line: &str) -> RpcResult<Request> {
    if line.len() > FRAME_LIMIT {
        return Err(RpcError::new(
            codes::PROTOCOL_ERROR,
            "frame exceeds 16 MiB limit",
        ));
    }
    let req: Request = serde_json::from_str(line)
        .map_err(|e| RpcError::new(codes::PROTOCOL_ERROR, format!("invalid request frame: {e}")))?;
    Ok(req)
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut diff = ab.len() ^ bb.len();
    let n = ab.len().max(bb.len());
    for i in 0..n {
        let x = *ab.get(i).unwrap_or(&0);
        let y = *bb.get(i).unwrap_or(&0);
        diff |= (x ^ y) as usize;
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// Paths, SID and token
// ---------------------------------------------------------------------------

pub fn data_dir() -> PathBuf {
    match std::env::var_os("LOCALAPPDATA") {
        Some(v) => PathBuf::from(v).join("RShell"),
        None => std::env::temp_dir().join("RShell"),
    }
}

pub fn token_path() -> PathBuf {
    data_dir().join("daemon.token")
}

pub fn daemon_log_path() -> PathBuf {
    data_dir().join("logs").join("daemon.log")
}

pub fn ensure_data_dir() -> std::io::Result<PathBuf> {
    let dir = data_dir();
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[cfg(windows)]
pub fn current_user_sid() -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut needed: u32 = 0;
        let _ = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        if needed == 0 {
            let err = std::io::Error::last_os_error();
            CloseHandle(token);
            return Err(err);
        }
        let mut buf = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            needed,
            &mut needed,
        );
        CloseHandle(token);
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let token_user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut sid_str: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(token_user.User.Sid, &mut sid_str) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut len = 0usize;
        while *sid_str.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(sid_str, len);
        let result = String::from_utf16_lossy(slice);
        LocalFree(sid_str as *mut core::ffi::c_void);
        Ok(result)
    }
}

#[cfg(windows)]
pub fn pipe_name() -> std::io::Result<String> {
    let sid = current_user_sid()?;
    Ok(format!(r"\\.\pipe\{PIPE_PREFIX}-{sid}-{PIPE_VERSION}"))
}

#[cfg(windows)]
pub fn generate_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let mut out = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[cfg(windows)]
fn set_user_only_acl(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    let sid = current_user_sid()?;
    let icacls = std::env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join("System32").join("icacls.exe"))
        .unwrap_or_else(|| PathBuf::from("icacls.exe"));
    let out = std::process::Command::new(icacls)
        .arg(path)
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg(format!("*{sid}:F"))
        .creation_flags(0x0800_0000)
        .output()?;
    if !out.status.success() {
        return Err(std::io::Error::other(format!(
            "icacls 设置 token ACL 失败: {}",
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    Ok(())
}

#[cfg(windows)]
pub fn restrict_path_acl(path: &std::path::Path) -> std::io::Result<()> {
    set_user_only_acl(path)
}

#[cfg(windows)]
pub fn write_token(token: &str) -> std::io::Result<PathBuf> {
    let dir = ensure_data_dir()?;
    let path = dir.join("daemon.token");
    let tmp = dir.join(format!("daemon.token.tmp.{}", std::process::id()));
    std::fs::write(&tmp, token)?;
    set_user_only_acl(&tmp)?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

pub fn read_token() -> std::io::Result<String> {
    let s = std::fs::read_to_string(token_path())?;
    Ok(s.trim().to_string())
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

struct ClientInner {
    next_id: AtomicU64,
    writer: mpsc::UnboundedSender<String>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<RpcResult<Value>>>>>,
    token: String,
}

#[derive(Clone)]
pub struct IpcClient {
    inner: Arc<ClientInner>,
}

impl IpcClient {
    /// Opens the named pipe and performs `hello`. Returns the client and an event receiver.
    pub async fn connect_and_hello(
        client_kind: &str,
        version: &str,
        window_id: Option<&str>,
    ) -> RpcResult<(IpcClient, mpsc::UnboundedReceiver<EventFrame>)> {
        let token = read_token().map_err(|e| {
            RpcError::new(
                codes::DAEMON_UNAVAILABLE,
                format!("读取 daemon token 失败: {e}"),
            )
        })?;
        let pipe = pipe_name().map_err(|e| {
            RpcError::new(
                codes::DAEMON_UNAVAILABLE,
                format!("解析当前用户 SID 失败: {e}"),
            )
        })?;
        let stream = open_client(&pipe).await.map_err(|e| {
            RpcError::new(
                codes::DAEMON_UNAVAILABLE,
                format!("连接 daemon 管道失败: {e}"),
            )
        })?;
        let (read_half, mut write_half) = tokio::io::split(stream);
        let (writer_tx, mut writer_rx) = mpsc::unbounded_channel::<String>();
        let (events_tx, events_rx) = mpsc::unbounded_channel::<EventFrame>();
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<RpcResult<Value>>>>> =
            Arc::new(Mutex::new(HashMap::new()));

        tokio::spawn(async move {
            while let Some(line) = writer_rx.recv().await {
                if write_half.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
                if write_half.write_all(b"\n").await.is_err() {
                    break;
                }
                if write_half.flush().await.is_err() {
                    break;
                }
            }
        });

        let pending_reader = pending.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(read_half);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                if line.len() > FRAME_LIMIT {
                    continue;
                }
                let value: Value = match serde_json::from_str(line.trim_end()) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                if value.get("event").is_some() {
                    if let Ok(ev) = serde_json::from_value::<EventFrame>(value) {
                        let _ = events_tx.send(ev);
                    }
                    continue;
                }
                if let Ok(resp) = serde_json::from_value::<Response>(value) {
                    let tx = pending_reader.lock().await.remove(&resp.id);
                    if let Some(tx) = tx {
                        if resp.ok {
                            let _ = tx.send(Ok(resp.result.unwrap_or(Value::Null)));
                        } else {
                            let err = resp.error.unwrap_or_else(|| {
                                RpcError::new(codes::INTERNAL_ERROR, "空错误响应")
                            });
                            let _ = tx.send(Err(err));
                        }
                    }
                }
            }
            let mut map = pending_reader.lock().await;
            for (_, tx) in map.drain() {
                let _ = tx.send(Err(RpcError::new(
                    codes::DAEMON_UNAVAILABLE,
                    "daemon 连接已关闭",
                )));
            }
        });

        let inner = Arc::new(ClientInner {
            next_id: AtomicU64::new(1),
            writer: writer_tx,
            pending,
            token,
        });
        let client = IpcClient { inner };
        client
            .request(
                "hello",
                serde_json::json!({
                    "client": client_kind,
                    "version": version,
                    "protocol": PROTOCOL_VERSION,
                    "window_id": window_id,
                }),
            )
            .await?;
        Ok((client, events_rx))
    }

    pub async fn request(&self, op: &str, params: Value) -> RpcResult<Value> {
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.inner.pending.lock().await.insert(id, tx);
        let req = Request {
            v: PROTOCOL_VERSION,
            id,
            token: self.inner.token.clone(),
            op: op.to_string(),
            params,
        };
        let line = match encode_line(&req) {
            Ok(l) => l,
            Err(e) => {
                self.inner.pending.lock().await.remove(&id);
                return Err(e);
            }
        };
        if self.inner.writer.send(line).is_err() {
            self.inner.pending.lock().await.remove(&id);
            return Err(RpcError::new(
                codes::DAEMON_UNAVAILABLE,
                "daemon 写入通道已关闭",
            ));
        }
        match rx.await {
            Ok(res) => res,
            Err(_) => Err(RpcError::new(
                codes::DAEMON_UNAVAILABLE,
                "daemon 请求被取消",
            )),
        }
    }
}

#[cfg(windows)]
pub async fn open_client(
    pipe: &str,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    use tokio::net::windows::named_pipe::ClientOptions;
    for attempt in 0..50u32 {
        match ClientOptions::new().open(pipe) {
            Ok(client) => return Ok(client),
            Err(e) if e.raw_os_error() == Some(231) && attempt < 49 => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

// ---------------------------------------------------------------------------
// Server side pipe creation (Windows)
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub struct PipeSecurity {
    sd: *mut core::ffi::c_void,
}

#[cfg(windows)]
impl Drop for PipeSecurity {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::LocalFree(self.sd);
        }
    }
}

#[cfg(windows)]
pub fn create_pipe_server(
    first: bool,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    use std::os::windows::ffi::OsStrExt;
    use tokio::net::windows::named_pipe::ServerOptions;
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

    let sid = current_user_sid()?;
    let sddl = format!("D:P(A;;GA;;;{sid})");
    let sddl_w: Vec<u16> = std::ffi::OsStr::new(&sddl)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_w.as_ptr(),
            1,
            &mut sd,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
    }
    let security = PipeSecurity { sd };
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: security.sd,
        bInheritHandle: 0,
    };
    let pipe = pipe_name()?;
    let mut opts = ServerOptions::new();
    opts.first_pipe_instance(first);
    let res = unsafe {
        opts.create_with_security_attributes_raw(
            std::ffi::OsStr::new(&pipe),
            &sa as *const SECURITY_ATTRIBUTES as *mut core::ffi::c_void,
        )
    };
    drop(security);
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_line_roundtrip_and_escape() {
        let req = Request {
            v: PROTOCOL_VERSION,
            id: 7,
            token: "tok".into(),
            op: "session.create".into(),
            params: json!({"text": "line1\nline2"}),
        };
        let line = encode_line(&req).unwrap();
        assert!(!line.contains('\n'));
        assert!(line.contains("line1\\nline2"));
        let back = parse_request_line(&line).unwrap();
        assert_eq!(back.id, 7);
        assert_eq!(back.op, "session.create");
        assert_eq!(back.params["text"], "line1\nline2");
    }

    #[test]
    fn invalid_request_lines_are_rejected() {
        let err = parse_request_line("not-json").unwrap_err();
        assert_eq!(err.code, codes::PROTOCOL_ERROR);
        let big = format!("{{\"x\":\"{}\"}}", "a".repeat(16 * 1024 * 1024 + 10));
        let err = parse_request_line(&big).unwrap_err();
        assert_eq!(err.code, codes::PROTOCOL_ERROR);
    }

    #[test]
    fn constant_time_eq_matches_semantics() {
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "ab"));
        assert!(constant_time_eq("", ""));
    }

    #[test]
    fn generated_tokens_are_long_and_distinct() {
        let a = generate_token();
        let b = generate_token();
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
