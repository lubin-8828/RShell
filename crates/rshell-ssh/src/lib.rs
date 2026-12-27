//! SSH transport for RShell: connect, host-key verification, auth orchestration,
//! and an interactive shell channel.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rshell_config::ConfigStore;
use rshell_types::codes;
use rshell_types::{
    AuthPromptPayload, HostKeyPolicy, KeyAuth, PromptItem, RpcError, RpcResult, SshCreateParams,
    TermSize,
};
use russh::client::{self, Handle};
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{
    Channel, ChannelMsg, ChannelOpenFailure, ChannelReadHalf, ChannelWriteHalf, Disconnect,
};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 10_000;
pub const AUTH_PROMPT_TIMEOUT: Duration = Duration::from_secs(120);
pub const DEFAULT_TERMINAL_TYPE: &str = "xterm-256color";

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// A prompt request as seen by the SSH layer. The daemon-side broker assigns a
/// `request_id`, emits `auth.prompt`, and resolves with the client answers.
#[derive(Debug, Clone)]
pub struct PromptRequest {
    pub kind: &'static str,
    pub hop_index: Option<u32>,
    pub prompt: Option<String>,
    pub echo: Option<bool>,
    pub instruction: Option<String>,
    pub name: Option<String>,
    pub prompts: Option<Vec<PromptItem>>,
}

/// Auth interaction bridge implemented by daemon. Returns answers for a prompt
/// batch, or an `RpcError` (`AUTH_CANCELLED`, `AUTH_TIMEOUT`, ...).
pub trait PromptBroker: Send + Sync {
    fn ask(&self, request: PromptRequest) -> BoxFuture<RpcResult<Vec<String>>>;
}

/// Asynchronous host-key confirmation bridge for the GUI. Returns `true` when
/// the user accepts the observed fingerprint.
pub type HostKeyConfirmer = Arc<
    dyn Fn(String, u16, String, String, Option<u32>) -> BoxFuture<RpcResult<bool>> + Send + Sync,
>;

#[derive(Debug)]
pub enum ClientError {
    Russh(russh::Error),
    HostKey(RpcError),
    Other(String),
}

