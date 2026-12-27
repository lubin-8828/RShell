# 03 SSH 传输、认证与主机密钥

> 父文档：[DESIGN.md](../../DESIGN.md)
> 覆盖需求：AUTH-01、AUTH-02、AUTH-03、AUTH-04、AUTH-05、AUTH-06、AUTH-07、AUTH-08、AUTH-09、AUTH-10；支撑 SRV-01、SRV-05、SRV-06、NFR-03、NFR-06。
> 相关文档：[04 会话引擎](./04-session-engine.md)、[05 Agent CLI](./05-agent-cli.md)、[06 观察窗口](./06-agent-observer-window.md)、[09 SFTP 文件管理](./09-sftp.md)、[10 凭据与安全](./10-profiles-keys-credentials-lock.md)

---

## 3.1 模块职责与内部划分

`rshell-ssh` crate 负责“建立一条可用的 SSH 连接并返回多路复用句柄”，不负责终端渲染、会话管理或 UI：

| 子模块 | 职责 |
| --- | --- |
| `transport` | TCP 直连、超时、DNS，建立字节流通道（`AsyncRead + AsyncWrite`）并交给 `russh` 客户端握手 |
| `proxy` | HTTP CONNECT、SOCKS4、SOCKS5（含认证）隧道，输出同类型字节流；用于首跳连接 |
| `jump` | 多级跳板链路：逐跳 TCP/代理 → SSH 握手 → 主机密钥校验 → 认证 → `direct-tcpip` 打开到下一跳的通道 |
| `known_hosts` | 主机密钥查询/写入（SQLite `known_hosts` 表）、指纹计算、OpenSSH known_hosts（含 hashed host）导入导出 |
| `auth` | 认证方法链编排、密码/公钥/agent/证书/keyboard-interactive、交互提示 broker 接口、错误映射 |
| `keys` | 私钥加载（OpenSSH/PEM/PPK v2/v3）、口令解密、用户证书配对；PPK 解析器独立于 russh |
| `agent` | Windows OpenSSH agent（命名管道）与 Pageant（共享内存 + `WM_COPYDATA`）的密钥列举与签名客户端 |
| `client` | `russh::client::Handler` 实现、banner/keepalive、channel 打开（session/direct-tcpip/sftp）与关闭清理 |

对外类型（`rshell-types` 定义，序列化用于 IPC）：

```rust
pub struct SshEndpoint {
    pub host: String,
    pub port: u16,                    // 默认 22
    pub connect_timeout: Duration,    // 默认 10s
    pub proxy: Option<ProxyConfig>,
    pub keepalive: Option<KeepaliveConfig>, // interval + max_missed，0 表示禁用
}

pub struct SshTarget {
    pub endpoint: SshEndpoint,
    pub user: String,
    pub auth: Vec<AuthMethod>,        // 有序尝试链
    pub jump: Vec<JumpHop>,           // 从近到远：jump[0] 最先连接
}
```

`JumpHop` 含 `endpoint`、`user`、`auth`、`name`；每跳独立认证与主机密钥校验。

**关键技术选型与理由**：

- `russh`（纯 Rust SSH2 客户端）：唯一成熟的纯 Rust 异步 SSH2 客户端实现，支持密码、公钥、keyboard-interactive、agent、direct-tcpip、SFTP subsystem；避免 C 依赖，方便跨 Windows 构建。
- `ssh-key` + 自研 PPK 解析：`ssh-key` 覆盖 OpenSSH/PEM 与证书数据结构；PuTTY PPK v2/v3（含 Argon2 与 MAC 校验）作为 `rshell-ssh::keys::ppk` 纯 Rust 解析器实现，测试向量覆盖 PuTTY 官方样本（AUTH-03）。
- 字节流用 `tokio::net::TcpStream` 直连或代理/跳板通道包装；代理与跳板统一返回 `Box<dyn AsyncReadWrite>`，使握手逻辑与链路拓扑解耦（AUTH-06/07）。
- 主机密钥以 SQLite 为权威存储并支持 OpenSSH 格式导入导出（KEY-02），避免直接编辑文本文件时并发写冲突；所有写入在 daemon 单线程内通过事务串行化。

## 3.2 连接建立流程

