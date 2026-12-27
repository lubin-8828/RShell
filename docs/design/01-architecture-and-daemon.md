# 01 架构总览与后台服务

> 父文档：[DESIGN.md](../../DESIGN.md)
> 覆盖需求：GEN-01、GEN-04、SRV-01、SRV-02、SRV-04、SRV-05、SRV-06，以及 SRV-03/NFR-02/NFR-03/NFR-06/NFR-07 的架构性约束。
> 相关文档：[02 IPC 协议与安全](./02-ipc-protocol-and-security.md)、[04 会话引擎](./04-session-engine.md)、[05 Agent CLI](./05-agent-cli.md)、[06 观察窗口](./06-agent-observer-window.md)、[12 打包与非功能](./12-packaging-nfr-testing.md)

---

## 1.1 定位与架构目标

RShell 同时服务两类使用者：

1. **普通桌面用户**：像使用 Xshell 一样通过 GUI 管理会话、打开交互终端、使用 SFTP/密钥/规则等工具。
2. **AI Agent**：通过 `rshell` CLI 创建、复用、操作有状态的后台终端会话；GUI 以只读观察窗口实时展示 Agent 会话。

架构必须满足以下目标（需求依据见括号）：

- **有状态会话脱离单个 CLI 进程存在**（CLI-03/04、SRV-01/02）：会话由后台服务 `rshelld` 持有，CLI 退出不会结束 Agent 会话。
- **CLI 与 GUI 都是客户端**（GEN-04、SRV-02）：两者不直接持有 SSH/PTY，只通过本地 IPC 访问 daemon。
- **Agent 会话零历史**（SRV-04、CLI-13、OBS-08）：Agent 会话仅驻留内存，超时/关闭/崩溃后不可恢复，不写日志/数据库。
- **观察窗口强制只读**（OBS-03）：在协议与 daemon 权限层强制，而不是仅依赖前端禁用输入。
- **完整 Xshell 能力分期交付**（GEN-03）：同一套 daemon/会话内核同时支撑 GUI 用户会话与 Agent 会话；Xshell 工具能力尽量复用同一模型。

## 1.2 进程与部署架构

```
┌─────────────────────────────────────────────────────────────────────────┐
│                        Windows 用户会话 (同一登录用户)                    │
│                                                                         │
│  rshell.exe (Agent CLI, 短生命周期, 可多实例)                              │
│      │  读 token + Named Pipe JSONL                                      │
│      ▼                                                                  │
│  ┌──────────────────────────────────────────────────────────────────┐   │
│  │ rshelld.exe  (每用户单实例后台服务, 常驻)                           │   │
│  │  ├─ PipeServer (多连接: CLI / GUI / 多窗口)                         │   │
│  │  ├─ SessionManager / SessionActor × N                              │   │
│  │  │    ├─ rshell-ssh: SSH/跳板/代理/认证/SFTP/转发                   │   │
│  │  │    ├─ rshell-terminal: 影子终端 + 快照/捕获                      │   │
│  │  │    ├─ shell 适配器 (POSIX/PowerShell/cmd) + RunManager           │   │
│  │  │    ├─ SubscriberRegistry + TTL + 规则引擎(触发/日志)              │   │
│  │  │    └─ ConPTY (本地用户会话/本地 Agent 会话)                       │   │
│  │  ├─ UiCoordinator (观察窗口自动弹出/抑制状态/拉起 GUI)               │   │
│  │  ├─ ConfigStore (SQLite 唯一写者) / Secrets (Credential Manager)    │   │
│  │  └─ Logging / Token / SingleInstance                               │   │
│  └──────────────────────────────────────────────────────────────────┘   │
│      ▲ Named Pipe JSONL (role 校验)                                      │
│      │                                                                  │
│  rshell-gui.exe (Tauri 2, 每窗口独立进程, 单 WebviewWindow)             │
│      ├─ 主窗口 "main": 用户 Xshell 界面（用户会话可交互）                 │
│      ├─ 观察窗口 "observer": Agent 会话只读页签（Observer 角色）          │
│      └─ Rust bridge: 持有到 daemon 的 IPC 连接，转发 Tauri 命令/事件       │
│                                                                         │
│  WebView2 渲染进程 (React + Ant Design + xterm.js)                       │
└─────────────────────────────────────────────────────────────────────────┘
```