impl ClientError {
    fn into_rpc(self) -> RpcError {
        match self {
            ClientError::Russh(e) => map_russh_error(e),
            ClientError::HostKey(e) => e,
            ClientError::Other(msg) => RpcError::new(codes::CONNECT_FAILED, msg),
        }
    }
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Russh(e) => write!(f, "ssh: {e}"),
            ClientError::HostKey(e) => write!(f, "host key: {e}"),
            ClientError::Other(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<russh::Error> for ClientError {
    fn from(value: russh::Error) -> Self {
        ClientError::Russh(value)
    }
}

fn map_russh_error(e: russh::Error) -> RpcError {
    RpcError::new(codes::CONNECT_FAILED, format!("SSH 连接失败：{e}"))
        .with_details(json!({"stage": "handshake"}))
}

/// Server-initiated channel (remote port forwarding or X11) delivered to the daemon runtime.
pub enum IncomingForward {
    ForwardedTcpip {
        channel: Channel<client::Msg>,
        connected_address: String,
        connected_port: u32,
        originator_address: String,
        originator_port: u32,
    },
    X11 {
        channel: Channel<client::Msg>,
        originator_address: String,
        originator_port: u32,
    },
}

pub struct SshHandler {
    host: String,
    port: u16,
    policy: HostKeyPolicy,
    known_hosts: Arc<Mutex<ConfigStore>>,
    /// Fingerprint accepted during KEX, shared with the connector for diagnostics.
    accepted_fingerprint: Arc<Mutex<Option<String>>>,
    hostkey_confirmer: Option<HostKeyConfirmer>,
    hop_index: Option<u32>,
    forward_tx: Option<tokio::sync::mpsc::UnboundedSender<IncomingForward>>,
}

impl client::Handler for SshHandler {
    type Error = ClientError;

    fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send {
        let pk = server_public_key.public_key().clone();
        let host = self.host.clone();
        let port = self.port;
        let policy = self.policy;
        let known_hosts = self.known_hosts.clone();
        let accepted = self.accepted_fingerprint.clone();
        let confirmer = self.hostkey_confirmer.clone();
        let hop_index = self.hop_index;
        async move {
            let key_type = pk.algorithm().as_str().to_string();
            let openssh = pk.to_openssh().map_err(|e| {
                ClientError::HostKey(RpcError::new(
                    codes::INVALID_ARGUMENT,
                    format!("无法解析服务器主机密钥：{e}"),
                ))
            })?;
            let public_key = openssh
                .split_whitespace()
                .nth(1)
                .map(|s| s.to_string())
                .unwrap_or(openssh);
            let fingerprint = pk.fingerprint(HashAlg::Sha256).to_string();
            let status = {
                let store = known_hosts.lock().map_err(|_| {
                    ClientError::HostKey(RpcError::new(
                        codes::CONFIG_ERROR,
                        "known_hosts 存储锁失效",
                    ))
                })?;
                store
                    .check_host_key(&host, port, &key_type, &public_key)
                    .map_err(|e| {
                        ClientError::HostKey(RpcError::new(
                            codes::CONFIG_ERROR,
                            format!("读取 known_hosts 失败：{e}"),
                        ))
                    })?
            };
            match status {
                rshell_config::HostKeyStatus::Known { .. } => {
                    if let Ok(mut g) = accepted.lock() {
                        *g = Some(fingerprint);
                    }
                    Ok(true)
                }
                rshell_config::HostKeyStatus::Changed { known_fingerprints } => {
                    Err(ClientError::HostKey(
                        RpcError::new(
                            codes::HOST_KEY_CHANGED,
                            format!("主机 {host}:{port} 的密钥已变化，已阻止连接；请在 known_hosts 中确认并删除旧条目后重试"),
                        )
                        .with_details(json!({
                            "host": host,
                            "port": port,
                            "key_type": key_type,
                            "fingerprint_sha256": fingerprint,
                            "known_fingerprints": known_fingerprints,
                            "hop_index": hop_index,
                        })),
                    ))
                }
                rshell_config::HostKeyStatus::Unknown => match policy {
                    HostKeyPolicy::Strict => Err(ClientError::HostKey(
                        RpcError::new(
                            codes::HOST_KEY_UNKNOWN,
                            format!("未知主机密钥 {host}:{port} ({key_type} {fingerprint})；核对指纹后可用 --accept-new 首次信任"),
                        )
                        .with_details(json!({
                            "host": host,
                            "port": port,
                            "key_type": key_type,
                            "fingerprint_sha256": fingerprint,
                            "hop_index": hop_index,
                        })),
                    )),
                    HostKeyPolicy::AcceptNew => {
                        let store = known_hosts.lock().map_err(|_| {
                            ClientError::HostKey(RpcError::new(codes::CONFIG_ERROR, "known_hosts 存储锁失效"))
                        })?;
                        store
                            .add_known_host(&host, port, &key_type, &public_key, &fingerprint, "cli_accept_new")
                            .map_err(|e| {
                                ClientError::HostKey(RpcError::new(
                                    codes::CONFIG_ERROR,
                                    format!("写入 known_hosts 失败：{e}"),
                                ))
                            })?;
                        drop(store);
                        if let Ok(mut g) = accepted.lock() {
                            *g = Some(fingerprint);
                        }
                        Ok(true)
                    }
                    HostKeyPolicy::GuiConfirm => {
                        let Some(confirm) = confirmer else {
                            return Err(ClientError::HostKey(
                                RpcError::new(
                                    codes::HOST_KEY_UNKNOWN,
                                    format!("未知主机密钥 {host}:{port} ({key_type} {fingerprint})；当前客户端无法交互确认"),
                                )
                                .with_details(json!({
                                    "host": host,
                                    "port": port,
                                    "key_type": key_type,
                                    "fingerprint_sha256": fingerprint,
                                    "hop_index": hop_index,
                                })),
                            ));
                        };
                        let accepted_now = confirm(
                            host.clone(),
                            port,
                            key_type.clone(),
                            fingerprint.clone(),
                            hop_index,
                        )
                        .await
                        .map_err(ClientError::HostKey)?;
                        if !accepted_now {
                            return Err(ClientError::HostKey(
                                RpcError::new(codes::HOST_KEY_UNKNOWN, "用户拒绝未知主机密钥")
                                    .with_details(json!({
                                        "host": host,
                                        "port": port,
                                        "key_type": key_type,
                                        "fingerprint_sha256": fingerprint,
                                        "hop_index": hop_index,
                                        "rejected": true,
                                    })),
                            ));
                        }
                        let store = known_hosts.lock().map_err(|_| {
                            ClientError::HostKey(RpcError::new(codes::CONFIG_ERROR, "known_hosts 存储锁失效"))
                        })?;
                        store
                            .add_known_host(&host, port, &key_type, &public_key, &fingerprint, "gui_confirm")
                            .map_err(|e| {
                                ClientError::HostKey(RpcError::new(
                                    codes::CONFIG_ERROR,
                                    format!("写入 known_hosts 失败：{e}"),
                                ))
                            })?;
                        drop(store);
                        if let Ok(mut g) = accepted.lock() {
                            *g = Some(fingerprint);
                        }
                        Ok(true)
                    }
                },
            }
        }
    }

    fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<client::Msg>,
        connected_address: &str,
        connected_port: u32,
        originator_address: &str,
        originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send {
        let forwarded = self.forward_tx.as_ref().map(|tx| {
            tx.send(IncomingForward::ForwardedTcpip {
                channel,
                connected_address: connected_address.to_string(),
                connected_port,
                originator_address: originator_address.to_string(),
                originator_port,
            })
            .is_ok()
        });
        async move {
            if forwarded == Some(true) {
                reply.accept().await;
                Ok(())
            } else {
                reply
                    .reject(ChannelOpenFailure::AdministrativelyProhibited)
                    .await;
                Err(ClientError::HostKey(RpcError::new(
                    codes::PERMISSION_DENIED,
                    "当前会话未启用远程端口转发",
                )))
            }
        }
    }

    fn server_channel_open_x11(
        &mut self,
        channel: Channel<client::Msg>,
        originator_address: &str,
        originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send {
        let forwarded = self.forward_tx.as_ref().map(|tx| {
            tx.send(IncomingForward::X11 {
                channel,
                originator_address: originator_address.to_string(),
                originator_port,
            })
            .is_ok()
        });
        async move {
            if forwarded == Some(true) {
                reply.accept().await;
                Ok(())
            } else {
                reply
                    .reject(ChannelOpenFailure::AdministrativelyProhibited)
                    .await;
                Err(ClientError::HostKey(RpcError::new(
                    codes::PERMISSION_DENIED,
                    "当前会话未启用 X11 转发",
                )))
            }
        }
    }
}

pub struct SshConnectRequest {
    pub params: SshCreateParams,
    pub cols: u16,
    pub rows: u16,
    pub terminal_type: String,
    pub known_hosts: Arc<Mutex<ConfigStore>>,
    pub prompt_broker: Option<Arc<dyn PromptBroker>>,
    pub hostkey_confirmer: Option<HostKeyConfirmer>,
    /// Keepalive interval in seconds; `None` or `Some(0)` disables keepalives.
    pub keepalive_secs: Option<u64>,
    pub forward_tx: Option<tokio::sync::mpsc::UnboundedSender<IncomingForward>>,
}

pub type ClientHandle = Arc<Handle<SshHandler>>;

pub struct SshShell {
    pub handle: ClientHandle,
    pub read: ChannelReadHalf,
    pub write: ChannelWriteHalf<client::Msg>,
    pending: Vec<u8>,
    pub size: TermSize,
    pub host_key_fingerprint: Option<String>,
    /// Upstream jump handles that must stay alive while this shell is open.
    _jump_handles: Vec<Handle<SshHandler>>,
}

impl SshShell {
    pub fn take_pending(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending)
    }

    pub async fn write(&self, data: &[u8]) -> RpcResult<()> {
        self.write
            .data_bytes(data.to_vec())
            .await
            .map_err(|e| RpcError::new(codes::CONNECT_FAILED, format!("发送 SSH 数据失败：{e}")))
    }

    pub async fn resize(&self, cols: u16, rows: u16) -> RpcResult<()> {
        self.write
            .window_change(cols as u32, rows as u32, 0, 0)
            .await
            .map_err(|e| {
                RpcError::new(codes::CONNECT_FAILED, format!("调整 SSH 窗口大小失败：{e}"))
            })
    }

    /// Wait for the next channel message. `None` means channel closed.
    pub async fn next_message(&mut self) -> Option<ChannelMsg> {
        loop {
            match self.read.wait().await {
                Some(ChannelMsg::Success)
                | Some(ChannelMsg::Failure)
                | Some(ChannelMsg::WindowAdjusted { .. }) => continue,
                other => return other,
            }
        }
    }

    pub async fn close(&self) {
        let _ = self.write.eof().await;
        let _ = self.write.close().await;
        let _ = self
            .handle
            .disconnect(Disconnect::ByApplication, "rshell session closed", "en")
            .await;
    }
}

/// Establish an SSH connection, verify the host key, authenticate, and open an
/// interactive PTY shell channel.
pub async fn connect_shell(req: SshConnectRequest) -> RpcResult<SshShell> {
    let SshConnectRequest {
        params,
        cols,
        rows,
        terminal_type,
        known_hosts,
        prompt_broker,
        hostkey_confirmer,
        keepalive_secs,
        forward_tx,
    } = req;
    let host = params.host.trim().to_string();
    if host.is_empty() {
        return Err(RpcError::invalid("host 不能为空"));
    }
    if params.port == 0 {
        return Err(RpcError::new(
            codes::INVALID_PORT,
            "端口必须在 1..=65535 之间",
        ));
    }
    if params.user.trim().is_empty() {
        return Err(RpcError::invalid("user 不能为空"));
    }
    if cols == 0 || rows == 0 || cols > 1000 || rows > 1000 {
        return Err(RpcError::invalid("终端行列必须在 1..=1000 之间"));
    }

    let budget = Duration::from_millis(
        params
            .timeout_ms
            .unwrap_or(DEFAULT_CONNECT_TIMEOUT_MS)
            .clamp(100, 120_000),
    );
    let started = Instant::now();

    let mut config = client::Config::default();
    config.nodelay = true;
    let ka = keepalive_secs.or(params.keepalive_secs);
    if let Some(secs) = ka.filter(|v| *v > 0) {
        config.keepalive_interval = Some(Duration::from_secs(secs.clamp(1, 3600)));
        config.keepalive_max = 3;
    } else {
        config.keepalive_interval = None;
    }
    let config = Arc::new(config);

    // ---- Jump chain (ProxyJump): connect and authenticate each hop in order ----
    let mut jump_handles: Vec<Handle<SshHandler>> = Vec::new();
    for (idx, hop) in params.jump_hops.iter().enumerate() {
        let hop_index = Some(idx as u32);
        let stream: BoxStream = if let Some(prev) = jump_handles.last() {
            let channel = prev
                .channel_open_direct_tcpip(hop.host.clone(), hop.port as u32, "127.0.0.1", 0)
                .await
                .map_err(|e| {
                    RpcError::new(
                        codes::CONNECT_FAILED,
                        format!("通过跳板打开到 {}:{} 的通道失败：{e}", hop.host, hop.port),
                    )
                    .with_details(json!({"stage": "jump", "hop_index": idx}))
                })?;
            Box::new(channel.into_stream())
        } else {
            dial_direct(&hop.host, hop.port, params.proxy.as_ref(), started, budget).await?
        };
        let hop_params = SshCreateParams {
            host: hop.host.clone(),
            port: hop.port,
            user: hop.user.clone(),
            auth: hop.auth.clone(),
            password: hop.password.clone(),
            keys: hop
                .key_path
                .as_ref()
                .filter(|p| !p.trim().is_empty())
                .map(|p| {
                    vec![KeyAuth {
                        key_path: p.clone(),
                        passphrase: hop.key_passphrase.clone(),
                        cert_path: hop.cert_path.clone(),
                    }]
                })
                .unwrap_or_default(),
            host_key_policy: params.host_key_policy,
            timeout_ms: params.timeout_ms,
            proxy: None,
            jump_hops: Vec::new(),
            use_agent: hop.use_agent,
            keepalive_secs: None,
            term_type: None,
            login_commands: Vec::new(),
            root_switch: None,
        };
        let handler = SshHandler {
            host: hop.host.clone(),
            port: hop.port,
            policy: params.host_key_policy,
            known_hosts: known_hosts.clone(),
            accepted_fingerprint: Arc::new(Mutex::new(None)),
            hostkey_confirmer: hostkey_confirmer.clone(),
            hop_index,
            forward_tx: None,
        };
        let mut handle = handshake_stream(
            stream,
            handler,
            config.clone(),
            remaining(started, budget).max(Duration::from_secs(10)),
            &hop.host,
            hop.port,
        )
        .await?;
        authenticate(&mut handle, &hop_params, prompt_broker.clone(), hop_index).await?;
        jump_handles.push(handle);
    }

    // ---- Final hop ----
    let stream: BoxStream = if let Some(prev) = jump_handles.last() {
        let channel = prev
            .channel_open_direct_tcpip(host.clone(), params.port as u32, "127.0.0.1", 0)
            .await
            .map_err(|e| {
                RpcError::new(
                    codes::CONNECT_FAILED,
                    format!("通过跳板打开到 {host}:{} 的通道失败：{e}", params.port),
                )
                .with_details(json!({"stage": "jump"}))
            })?;
        Box::new(channel.into_stream())
    } else {
        dial_direct(&host, params.port, params.proxy.as_ref(), started, budget).await?
    };

    let fingerprint_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let handler = SshHandler {
        host: host.clone(),
        port: params.port,
        policy: params.host_key_policy,
        known_hosts,
        accepted_fingerprint: fingerprint_slot.clone(),
        hostkey_confirmer,
        hop_index: None,
        forward_tx,
    };
    let handshake_timeout = remaining(started, budget).max(Duration::from_secs(10));
    let mut handle = handshake_stream(
        stream,
        handler,
        config,
        handshake_timeout,
        &host,
        params.port,
    )
    .await?;
    let fingerprint = fingerprint_slot
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_default();

    // Authentication
    authenticate(&mut handle, &params, prompt_broker.clone(), None).await?;

    // Channel + PTY + shell
    let channel = handle.channel_open_session().await.map_err(|e| {
        RpcError::new(codes::CONNECT_FAILED, format!("打开 SSH 会话通道失败：{e}"))
            .with_details(json!({"stage": "channel"}))
    })?;
    let (mut read, write) = channel.split();
    let term = params
        .term_type
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or(&terminal_type)
        .to_string();
    write
        .request_pty(true, &term, cols as u32, rows as u32, 0, 0, &[])
        .await
        .map_err(|e| channel_error("申请 PTY 失败", e))?;
    write
        .request_shell(true)
        .await
        .map_err(|e| channel_error("启动远端 Shell 失败", e))?;

    let mut pending = Vec::new();
    let mut successes = 0u8;
    let deadline = tokio::time::sleep(Duration::from_secs(10));
    tokio::pin!(deadline);
    loop {
        if successes >= 2 {
            break;
        }
        let msg = tokio::select! {
            _ = &mut deadline => {
                return Err(RpcError::new(codes::CONNECT_FAILED, "等待 Shell 就绪超时").with_details(json!({"stage": "channel"})));
            }
            m = read.wait() => m,
        };
        match msg {
            Some(ChannelMsg::Success) => successes += 1,
            Some(ChannelMsg::Failure) => {
                return Err(
                    RpcError::new(codes::CONNECT_FAILED, "服务器拒绝 PTY 或 Shell 请求")
                        .with_details(json!({"stage": "channel"})),
                );
            }
            Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                pending.extend_from_slice(&data);
            }
            Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => {
                return Err(
                    RpcError::new(codes::CONNECT_FAILED, "远端 Shell 在就绪前关闭")
                        .with_details(json!({"stage": "channel"})),
                );
            }
            _ => {}
        }
    }
    let shell = SshShell {
        handle: Arc::new(handle),
        read,
        write,
        pending,
        size: TermSize::new(cols, rows),
        host_key_fingerprint: Some(fingerprint).filter(|s| !s.is_empty()),
        _jump_handles: jump_handles,
    };
    if let Ok(bytes) = shell
        .write
        .window_change(cols as u32, rows as u32, 0, 0)
        .await
    {
        let _ = bytes;
    }
    Ok(shell)
}

fn remaining(started: Instant, budget: Duration) -> Duration {
    budget.saturating_sub(started.elapsed())
}

pub trait AsyncStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncStream for T {}
type BoxStream = Box<dyn AsyncStream>;

async fn resolve_addrs(
    host: &str,
    port: u16,
    started: Instant,
    budget: Duration,
) -> RpcResult<Vec<std::net::SocketAddr>> {
    let left = remaining(started, budget);
    let lookup = tokio::time::timeout(left, tokio::net::lookup_host((host, port)))
        .await
        .map_err(|_| {
            RpcError::new(codes::DNS_FAILED, format!("解析主机 {host} 超时"))
                .with_details(json!({"host": host, "port": port, "stage": "dns"}))
        })?
        .map_err(|e| {
            RpcError::new(codes::DNS_FAILED, format!("解析主机 {host} 失败：{e}"))
                .with_details(json!({"host": host, "port": port, "stage": "dns"}))
        })?;
    let addrs: Vec<_> = lookup.collect();
    if addrs.is_empty() {
        return Err(
            RpcError::new(codes::DNS_FAILED, format!("主机 {host} 没有可用地址"))
                .with_details(json!({"host": host, "port": port, "stage": "dns"})),
        );
    }
    Ok(addrs)
}

async fn tcp_connect_target(
    host: &str,
    port: u16,
    started: Instant,
    budget: Duration,
) -> RpcResult<tokio::net::TcpStream> {
    let addrs = resolve_addrs(host, port, started, budget).await?;
    let mut last_err: Option<std::io::Error> = None;
    for addr in addrs {
        let left = remaining(started, budget);
        if left.is_zero() {
            last_err = Some(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "connect timed out",
            ));
            break;
        }
        match tokio::time::timeout(left, tokio::net::TcpStream::connect(addr)).await {
            Ok(Ok(s)) => {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            Ok(Err(e)) => last_err = Some(e),
            Err(_) => {
                last_err = Some(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "connect timed out",
                ));
                break;
            }
        }
    }
    let refused = last_err
        .as_ref()
        .map(|e| e.kind() == std::io::ErrorKind::ConnectionRefused)
        .unwrap_or(false);
    let msg = last_err
        .map(|e| format!("连接 {host}:{port} 失败：{e}"))
        .unwrap_or_else(|| format!("连接 {host}:{port} 超时"));
    Err(RpcError::new(
        if refused {
            codes::CONNECTION_REFUSED
        } else {
            codes::CONNECT_FAILED
        },
        msg,
    )
    .with_details(json!({"host": host, "port": port, "stage": "tcp"})))
}

