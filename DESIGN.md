# RShell 设计文档（根文档）

> 本文档是 RShell 的**唯一权威设计依据**。任何 Agent 会话在任何任务动手前必须先完整阅读本文档。
> 修改功能必须先修改设计文档并保证逻辑自洽，再修改代码；代码完成后必须与设计文档一致，不一致时以本文档为准修改代码。
> 本文件为树状设计文档的根：只保留项目概述、全局约定、核心决策与导航索引；模块级细节见 `docs/design/01`–`12`。

---

## 设计文档导航

| 文档 | 内容 | 一句话说明 |
| --- | --- | --- |
| [docs/REQUIREMENTS.md](docs/REQUIREMENTS.md) | 需求权威基线 v1.15（85 条，GEN/CLI/OBS/SRV/AUTH/TERM/GUI/SFTP/KEY/TOOL/NFR） | 所有设计/实现/测试的验收依据 |
| [docs/design/00-requirements-traceability.md](docs/design/00-requirements-traceability.md) | 需求追踪矩阵 | 85 条需求 ↔ 设计章节 ↔ 测试/验收（85/85 全覆盖） |
| [docs/design/01-architecture-and-daemon.md](docs/design/01-architecture-and-daemon.md) | 架构总览与后台服务 | 进程架构、Cargo workspace、`rshelld` 生命周期、并发模型、会话权限 |
| [docs/design/02-ipc-protocol-and-security.md](docs/design/02-ipc-protocol-and-security.md) | IPC 协议、角色与安全 | Named Pipe、JSONL 信封/操作/事件、权限矩阵、认证字段规范、安全约束 |
| [docs/design/03-ssh-transport-auth-hostkeys.md](docs/design/03-ssh-transport-auth-hostkeys.md) | SSH 传输、认证与主机密钥 | russh 连接链、代理/跳板、认证编排、known_hosts 校验策略 |
| [docs/design/04-session-engine.md](docs/design/04-session-engine.md) | 会话引擎、Shell 交互与 `run` 语义 | SessionActor、影子终端/事件序号、ShellTracker/OSC 6973、run/wait/TTL、本地会话 |
| [docs/design/05-agent-cli.md](docs/design/05-agent-cli.md) | Agent CLI 与命令契约 | `rshell` 命令集、参数、认证交互、JSON/NDJSON、退出码、并发/TTL 语义 |
| [docs/design/06-agent-observer-window.md](docs/design/06-agent-observer-window.md) | Agent 观察窗口（只读页签） | 独立窗口/页签、启动即全屏（F11 切换）、抑制状态机、双强制只读、快照续流、自动弹出 |
| [docs/design/07-terminal-and-rendering.md](docs/design/07-terminal-and-rendering.md) | 终端引擎、渲染与输入 | xterm.js + 影子终端双引擎、编码、键盘/IME/粘贴、resize、主题、ConPTY |
| [docs/design/08-gui-shell-and-profiles.md](docs/design/08-gui-shell-and-profiles.md) | 图形界面主窗口、会话管理与桌面集成 | 布局/会话树/多标签多窗口、认证对话框、i18n/主题、托盘、SQLite 表 |
| [docs/design/09-sftp.md](docs/design/09-sftp.md) | SFTP 文件管理 | 本地/远端树状浏览器、右键菜单、编辑器、传输队列与生命周期 |
| [docs/design/10-profiles-keys-credentials-lock.md](docs/design/10-profiles-keys-credentials-lock.md) | 密钥、凭据、known_hosts 与工作区锁定 | 密钥生成/导入/导出、CredMan 绑定、known_hosts 管理、主密码/自动锁定 |
| [docs/design/11-terminal-tools.md](docs/design/11-terminal-tools.md) | 终端工具、会话导入与日志 | 会话底部快速命令栏、高亮、触发规则、Zmodem、Xshell 导入、会话日志 |
| [docs/design/12-packaging-nfr-testing.md](docs/design/12-packaging-nfr-testing.md) | 非功能、打包发布与测试验收 | 性能/稳定性/安全、NSIS/MSI 安装卸载、路径/常量、错误码总表、测试/CI/验收 |

**当前阶段**：M0–M4 已实现并交付（Rust workspace + Tauri GUI + NSIS 安装包），需求 85/85 覆盖、设计文档与追踪矩阵已通过 `scripts/check-traceability.mjs` 校验；后续修改必须继续遵循“先改设计再改代码”的约束，实现状态见第 9.1 节。

---

## 1. 项目概述

RShell 是运行在 Windows x64 上的桌面 SSH 客户端（对标 Xshell 8 的完整功能目标），同时提供面向 AI Agent 的可编程 CLI：

- **普通用户**：使用 GUI 管理会话树、多标签/多窗口终端、多会话同步输入/批量发送、会话标签窗格垂直/水平/瓷砖排列与合并所有排列、跨窗口拖拽会话/拖出桌面新建窗口、非活动页签后台输出徽标、SFTP 树状文件浏览器、密钥与 known_hosts、会话底部快速命令栏、高亮/触发规则、Zmodem、会话日志、Xshell 会话导入、工作区锁定。
- **Agent**：通过 `rshell.exe` CLI 创建并复用有状态持久交互式会话（真实 PTY shell），执行 `run` / `send` / `capture` / `wait` / `signal` / `resize`，以 `--json`/NDJSON 获取结构化结果；无重复登录、支持多 Shell（bash/zsh/dash/PowerShell/cmd/本地 ConPTY）、TTL 自动销毁。
- **观察者**：Agent 操作时自动弹出独立只读观察窗口（也可 `--show` 显式重开），实时显示终端画面/快照，用户可本地滚动、复制、搜索，但协议层与界面层双重强制不可输入、不可控制、不可终止。

### 1.1 运行环境