部署与权限：

- 全部进程以**当前 Windows 用户**身份运行，不需要管理员权限（NFR-03、NFR-05）。
- `rshelld.exe` 通过登录自启（注册表 Run）与 CLI/GUI 按需拉起两条路径启动，命名互斥量保证单实例（SRV-01）。
- `rshell-gui.exe` 每个窗口一个独立进程、单 WebviewWindow、独占一条 daemon 连接（08 §8.1.2）：主窗口进程握手 `client="gui"` 并携带唯一 `window_id`；观察窗口进程以 `--observer` 启动、握手 `client="observer"`（`window_id="observer"`），不创建托盘也不拥有用户会话。观察窗口独立于主窗口运行；主窗口存在且隐藏/最小化时，若观察窗口未打开，daemon 仍拉起独立观察进程。
- CLI 允许任意多个同时运行；它们通过各自的 pipe 连接访问同一 daemon。

## 1.3 Cargo Workspace 与目录结构

```text
RShell/
├── Cargo.toml                         # workspace: resolver=2, 统一 lint/profile
├── crates/
│   ├── rshell-types/                  # 共享数据结构、错误码、ID、常量、配置模型（无 I/O）
│   ├── rshell-proto/                  # Named Pipe 传输、JSONL 编解码、帧大小限制、token/ACL
│   ├── rshell-terminal/               # 影子终端（alacritty_terminal）、编码、捕获/ANSI 序列化、快照
│   ├── rshell-ssh/                    # SSH 连接链、认证、代理/跳板、ssh-agent/证书、SFTP 通道
│   ├── rshell-core/                   # 会话引擎：SessionActor、订阅注册表、shell 适配器、run/wait、TTL
│   ├── rshell-config/                 # SQLite schema/migrations/仓储（仅 daemon 使用）
│   ├── rshell-secrets/                # Credential Manager、DPAPI、密钥文件、Argon2id 主密码
│   ├── rshell-zmodem/                 # Zmodem 协议（rz/sz 兼容）与流状态机
│   ├── rshell-daemon/                 # bin: rshelld；PipeServer、UiCoordinator、进程生命周期
│   └── rshell-cli/                    # bin: rshell；参数解析、daemon 自动拉起、输出/JSON 格式化
├── apps/
│   └── gui/
│       ├── package.json               # 前端依赖与脚本（npm run build = tsc --noEmit + vite build）
│       ├── package-lock.json          # 前端依赖锁定（npm）
│       ├── index.html                 # 唯一前端入口（按窗口模式路由主窗口/观察窗口）
│       ├── src-tauri/                 # package rshell-gui；main.rs：Tauri 2 命令/事件桥、多进程窗口、托盘
│       ├── src/                       # React + TS + Ant Design 6 + xterm.js 前端
│       └── ...
├── docs/
│   ├── REQUIREMENTS.md                # 需求权威
│   └── design/                        # 本设计文档集 + 追踪矩阵
├── installer/                         # NSIS 脚本与安装资源（图标、清单）
├── DESIGN.md
├── CLAUDE.md
└── scripts/                           # check-traceability.mjs、build-release.ps1、make-icons.ps1
```

当前仓库无根 `tests/` 目录；Rust 测试位于各 crate 内，跨 crate 夹具/脚本按需创建。

依赖方向（禁止环依赖）：

```
rshell-types  ← 所有 crate
rshell-proto  → rshell-types
rshell-terminal → rshell-types
rshell-ssh    → rshell-types
rshell-secrets → rshell-types
rshell-zmodem → rshell-types
rshell-config → rshell-types, rshell-secrets(仅引用 Credential 引用类型)
rshell-core   → rshell-types, rshell-terminal, rshell-ssh, rshell-config?, rshell-zmodem
rshell-daemon → rshell-core, rshell-proto, rshell-config, rshell-secrets, rshell-types
rshell-cli    → rshell-types, rshell-proto（只做协议客户端，不链接 SSH/终端内核）
rshell-gui(src-tauri) → rshell-types, rshell-proto（GUI bridge 只做 IPC 客户端）
```