async fn dial_direct(
    host: &str,
    port: u16,
    proxy: Option<&rshell_types::ProxyConfig>,
    started: Instant,
    budget: Duration,
) -> RpcResult<BoxStream> {
    if let Some(px) = proxy {
        if px.host.trim().is_empty() || px.port == 0 {
            return Err(RpcError::new(codes::INVALID_ARGUMENT, "代理主机或端口无效"));
        }
        let mut stream = tcp_connect_target(px.host.trim(), px.port, started, budget)
            .await
            .map_err(|e| {
                let mut err = RpcError::new(
                    codes::PROXY_FAILED,
                    format!("连接代理 {}:{} 失败：{}", px.host, px.port, e.message),
                );
                if let Some(details) = e.details {
                    let mut d = details;
                    if let Some(o) = d.as_object_mut() {
                        o.insert("stage".into(), json!("proxy"));
                    }
                    err = err.with_details(d);
                }
                err
            })?;
        proxy_handshake(&mut stream, px, host, port).await?;
        return Ok(Box::new(stream));
    }
    let stream = tcp_connect_target(host, port, started, budget).await?;
    Ok(Box::new(stream))
}

async fn proxy_handshake<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    px: &rshell_types::ProxyConfig,
    target_host: &str,
    target_port: u16,
) -> RpcResult<()> {
    let kind = px.kind.trim().to_ascii_lowercase();
    match kind.as_str() {
        "http" | "https" => {
            use base64::Engine as _;
            let mut req = format!(
                "CONNECT {target_host}:{target_port} HTTP/1.1\r\nHost: {target_host}:{target_port}\r\n"
            );
            if let Some(user) = px.username.as_deref().filter(|u| !u.is_empty()) {
                let pass = px.password.as_deref().unwrap_or("");
                let token =
                    base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
                req.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
            }
            req.push_str("Proxy-Connection: keep-alive\r\n\r\n");
            stream.write_all(req.as_bytes()).await.map_err(|e| {
                RpcError::new(
                    codes::PROXY_FAILED,
                    format!("发送 HTTP CONNECT 请求失败：{e}"),
                )
            })?;
            let mut buf = Vec::new();
            let mut byte = [0u8; 1];
            while buf.len() < 16 * 1024 {
                let n = stream.read(&mut byte).await.map_err(|e| {
                    RpcError::new(
                        codes::PROXY_FAILED,
                        format!("读取 HTTP CONNECT 响应失败：{e}"),
                    )
                })?;
                if n == 0 {
                    break;
                }
                buf.push(byte[0]);
                if buf.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&buf);
            let status = text.lines().next().unwrap_or("");
            let ok = status
                .split_whitespace()
                .nth(1)
                .and_then(|c| c.parse::<u16>().ok())
                .map(|c| (200..300).contains(&c))
                .unwrap_or(false);
            if !ok {
                return Err(RpcError::new(
                    codes::PROXY_FAILED,
                    format!("HTTP 代理拒绝 CONNECT 请求：{}", status.trim()),
                ));
            }
            Ok(())
        }
        "socks5" | "socks" => {
            let has_auth = px
                .username
                .as_deref()
                .map(|u| !u.is_empty())
                .unwrap_or(false);
            let greeting: &[u8] = if has_auth {
                &[0x05, 0x02, 0x00, 0x02]
            } else {
                &[0x05, 0x01, 0x00]
            };
            stream
                .write_all(greeting)
                .await
                .map_err(|e| RpcError::new(codes::PROXY_FAILED, format!("SOCKS5 握手失败：{e}")))?;
            let mut resp = [0u8; 2];
            stream.read_exact(&mut resp).await.map_err(|e| {
                RpcError::new(codes::PROXY_FAILED, format!("SOCKS5 握手响应失败：{e}"))
            })?;
            if resp[0] != 0x05 {
                return Err(RpcError::new(
                    codes::PROXY_FAILED,
                    "SOCKS5 代理协议版本不匹配",
                ));
            }
            match resp[1] {
                0x00 => {}
                0x02 if has_auth => {
                    let user = px.username.as_deref().unwrap_or("");
                    let pass = px.password.as_deref().unwrap_or("");
                    if user.len() > 255 || pass.len() > 255 {
                        return Err(RpcError::new(
                            codes::PROXY_FAILED,
                            "SOCKS5 代理认证信息过长",
                        ));
                    }
                    let mut msg = Vec::with_capacity(3 + user.len() + pass.len());
                    msg.push(0x01);
                    msg.push(user.len() as u8);
                    msg.extend_from_slice(user.as_bytes());
                    msg.push(pass.len() as u8);
                    msg.extend_from_slice(pass.as_bytes());
                    stream.write_all(&msg).await.map_err(|e| {
                        RpcError::new(codes::PROXY_FAILED, format!("SOCKS5 认证发送失败：{e}"))
                    })?;
                    let mut auth_resp = [0u8; 2];
                    stream.read_exact(&mut auth_resp).await.map_err(|e| {
                        RpcError::new(codes::PROXY_FAILED, format!("SOCKS5 认证响应失败：{e}"))
                    })?;
                    if auth_resp[1] != 0x00 {
                        return Err(RpcError::new(codes::PROXY_FAILED, "SOCKS5 代理认证失败"));
                    }
                }
                0xFF => {
                    return Err(RpcError::new(
                        codes::PROXY_FAILED,
                        "SOCKS5 代理不接受认证方式",
                    ))
                }
                other => {
                    return Err(RpcError::new(
                        codes::PROXY_FAILED,
                        format!("SOCKS5 代理要求不支持的认证方式：{other:#x}"),
                    ))
                }
            }
            let host_bytes = target_host.as_bytes();
            if host_bytes.len() > 255 {
                return Err(RpcError::new(
                    codes::INVALID_ARGUMENT,
                    "目标主机名过长，无法通过 SOCKS5 发送",
                ));
            }
            let mut req = Vec::with_capacity(7 + host_bytes.len());
            req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
            req.extend_from_slice(host_bytes);
            req.extend_from_slice(&target_port.to_be_bytes());
            stream.write_all(&req).await.map_err(|e| {
                RpcError::new(codes::PROXY_FAILED, format!("SOCKS5 CONNECT 发送失败：{e}"))
            })?;
            let mut head = [0u8; 4];
            stream.read_exact(&mut head).await.map_err(|e| {
                RpcError::new(codes::PROXY_FAILED, format!("SOCKS5 CONNECT 响应失败：{e}"))
            })?;
            if head[0] != 0x05 {
                return Err(RpcError::new(codes::PROXY_FAILED, "SOCKS5 响应版本错误"));
            }
            if head[1] != 0x00 {
                return Err(RpcError::new(
                    codes::PROXY_FAILED,
                    format!("SOCKS5 代理连接目标失败（reply={:#x}）", head[1]),
                ));
            }
            match head[3] {
                0x01 => {
                    let mut skip = [0u8; 6];
                    stream.read_exact(&mut skip).await.map_err(|e| {
                        RpcError::new(codes::PROXY_FAILED, format!("SOCKS5 读取绑定地址失败：{e}"))
                    })?;
                }
                0x03 => {
                    let mut len = [0u8; 1];
                    stream.read_exact(&mut len).await.map_err(|e| {
                        RpcError::new(codes::PROXY_FAILED, format!("SOCKS5 读取绑定地址失败：{e}"))
                    })?;
                    let mut skip = vec![0u8; len[0] as usize + 2];
                    stream.read_exact(&mut skip).await.map_err(|e| {
                        RpcError::new(codes::PROXY_FAILED, format!("SOCKS5 读取绑定地址失败：{e}"))
                    })?;
                }
                0x04 => {
                    let mut skip = [0u8; 18];
                    stream.read_exact(&mut skip).await.map_err(|e| {
                        RpcError::new(codes::PROXY_FAILED, format!("SOCKS5 读取绑定地址失败：{e}"))
                    })?;
                }
                other => {
                    return Err(RpcError::new(
                        codes::PROXY_FAILED,
                        format!("SOCKS5 响应地址类型无效：{other:#x}"),
                    ))
                }
            }
            Ok(())
        }
        "socks4" | "socks4a" => {
            let user = px.username.as_deref().unwrap_or("");
            if user.len() > 255 {
                return Err(RpcError::new(codes::PROXY_FAILED, "SOCKS4 用户标识过长"));
            }
            let mut req = Vec::new();
            req.push(0x04);
            req.push(0x01);
            req.extend_from_slice(&target_port.to_be_bytes());
            if let Ok(ip) = target_host.parse::<std::net::Ipv4Addr>() {
                req.extend_from_slice(&ip.octets());
            } else {
                // SOCKS4a: 0.0.0.1 signals that the hostname follows the user id.
                req.extend_from_slice(&[0, 0, 0, 1]);
            }
            req.extend_from_slice(user.as_bytes());
            req.push(0x00);
            if target_host.parse::<std::net::Ipv4Addr>().is_err() {
                req.extend_from_slice(target_host.as_bytes());
                req.push(0x00);
            }
            stream.write_all(&req).await.map_err(|e| {
                RpcError::new(codes::PROXY_FAILED, format!("SOCKS4 请求发送失败：{e}"))
            })?;
            let mut resp = [0u8; 8];
            stream.read_exact(&mut resp).await.map_err(|e| {
                RpcError::new(codes::PROXY_FAILED, format!("SOCKS4 响应读取失败：{e}"))
            })?;
            if resp[0] != 0x00 || resp[1] != 0x5A {
                return Err(RpcError::new(
                    codes::PROXY_FAILED,
                    format!("SOCKS4 代理拒绝连接（code={:#x}）", resp[1]),
                ));
            }
            Ok(())
        }
        other => Err(RpcError::new(
            codes::INVALID_ARGUMENT,
            format!("不支持的代理类型：{other}"),
        )),
    }
}