```
create_session(目标)
  └─ 依次建立每一跳链路：
       首跳：TCP 直连（或经 ProxyConfig 的 HTTP CONNECT / SOCKS4 / SOCKS5）
       后续跳：上一跳已认证连接上打开 direct-tcpip(host, port) channel
     └─ 每跳：SSH2 握手 → 服务器主机密钥校验（AUTH-08）
              → 认证链尝试（3.4）→ 成功后在最终跳继续
  └─ 最终跳：打开 session channel，申请 PTY（term/cols/rows）并启动 shell/exec
  └─ 同一连接句柄移交给会话引擎，并可供 SFTP 复用（09）
```

### 3.2.1 TCP 直连与超时

- 连接超时（默认 10s，目标配置可覆盖）覆盖 DNS 解析后的 TCP 建连；DNS 解析使用 `tokio::net::lookup_host`，支持 IPv4/IPv6/主机名，按系统解析顺序尝试，全部失败映射 `CONNECT_FAILED`（details 含 host/port/阶段）。
- 成功建连后立即启动 SSH 握手；握手超时使用剩余连接超时预算（至少 10s），超时返回 `CONNECT_FAILED { stage: "handshake" }`。
- 禁用 Nagle（`set_nodelay(true)`）以降低交互延迟（NFR-01）。
- keepalive：按配置间隔发送 `keepalive@openssh.com` 全局请求；连续 `max_missed`（默认 3）次无响应则判定链路断开，关闭会话并触发会话结束流程（SRV-06，见文档 04 第 4.7 节）。不设置 TCP keepalive。

### 3.2.2 代理连接（AUTH-07）

`ProxyConfig`：

```rust
pub enum ProxyConfig {
    HttpConnect { host: String, port: u16, username: Option<String>,
                  credential: Option<CredentialRef> },       // Basic 认证
    Socks4 { host: String, port: u16, user_id: Option<String> },
    Socks5 { host: String, port: u16, username: Option<String>,
             credential: Option<CredentialRef>, remote_dns: bool },
}
```

- **HTTP CONNECT**：发送 `CONNECT host:port HTTP/1.1`、`Host`、可选 `Proxy-Authorization: Basic`（base64，仅在内存中构造，不入日志）；仅接受 `2xx` 响应，其余映射 `PROXY_FAILED`；连接建立后进入透明隧道（不使用 TLS 到代理，不支持 HTTPS 代理 —— 超出需求范围，明确列为限制）。
- **SOCKS4**：只支持 SOCKS4a（`remote_dns=true` 时用域名扩展）；仅 CONNECT 命令。
- **SOCKS5**：支持无认证与用户名/口令认证（RFC 1929）；CONNECT 命令；`remote_dns=true`（默认）时以域名 ATYP=3 发送，避免本地泄露 DNS；不实现 UDP ASSOCIATE / BIND。
- 代理认证凭据优先用 `CredentialRef`（从 Windows Credential Manager 取），避免进入会话文件/日志；每次连接时取用，失败映射 `CREDENTIAL_ERROR` 或 `PROXY_FAILED`。
- 跳板链路中代理仅作用于**第一跳**到第一个跳板机的 TCP 连接（与 OpenSSH ProxyJump 语义一致；如需访问后续跳板机经代理，需要代理运行在跳板网络中，另行设计不在本期）。

### 3.2.3 跳板机（AUTH-06）

- `jump: Vec<JumpHop>` 按顺序建立：`jump[0]` → `jump[1]` → …… → 目标主机（目标本身不是 JumpHop，用 `SshTarget.endpoint/user/auth`）。
- 每一跳都是完整 SSH 连接：独立主机密钥校验、独立认证、独立 keepalive；中间跳连接上打开 `direct-tcpip(下一跳 host, port)` 通道作为下一跳的传输流。
- 每跳的 `Handle` 与通道任务由 `JumpChain` 持有；任一中间跳断开会关闭整个链路，最终会话结束（`reason: ssh_disconnected`），不做逐跳自动重连（见文档 04 第 4.7 节）。
- shell、exec、SFTP 均复用**最终跳**连接；跳板链路上每一跳只承担转发，不提供额外会话。
- 所有跳的认证提示统一通过同一个 `AuthPromptBroker` 发给发起 `session.create` 的客户端（GUI 动态表单/CLI 应答流），提示事件带 `hop_index` 与 `hop_name` 便于 UI 标明来源。
- 跳板机配置校验：最多 8 跳（防止误配置循环）；不允许环路（建立时用 `(host,port,user)` 检测重复节点，检测到返回 `INVALID_ARGUMENT`）；CLI 一次性参数（`--jump`，格式 `user@host[:port]`，多个逗号分隔）映射为 `JumpHop`，每跳认证默认取该跳主机上保存的 profile（如有）或全局密钥/agent，无交互时遇到提示返回 `AUTH_INTERACTIVE_REQUIRED`（详见文档 05）。