`rshell-core` 不依赖 GUI/Tauri；`rshell-daemon` 是唯一访问 SQLite、Credential Manager、密钥文件与 Zmodem 规则的进程（见 1.7 与文档 11）。

## 1.4 技术选型与理由

| 领域 | 选型 | 理由 |
| --- | --- | --- |
| GUI 外壳 | Tauri 2（WebView2） | 体量小、Windows 原生 WebView2 自带 Chromium 内核、系统托盘/多窗口/权限模型成熟，满足 Windows-only 与本机安全要求 |
| 前端 | React 19 + TypeScript + Ant Design 6 + xterm.js（`@xterm/xterm` 及 fit/search/web-links 等官方 addon） | xterm.js 是成熟终端渲染器，Ant Design 覆盖会话管理表单/表格/树/对话框 |
| 异步运行时 | Tokio | SSH、PTY、管道、定时器统一异步模型 |
| SSH | `russh` + `russh-sftp` + `ssh-key`，辅以自有 PPK/agent/代理/跳板实现 | 纯 Rust、异步、支持直接 TCP/IP 通道与自定义认证，便于实现跳板与 SFTP 复用同一连接 |
| 影子终端 | `alacritty_terminal`（Term/Grid + vte）+ 自有 OSC 标记拦截、文本/ANSI 提取与快照序列化 | 经过大规模验证的 VT 状态机，支持完整回滚与字符属性，适合 daemon 侧 capture/wait/快照 |
| 本地终端 | `portable-pty`（ConPTY）| 稳定封装 Windows ConPTY，支持 PowerShell/cmd/WSL |
| IPC | Windows Named Pipe + UTF-8 JSON Lines | 免端口、仅本机、天然用户隔离；JSONL 调试与协议演进简单；性能满足 NFR-01 |
| 配置存储 | SQLite（`rusqlite` bundled，WAL） | 单文件事务型配置库，适合会话树、规则、设置；仅 daemon 访问避免多进程写冲突 |
| 凭据 | Windows Credential Manager（DPAPI）+ 密钥文件 DPAPI 包装 + Argon2id | 不自造加密存储；系统级用户绑定保护 |
| 终端编码 | `encoding_rs` 增量解码/编码 | 支持 GBK/GB18030/Big5/Shift_JIS/UTF-16LE 等且流式无截断 |
| CLI | `clap` v4 + 手写 JSON 输出层 | 参数校验、帮助生成与稳定退出码控制 |
| 日志 | `tracing` + `tracing-appender`（按大小/日期轮转） | 结构化诊断，脱敏字段 |
| 前端界面 | React 19 + TypeScript + Ant Design 6 + xterm.js；自写 `i18n.ts`、React state 状态管理、原生 Pointer 拖拽 | 满足终端/管理界面、双语文本与交互；无额外编辑器框架 |
| 安装 | Tauri NSIS（每用户安装）+ WebView2 检测 | 无需管理员，覆盖 Win10 1909+/Win11 |

具体 crate 版本在运行时锁定于 `Cargo.lock`/`apps/gui/package-lock.json`；新增依赖需评估维护活跃度、许可证与安全公告，核心路径优先纯 Rust 实现（见 NFR-06）。

## 1.5 rshelld 后台服务职责与生命周期

### 1.5.1 职责