async fn handshake_stream(
    stream: BoxStream,
    handler: SshHandler,
    config: Arc<client::Config>,
    timeout: Duration,
    host: &str,
    port: u16,
) -> RpcResult<Handle<SshHandler>> {
    match tokio::time::timeout(timeout, client::connect_stream(config, stream, handler)).await {
        Ok(Ok(h)) => Ok(h),
        Ok(Err(e)) => Err(e.into_rpc()),
        Err(_) => Err(RpcError::new(
            codes::CONNECT_FAILED,
            format!("与 {host}:{port} 的 SSH 握手超时"),
        )
        .with_details(json!({"host": host, "port": port, "stage": "handshake"}))),
    }
}

fn channel_error(stage: &str, e: russh::Error) -> RpcError {
    RpcError::new(codes::CONNECT_FAILED, format!("{stage}：{e}"))
        .with_details(json!({"stage": "channel"}))
}

async fn ask_broker(
    broker: &Option<Arc<dyn PromptBroker>>,
    request: PromptRequest,
    host: &str,
    port: u16,
    method: &str,
) -> RpcResult<Vec<String>> {
    let Some(b) = broker else {
        return Err(interactive_required(host, port, method, &request));
    };
    match tokio::time::timeout(AUTH_PROMPT_TIMEOUT, b.ask(request.clone())).await {
        Ok(Ok(answers)) => Ok(answers),
        Ok(Err(e)) if e.code == codes::AUTH_CANCELLED => {
            let mut err = interactive_required(host, port, method, &request);
            if let Some(details) = err.details.as_mut() {
                if let Some(obj) = details.as_object_mut() {
                    if let Some(Value::Object(extra)) = e.details {
                        obj.extend(extra);
                    }
                }
            }
            Err(err)
        }
        Ok(Err(e)) => Err(e),
        Err(_) => Err(RpcError::new(codes::AUTH_TIMEOUT, "等待认证应答超时")),
    }
}