### 3.2.4 会话通道建立

- 最终跳连接上打开 `session` 通道：
  - `request_pty(term: "xterm-256color", cols, rows, pixel: 0x0)`；终端类型可由 profile 覆盖（TERM 能力见文档 07）。
  - `request_shell`（默认交互 shell）或 `exec(command)`（仅用于 `rshell exec` 一次性无状态命令与 `rshell new --exec` 场景，走独立 channel，不共享 cwd/环境；`run` 在已存在的交互 shell 中发送命令，以保持 cwd/环境/交互状态；见 04 §4.8 与 05）。
  - 请求窗口尺寸变化（`window-change`）在 `session.resize` 时发送。
  - 通过 `env` 请求传递 `LANG`/`LC_ALL`（可选，profile 配置）与安全默认 `TERM`；不发送敏感环境变量。
- 服务器 `banner` 与认证提示：认证阶段服务器 banner（`SSH_MSG_USERAUTH_BANNER`）不写入终端（避免污染命令输出），GUI 在连接状态提示中显示；CLI 在 stderr 摘要（`--verbose` 完整）。保证 `run` 输出干净（CLI-05/AUTH-09）。

## 3.3 主机密钥校验（AUTH-08）

### 3.3.1 指纹与条目

- 指纹算法：SHA256（OpenSSH 格式：`SHA256:<base64 无 padding>`）；界面同时可显示 MD5（兼容 Xshell 用户习惯，可选），但比较与存储以 SHA256 为准。
- 主机标识：默认端口 22 归一化为 `host`；非标准端口为 `[host]:port`；域名不区分大小写；IDN 使用 punycode 形式保存。支持 known_hosts 的 hashed host 条目（`|1|<salt><hmac-sha1>`）导入与匹配；导出时按条目原格式写出（hashed 保持 hashed）。
- 允许的主机密钥算法：`ssh-ed25519`、`ecdsa-sha2-nistp256/384/521`、`rsa-sha2-256/512`（RSA 主机密钥）、`ssh-rsa` 仅用于校验已有 known_hosts 条目（不用于新协商，除非服务端仅支持且用户已在 known_hosts 中固定——客户端禁用 ssh-rsa 默认，遵循现代 OpenSSH）。主机证书（host certificate）不在验收范围，明确不支持。

### 3.3.2 校验策略

`HostKeyPolicy` 由连接场景决定：

| 场景 | 策略 | 行为 |
| --- | --- | --- |
| CLI 默认 | `Strict` | 未知 → 返回 `HOST_KEY_UNKNOWN`（含指纹与主机信息，退出码见文档 05）；变更 → `HOST_KEY_CHANGED` 阻止连接 |
| CLI `--accept-new` | `AcceptNew` | 未知 → 原子写入 known_hosts 后继续；变更仍阻止并告警（**绝不**自动覆盖） |
| GUI 默认 | `GuiConfirm` | 未知 → 发 `hostkey.confirm { request_id, host, port, key_type, fingerprint_sha256, known:false, hop_index? }`，GUI 回 `hostkey.reply { request_id, accept:bool }`；接受后写入并继续，拒绝/取消 → `AUTH_CANCELLED`；变更 → 直接 `HOST_KEY_CHANGED` 阻止，提示用户在主机密钥管理中确认删除旧条目后再连（不提供“一键覆盖继续”） |
| 导入/跳板 | 同源场景策略 | 每一跳分别按发起场景策略校验，GUI 确认事件带 `hop_index` |