| 项 | 说明 |
| --- | --- |
| 平台 | 仅 Windows x64：Windows 10 1909 及以上、Windows 11 |
| 技术栈 | GUI：Tauri 2 + React + TypeScript + Ant Design 6 + xterm.js（`@xterm/xterm` 及 fit/search addon）；前端状态用 React state、自写 i18n（`i18n.ts` 的 `tr`）、原生 Pointer 拖拽；无第三方编辑器框架 |
| 核心/后台 | Rust：Tokio、`russh`、`russh-sftp`、`ssh-key`、`portable-pty`、`alacritty_terminal`、`encoding_rs`、`rusqlite`（bundled/WAL）、`clap` v4、`tracing`、Argon2id |
| 本机 IPC | Windows Named Pipe `\\.\pipe\rshell-<userSID>-v1` + UTF-8 JSON Lines（每帧 ≤ 16 MiB） |
| 持久化 | 用户配置 SQLite `%LOCALAPPDATA%\RShell\config.db`；凭据 Windows Credential Manager（DPAPI）；私钥文件 `%LOCALAPPDATA%\RShell\keys\` |
| 安装 | NSIS（默认每用户）+ WiX MSI；安装目录可选（默认 `%LOCALAPPDATA%\Programs\RShell`）；所选目录自动加入用户 PATH 并广播环境变更；缺 WebView2 自动安装；无需管理员 |
| 外部文档 | 各模块官方文档/依赖见第 8 节与各子文档 |

### 1.2 范围与里程碑

- 需求基线 85 条全部属于最终验收范围（GEN-03）：允许按 M0–M4 分期，但不得把任何需求永久降级为“不支持”。
- M0：后台服务/协议/会话内核（SSH+PTY+影子终端+多 Shell）/CLI 无头链路；
- M1：Agent 观察窗口全链路；
- M2：用户侧 Xshell 主体（主窗口/会话树/认证/多标签/终端/主题/本地终端/密钥）；
- M3：Xshell 工具集（SFTP 树状浏览器/规则/Zmodem/锁定/日志/导入）；
- M4：安装打包/自启/托盘/兼容性/性能/完整回归。

---

## 2. 文件结构

当前仓库已实现 M0–M4；目录布局依据 01 §1.3，包含维护的 Agent skill 与安装资源：

```text
RShell/
├── DESIGN.md                       # 根设计文档（本文档：权威依据/全局约定/导航）
├── CLAUDE.md                       # Agent 强制工作规则（含规则 5：Skill 同步）
├── skills/
│   └── rshell/SKILL.md             # 面向 Agent 的 RShell CLI/观察窗口权威使用说明（随安装器部署）
│       └── references/cli-reference.md  # 全量 CLI 命令、API 操作目录、权限与示例
├── docs/
│   ├── REQUIREMENTS.md             # 需求基线与验收（85 条）
│   ├── tests/                      # M0–M4 里程碑测试用例与执行记录
│   └── design/                     # 树状拆分设计文档集
│       ├── 00-requirements-traceability.md
│       ├── 01-architecture-and-daemon.md
│       ├── 02-ipc-protocol-and-security.md
│       ├── 03-ssh-transport-auth-hostkeys.md
│       ├── 04-session-engine.md
│       ├── 05-agent-cli.md
│       ├── 06-agent-observer-window.md
│       ├── 07-terminal-and-rendering.md
│       ├── 08-gui-shell-and-profiles.md
│       ├── 09-sftp.md
│       ├── 10-profiles-keys-credentials-lock.md
│       ├── 11-terminal-tools.md
│       └── 12-packaging-nfr-testing.md
├── scripts/check-traceability.mjs  # 需求/链接/追踪矩阵校验脚本
├── Cargo.toml                      # Rust workspace（resolver=2、统一 lint/profile）
├── crates/
│   ├── rshell-types/               # 共享数据结构、错误码、ID、常量、配置模型（无 I/O）
│   ├── rshell-proto/               # Named Pipe 传输、JSONL 编解码、帧限制、token/ACL
│   ├── rshell-terminal/            # 影子终端（alacritty_terminal）、编码、捕获/ANSI、快照
│   ├── rshell-ssh/                 # 连接链/认证/代理/跳板/ssh-agent/证书/SFTP
│   ├── rshell-core/                # SessionActor、订阅、ShellAdapter、run/wait、TTL、Zmodem 接入
│   ├── rshell-config/              # SQLite schema/migrations/仓储（仅 daemon 使用）
│   ├── rshell-secrets/             # Credential Manager、DPAPI、密钥文件、Argon2id
│   ├── rshell-zmodem/              # Zmodem 协议与状态机
│   ├── rshell-daemon/              # bin: rshelld；PipeServer、UiCoordinator、生命周期
│   └── rshell-cli/                 # bin: rshell；参数解析、ensure-daemon、输出/JSON/退出码
├── apps/gui/
│   ├── package.json                # 前端依赖与脚本（npm run build = tsc --noEmit + vite build）
│   ├── package-lock.json           # 前端依赖锁定（npm）
│   ├── index.html                  # 唯一前端入口（main.tsx 按窗口模式路由主窗口/观察窗口）
│   ├── src-tauri/                  # package rshell-gui；main.rs：Tauri 2 桥/多进程窗口/托盘
│   └── src/                        # React 19 + TS + Ant Design 6 + xterm.js 前端
├── installer/                      # NSIS 脚本与 helpers（PATH、凭据清理、skill 安装/卸载）
└── scripts/                        # check-traceability.mjs、build-release.ps1、make-icons.ps1
```

当前仓库无根 `tests/` 目录；Rust 测试位于各 crate 内（`#[cfg(test)]`），跨 crate 夹具/脚本按需创建，生命周期测试记录见 `docs/tests/`；本地构建产物 `dist/`、`target/`、`node_modules/`、`apps/gui/dist/` 不列入源码树（`.gitignore` 排除）。

依赖方向（禁止环依赖）：`rshell-types` 为底座；`rshell-proto/terminal/ssh/secrets/zmodem` 依赖 types；`rshell-config` 依赖 types + secrets 引用类型；`rshell-core` 依赖 types/terminal/ssh/zmodem（需要时经 daemon 注入配置服务）；`rshell-daemon` 依赖 core/proto/config/secrets/types；`rshell-cli` 与 `rshell-gui` 仅做协议客户端（依赖 types/proto），不直接访问 SQLite/CredMan/SSH。

---

## 3. 命名与约定（全项目统一，禁止擅自变更）