1. **会话持有者**：SSH 连接、PTY、本地 ConPTY、影子终端、滚动缓冲、RunRecord、SFTP 传输、用户会话日志与触发规则的唯一运行地。
2. **权限裁决者**：按连接角色（CLI 控制器 / GUI 用户会话控制器 / GUI 观察者）校验每个会话操作（权限矩阵见文档 02 第 2.6 节）。
3. **配置与凭据服务**：作为 SQLite 与 Credential Manager 的唯一访问进程，向 GUI/CLI 提供 `config.*`、`keys.*`、`knownhosts.*` 等 IPC 操作。
4. **观察窗口协调者**：维护观察窗口抑制状态（持久化于 SQLite settings），在 CLI 操作时决定是否拉起/通知 GUI（见文档 06 第 6.2.3 节）。
5. **诊断出口**：daemon 日志、CLI 结构化错误码（NFR-07）。

### 1.5.2 启动、单实例与自启

- **单实例**：进程启动时创建命名互斥量 `Local\RShellDaemon-<userSID>`（`CreateMutexW`）。若已存在则立即以退出码 `0` 结束（新实例不做事）。`<userSID>` 由 `GetTokenInformation(TokenUser)` 取得固定字符串 SID。
- **启动顺序**：
  1. 初始化日志（`%LOCALAPPDATA%\RShell\logs\daemon.log`）与 panic hook（记录后退出进程，不吞掉崩溃）。
  2. 取得单实例互斥量与关闭事件。
  3. 打开/迁移 SQLite（`%LOCALAPPDATA%\RShell\config.db`）；初始化 `ConfigStore`。
  4. 读取设置：全局 TTL、观察窗口抑制状态、日志级别等。
  5. 生成 32 字节随机 token，写入 `%LOCALAPPDATA%\RShell\daemon.token`（临时文件 + 原子重命名，文件 ACL 仅当前用户可读写）。
  6. 创建首个 pipe 实例（`\\.\pipe\rshell-<userSID>-v1`，DACL 仅当前用户 `FILE_ALL_ACCESS`，`FILE_FLAG_FIRST_PIPE_INSTANCE` 保证唯一），然后进入 accept 循环（每个连接创建新实例）。监听就绪后才允许客户端连接。
  7. 不再依赖启动者：即使由 CLI 拉起也独立存在，直到用户注销/系统关机/优雅退出/崩溃（SRV-01、SRV-05）。
- **CLI 按需拉起**见文档 05 第 5.3 节；GUI 采用同样的 ensure-daemon 流程。
- **登录自启**：安装器写入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 值 `RShellDaemon = "<install>\rshelld.exe"`；设置中可关闭（删除/恢复该值）（NFR-05、SRV-01）。
- **退出**：
  - 正常退出路径（`rshell daemon stop`、安装卸载、系统注销）：daemon 关闭 pipe 监听，向所有客户端发送 `daemon.shutdown` 事件；依次销毁所有会话（文档 04 第 4.8.3 节）；关闭 SQLite（checkpoint WAL）；删除 token 文件；释放互斥量；退出码 0。
  - 崩溃/被杀：不执行清理，由操作系统回收套接字、PTY、子进程（本地 shell 子进程通过 Job Object 随进程关闭被终止，见文档 04）；下次客户端连接时自动拉起新 daemon，token 重新生成。

### 1.5.3 日志

- `tracing` 输出到 `%LOCALAPPDATA%\RShell\logs\daemon.log`，按天或单文件 10 MiB 轮转，保留最近 5 个文件（NFR-07）。
- 级别默认 `info`，可通过 `%LOCALAPPDATA%\RShell\config.db` 设置 `daemon.log_level`；`RShell_DAEMON_LOG=debug` 环境变量仅用于开发诊断。
- 脱敏：密码、密钥口令、token、OTP、私钥内容不得进入日志；请求日志仅记录 op、session_id、耗时、结果码（文档 02 第 2.8 节）。

## 1.6 会话模型与所有权