- **匹配**：按 OpenSSH 语义，known_hosts 中该主机任一已记录密钥匹配即通过；若同主机存在多条不同算法密钥，全部保留（算法协商只会选中其中一个）。
- **变更判定**：该主机存在至少一条已记录密钥，但服务器返回的密钥与所有已记录密钥均不匹配 → `HOST_KEY_CHANGED`，`details { host, port, key_type, fingerprint_sha256, known_fingerprints: [...] }`。即使服务器同时返回多个主机密钥（ext-info 协商），任一匹配即可通过；若服务器只提供未知密钥且已有记录 → 变更阻止。OpenSSH 6.8+ 风格的 KEX 主机密钥轮换（服务器提供多个密钥）时，只接受与已记录匹配的那个算法。
- **写入**：确认后在同一 SQLite 事务中插入/更新 `(host_key, key_type, known_hosts_line, added_at, source)`；跳板多跳确认各自写入。写入失败（磁盘只读等）返回 `CONFIG_ERROR` 且**不继续连接**（严格策略不降级）。
- 校验在 SSH 密钥交换完成、任何认证请求发送**之前**执行；失败立即断开 socket，不发送用户凭据（AUTH-09）。

### 3.3.3 主机密钥管理（KEY-02 支撑）

- `knownhosts.list/delete/import/export` 操作在文档 10 第 10.5 节定义；GUI 的主机密钥管理页面可查看指纹、删除条目、导入 OpenSSH known_hosts 文件、导出当前条目。
- 删除条目是解决 `HOST_KEY_CHANGED` 的唯一 GUI 途径：用户主动在管理页删除旧条目后重新连接，新密钥才会以“未知主机”重新展示指纹（在 GUI 中确认后写入）。
- 审计：每次 `HOST_KEY_UNKNOWN` 确认与 `HOST_KEY_CHANGED` 拒绝写 daemon 日志（主机、端口、指纹、动作；不写凭据）。

## 3.4 认证编排（AUTH-02/03/04/05/09）

### 3.4.1 认证方法

```rust
pub enum AuthMethod {
    Password { source: SecretSource },
    PublicKey { key_ref: KeyRef, certificate: Option<KeyRef>, passphrase: Option<SecretSource> },
    Agent { identity: Option<String> },       // None = 使用 agent 中全部身份按顺序尝试
    KeyboardInteractive { answers: Option<Vec<String>> }, // 预置答案（CLI --answers/非交互）
}
// SecretSource: Inline(Zeroizing<String>) | Stdin | Env(name) | CredentialManager(CredentialRef) | Prompt
```

- 认证链按 `auth` 顺序逐个尝试；服务器对某方法返回失败后可继续下一方法。若所有方法失败返回 `AUTH_FAILED`，`details.tried` 列出方法与失败原因类别（不含秘密）。`KeyboardInteractive` 不预置答案时走 3.4.3 的交互提示。
- 不实现 GSSAPI/Kerberos、hostbased 认证（超出需求范围；服务端若仅支持这些将返回 `AUTH_FAILED`）。
- `none` 认证尝试（如服务器允许无认证用户）由 russh 自动处理，成功后直接进入会话。

### 3.4.2 密码与公钥

| 方法 | 数据来源与流程 |
| --- | --- |
| Password | 凭据来自 `SecretSource`：GUI 配置的 `CredentialRef`（`creds.*` 存取 Windows Credential Manager）、CLI 的 `--password`（告警）/`--password-stdin`/`RSHELL_PASSWORD`/`RSHELL_PASSWORD_FILE`/交互终端隐藏输入；每次连接时读取，不缓存到 SQLite/会话元数据 |
| PublicKey | `KeyRef` 指向密钥记录（私钥文件路径 + 可选 Credential Manager 中的口令引用）；加载支持 OpenSSH 新老格式、PEM PKCS#1/PKCS#8/SEC1、PPK v2/v3（AUTH-03）；口令缺失时按场景触发提示（GUI 弹密码框 / CLI 引导），口令错误返回 `KEY_PASSPHRASE_INVALID`（不重试超过 1 次，防止锁死） |
| 用户证书 | `certificate: Some(KeyRef)` 指向 `*-cert.pub`（或同目录自动匹配 `<key>-cert.pub`，profile 可显式指定）；验证证书公钥与私钥匹配、有效期内由服务端判定；签名采用证书公钥算法并由服务端校验证书链（AUTH-05）。证书文件缺失或与私钥不匹配在建立连接前即返回 `KEY_ERROR`（本地校验） |
| Agent | 连接 Windows OpenSSH agent 管道 `\\.\pipe\openssh-ssh-agent`；如无响应且配置启用 Pageant 回退则尝试 Pageant；列举身份（类型/公钥/注释）按 profile 的 `identity` 过滤或全部尝试；不落盘、不导出私钥（AUTH-04）。agent 不可用 → `AGENT_UNAVAILABLE` 并继续后续认证方法 |