| 约定 | 值 | 用途 |
| --- | --- | --- |
| 进程名/二进制 | `rshelld.exe`、`rshell.exe`、`rshell-gui.exe` | daemon、CLI、GUI |
| Named Pipe | `\\.\pipe\rshell-<userSID>-v1` | 仅本机、DACL 当前用户、单实例首实例标志 |
| 协议版本 | 帧内 `v: 1`；不兼容变更递增 `-vN` 管道后缀与协议版本 | 02 §2.2/§2.3 |
| 单实例互斥量 | `Local\RShellDaemon-<userSID>` | daemon 单实例 |
| 用户数据根 | `%LOCALAPPDATA%\RShell\`（`config.db`、`daemon.token`、`keys\`、`logs\`、`logs\sessions\`） | 所有用户级状态/日志/密钥 |
| 安装目录 | 默认 `%LOCALAPPDATA%\Programs\RShell\`（安装向导可选其他目录） | 每用户安装，无需管理员；所选目录自动加入用户 PATH |
| 自启注册表 | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\RShellDaemon` = `"<install>\rshelld.exe"` | 可被设置关闭；卸载移除 |
| 凭据 TargetName | `RShell/<ref>`：`profile/<id>/password`、`profile/<id>/key-passphrase`、`socks/<profileId>/<ruleId>/password` | Credential Manager 通用凭据；blob ≤ 2560 字节 |
| ID 约定 | 会话 `s_<uuidv7>`、run `r_<uuidv7>`、订阅 ID 连接内单调 u64；持久对象 UUID v4 字符串；CLI 会话名在活跃 Agent 会话内唯一（大小写不敏感） | 01 §1.8、02、04 |
| 角色/所有权 | `owner = cli \| gui`；连接角色 `cli \| gui`；会话角色 `controller \| observer`；用户会话仅创建它的 GUI 连接可控制；Agent 会话 GUI 只能 Observer；CLI 不可见用户会话 | 01 §1.6、02 §2.6 |
| 错误信封 | `{ "code": "...", "message": "...", "details": {...}? }`；`code` 大写下划线；完整表见 12 §12.7 | 所有 IPC/CLI 错误输出 |
| CLI 退出码 | 0 成功；1–255 远端 `run` 退出码（越界/信号→255 且以 status 消歧）；124 `run --timeout`；130 Ctrl-C；255 CLI/本地/daemon 错误及 `wait` 的 `WAIT_TIMEOUT` | 05 §5.8、12 §12.7.1 |
| 认证字段 canonical | `auth.prompt {request_id, kind, ...}`、`auth.answer {request_id, answers[]}`、`auth.cancel {request_id}`、`hostkey.confirm {request_id, host, port, key_type, fingerprint_sha256, known:false, hop_index?}`、`hostkey.reply {request_id, accept}` | 02 §2.7.2；其他文档不得使用旧字段 |
| 观察/窗口操作 | `observer.subscribe`、`session.attach`、`ui.window_opened`、`ui.window_closed`、`ui.session_move_window`、`ui.show_session`、`ui.observer_opened`、`ui.observer_closed`、`ui.command ensure_observer` | 02 §2.4.3、06、08 |
| 工具操作族 | `config.*`、`local.shells`、`creds.*`、`keys.*`、`knownhosts.*`、`lock.*`、`quickcmd.*`、`highlight.*`、`trigger.*`、`zmodem.accept/cancel`、`logs.session_toggle/session_status`、`import.xshell`、`session.clear_scrollback`、`sftp.*` | 02 §2.4.4；细节见 08–11 |
| SQLite | WAL；仅 daemon 访问；`PRAGMA user_version` 迁移；迁移前备份 `.bak-<ver>-<timestamp>`；表见 12 §12.6.2 | 01、08、10、12 |
| 时间/TTL | 单调时钟计 TTL/耗时，UTC RFC3339 存元数据；Agent/CLI TTL 默认 600s，可经 `daemon.default_ttl_seconds` 全局配置/单会话覆盖；`run`/`wait` 等待暂停、交互类 CLI 操作刷新、观察/列表不刷新；GUI 创建用户会话默认 `0` 不限时 | 04 §4.7、05 §5.9.2 |
| 编码 | 协议 UTF-8 JSON；终端支持 UTF-8/GBK/GB18030/GB2312/Big5/Shift_JIS/UTF-16LE，由 daemon 统一解码驱动影子终端；二进制旁路 | 07 §7.4、TERM-04 |
| 默认设置 | `ui.language=zh-CN`、`ui.theme_mode=system`、`ui.close_to_tray=true`、`terminal.scrollback=10000`、`logging.enabled=false`、`observer.suppressed=false`、`security.auto_lock_minutes=0`、`daemon.log_level=info` | 12 §12.6.3（其余见各功能文档） |
| 日志/轮转 | daemon/gui：`logs\daemon.log` / `logs\gui.log`，单文件 10 MiB 或按天，保留最近 5 份；会话日志默认 `logs\sessions`，默认关闭 | 12 §12.8、11 §11.8 |
| 路径引用 | 文档相对路径以仓库根为基准；子文档顶部 `../../DESIGN.md` 指向父文档，父文档索引全部子文档 | 规则 4 双向导航 |

---

## 4. 数据结构（核心模型摘要）

完整字段/约束/类型以各子文档为准，本节列出跨模块核心模型；实现时集中在 `rshell-types`（配置实体在 `rshell-config`），不得在客户端/DTO 各自复制出不一致字段。

```text
// 会话与运行（04、02）
SessionMeta { id: "s_<uuidv7>", name?: string, owner: Cli|Gui, state: Connecting|Ready|Busy|Closing|Closed,
              shell_kind, endpoint_summary, cols, rows, created_at, last_activity, ttl_secs?, exit_reason? }
SessionState = Connecting | Ready | Busy | Closing | Closed
RunRecord { run_id: "r_<uuidv7>", session_id, command, status: Running|Completed|TimedOut|Cancelled|Error,
            exit_code?, output_tail, truncated, started_at, duration_ms? }
ShellKind = Bash | Zsh | Sh | PowerShell | Cmd | Wsl{...} | 本地 ConPTY ...
RunResult(IPC) { session_id, run_id, status, exit_code?, output, truncated, duration_ms }

// 终端快照/事件（02、06、07）
ShadowSnapshot { seq, cols, rows, screen_lines(state/cursor/attrs), scrollback_lines, modes: bool[16], cursor, title? }
term.output { session_id, seq, data }        // 解码后的 UTF-8，事件 seq 连续
snapshot.begin { seq } → snapshot.chunk { data ≤256KiB } → snapshot.end { seq }（之后仅 seq+1 起事件）
session.closed { reason } / session.state / sub.resync_required / sub.end
订阅队列上限 4 MiB / 2048 帧，满则标记过期并尽力发 sub.resync_required

// SSH 连接/认证（03、05）
SshTarget/SshEndpoint { host, port, user?, proxy?, jump_hops≤8(无环), auth 链, host_key_policy: Strict|AcceptNew|GuiConfirm, cols/rows, ... }
AuthMethod = PublicKey{key, cert?} | Agent | Password | KeyboardInteractive | ...
主机密钥策略：Strict 默认（未知报错）/ AcceptNew（仅 CLI 未知写入）/ GuiConfirm（未知确认、变化阻止）；
变化/撤销永远阻止（HOST_KEY_CHANGED / HOST_KEY_REVOKED）；SHA256 指纹。

// IPC（02）
Frame = 一行 UTF-8 JSON；请求 { id, v:1, op, token, params?, ... }；响应 { id, ok, result|error }；事件 { event, ... }
连接握手 hello { role, client, protocol_version }（校验 token）；每连接在途请求 ≤64；单帧 ≤16 MiB。
权限矩阵见 02 §2.6（GUI 对 Agent 会话仅 observer.subscribe/session.attach 只读；其他写/控制一律 PERMISSION_DENIED）。

// 配置与工具实体（08、09、10、11）
Profile { id, name, folder_id, protocol: ssh, host/port/user, auth, proxy?, jumps[], terminal{cols,rows,scrollback,encoding,font?,theme?},
          logging? (inherit|on|off + overrides), ... }  // 不存密码/口令，仅 cred refs
QuickCommandGroup/QuickCommand; HighlightRule { pattern, is_regex, case_sensitive, colors, bold, enabled, order, scope };
TriggerRule { pattern, is_regex, case_sensitive, scope, enabled, once_per_session, cooldown_ms, actions:[Send|Notify|Sound] }
LoggingConfig { enabled, directory, filename_template, mode: append|overwrite, timestamp: none|time|datetime, encoding, flush_interval_ms }
KeyMeta { id, name, type, public_key, fingerprint_sha256, file_path, has_passphrase, created_at }  // 无私钥内容
KnownHostEntry { id, host, port, key_type, public_key, fingerprint_sha256, marker?, source: gui_confirm|cli_accept_new|import, added_at }
MasterPasswordHash = Argon2id PHC（v19, m=65536KiB, t=3, p=1, salt16, out32）存 settings `security.master_password_hash`
```