| 维度 | Agent 会话（owner=cli） | 用户会话（owner=gui） |
| --- | --- | --- |
| 创建者 | CLI `new`（含 `--local`） | GUI 主窗口（SSH 或本地终端） |
| 控制器 | CLI 角色（同一用户 token 的 CLI 连接均可控制） | 创建它的 GUI 连接 + 窗口归属；GUI 连接断开即关闭 |
| GUI 角色 | 仅 Observer（只读，可订阅/看快照/列表） | 无独立观察窗口；主窗口终端本身即交互界面 |
| CLI 可见性 | 可见（`list/status/run/...`） | 不可见，CLI 操作返回 `SESSION_NOT_FOUND` |
| TTL | 有，默认 600s（可由全局配置/会话覆盖） | 默认 0（不限时）；随 GUI 窗口/进程生命周期结束 |
| 缓冲/历史 | 仅内存影子终端；销毁即失，不落盘 | 仅内存终端缓冲；可按 TOOL-08 配置写入会话日志（默认关闭）；会话关闭即失（日志文件除外） |
| 日志（TOOL-08） | 禁止 | 可按配置记录到文本文件 |
| 触发规则（TOOL-03） | 禁止 | 允许 |
| 观察窗口 | 有页签；关闭窗口不影响会话 | 无 |
| 关闭触发 | `kill/close`、TTL、SSH 断线、daemon 退出 | 用户关闭标签/窗口/退出 GUI、SSH 断线、daemon 退出 |
| 凭据持久化 | 禁止（仅本次请求传入） | 允许通过 Credential Manager 绑定（文档 10） |

会话统一抽象：`SessionActor` 持有 `SessionMeta { id, name, owner, state, created_at, last_activity, ttl_secs, shell_kind, endpoint_summary, cols, rows }`、`ShadowTerminal`、`OutputTap`、`RunManager`、`SubscriberRegistry` 与资源句柄。Agent 会话是“控制器来自 CLI、带 TTL、无日志/触发、可观察”的用户会话特化，二者共享终端/SSH/PTY 内核（GEN-01）。

## 1.7 并发模型与模块职责

### 1.7.1 运行时结构

- daemon 使用一个多线程 Tokio runtime。每个连接一个轻量 `ConnectionTask`：读取帧、解析请求、按 `op` 分发。耗时操作（建立 SSH 连接、认证、SFTP 传输）不阻塞连接任务。
- **会话 Actor 模型**：每个会话一个 `tokio::task`（SessionActor），拥有该会话的可变状态；其他任务（PTY reader、连接请求、订阅、TTL 定时器）通过有界 `mpsc` 消息与它交互。所有关键状态变更（输入写入、resize、影子终端 feed、Marker 处理、Run 状态机、TTL 刷新、订阅注册/注销、快照请求）串行发生在 SessionActor 内，避免锁竞态（CLI-14、SRV-03）。
- **PTY 读任务**：独立任务读取 SSH channel / ConPTY master 的原始字节，发送 `RawChunk` 到 SessionActor 的有界队列。队列满时对远端施加背压（暂停读取）；绝不因为订阅者慢而丢弃 PTY 字节。
- **写路径**：SessionActor 将输入字节发送到 PTY writer task（有界队列）；`resize` 走 SSH `window-change` 或 ConPTY resize。
- **订阅者**：每个订阅一个独立有界队列（默认 4 MiB / 2048 帧）。SessionActor 向队列 `try_send`，满则标记该订阅过期并丢弃其后续事件，尽力发送 `sub.resync_required`（不阻塞其他订阅者、PTY 或 CLI）。连接任务异步写 pipe，慢 GUI 只会阻塞自己的写任务。
- **快照**：SessionActor 处理 `snapshot` 作业时分块序列化（每块 ≤ 256 KiB），块间让出以继续处理 PTY 输出；快照起始 `seq` 固定，期间的新输出进入订阅者队列（从 `seq+1` 开始），快照结束后再发送 `snapshot.end`，客户端先装快照再回放已缓冲的 `seq > snapshot.seq` 事件（文档 02 第 2.5 节、文档 06 第 6.4 节）。
- **阻塞操作**：SQLite（rusqlite）在专用的 blocking 线程/`spawn_blocking` 上执行并串行化；Windows API（Credential Manager、DPAPI、Argon2id、文件系统）通过 `spawn_blocking` 调用；不在 async 任务中直接持锁跨 await。