use serde_json::Value;

fn interactive_required(host: &str, port: u16, method: &str, request: &PromptRequest) -> RpcError {
    let prompts = request
        .prompts
        .clone()
        .or_else(|| {
            request.prompt.as_ref().map(|p| {
                vec![PromptItem {
                    label: p.clone(),
                    echo: request.echo.unwrap_or(false),
                }]
            })
        })
        .unwrap_or_default();
    RpcError::new(
        codes::AUTH_INTERACTIVE_REQUIRED,
        "认证需要交互输入，但客户端未提供应答源",
    )
    .with_details(json!({
        "host": host,
        "port": port,
        "method": method,
        "name": request.name,
        "instruction": request.instruction,
        "prompts": prompts.iter().map(|p| json!({"label": p.label, "echo": p.echo})).collect::<Vec<_>>(),
    }))
}

fn default_auth_order() -> Vec<String> {
    vec![
        "publickey".to_string(),
        "password".to_string(),
        "keyboard-interactive".to_string(),
    ]
}

fn looks_encrypted_key(text: &str) -> bool {
    if text.contains("BEGIN ENCRYPTED PRIVATE KEY") || text.contains("Proc-Type: 4,ENCRYPTED") {
        return true;
    }
    if text.trim_start().starts_with("PuTTY-User-Key-File-") {
        return text.lines().any(|l| {
            l.trim_start()
                .strip_prefix("Encryption:")
                .map(|v| !v.trim().eq_ignore_ascii_case("none"))
                .unwrap_or(false)
        });
    }
    false
}