**PPK 解析器要点**（`keys::ppk`）：识别 `PuTTY-User-Key-File-{2,3}`；支持 RSA、ECDSA（nistp256/384/521）、Ed25519；v3 支持 Argon2id KDF 与 MAC 校验（`HMAC-SHA-256`），v2 使用 SHA-1 HMAC 与 `Encryption: none|aes256-cbc`；MAC 校验失败返回 `KEY_ERROR`（不泄露解密信息）；解密后的私钥材料用 `zeroize` 包裹，解析为 `ssh_key::PrivateKey` 后立即转入签名用途。测试向量来自 PuTTY 官方测试密钥与自生成样本。

### 3.4.3 keyboard-interactive（AUTH-02）

- 服务器发送 `INFO_REQUEST`（name 通常 `keyboard-interactive`，instruction 与 prompts: `(prompt, echo)` 列表）；对每个请求批次：
  - 若认证方法预置了答案流（CLI `--answers` 文件或 `--stdin-answers` 行流）则按顺序取用；不足则进入交互提示。
  - **GUI**：daemon 向发起 `session.create` 的连接推送 `auth.prompt { request_id, kind:"keyboard_interactive", hop_index?, name, instruction, prompts:[{label, echo}] }`；GUI 渲染动态表单（密码/不回显字段用密码框，其余用文本框），用户提交后发 `auth.answer { request_id, answers:[...] }`，取消发 `auth.cancel { request_id }`。同一提示中所有字段一次提交；多轮提示逐轮显示，且允许上一轮答案不落盘。
  - **CLI**：若提供了应答源（`--stdin-answers` 时从 stdin 逐行读取，或 `--answers` 预置），CLI 在收到 `auth.prompt` 事件时发送 `auth.answer`；收到答案不足/EOF 或未启用应答源时，CLI 立即 `auth.cancel` 并以 `AUTH_INTERACTIVE_REQUIRED` 失败，`details.prompts` 给出全部提示（label/echo/instruction/hop）与错误码；Agent 可据提示重新调用并附带答案源重试（AUTH-02 验收）。`rshell new` 在交互终端默认隐藏输入密码类字段（rpassword）。
  - 密码类字段在事件/日志中永不回显；答案仅存在于内存，认证完成/取消后清零释放。
- 服务器要求空答案/超过 8 轮上限/单轮超过 16 个提示：超过上限返回 `AUTH_FAILED { reason: "too_many_prompts" }`，防止恶意服务器耗尽交互（安全边界）。

### 3.4.4 认证超时与取消

- `session.create` 等待用户应答期间不计入连接超时（TCP/握手超时只覆盖网络阶段）；但整次交互有兜底超时（默认 120s，可配置），超时关闭连接返回 `AUTH_TIMEOUT`。
- 用户取消（GUI 关闭对话框/CLI Ctrl-C）→ 断开连接并清理已创建的跳板通道，不创建会话。
- 认证失败后连接立即断开；不进行自动重试/自动重连（防止被服务器锁定或暴力尝试）。

### 3.4.5 非 root 会话自动切换 root（AUTH-10）