### 1.7.2 各 crate 职责边界

| crate / 模块 | 负责 | 不负责 |
| --- | --- | --- |
| `rshell-types` | 需求中所有跨进程/跨模块结构体：会话元数据、订阅事件、RunResult、Profile、工具规则、错误码枚举、ID 生成约定、路径/常量 | I/O、tokio、Windows API |
| `rshell-proto` | pipe 名称规则、token 文件读取/写入、帧编解码（≤16 MiB）、请求/响应/事件信封、客户端连接辅助（连接、重连、请求 id 匹配）、服务端 ACL/单实例管道辅助 | 业务 op 语义 |
| `rshell-terminal` | 影子终端封装、OSC 6973 标记拦截、增量编码解码、文本/ANSI 提取、快照分块序列化、尺寸/模式暴露 | SSH/PTY/GUI |
| `rshell-ssh` | 直连/代理/跳板连接链、认证方法、known_hosts 校验回调、PTY channel、SFTP subsystem、ssh-agent/证书、keepalive | 会话生命周期、终端缓冲 |
| `rshell-core` | SessionActor、ShellAdapter（探测/run 包装/输入键映射）、RunManager、订阅注册表、TTL 定时器、观察者/控制器权限校验（由 daemon 传入角色上下文）、Zmodem 会话状态机接入、用户会话触发/日志钩子、通知事件 | Windows 进程管理、SQLite 细节、Tauri |
| `rshell-config` | SQLite schema、迁移、CRUD、设置读写、profile/规则/密钥元数据/known_hosts 持久化 | 连接/密钥加密本身 |
| `rshell-secrets` | Credential Manager 封装、DPAPI 加解密、SSH 密钥生成/导入/导出/口令保护、文件 ACL、Argon2id | 业务授权决策 |
| `rshell-zmodem` | Zmodem 协议编解码/状态机与文件读写回调 | 会话路由（由 rshell-core 调用） |
| `rshell-daemon` | 进程生命周期、单实例、token、PipeServer、模块装配、UiCoordinator、配置/凭据/密钥/规则 IPC 处理器、崩溃前清理尽力而为 | 具体会话算法 |
| `rshell-cli` | 参数解析、ensure-daemon、请求构建、输出/JSON/NDJSON、退出码、`--show/--no-show` 语义到请求字段的映射 | 直接操作 SSH/PTY/SQLite |
| `rshell-gui`（src-tauri） | 窗口管理（main/observer，每窗口独立进程）、pipe 客户端、Tauri 命令与事件桥、托盘（仅首个主窗口）、剪贴板/文件对话框、锁屏覆盖 | 会话/凭据/配置直接访问（全部经 daemon） |
| `apps/gui/src` | 主界面、终端渲染、观察页签、SFTP/密钥/规则/设置界面、i18n、主题、高亮渲染 | SSH/后台逻辑 |

## 1.8 全局约定