fn normalize_method(s: &str) -> String {
    match s.trim().to_ascii_lowercase().as_str() {
        "publickey" | "public-key" | "public_key" | "key" | "cert" => "publickey".to_string(),
        "password" => "password".to_string(),
        "keyboard-interactive" | "keyboard_interactive" | "kbdint" | "interactive" => {
            "keyboard-interactive".to_string()
        }
        "agent" => "agent".to_string(),
        other => other.to_string(),
    }
}

async fn authenticate(
    handle: &mut Handle<SshHandler>,
    params: &SshCreateParams,
    broker: Option<Arc<dyn PromptBroker>>,
    hop_index: Option<u32>,
) -> RpcResult<()> {
    let methods: Vec<String> = if params.auth.is_empty() {
        default_auth_order()
    } else {
        params.auth.iter().map(|m| normalize_method(m)).collect()
    };

    let mut tried: Vec<Value> = Vec::new();
    let mut used_password_once = false;

    for method in methods {
        match method.as_str() {
            "publickey" => {
                if params.keys.is_empty() {
                    tried.push(json!({"method": "publickey", "reason": "no_key"}));
                    continue;
                }
                let mut any_ok = false;
                for ka in &params.keys {
                    match try_publickey(handle, params, ka, broker.as_ref(), hop_index).await? {
                        true => {
                            any_ok = true;
                            break;
                        }
                        false => {
                            tried.push(json!({"method": "publickey", "reason": "rejected"}));
                        }
                    }
                }
                if any_ok {
                    return Ok(());
                }
            }
            "password" => {
                let password = if let Some(p) = &params.password {
                    p.clone()
                } else {
                    let req = PromptRequest {
                        kind: "password",
                        hop_index,
                        prompt: Some(format!("{}@{}'s password:", params.user, params.host)),
                        echo: Some(false),
                        instruction: None,
                        name: None,
                        prompts: None,
                    };
                    let answers =
                        ask_broker(&broker, req, &params.host, params.port, "password").await?;
                    answers.first().cloned().unwrap_or_default()
                };
                if password.is_empty() && !used_password_once {
                    // Empty passwords are legal on some systems; still send once.
                    used_password_once = true;
                }
                match handle
                    .authenticate_password(params.user.clone(), password)
                    .await
                {
                    Ok(res) if res.success() => return Ok(()),
                    Ok(_) => tried.push(json!({"method": "password", "reason": "rejected"})),
                    Err(e) => return Err(map_russh_error(e)),
                }
            }
            "keyboard-interactive" => {
                if try_keyboard_interactive(handle, params, broker.as_ref(), hop_index).await? {
                    return Ok(());
                }
                tried.push(json!({"method": "keyboard-interactive", "reason": "rejected"}));
            }
            "agent" => {
                if try_agent(handle, params).await? {
                    return Ok(());
                }
                tried.push(json!({"method": "agent", "reason": "rejected_or_unavailable"}));
            }
            other => {
                tried.push(json!({"method": other, "reason": "unsupported"}));
            }
        }
    }

    Err(RpcError::new(
        codes::AUTH_FAILED,
        format!("SSH 认证失败（{}@{}）", params.user, params.host),
    )
    .with_details(json!({"tried": tried})))
}