持久化位置：上述配置/规则/密钥元数据/known_hosts 存 `config.db`（表清单 12 §12.6.2）；Agent 会话元数据/缓冲/run 输出仅内存（SRV-04），销毁即失。

---

## 5. 架构与模块职责

### 5.1 进程与职责

```text
┌───────────────┐       Named Pipe JSONL (role=cli, token)      ┌──────────────────────────────────────┐
│ rshell.exe    │ ────────────────────────────────────────────▶ │ rshelld.exe（每用户单实例，daemon）   │
│ Agent CLI     │ ◀──────────────── 响应 / 事件 ─────────────── │  · PipeServer + 连接任务 + 权限裁决    │
└───────────────┘                                              │  · SessionActor × N（独立任务/队列）   │
                                                               │  · SSH（russh）/ PTY（ConPTY）/      │
┌───────────────┐       Named Pipe JSONL (role=gui, token)      │    影子终端（alacritty_terminal）      │
│ rshell-gui.exe│ ────────────────────────────────────────────▶ │  · 订阅注册表 / 快照 / TTL / RunManager│
│ Tauri 2 + Web │ ◀──────────────── 响应 / 事件 ─────────────── │  · SQLite（唯一写者）/ CredMan/密钥     │
│ 主窗口+观察窗 │                                              │  · SFTP / 规则 / 日志 / Import  │
└───────────────┘                                              └──────────────────────────────────────┘
```

- daemon 是**会话与资源的唯一持有者**、配置/凭据的唯一访问进程、权限唯一裁决者；CLI/GUI 均为协议客户端。
- 每个会话一个 `SessionActor`（Tokio task），通过有界 mpsc 串行处理输入、resize、影子终端 feed、标记、run 状态机、TTL、订阅/快照，避免锁竞态；PTY reader 独立任务，对远端背压而不丢弃字节；每订阅独立有界队列 4MiB/2048 帧，慢订阅者降级重订阅，不阻塞 PTY/CLI/其他连接。
- `rshell-terminal` 维护影子终端（`alacritty_terminal` + vte + OSC 6973 标记拦截）并负责增量编码解码、文本/ANSI 捕获、快照分块；GUI 使用 xterm.js 渲染同一解码流与快照，双引擎一致性由固定语料测试保证。
- 模块边界：`rshell-types`（共享模型/错误码/常量/ID）← 全部；`rshell-proto`（pipe/JSONL/token/ACL）；`rshell-terminal`；`rshell-ssh`；`rshell-secrets`；`rshell-zmodem`；`rshell-config`；`rshell-core`；`rshell-daemon`；`rshell-cli`；`rshell-gui`（src-tauri + 前端）。详细职责与依赖方向见 01 §1.3/§1.7.2。

### 5.2 关键接口约定

- 所有操作/事件/权限/认证字段以 [02 IPC 协议](docs/design/02-ipc-protocol-and-security.md) 为准；各功能文档只引用，不另起别名。
- daemon handler 统一返回 `Result<T, ApiError>`（`ApiError { code, message, details? }`），不泄漏 panic/内部路径/秘密。
- CLI 只依赖 `rshell-types`/`rshell-proto`；GUI Rust 桥只依赖 `rshell-types`/`rshell-proto`，不直接访问 SQLite/CredMan/SSH；`rshell-core` 不依赖 GUI/Tauri。

---

## 6. 核心流程

### 6.1 CLI 冷启动创建 Agent 会话（M0）

1. `rshell new ...` 解析参数并本地校验 → 连接 Named Pipe；失败则自动拉起 `rshelld.exe`（DETACHED_PROCESS，50ms→500ms 退避，总 10s）并重试 token 握手。
2. daemon 校验 token/角色；按参数校验 SSH 连接链（直连/代理/跳板）→ 主机密钥策略校验（未知按 GUI/CLI 规则）→ 认证链（publickey/cert/agent/password/keyboard-interactive；交互提示经 `auth.prompt`，CLI TTY/`--stdin-answers` 或返回 `AUTH_INTERACTIVE_REQUIRED`）。
3. daemon 建立 SSH 连接 + PTY 交互 shell，探测 ShellKind，启动 `SessionActor`（影子终端/订阅/TTL/RunManager），返回 `session_id`（与名称）。
4. 若自动弹出未被抑制（`observer.suppressed=false`）且未指定 `--no-show`：daemon 若没有已打开的观察窗口连接，则拉起独立 `rshell-gui.exe --observer` 进程（即使主窗口已在运行/隐藏到托盘）确保观察窗口打开；若观察窗口已打开则只向观察窗口连接发 `ui.command ensure_observer` 增量加页签；无图形/失败时静默继续，CLI 成功。
5. 详见 05 §5.3/§5.4、01 §1.9.1、06 §6.2.3。

### 6.2 `run` / 交互原语（M0）

- `run`：daemon 在同一会话串行执行（已有未完成 run 时默认 `SESSION_BUSY`，`--queue` 排队）；通过 ShellTracker + 私有 OSC 6973 完成标记判定命令完成（各 shell 适配见 04 §4.4），返回 `RunResult`（`status/exit_code/output/truncated/duration_ms`）；`--timeout` 到期返回 `timeout` 且不中止远端，由调用方 `signal`；`--follow` 以 NDJSON 发送 `event output`/`result`/`error`；stdout 仅纯 JSON，日志走 stderr。
- `send` 发送文本/按键（控制键映射）；`capture` 从影子终端取当前屏幕（默认去 ANSI，`--ansi` 保留）；`wait` 支持 pattern/idle/run/exit 四模式（超时 `WAIT_TIMEOUT` 退出 255）；`signal` 至少支持 Ctrl-C（中断）；`resize` 修改 PTY 尺寸并通知远端；等待/交互期间暂停 TTL。
- TTL：最近一次交互类 CLI 操作刷新；`run`/`wait` 等待暂停；观察/`list`/`status` 不刷新；超时销毁会话（SSH 断开、PTY 结束、缓冲丢弃、观察页签移除、无历史）。

### 6.3 观察窗口打开、快照续流与抑制（M1）