- 配置入口：`SshCreateParams.root_switch`（`RootSwitchConfig { method: "su" | "sudo su", password?: String }`）仅对 SSH 且用户名非 `root` 的会话生效；`rshell-core` 取走该配置并随 `SpawnParams.root_switch` 传给 `SessionActor`，`SshConnectRequest` 不感知此配置。profile 通过 `auth.rootSwitchMethod` 与 `auth.rootPasswordCredentialRef` 保存配置，密码本身只存在 Credential Manager（`profile/<id>/root-password`，见文档 10）。
- 启动流程：认证成功、交互 shell 建立并出现初始提示符（`looks_like_shell_prompt`：去尾部空白后非空、≤256 字符、非 `^C/^D/^Z`、最后一个字符为 `#`/`$`/`%`/`>`）后，等待初始提示符最多 20s，随后向传输通道直接写入 `su\r` 或 `sudo su\r`；等待 shell 提示符/密码提示超时为 30s。等待在用户会话终端画面与控制流中如实回显，但自动输入的 root 密码不进入终端回显、广播、日志或 `run` 捕获。
- 密码输入：屏幕最后非空行为密码提示（以 `:` 或 `：` 结尾，且包含 `password`（ASCII 忽略大小写）或 `密码`/`口令`，≤256 字符）。若配置了 root 密码，自动向传输通道写一次 `password + "\r"`，随即释放并清零内存中的密码（`Zeroizing<String>`），等待 root 提示符最多 15s；若未配置 root 密码，则保持等待并允许用户在终端手动输入密码，手动等待超时 120s。
- 成功与失败判定：屏幕最后非空行是 root 提示符（`looks_like_shell_prompt` 且以 `#` 结尾）即成功，清除切换状态并恢复正常输入/TTL/`run`。非初始等待阶段若最近 4 行出现认证/权限错误文案（`authentication failure`、`incorrect password`、`sorry, try again`、`认证失败`、`密码错误`、`密码不正确`、`验证失败`、`口令错误`；`command not found`、`not permitted`、`not in the sudoers`、`no password`、`permission denied`、`su: `、`sudo: `、`不允许`、`无权限`）或超时则失败；**不自动重试**，在终端输出系统提示 `[RSHELL] 自动切换 root 失败：<原因>（可手动执行 su 或 sudo su）`，用户可手动完成切换。
- 资源与安全：等待切换期间 `run.exec`/`run.start` 返回 `SESSION_BUSY`（`details.switching_root = true`），TTL 暂停，切换 deadline 纳入会话事件循环；终止会话立即丢弃并清零切换状态。root 密码不写入 SQLite/日志/错误信息，自动输入路径不经过终端广播或 `run` 输出捕获。

## 3.5 连接失败分类与错误映射

| 失败阶段 | 错误码 | 说明 |
| --- | --- | --- |
| 本地配置/密钥无效 | `INVALID_ARGUMENT` / `KEY_ERROR` / `CREDENTIAL_ERROR` | 连接前本地校验失败 |
| TCP/DNS | `CONNECT_FAILED` | details: host, port, stage: "dns"｜"tcp" |
| 代理 | `PROXY_FAILED` | 含代理类型/阶段/HTTP 状态（不含凭据） |
| SSH 握手/算法协商 | `CONNECT_FAILED { stage:"handshake" }` | 服务端不支持算法/协议错误 |
| 主机密钥 | `HOST_KEY_UNKNOWN` / `HOST_KEY_CHANGED` | 3.3.2 |
| 认证 | `AUTH_FAILED` / `AUTH_INTERACTIVE_REQUIRED` / `AUTH_CANCELLED` / `AUTH_TIMEOUT` | 3.4 |
| 认证交互等待 | 挂起至应答/取消/超时 | 不占用会话配额 |
| PTY/通道打开失败 | `CONNECT_FAILED { stage:"channel" }` | 服务端拒绝 PTY/通道 |
| 运行期断线 | 会话结束事件 `reason:"ssh_disconnected"` | 文档 04 第 4.7 节 |

认证成功后若最终通道打开失败，关闭整个 SSH 连接（含跳板链），不留下孤儿连接。

## 3.6 与 daemon/会话的接口

`rshell-ssh` 暴露给 `rshell-core` 的接口：

```rust
pub struct SshConnectRequest {
    pub target: SshTarget,
    pub terminal_type: String,
    pub cols: u16,
    pub rows: u16,
    pub host_key_policy: HostKeyPolicy,
    pub known_hosts: Arc<dyn KnownHosts>,
    pub prompts: Arc<dyn AuthPromptBroker>,   // GUI/CLI 应答通道
    pub secrets: Arc<dyn SecretProvider>,     // Credential Manager / 内联秘密
    pub proxy_credentials: Arc<dyn SecretProvider>,
}

pub struct SshConnection {
    pub handle: russh::client::Handle<ClientHandler>,
    pub jump: JumpChain,          // 保持中间跳存活
    pub channel: Channel<Msg>,    // shell/exec 通道
    pub connected_at: Instant,
    pub server_banner: Option<String>,
}

pub async fn connect(req: SshConnectRequest) -> Result<SshConnection, SshError>;
```