async fn try_publickey(
    handle: &mut Handle<SshHandler>,
    params: &SshCreateParams,
    ka: &KeyAuth,
    broker: Option<&Arc<dyn PromptBroker>>,
    hop_index: Option<u32>,
) -> RpcResult<bool> {
    let bytes = tokio::fs::read(&ka.key_path).await.map_err(|e| {
        RpcError::new(
            codes::KEY_ERROR,
            format!("读取私钥文件 {} 失败：{e}", ka.key_path),
        )
    })?;
    let text = String::from_utf8(bytes).map_err(|_| {
        RpcError::new(
            codes::KEY_PARSE_ERROR,
            format!("解析私钥 {} 失败：文件不是文本格式私钥", ka.key_path),
        )
    })?;
    // Load OpenSSH, PEM (PKCS#1/PKCS#8/SEC1, encrypted or not) and PPK via russh's
    // format detector, which returns a decoded ssh_key::PrivateKey for all of them.
    let key = match russh::keys::decode_secret_key(&text, None) {
        Ok(k) => k,
        Err(err) => {
            let encrypted = matches!(err, russh::keys::Error::KeyIsEncrypted);
            if !encrypted && !looks_encrypted_key(&text) {
                return Err(RpcError::new(
                    codes::KEY_PARSE_ERROR,
                    format!("解析私钥 {} 失败：{err}", ka.key_path),
                ));
            }
            let passphrase = if let Some(p) = &ka.passphrase {
                p.clone()
            } else {
                let req = PromptRequest {
                    kind: "key_passphrase",
                    hop_index,
                    prompt: Some(format!("Enter passphrase for key '{}':", ka.key_path)),
                    echo: Some(false),
                    instruction: None,
                    name: None,
                    prompts: None,
                };
                let broker_ref = broker.cloned();
                let answers =
                    ask_broker(&broker_ref, req, &params.host, params.port, "publickey").await?;
                answers.first().cloned().unwrap_or_default()
            };
            russh::keys::decode_secret_key(&text, Some(&passphrase)).map_err(|_| {
                RpcError::new(
                    codes::KEY_PASSPHRASE_INVALID,
                    format!("私钥口令错误：{}", ka.key_path),
                )
            })?
        }
    };

    let hash = if key.algorithm().is_rsa() {
        handle
            .best_supported_rsa_hash()
            .await
            .ok()
            .flatten()
            .flatten()
    } else {
        None
    };
    let with_hash = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
    let result = if let Some(cert_path) = &ka.cert_path {
        let cert_text = tokio::fs::read_to_string(cert_path).await.map_err(|e| {
            RpcError::new(
                codes::KEY_ERROR,
                format!("读取证书文件 {cert_path} 失败：{e}"),
            )
        })?;
        let cert = russh::keys::ssh_key::Certificate::from_openssh(cert_text.trim())
            .map_err(|e| RpcError::new(codes::KEY_ERROR, format!("解析 OpenSSH 证书失败：{e}")))?;
        handle
            .authenticate_openssh_cert(params.user.clone(), with_hash, cert)
            .await
            .map_err(map_russh_error)?
    } else {
        handle
            .authenticate_publickey(params.user.clone(), with_hash)
            .await
            .map_err(map_russh_error)?
    };
    Ok(result.success())
}