1. 首次满足条件：daemon 检查抑制状态（settings `observer.suppressed`）→ 未抑制且没有已打开观察窗口连接时，拉起独立观察进程 `rshell-gui.exe --observer`（无论主窗口是否已运行/隐藏；观察窗口启动即全屏展示，F11 切换全屏/窗口模式，不读写普通窗口几何；无图形自动路径静默、60s 冷却；显式 `show` 等待 `ui.observer_opened` 5s 超时）；已有已打开观察窗口时仅向观察窗口连接下发 `ui.command ensure_observer`。用户关闭观察窗口后只有 `client="observer"` 的观察窗口连接可上报 `ui.observer_closed` 并由 daemon/GUI 持久化 `suppressed=true`（多观察窗口最后关闭才抑制）；此后默认不再自动弹出；GUI 不提供手动打开入口，仅 `--show`/`rshell show` 显式解除抑制并自行拉起/聚焦独立观察窗口。
2. 页签打开/重开：`observer.subscribe` 建立订阅 → daemon 生成 `snapshot.begin(seq=S)` → 分块 `snapshot.chunk`（≤256KiB）→ `snapshot.end(S)`；期间新输出按 `seq > S` 进入订阅队列；客户端先装载快照再回放后续事件，保证不丢/不重/不错位；队列满/断流由 `sub.resync_required` 触发重订阅。
3. 只读双重强制：协议层 GUI 对 Agent 会话仅允许只读操作（写/控制/关闭均 `PERMISSION_DENIED`）；界面层 xterm 禁用 stdin/粘贴/控制快捷键，仅保留本地滚动/复制/Ctrl+F 搜索/F11 全屏切换；观察窗口/页签 resize 永不发送给 PTY；关窗只解除订阅，不影响会话/TTL/CLI。
4. 会话结束（TTL/kill/SSH 断线）：页签立即移除（可短暂原因提示），daemon 丢弃全部缓冲，不提供历史/回放/日志；重开窗口或重启 daemon 均不可恢复。

### 6.4 GUI 用户会话与工具链（M2–M3）

- 用户通过主窗口会话树/快速连接创建 SSH 或本地会话（owner=gui，仅创建连接可控制）：认证/未知主机密钥对话框按 02 §2.7.2 canonical 字段；连接后终端交互/搜索/主题/编码/resize 走用户会话所有权。GUI 崩溃/退出会关闭其用户会话（或按退出语义处理），不影响 Agent 会话。
- SFTP 工具面板复用同一 SSH 连接（独立 channel）以本地/远端树状浏览器懒加载目录并支持选中节点右键菜单（上传/下载/编辑/重命名/删除/权限/新建目录）与传输队列；快速命令固定为会话窗口最底部（状态栏上方）的 Xshell 风格横向栏并带管理弹窗；高亮/触发仅作用于用户交互会话；Zmodem 在 SSH 用户会话检测进入传输模式并暂停解码/影子/日志/触发；会话日志仅用户会话且可配置开关，异步有界写入失败不阻塞会话；Xshell `.xsh` 导入仅映射数据、不导入/不解密密码口令；工作区锁定使所有 GUI 窗口进入锁屏（会话/Agent/CLI 继续，锁是 UI 屏障非加密）。
- 详见 07、08、09、10、11。

### 6.5 daemon 生命周期与故障语义（M0，加固 M4）

- 启动：日志/panic hook → 单实例互斥量 → SQLite 打开/迁移 → 读取设置 → 生成 token 写 `daemon.token`（ACL 当前用户）→ 创建首 pipe 实例（仅当前用户 DACL）→ accept 循环。退出：关闭监听、通知客户端、销毁会话（释放通道/PTY/端口/句柄）、checkpoint SQLite、删除 token、释放互斥量。
- SSH 断线：仅该会话结束并移除观察页签，其他会话不受影响；GUI 崩溃/重启不影响 Agent 会话；daemon 崩溃/被杀：全部会话丢失（无恢复/历史），下次 CLI 调用自动重启新 daemon，GUI 显示断线并可重连。慢 GUI 仅影响自身订阅，不阻塞 daemon。

### 6.6 安全主链路（贯穿）

IPC 仅本机 Named Pipe + 当前用户 DACL + 每请求随机 token；观察只读在 daemon 裁决；凭据/口令存 Credential Manager（DPAPI）且日志/错误/SQLite 不落明文（canary 测试）；主机密钥默认严格；Tauri 禁远程内容、CSP/最小权限；进程无需管理员。详见 02 §2.8、10 §10.7、12 §12.4。

---

## 7. 关键设计决策与原因