- `AuthPromptBroker` 是 daemon 的每请求上下文实现：GUI 走连接事件（02 第 2.7.2 节），CLI 走应答流或立即返回结构化错误；跳板场景携带 `hop_index`。
- 连接成功后 `russh::client::Handle` 被克隆给 SFTP 客户端使用（文档 09）；所有 channel 关闭/连接断开由 `JumpChain` 与 `SshConnection` 的 `Drop` 兜底清理（显式 `close().await` 优先）。
- 主机密钥/凭据/密钥的持久化操作全部在 `rshell-secrets`/`rshell-config` 完成（文档 10），`rshell-ssh` 只依赖 trait，不直接写 SQLite，保持可单测性。

## 3.7 需求覆盖对照

| 需求 | 设计位置 |
| --- | --- |
| AUTH-01 | 3.1、3.2、3.2.4（SSH2、IPv4/IPv6/主机名、keepalive、PTY/exec/SFTP 通道） |
| AUTH-02 | 3.4.1、3.4.2、3.4.3（password、keyboard-interactive、GUI 动态表单、CLI 结构化提示与应答流） |
| AUTH-03 | 3.4.2、3.6（OpenSSH/PEM/PPK v2/v3、带口令私钥） |
| AUTH-04 | 3.4.2（Windows OpenSSH agent、Pageant 回退） |
| AUTH-05 | 3.4.2（用户证书 + 私钥配对与签名） |
| AUTH-06 | 3.2、3.2.3、3.6（多级跳板，全部通道复用最终跳；CLI 参数在文档 05） |
| AUTH-07 | 3.2.2（HTTP CONNECT、SOCKS4/4a、SOCKS5 含认证、remote DNS） |
| AUTH-08 | 3.3（严格默认、未知确认、变化阻止、SHA256 指纹、跳板逐跳校验） |
| AUTH-09 | 3.2.2、3.3.2、3.4.1、3.4.3、文档 10（凭据来源、日志脱敏、内存清零、校验先于认证） |
| AUTH-10 | 3.4.5、08 §8.3.3、10 §10.3.2（非 root 自动切换 root、密码仅 CredMan 引用与内存零化、失败不回显不重试） |
| SRV-05/06 | 3.2.3、3.5、3.6（断线/失败清理与错误语义） |
| NFR-03/06 | 3.2.2、3.3、3.4、3.7（安全策略、可单测边界与集成测试矩阵） |

## 3.8 测试要点

- **单元**：known_hosts 主机名归一化/哈希匹配、指纹格式化、PPK 解析（合法/错误口令/MAC 不匹配/不支持算法）、错误码映射、跳板环路检测、代理握手解析（模拟流）。
- **集成**（CI 使用 `russh` 启动本地测试 SSH 服务器夹具，证书/跳板/代理用本地多实例）：
  - 密码成功/失败、keyboard-interactive 两轮 OTP（GUI 令牌通道与 CLI `--stdin-answers`）、未知主机严格/接受、主机密钥变化阻止、跳板两级 + 每跳主机密钥、HTTP CONNECT/SOCKS5 带认证、SFTP 经跳板打开。
  - 真实 OpenSSH 服务器（Windows OpenSSH/容器）冒烟测试：交互 shell、exec 退出码、PTY resize、keepalive 超时断线。
  - root 切换：模拟 shell 提示符+密码提示+root 提示符的输出序列，验证 `su`/`sudo su` 自动发送、已保存密码仅发送一次且不进回显/捕获、错误密码/权限不足/超时输出 `[RSHELL]` 失败提示且不重试、无保存密码时允许手动输入并成功、切换期间 `run.*` 返回 `SESSION_BUSY`、TTL 暂停；真实 OpenSSH 用非 root 账号验证 `su` 与 `sudo su` 两条路径。