- **ID**：会话 ID `s_<uuidv7>`；运行 ID `r_<uuidv7>`；订阅 ID 连接内单调 u64；Job/传输/规则/profile/folder/key 等持久对象 UUID v4 字符串；CLI 会话名在活跃 Agent 会话内唯一（不区分大小写），默认不设名。
- **时间**：daemon 内部单调时钟用于 TTL/超时/耗时计量（`Instant`），墙上时间（UTC RFC3339）用于元数据展示；TTL 计时不受系统时间修改影响。
- **字节/乱码**：协议为 UTF-8 JSON；终端数据为解码后的 UTF-8 字符串（编码转换规则见文档 07 第 7.4 节、影子终端见文档 04 第 4.3 节）；二进制文件传输走 SFTP/Zmodem 专用通道不经过 JSON 文本字段（SFTP 文本编辑器按小文件 UTF-8/base64 传输，见文档 09）。
- **路径**：用户配置、本机状态/日志/密钥/known_hosts 文件均位于 `%LOCALAPPDATA%\RShell\`（`config.db`、`daemon.token`、`logs\`、`keys\`）；安装目录可选（默认 `%LOCALAPPDATA%\Programs\RShell\`，所选目录在安装时加入用户 PATH）；日志模板中的相对路径相对日志根目录解析。
- **错误信封**：`{ code, message, details? }`；完整错误码表见文档 12 第 12.7 节。daemon 所有 handler 返回 `Result<T, ApiError>`，不向客户端泄漏内部 panic/backtrace。
- **版本**：协议版本 `v:1`；`config.db` 用 `PRAGMA user_version` 管理迁移；Session 表只存在内存，无版本迁移问题。

## 1.9 关键流程（跨模块）

### 1.9.1 CLI 冷启动建立会话（CLI-01/03、CLI-10）

1. `rshell new ...` 解析参数并校验（必要参数、密钥文件存在性等）。
2. ensure-daemon：尝试连接 pipe；失败则用命名互斥量保护拉起 `<exe_dir>/rshelld.exe --background`（若不存在则查 PATH），轮询 token 文件与 pipe 连接直到就绪（≤5s，退避 50–200ms）；失败返回 `DAEMON_UNAVAILABLE`。
3. 发送 `session.create`（含 endpoint、auth 参数、shell、TTL、`ui_mode`、`local` 等）；daemon 建立连接、认证、探测 shell、初始化影子终端，返回 `SessionInfo`。
4. daemon 的 UiCoordinator 根据 `ui_mode` 与抑制状态决定是否拉起/通知 GUI（文档 06）。
5. CLI 输出 `session_id`/JSON；退出。会话继续由 daemon 持有。

### 1.9.2 观察窗口打开与续流（OBS-01/02/07）

1. 观察窗口由独立进程 `rshell-gui.exe --observer` 启动并连接 daemon（必要时 ensure-daemon），以 `client="observer"` 注册为观察连接（同用户 token）；daemon 的 `ObserverCoordinator` 在 `gui_conns` 中将其标记 `is_observer=true`，并在 `ui.observer_opened` 后将其加入 `open_gui`。
2. 当没有已打开的观察窗口连接时，daemon（新建 Agent 会话自动路径或 CLI `ui.show_session`）拉起独立观察进程；观察进程创建/显示 `observer` WebviewWindow，向 daemon 发送 `ui.observer_opened` 并获取活跃 Agent 会话列表；对每个可见页签发送 `observer.subscribe`（role=observer）。若观察窗口已打开，daemon 仅向 `open_gui` 中已打开的观察窗口连接发送 `ui.command ensure_observer { target, focus, reason }`，不会发给主窗口连接。
3. daemon 校验角色后注册订阅，发送 `snapshot.begin/chunk/end` 与后续 `term.output`；GUI 先应用快照再回放缓冲事件。
4. 用户关闭观察窗口：GUI 先发送 `ui.observer_closed`（daemon 置抑制并持久化），再销毁窗口/订阅连接；daemon 会话继续运行（OBS-05/06）。

### 1.9.3 daemon 优雅退出与故障（SRV-06）

| 事件 | 行为 |
| --- | --- |
| SSH 连接断开/keepalive 超时 | 对应会话结束：销毁资源、移除页签、GUI 显示断开/关闭；CLI 下一次操作 `SESSION_NOT_FOUND`；不影响其他会话 |
| CLI 进程退出/崩溃 | Agent 会话继续；其未完成的同步 `run/wait` 请求随连接断开被取消等待（run 本身继续在远端执行直到完成或会话 TTL 到期，见文档 04 第 4.8/4.9 节） |
| GUI 崩溃/被杀/正常退出 | 所有 owner=gui 的用户会话关闭（无日志保留要求）；Agent 会话不受影响；观察窗口自动弹出状态：正常退出按关闭窗口处理（抑制），异常断开不改变抑制状态；GUI 重启后可重新订阅（若抑制状态允许/手动打开） |
| daemon 崩溃/被杀 | 所有活跃会话丢失（内存态，不恢复、不落盘历史）；pipe 断开；GUI 显示“后台服务已重启/会话丢失”并自动重新 ensure-daemon；下一次 CLI 调用自动拉起新 daemon；新 daemon token 重新生成 |
| 系统注销/关机 | daemon 收到退出请求后尽力优雅清理（Job Object 保证本地子进程不残留）；Agent 会话不保留 |

## 1.10 关键架构决策（Why）

| 决策 | 理由 | 被否决方案 |
| --- | --- | --- |
| daemon 持有会话，CLI/GUI 只做客户端 | CLI 进程短命，会话需要跨调用持久复用（CLI-03/04）；GUI 可独立崩溃重启而不终止 Agent 会话（SRV-06） | CLI 自己持有 SSH：无法跨进程复用；GUI 内嵌会话：关闭 GUI 即断会话且无法无头运行 |
| 每用户一个 daemon + Named Pipe（带用户 SID 的 pipe 名、ACL + token） | Windows 本地 IPC 无端口暴露、天然按用户隔离；同一用户多进程协作只需本地 ACL 与 token | 本地 TCP 端口：其他本机进程/防火墙风险、端口冲突；WebSocket：无必要复杂度 |
| Agent 会话仅内存态、无历史/日志 | 明确需求（SRV-04、OBS-08、CLI-13）：关闭即消失，避免 Agent 会话内容被意外持久化；同时避免数据库/日志写入成为高频输出的瓶颈 | 落盘 SQLite/文件：违背需求且带来清理/隐私问题 |
| 影子终端在 daemon，GUI xterm 只做显示 | capture/wait/重开快照不依赖 GUI；CLI 与 GUI 看到同一终端状态；关闭观察窗口后一切继续工作（OBS-05/07、TERM-07） | 从 GUI xterm 抄屏：无 GUI 时无法 capture；快照不一致 |
| 观察者只读在协议/daemon 强制，而非仅前端禁用 | 满足 OBS-03 的安全边界；GUI 观察连接没有任何写操作可调用；权限矩阵集中在一处 | 只在前端禁输入：绕过前端即可控制 Agent 会话 |
| 观察窗口独立于主窗口，每窗口独立 GUI 进程 | 需求要求独立窗口（OBS-01）；主窗口关闭最小化到托盘/退出不影响 Agent 会话；主窗口已运行但观察窗口未开时，daemon 可独立拉起 `--observer` 进程并等待其确认，避免把主窗口误当观察窗口；每个进程单连接简化窗口/会话所有权 | 把 Agent 页签混在主窗口：用户关闭主窗口或布局变化影响观察；同一进程多 Webview 共享连接导致观察窗口无法按连接确认打开（曾造成 `show` 超时） |
| 配置/凭据操作统一经 daemon | 单写者避免 SQLite 多进程锁冲突；凭据只在 daemon 内存与系统中流转；CLI 与 GUI 得到一致的配置视图（文档 11） | GUI 直写 SQLite：锁竞争、迁移不一致；GUI 直读 Credential Manager：边界扩大 |
| 前端 React/TS、后端 Rust 的分层 | 与需求指定技术路线一致；Rust 处理协议/并发/SSH/PTY，TS 侧重交互 | 全 Rust GUI（egui/Slint 生态与 Xshell 级界面组件成本高）；Electron（体积/内存明显更大） |

## 1.11 需求覆盖对照

| 需求 | 实现位置 |
| --- | --- |
| GEN-01/04 | 本文 1.1–1.4、1.7；文档 06/07 |
| SRV-01 | 本文 1.5.2；文档 12 安装/自启 |
| SRV-02 | 本文 1.6；文档 02 第 2.6 节 |
| SRV-03 | 本文 1.7.1；文档 02 第 2.5 节 |
| SRV-04 | 本文 1.6；文档 04 第 4.1/4.5.3/4.8 节；文档 12 第 12.4 节 |
| SRV-05 | 本文 1.5.2/1.9.3；文档 04 第 4.8 节；文档 03 第 3.8 节；文档 09 |
| SRV-06 | 本文 1.9.3；文档 04 第 4.9 节；文档 12 故障测试 |