| 决策 | 为什么 / 放弃的方案 |
| --- | --- |
| **后台 daemon 持有全部会话，CLI/GUI 都是客户端** | CLI 进程退出、观察窗口关闭都不能影响 Agent 会话，且多 CLI/GUI 连接需共享同一会话与状态；放弃 CLI 直接持 SSH 连接的方案（无法跨调用复用/观察）。 |
| **Rust 核心 + Tauri 2/React/TS GUI** | Rust 适合安全/并发 SSH/PTY/终端状态机；Tauri 2 使用系统 WebView2，体积与 Windows 集成（托盘/多窗口/NSIS）成熟；放弃 Electron（体积/权限开销）。 |
| **IPC：Windows Named Pipe + JSONL** | 仅本机、天然用户隔离、免端口/TLS；JSONL 易调试/演进、满足 NFR-01 本地延迟；放弃 TCP/WebSocket（暴露面/额外认证）。 |
| **双终端引擎：daemon 影子终端（alacritty_terminal）+ GUI xterm.js** | capture/wait/快照必须在无 GUI 时独立工作且与 GUI 一致；影子终端保证 daemon 侧真实状态，xterm.js 负责高质量渲染；固定语料一致性测试防分叉。 |
| **观察窗口只读「协议 + 界面」双重强制** | 仅 UI 只读可被 IPC 绕过；仅协议只读无法防误触/粘贴；daemon 权限矩阵为权威，界面纵深防御并保留本地查看；观察窗口不使用 `session.input` 路径。 |
| **观察窗口独立进程 + 抑制状态机（settings `observer.suppressed`）** | 每个 GUI 窗口一条进程和连接，观察窗口由 `rshell-gui.exe --observer` 独立承载并上报 `client="observer"`；主窗口存在时 daemon 也必须按连接角色判断并拉起独立观察窗口，避免把主窗口误当观察窗口（曾导致 `rshell show` 超时）。用户关闭窗口是明确意图，不能每次 CLI 调用再弹；仅显式 `--show`/`rshell show` 才解除（GUI 不提供手动入口，且不要求预先启动主窗口）；无图形环境静默/冷却避免阻塞 Agent；状态持久化跨 GUI 重启。 |
| **TTL 语义：等待/交互操作暂停，观察/查询不续期** | 防止 Agent 正在 `run`/`wait` 或 CLIAgent 需要交互时被误杀，同时避免用户观看/轮询无限续命；超时销毁无历史符合需求“关闭即看不见”。 |
| **`run` 单会话串行 + `--queue`，等待期允许原语并暂停 TTL** | 保证输出/退出码不错配；v`im/sudo/top/REPL` 需要 `run` 等待期间用 `send/capture/wait/signal` 交互，不能简单粗暴锁死；`SESSION_BUSY` 给默认快速失败语义。 |
| **ShellTracker 用私有 OSC 6973 完成标记 + shell 适配** | 普通提示符正则不可靠（多行/主题/自定义 PS1）；私有标记可精确取退出码且不污染可见终端（被影子终端拦截，不进入用户显示/日志）；按 shell 探测并 `--shell` 覆盖。 |
| **用户会话所有权绑定创建它的 GUI 连接** | 防止其他窗口/连接越权控制用户终端；GUI 断开即关闭用户会话，Agent 会话由 daemon/TTL 管理；CLI 不可见用户会话。 |
| **无历史：Agent 会话纯内存，不写 SQLite/磁盘** | 需求 SRV-04/OBS-08；数据库只存用户配置/规则/元数据（无终端内容）；会话日志只对用户会话且默认关闭；销毁即不可恢复。 |
| **配置/凭据：SQLite + Credential Manager（不存密文/明文）** | CredMan 提供系统级用户绑定（DPAPI），避免自造加密与主密钥管理；SQLite 只存 ref/元数据；私钥文件 ACL 仅当前用户且永不经 IPC 返回内容。 |
| **主机密钥策略：默认严格、变化永不自动接受** | 防 MITM；GUI 未知可显式核对指纹确认（source `gui_confirm`），CLI `--accept-new` 仅未知；变化只能由用户删除旧 known_hosts 条目后重连（避免误点“信任”）；`@revoked` 直接拒绝。 |
| **认证采用统一链 + canonical `auth.prompt/answer/cancel`** | password/keyboard-interactive/口令/OTP 共用请求-应答协议，支持多轮/跳板/CLI 应答流/GUI 动态表单；失败错误码可操作；所有文档单一字段规范避免歧义。 |
| **编码在 daemon 统一解码驱动影子终端** | 保证 GUI 显示与 `capture`/快照/wait 一致（TERM-04）；Zmodem/SFTP 二进制绕开解码；流式增量解码避免多字节截断。 |
| **Zmodem 在解码器前原始字节检测 + 流式读写** | 协议二进制不能进文本 JSON/影子终端；检测到 `ZRQINIT`/`ZRINIT` 后暂停解码/影子/事件/日志/触发并阻断输入，协议字节直写 SSH；文件流式分块不整文件内存（TOOL-04/NFR-02）；仅 SSH 用户会话。 |
| **工具规则作用域严格区分** | 高亮仅显示层 decoration（不改输出/capture/日志）；触发仅用户交互会话、Agent 永不触发 send；快速命令仅用户会话且观察无入口；日志仅用户会话可开关，Agent 永不记录（TOOL-01/02/03/08、SRV-04）。 |
| **锁定是 UI 屏障而非磁盘加密** | TOOL-06 要锁定窗口但不阻碍 CLI/Agent 会话运行；全窗口不透明锁屏 + 隐藏 DOM/快捷键；Argon2id 存哈希；忘记主密码可清除重置（不需旧密码、不清凭据/配置）；明确不自称磁盘加密。 |
| **会话日志异步有界队列（4 MiB）** | 磁盘慢/满不能阻塞 PTY/影子/订阅/capture（NFR-02）；溢出丢弃并通知 `LOG_OVERFLOW`/`LOG_WRITE_FAILED`，不中断会话；flush 500ms；编码/模板清洗防路径穿越。 |
| **Xshell 导入只映射可映射数据、不接触秘密** | 安全约束：不破解/不解密密码口令，导入后提示重输；支持 INI 编码检测与字段映射，未知项报告 warning；单文件事务、不修改源文件、并发 `IMPORT_BUSY`。 |
| **打包：每用户安装 + WebView2 检测 + NSIS/MSI** | NFR-05/无需管理员；安装目录可选（默认 `%LOCALAPPDATA%\Programs\RShell`），所选目录写入用户 PATH 并广播 `WM_SETTINGCHANGE`、卸载精确移除、升级换目录清旧条目；自启 HKCU Run 可开关；卸载停止进程并询问删除配置/凭据（默认保留）；升级保留数据并自动备份数据库。 |
| **单一错误码表 + 稳定退出码** | 客户端/Agent 依赖稳定错误语义；所有错误含可操作建议且不泄漏内部细节；新增/修改必须同步 12 §12.7 与追踪矩阵。 |
| **设计文档树状拆分（根 + docs/design/01–12 + 00 追踪矩阵）** | 项目规模大（>300 行、>3 模块），按功能粒度拆分便于 Agent 按需加载与精确实现；根文档保留全局约定/决策/导航，双向链接；需求/设计/测试通过 00 矩阵强制闭环。 |

**踩坑/易错记录（实现时注意）**：

- 旧文档曾混用 `ui.ensure_observer`/`observer.window_*`/`forward.*`/`auth.expired`/`flow_id` 等旧名；现已统一为 02 §2.4/§2.7.2 canonical（`ui.command ensure_observer`、`ui.observer_opened/closed`、`request_id`/`answers`）；新增代码不得复活旧名。
- 观察者只读是机器校验项：新增任何会话写操作都必须同步 02 §2.6 权限矩阵与 `00` 矩阵测试，防止 GUI 观察连接获得写能力。
- `rshell-gui` 只是协议客户端，不能因方便在前端/壳层直连 SQLite/CredMan/SSH；配置与凭据操作一律经 daemon IPC，否则破坏单写者/安全边界。
- Agent 会话绝不写盘/日志；用户会话日志是唯一允许落盘的终端内容（且默认关闭）；不要把“无历史”误实现为连用户会话日志也禁止（与 TOOL-08 冲突）。
- 快照期间输出必须进入订阅队列按 `seq` 顺序回放；不能简单先发快照再开始订阅（会丢行），也不能在快照构建期间阻塞 PTY。
- Tauri 命令/事件桥必须有界队列（8 MiB/2048 条），满时触发重订阅而不是阻塞 daemon（慢 GUI 隔离）。

---

## 8. 外部依赖与 API 清单