async fn try_keyboard_interactive(
    handle: &mut Handle<SshHandler>,
    params: &SshCreateParams,
    broker: Option<&Arc<dyn PromptBroker>>,
    hop_index: Option<u32>,
) -> RpcResult<bool> {
    use russh::client::KeyboardInteractiveAuthResponse as Kir;
    let mut resp = handle
        .authenticate_keyboard_interactive_start(params.user.clone(), None::<String>)
        .await
        .map_err(map_russh_error)?;
    let mut rounds = 0usize;
    loop {
        match resp {
            Kir::Success => return Ok(true),
            Kir::Failure { .. } => return Ok(false),
            Kir::InfoRequest {
                name,
                instructions,
                prompts,
            } => {
                rounds += 1;
                if rounds > 8 || prompts.len() > 16 {
                    return Err(
                        RpcError::new(codes::AUTH_FAILED, "服务器发送了过多认证提示")
                            .with_details(json!({"reason": "too_many_prompts"})),
                    );
                }
                // SSH keyboard-interactive allows zero-prompt informational rounds
                // (common with PAM/OpenSSH before the actual password prompt).
                // Answer them directly with an empty list without bothering the user.
                if prompts.is_empty() {
                    resp = handle
                        .authenticate_keyboard_interactive_respond(Vec::<String>::new())
                        .await
                        .map_err(map_russh_error)?;
                    continue;
                }
                let items: Vec<PromptItem> = prompts
                    .iter()
                    .map(|p| PromptItem {
                        label: p.prompt.clone(),
                        echo: p.echo,
                    })
                    .collect();
                let req = PromptRequest {
                    kind: "keyboard_interactive",
                    hop_index,
                    prompt: None,
                    echo: None,
                    instruction: Some(instructions),
                    name: Some(name),
                    prompts: Some(items),
                };
                let broker_ref = broker.cloned();
                let answers = ask_broker(
                    &broker_ref,
                    req,
                    &params.host,
                    params.port,
                    "keyboard-interactive",
                )
                .await?;
                if answers.len() != prompts.len() {
                    return Err(RpcError::new(
                        codes::AUTH_INTERACTIVE_REQUIRED,
                        "keyboard-interactive 应答数量与提示数量不一致",
                    ));
                }
                resp = handle
                    .authenticate_keyboard_interactive_respond(answers)
                    .await
                    .map_err(map_russh_error)?;
            }
        }
    }
}

async fn try_agent(handle: &mut Handle<SshHandler>, params: &SshCreateParams) -> RpcResult<bool> {
    use russh::keys::agent::client::AgentClient;
    use russh::keys::agent::AgentIdentity;

    #[cfg(windows)]
    let mut client = {
        let pipe = r"\\.\pipe\openssh-ssh-agent";
        match tokio::net::windows::named_pipe::ClientOptions::new().open(pipe) {
            Ok(stream) => AgentClient::connect(stream),
            Err(_) => return Ok(false),
        }
    };
    #[cfg(not(windows))]
    let mut client = {
        match AgentClient::connect_env().await {
            Ok(c) => c,
            Err(_) => return Ok(false),
        }
    };
    let identities = match client.request_identities().await {
        Ok(v) => v,
        Err(_) => return Ok(false),
    };
    for identity in identities {
        let AgentIdentity::PublicKey { key, .. } = identity else {
            continue;
        };
        let hash = if key.algorithm().is_rsa() {
            handle
                .best_supported_rsa_hash()
                .await
                .ok()
                .flatten()
                .flatten()
                .or(Some(HashAlg::Sha256))
        } else {
            None
        };
        match handle
            .authenticate_publickey_with(params.user.clone(), key, hash, &mut client)
            .await
        {
            Ok(res) if res.success() => return Ok(true),
            Ok(_) => continue,
            Err(_) => continue,
        }
    }
    Ok(false)
}

/// Convert auth prompt payload helper (used by daemon broker implementations).
pub fn prompt_payload(request_id: String, request: &PromptRequest) -> AuthPromptPayload {
    AuthPromptPayload {
        request_id,
        kind: request.kind.to_string(),
        hop_index: request.hop_index,
        prompt: request.prompt.clone(),
        echo: request.echo,
        instruction: request.instruction.clone(),
        name: request.name.clone(),
        prompts: request.prompts.clone(),
    }
}