| 依赖 / API | 用途 | 主要文档 / 参考 |
| --- | --- | --- |
| Tauri 2（WebView2、窗口/托盘/对话框桥） | GUI 桌面壳、多窗口（主/观察）、托盘、权限/CSP | 08、12；https://v2.tauri.app/ |
| React 19 + TypeScript + Ant Design 6 | 前端框架、组件、表单/树/表格/对话框 | 08；https://react.dev/ 、https://ant.design/ |
| xterm.js（`@xterm/xterm` + fit/search/web-links 等官方 addon） | 终端渲染、搜索、fit、链接 | 07；https://xtermjs.org/ |
| 自写前端模块（React state / `i18n.ts` / Pointer 拖拽） | 前端状态、双语文本（`tr(lang, zh, en)`）、页签/会话拖拽；无额外状态/i18n/拖拽/编辑器框架 | 07、08、09 |
| Tokio | daemon 异步运行时、任务/通道/定时器 | 01；https://tokio.rs/ |
| russh / russh-sftp / ssh-key | SSH2 连接/通道/认证、SFTP、密钥解析（配合自有 PPK/agent/代理/跳板） | 03、09；https://docs.rs/russh |
| portable-pty | Windows ConPTY 本地终端（PowerShell/cmd/WSL） | 07；https://docs.rs/portable-pty |
| alacritty_terminal（Term/Grid + vte） | daemon 影子终端、OSC 标记拦截、快照/capture | 04、07；https://docs.rs/alacritty_terminal |
| encoding_rs | 增量编码解码（UTF-8/GBK/GB18030/Big5/Shift_JIS/UTF-16LE 等） | 07；https://docs.rs/encoding_rs |
| rusqlite（bundled, WAL） | 配置/规则/密钥元数据/known_hosts 持久化 | 08、10、12；https://docs.rs/rusqlite |
| clap v4 / tracing / tracing-appender / regex / argon2 | CLI 参数与帮助、结构化日志/轮转、高亮/触发正则、主密码 Argon2id | 05、11、12 |
| Windows Named Pipes API | 本机 IPC、单实例首实例、DACL 当前用户、token 文件 ACL | 02；https://learn.microsoft.com/windows/win32/ipc/named-pipes |
| Windows Credential Manager（CredWrite/CredRead/CredDelete）+ DPAPI | 保存密码/口令/代理密码（`RShell/<ref>`）与密钥文件保护 | 10；https://learn.microsoft.com/windows/win32/api/wincred/ |
| Windows API：`CreateMutexW`、`GetTokenInformation`、Job Object、ConPTY、WebView2 Runtime | 单实例互斥量、SID、本地 shell 生命周期、终端/渲染 | 01、04、07、12 |
| OpenSSH agent（`\\.\pipe\openssh-ssh-agent`）与 Pageant | AUTH-04 公钥认证（不读取私钥文件） | 03 |
| NSIS / WiX MSI / WebView2 Evergreen Bootstrapper | 安装/升级/卸载、每用户部署、缺 WebView2 自动安装 | 12 §12.5 |
| 开发/测试工具 | Rust stable + cargo fmt/clippy/test；Node 24+、npm、TypeScript（`npm run --prefix apps/gui build` 内含 `tsc --noEmit`）；WebView2 CDP 自动化脚本 + Win32 窗口检测/手工清单；Docker/Linux 容器（OpenSSH/lrzsz 夹具）、Win32-OpenSSH | 12 §12.9 |

> 具体 crate/npm 版本在运行时锁定于 `Cargo.lock`/`apps/gui/package-lock.json`；引入新依赖需同步更新 01 §1.4 与 12 §12.9 的依赖审计项，不得擅自替换 GEN-04 技术路线。

---

## 9. 开发与调试指南

### 9.1 当前阶段

- 截至本文档版本：**M0–M4 已实现并交付**：Rust workspace（`crates/rshell-types/proto/terminal/ssh/config/secrets/zmodem/core/daemon/cli`）、Tauri 2 + React/TS GUI（`apps/gui`）、NSIS 安装器（`installer/`）与发布脚本（`scripts/build-release.ps1`）；里程碑测试用例文档见 `docs/tests/M0`–`M4`。
- 后续开发先阅读本文件 + 02（协议/权限）+ 对应功能文档；任何实现偏差必须先回写设计文档与 00 追踪矩阵。
- 参考环境（以仓库锁定为准）：Rust stable 1.96+、Node.js 24+、npm、Windows 10 1909+/Windows 11 x64、WebView2 Evergreen、NSIS 3；集成测试需要本机/容器 OpenSSH、可选 WSL 与 lrzsz（见 12 §12.9.1）。无需管理员权限。

### 9.2 常用命令

```bash
# 文档/追踪校验
node scripts/check-traceability.mjs

# Rust
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace
cargo build --release --manifest-path apps/gui/src-tauri/Cargo.toml --features custom-protocol

# 前端（apps/gui）
npm --prefix apps/gui install
npm --prefix apps/gui run build
npm --prefix apps/gui run dev        # 调试 GUI 时需运行在 1420

# 安装包/便携包（NSIS 3）
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-release.ps1 -Version 0.1.0
```

- 测试夹具：协议 golden、SSH 主机密钥/密钥材料、Xshell `.xsh` 样本与 12 §12.2 性能基准脚本按需放入 `tests/fixtures/`、`tests/perf/`（当前以各 crate 内测试与脚本化/手工 E2E 为主）；Docker/Linux 容器（OpenSSH + SFTP + lrzsz）用于真实协议/SFTP/Zmodem 集成测试；具体套件 ID 见 12 §12.9.1 与 00 矩阵。
- 调试/诊断：daemon 日志 `%LOCALAPPDATA%\RShell\logs\daemon.log`，GUI 日志 `logs\gui.log`；开发期可用环境变量 `RShell_DAEMON_LOG=debug`（仅诊断、不输出秘密）；Named Pipe `\\.\pipe\rshell-<userSID>-v1`，token `%LOCALAPPDATA%\RShell\daemon.token`；错误对象带 `code`/`message`/`details`，按 12 §12.7 定位；日志/错误不得包含密码/口令/token/终端内容。
- 注意：前端不直接访问 SQLite/SSH/CredMan（全部经 daemon IPC）；不要绕过 `rshell-proto` 手写帧；新增/修改操作/事件/错误码必须先改 02/12 文档与 00 矩阵；GUI 观察窗口只读路径不得调用任何写操作。

### 9.3 文档维护

- 文档校验脚本 `scripts/check-traceability.mjs` 必须通过：校验 85 个需求 ID 在 REQUIREMENTS 与 00 矩阵一一对应、矩阵每行有设计与验证列、全部 Markdown 相对链接文件存在。新增/变更需求/设计/错误码后同步运行。
- 设计/实现/测试的变更顺序：需求（REQUIREMENTS）→ 设计（DESIGN.md + 子文档）→ 追踪矩阵（00）→ 代码 → 测试/验收记录（回写 00 或各文档测试章节）。禁止先改代码后补文档。

---

## 10. 验收清单

| # | 场景 | 预期（详见） |
| --- | --- | --- |
| 1 | 干净环境运行 `rshell new` 创建会话 → `run` 返回正确退出码/JSON → 复用同一会话不重新登录 → `send/capture/wait/signal` 驱动 vim/sudo/top/REPL → `kill`/TTL 后资源释放且无历史 | 12 §12.9.3 UA-1、REQUIREMENTS §4；00 CLI/OBS/SRV 行 |
| 2 | 首次 CLI 调用自动拉起 GUI 观察窗口并实时显示 → 观察页键盘/粘贴无效且绕 UI 直发写请求被拒 → 关窗后 CLI 继续 → 后续默认不弹 → `--show` 重开快照续流 → 会话结束页签消失且无历史 | 12 §12.9.3 UA-2；06 §6.2.3/§6.3/§6.4；02 §2.6 |
| 3 | GUI 用户会话：密码/公钥/证书/agent/OTP/跳板/代理登录 → 终端中文/IME/复制粘贴/搜索/字体主题/resize → 快速命令（会话底部栏）/高亮/触发/日志/Zmodem → SFTP 树状浏览器/右键菜单/编辑器/大文件 → 工作区锁定/解锁 → 导入 Xshell 会话 | 12 §12.9.3 UA-3；07–11、00 GUI/SFTP/KEY/TOOL 行 |
| 4 | 安装：Win10/Win11 x64 标准用户无需管理员安装（缺 WebView2 自动安装）→ PATH/自启可开关 → 升级保留数据/数据库迁移备份 → 卸载停止进程、移除自启/快捷方式/PATH，并正确处理保留/删除配置与凭据 | 12 §12.5、§12.11；00 NFR-04/05 |
| 5 | 性能与稳定性：PERF-01..05 达标（回显 p95≤50ms、吞吐≥5MB/s、快照≤500ms、IPC p95≤50ms、10 会话 RSS≤150MB）；慢观察者/畸形 IPC/单会话洪泛不拖垮其他会话或 daemon；SOAK-24H 通过 | 12 §12.2/§12.3；00 NFR-01/02 |
| 6 | 安全：跨用户管道连接失败、错误 token 拒绝、权限矩阵全项通过、SQLite/日志/错误无 canary 秘密、主机密钥未知/变化/撤销正确、Tauri 无远程内容/CSP 生效、锁屏与 Agent/CLI 继续运行 | 12 §12.4；02 §2.8；10 §10.7 |
| 7 | 错误与诊断：CLI 稳定退出码与 `--json` 纯净错误对象、错误含可操作建议、daemon/gui 日志轮转且无敏感信息、常见故障可凭错误码/日志定位 | 12 §12.7/§12.8；05 §5.7/§5.8 |
| 8 | 文档/追踪闭环：`node scripts/check-traceability.mjs` 通过，85/85 需求 ID 在设计/追踪矩阵中有映射与测试/验收入口，全部相对链接有效，无旧操作名/旧路径 | 00 矩阵；12 §12.9 |

---

## 11. 已知限制

- **平台**：仅 Windows x64（Windows 10 1909+/Windows 11），不发布 Linux/macOS 产物；不支持 SSH1/Telnet/串口等非 SSH2 协议（Xshell 导入遇到不支持协议会跳过并报告）。
- **安全边界**：RShell 是每用户本地工具，同一 Windows 用户下的其他进程视为本地可信边界（可读取该用户 token/凭据）；工作区锁定是 UI 屏障而非磁盘加密，不能替代 Windows 账户/磁盘加密；OSC 52 等危险终端序列不实现剪贴板写入（除非未来安全评审），恶意远程输出不得触发 GUI 命令/脚本。
- **无历史**：Agent 会话终端内容/元数据仅内存、无持久化/回放/崩溃恢复；daemon 崩溃/被杀即全部会话丢失；仅用户会话在显式开启日志时写入文本文件。
- **Xshell 导入**：不破解/不解密密码、口令或密钥密码；含密码的项导入后需手工重输（warning），密钥需手工导入/绑定；无法映射的字段/协议报告 skipped/warnings，不保证 100% 兼容所有 Xshell 版本/私有扩展。
- **外部环境依赖**：WSL 本地终端依赖系统已安装 WSL 发行版；SSH agent 认证依赖 Windows OpenSSH agent/Pageant；WebView2 需安装（安装器自动处理，断网时需手动安装）；TLS/SFTP/Zmodem 等真实协议集成依赖测试环境 OpenSSH/lrzsz。
- **当前状态限制**：M0–M4 已实现并交付，已锁定依赖版本在 `Cargo.lock`/锁文件中；实际依赖行为（如 russh/alacritty_terminal/portable-pty 的版本差异）以当前实现与测试文档记录为准，若需偏离设计必须先修订文档。
- **协议/兼容**：协议 v1 不保证跨主版本的客户端/daemon 混用；不兼容变更必须递增管道版本并返回明确错误；降级安装不支持（旧 daemon 拒绝更高 `user_version` 数据库）。

---

## 12. 文档-代码一致性约束

- **唯一权威**：本设计文档集（`DESIGN.md` + `docs/design/01`–`12` + `00` 追踪矩阵）与 `docs/REQUIREMENTS.md` 是项目唯一权威依据；代码、测试、注释、提交说明引用的需求 ID/操作名/错误码/字段都必须与之一致。
- **先文档后代码**：任何功能新增/修改/缺陷修复涉及行为/接口/数据结构/错误码/UI/测试契约变化时，**必须先修改设计文档并保证逻辑自洽**（命名、数据结构、流程、接口、权限矩阵前后一致无矛盾），再修改代码；禁止先写代码后补文档。
- **代码与文档一致**：开发/修改完成后必须核对代码与设计文档；不一致时以设计文档为准修改代码；若发现设计文档本身有误，应先在设计文档中修正设计并说明原因，再同步代码。
- **树状拆分与双向导航**：本文件是根文档，保留概述/全局约定/核心决策/导航索引；模块细节在 `docs/design/` 子文档（01–12），每个子文档顶部链接回 `../../DESIGN.md` 并列出相关文档；根文档索引全部子文档与一句话职责。后续继续膨胀时按同规则向更深层拆分（`docs/design/<module>/<sub>.md`），并更新导航与索引。
- **需求追踪闭环**：任何需求/设计/错误码/操作变更必须同步更新 `docs/design/00-requirements-traceability.md`（保持 85 条一一映射与验证入口）、各文档“需求覆盖对照”及 `scripts/check-traceability.mjs` 校验通过；新增需求/错误码先改 REQUIREMENTS/12 §12.7 和 02，再实现。实现完成后在追踪矩阵/测试章节登记实际测试文件/用例/证据。
- **共享约定不可擅自变更**：第 3 节命名约定、路径/凭据键、协议字段/错误码、权限矩阵、常量上限只能按上述顺序修订文档后改动；各文档有冲突时以 `docs/REQUIREMENTS.md` + 02 协议规范 + 12 常量/错误码总表为准并回写修正所有引用。
- **验证要求**：文档改动后运行 `node scripts/check-traceability.mjs`（ID 完整性/追踪缺项/相对链接/旧命名检查）；代码阶段每次提交运行 12 §12.9.2 验证门禁（Rust fmt/clippy/test + 前端 `npm run --prefix apps/gui build`（含 tsc --noEmit）+ 文档校验），相关需求测试证据回写追踪矩阵；任何需求不得以“不支持/后续再说”永久降级（GEN-03）。
