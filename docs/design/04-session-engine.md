# 04 会话引擎、Shell 交互与 run 语义

> 父文档：[DESIGN.md](../../DESIGN.md)
> 覆盖需求：SRV-02、SRV-03、SRV-04、SRV-05、SRV-06、CLI-03、CLI-04、CLI-05、CLI-06、CLI-07、CLI-08（会话与本地 shell 部分）、OBS-02、OBS-05、OBS-07、OBS-08；支撑 AUTH-10（连接后 root 切换期间会话 busy/TTL 行为）、AUTH-11（SSH 登录后预设命令的会话内执行）、NFR-01、NFR-02、NFR-06。
> 相关文档：[02 IPC 协议](./02-ipc-protocol-and-security.md)、[03 SSH 传输与认证](./03-ssh-transport-auth-hostkeys.md)、[05 Agent CLI](./05-agent-cli.md)、[06 观察窗口](./06-agent-observer-window.md)、[07 终端与渲染](./07-terminal-and-rendering.md)、[11 终端工具与工作区](./11-terminal-tools.md)

---

## 4.1 会话模型

`rshelld` 内的 `SessionActor` 是会话的唯一所有者：它持有 SSH/PTY 连接、影子终端、Shell 状态机、run 记录、订阅者和 TTL。其他模块（IPC、SFTP、观察窗口）只能通过消息与它交互，不允许跨任务共享可变状态（tokio actor 模型）。

```rust
pub struct SessionId(Uuid);              // daemon 生成 UUID v7（时间有序）

pub enum SessionOwner {
    Cli,                                 // Agent 会话：仅 CLI 连接可控制；GUI 只能 observer.subscribe
    Gui { owner_conn_id: u64, window_id: String }, // 用户会话：仅创建它的 GUI 连接可控制
}

pub enum SessionKind {
    Ssh { host: String, port: u16, user: String, profile_id: Option<String> },
    Local { shell: LocalShellKind, cwd: Option<String> },
}

pub struct SessionMeta {
    pub id: SessionId,
    pub name: Option<String>,            // 同一 daemon 内唯一，CLI --name 或自动生成可省略
    pub kind: SessionKind,
    pub owner: SessionOwner,
    pub state: SessionState,             // Active | Disconnecting（Closed 在清理后从注册表移除）
    pub shell: ShellKind,                // Bash | Zsh | Sh | Ksh | PowerShell | Cmd | Wsl | Unknown
    pub size: TermSize,                  // cols/rows（1..=1000 校验）
    pub created_at: SystemTime,
    pub last_activity: SystemTime,
    pub ttl: Duration,                   // 空闲 TTL，默认 600s（CLI/Agent）；GUI 默认 0（不限时）
    pub busy: bool,                      // 有 run 正在执行
    pub current_run: Option<RunId>,
    pub exit_reason: Option<ExitReason>, // 仅 Disconnecting 阶段存在
}
```

**关键设计决定**：

- **会话只存在于内存**（SRV-04）：`SessionMeta`、影子终端、run 输出、订阅队列全部驻留 daemon 进程；不写 SQLite、不写日志文件、不落任何临时文件。重启或崩溃后会话必然丢失；无历史恢复接口。
- **每个会话独占一条 SSH 连接**：不复用连接跨会话。理由：认证、TTL、断线、资源回收相互独立；跳板链、SFTP 都挂在所属会话的连接上，销毁会话即释放整条链路（SRV-05）。多个会话到同一主机由服务器分别处理（Xshell 同样按会话建连）。
- **创建中的会话不进入注册表**：`session.create` 在连接/认证完成、shell/PTY 启动成功后才分配 `SessionId` 并注册；此前的失败以请求错误返回，不产生可查询的半成品会话。认证提示/主机密钥确认通过请求级事件（`auth.prompt`、`hostkey.confirm`）与发起连接交互，事件带 `request_id` 而非 `session_id`（03 第 3.6 节）。
- **连接与请求解耦**：`session.create`/`run.exec` 等长操作在每连接的任务中等待，不阻塞 daemon 其他会话；IPC 连接断开不取消已创建的 Agent 会话（SRV-05），但会取消该连接正在等待的 `session.create` 与未完成的等待请求。

### 4.1.1 会话注册表

`SessionRegistry`（daemon 单任务持有）：`HashMap<SessionId, SessionHandle>` + `HashMap<String, SessionId>`（名称索引）。`SessionHandle` 包含向 `SessionActor` 发送命令的 `mpsc::Sender` 与只读元数据快照。

- `session.list` 只返回**当前活跃**会话：一旦进入 Disconnecting 即从列表隐藏，避免新客户端订阅即将消失的会话；已订阅者仍收到 `session.closed`。
- 名称规则：`[A-Za-z0-9_.-]{1,64}`，同一 daemon 唯一；重名返回 `ALREADY_EXISTS`。未提供名称时 `name = null`。
- 并发上限：默认 64 个活跃会话（含创建中连接），超过返回 `RESOURCE_LIMIT`；可在 daemon 配置中调高（上限 256），防止失控的 Agent 创建耗尽句柄/内存。

### 4.1.2 权限（与文档 02 第 2.6 节一致）

- `owner = Cli`：`run.*`、`wait.*`、`session.input/signal/resize/capture/subscribe/set_ttl/set_encoding/kill` 均仅 CLI 连接可调用；GUI 观察者只能 `observer.subscribe`。**不存在任何 GUI 写入口**（OBS-03）。
- `owner = Gui { owner_conn_id, .. }`：仅创建它的 GUI 连接可执行控制操作；该连接断开时 daemon 关闭其全部用户会话（`reason: gui_disconnected`）；其他 GUI 连接不可见（`SESSION_NOT_FOUND` 或权限拒绝，由文档 02 统一处理）。
- Agent 会话不绑定创建它的 CLI 连接生命周期：CLI 进程退出后会话继续存在直到 TTL 或被其他 CLI/`rshell kill` 销毁（SRV-05）。

## 4.2 生命周期状态机

```
               session.create
  [Pending: Connecting → Authenticating → Starting]
                 │ 成功（分配 SessionId、注册、启动输出泵）
                 ▼
              Active  ◄──────────┐
              │  │               │
 run/输入/输出 │  │ 空闲计时到 TTL │（命令执行中 TTL 不触发）
              │  └──► Disconnecting ──► Closed（移除、释放、广播 closed）
              └─ SSH 断线/EOF/通道错误（output pump 发现）──► Disconnecting
```

- **Pending** 阶段：SSH 建立与认证（03 文档）、创建初始 PTY/shell 或本地 ConPTY、启动输出泵。任何一步失败：清理半成品（关闭 channel/连接/跳板链/本地进程），向请求方返回结构化错误，不注册会话。
- **Active**：正常收发；`busy` 表示当前存在执行中的 `run`。
- **Disconnecting**：停止接受新输入/run（返回 `SESSION_GONE`/`SESSION_NOT_FOUND`）；停止对外推送实时输出（输出泵先排空已到达的最终字节并用于完成进行中的 run 的捕获，再发关闭事件）；关闭 SSH channel/连接或结束本地进程；等待最多 2s 让对端给出 exit-status，然后强制清理。从注册表隐藏，已订阅者收到 `session.closed`。
- **Closed**：释放订阅队列、影子终端、run 缓冲、PTY、跳板链、SFTP 句柄、日志文件句柄（用户会话，11 文档）；日志写入“会话结束”收尾。**不保留任何可查询数据**（SRV-04、OBS-08）。
- 幂等销毁：`session.kill`/TTL/连接断开并发触发时，由 SessionActor 串行处理，只有第一次生效；后续返回 `SESSION_NOT_FOUND`（会话已移除）。

### 4.2.1 退出原因（ExitReason）

| reason | 触发 |
| --- | --- |
| `user_kill` | CLI `session.kill`（Agent 会话）或 GUI 关闭用户会话页签/断开连接结束用户会话（`gui_disconnected` 单独区分） |
| `idle_timeout` | TTL 空闲到期（4.8） |
| `ssh_disconnected` | 连接 EOF、网络错误、keepalive 超时、服务端主动断开、通道关闭 |
| `local_exit` | 本地 shell 进程正常退出（4.9） |
| `daemon_shutdown` | daemon 优雅退出时清理所有会话 |
| `gui_disconnected` | 用户会话所属 GUI 连接断开 |

`session.closed` 事件携带 `reason` 与可选 `exit_code`（若关闭前收到 shell/命令退出状态）。Terminal 内容不随事件外传任何历史。

## 4.3 影子终端与事件序号

每个会话在 daemon 内维护一个 `alacritty_terminal` 终端实例（与前端 xterm.js 渲染分离，见文档 07）：

- 网格大小由控制器的 `session.resize`（或创建时 `cols/rows`，默认 **120×30**）决定；PTY 输出字节先喂给影子终端解析，再以**解码后的 UTF-8 + ANSI 流**广播给订阅者（编码转换与解码见文档 07）。
- 滚动缓冲：默认 10,000 行（配置可调，1,000–100,000）；超出丢弃最旧行；`capture` 的 scrollback 范围即此缓冲。
- 每个会话维护单调递增 `seq: u64`：终端输出、resize、标题、编码变更、状态变化均占一个序号；`session.closed` 也带最终序号。订阅快照与续流按 02 第 2.5.1 节实现。
- **输出泵**（每会话一个 tokio 任务）：从 `russh` channel / ConPTY reader 读取字节 → 解码（07 文档）→ 提取 RShell 私有标记 OSC 6973（4.4.2）并从对流中剥离 → 喂影子终端 → 更新 `ShellTracker` → 向 SessionActor 发送批次事件（16ms 或 64KiB 合批；`run` 捕获即时处理不受合批延迟影响）。输出泵只做读取与解析，**绝不向订阅者队列阻塞写入**；订阅队列由 SessionActor 非阻塞投递，满则降级（02 第 2.5.2 节）。
- 影子终端解析必须处理：UTF-8 多字节跨块边界、CJK 宽字符（占 2 列）、组合字符、行尾逻辑换行、备用屏幕、光标/标题/模式（DECCKM、bracketed paste、鼠标模式）。这些状态用于快照与 `shell.query`，详细算法见文档 07。

## 4.4 Shell 状态机与命令完成判定

### 4.4.1 ShellTracker 状态

```rust
struct ShellTracker {
    shell: ShellKind,                    // 自动探测或 --shell 指定
    adapter: Box<dyn ShellAdapter>,      // 每种 shell 的包装语法与完成标记生成
    state: CommandState,
    last_prompt: Option<String>,         // 最近检测到的提示符文本（去 ANSI，≤256 字符）
    prompt_confidence: Confidence,       // High | Low
    cwd: Option<String>,                 // 最近一次命令报告的工作目录
    last_exit_code: Option<i32>,
    waiters: Vec<PendingWait>,           // wait.pattern / wait.idle / wait.exit
}

enum CommandState {
    Ready,
    Running { run: RunId, nonce: String, started_at: Instant },
}
```

- **就绪判定的唯一职责**：拒绝并发 `run`（`SESSION_BUSY`）与 TTL 判定；不依赖它来判定命令完成。**命令完成判定使用 OS 6973 标记**（4.4.2），因此即使 shell 提示符被用户自定义、无法识别，`run` 仍能准确获得退出码与边界。
- **提示符探测**（用于 `shell.query` 与创建后初始就绪）：优先使用 OSC 133 shell integration 标记（若用户 shell 已加载，如 bash/zsh 的 `preexec` 风格；daemon 解析 `133;A/B/C/D` 更新提示符/命令态）；否则使用启发式：最后一次输出后静默 ≥120ms，且屏幕最后一行（去 ANSI）匹配当前 shell 的提示符模式，或为会话开始后的初始提示。启发式只用于展示与状态参考，判定 `Low` 置信度时不伪造 prompt（`prompt: null`）。
- **创建后就绪**：PTY/shell 启动后等待首个提示符最多 5s；识别到则 `last_prompt` 有值，否则仍进入 Active，`prompt_confidence = Low`，允许接受 `run`（包装标记工作，不依赖提示符识别）。
- **空闲/执行态更新**：`Ready` 仅在两段 `run` 之间、且无未完成等待命令时；`run` 开始即 `Running`；收到对应 nonce 的完成标记或会话断开才回到 `Ready`。用户通过 GUI 在用户会话中输入命令不经过 `run`：此类输入只刷新 `last_activity`，不设置 `busy`（GUI 用户终端不需要 run 语义），`shell.query` 对用户会话不开放（仅 CLI agent 会话）。
- **自动探测 ShellKind**：本地会话由启动的 shell 可执行文件确定；SSH 会话优先取显式 `--shell` / profile.shell。未指定时 daemon 在连接后根据初始输出（含首个提示符，最多等待初始就绪窗口）调用 `detect_shell_kind` 启发式：出现 `powershell` 字样或行首 `PS ` 提示 → PowerShell；盘符路径 + `>` 且该行无 `$`/`#` → Cmd；其余（含 bash/zsh/sh/ksh）→ POSIX 适配器（ShellKind::Bash）。检测结果在首次 `run` 前确定并写入 `shell` 元数据；**适配器语法在首次 `run` 后固定**，不中途切换（防止命令边界错乱）；确需切换由 Agent 新建会话并显式 `--shell`。zsh/sh/ksh 使用同一 POSIX 包装；M0 不探测 WSL，WSL 属于 M2 本地终端（TERM-08）。

### 4.4.2 完成标记协议（私有 OSC 6973）

`run` 发送的命令由 ShellAdapter 包装，使 shell 在执行完用户命令后输出不可见 OSC 序列（cmd.exe 用唯一哨兵行）：

| Shell | 包装（示意，`<nonce>` 为 128 位随机 hex，`<cmd>` 为用户命令原文） |
| --- | --- |
| POSIX（bash/zsh/sh/ksh） | `printf '\033]6973;S;<nonce>;%s\033\\' "$PWD"; { <cmd>\n}; __rshell_ec=$?; printf '\033]6973;D;<nonce>;%s;%s\033\\' "$__rshell_ec" "$PWD"` |
| PowerShell | ``Write-Host "`e]6973;S;<nonce>;$($PWD.Path)`a" -NoNewline; & { <cmd> }; $ec = $LASTEXITCODE; if ($null -eq $ec) { $ec = 0 }; Write-Host "`e]6973;D;<nonce>;$ec;$($PWD.Path)`a" -NoNewline`` |
| cmd.exe | `<cmd> & echo __RSHELL_DONE_<nonce>__ %errorlevel% %CD%`（哨兵行无 OSC；命令本身以 `&` 连接；哨兵行会被 daemon 从输出流与捕获中剔除） |
| WSL（本地） | 经 `wsl.exe` 启动的交互 shell 内使用 POSIX 包装（`$PWD`/`$?` 语义在 WSL 内） |

规则：

- `S` 标记携带命令前 cwd；`D` 标记携带退出码与命令后 cwd。daemon 以 nonce 精确匹配本次 run；只接受处于 `Running` 且 nonce 匹配的标记，忽略迟到的旧标记。
- **剥离**：OSC 6973 序列（以及 cmd 哨兵整行）由 daemon 在喂影子终端/广播/捕获之前消费，不出现在终端画面、`capture`、`wait.pattern` 或日志中（02 第 2.5.1 节已约定 OSC 6973 不发送给客户端）。终端回显中的包装命令文本会显示给观察者（这是 Agent 在会话中真实键入的内容，OBS-02）；`run.exec` 捕获输出从 `S` 标记之后开始，到 `D` 标记之前结束，**不包含**回显的包装行、标记和随后提示符。
- **包装语法与命令原文**：`<cmd>` 原样插入。POSIX 包装在命令与右花括号之间保留换行（`{ <cmd>\n};`），因此命令末尾自带 `;` 或不带 `;` 都合法（实测 `echo semi;` 与多行/引号命令均可执行）。命令包含多行时直接作为整段输入发送给 PTY，由 shell 的续行提示处理；M0 不依赖 bracketed paste。含 NUL 字节的命令拒绝（`INVALID_ARGUMENT`）。PowerShell 命令里的 `& { }` 保留当前作用域/位置；退出码以 `$LASTEXITCODE` 为准，为空（未设置退出码的 cmdlet 成功路径）时用 0，失败 cmdlet 由 PowerShell 自身置非零；需要 `$?` 语义时由 Agent 显式检查。cmd.exe 的多行命令不支持包装（按单行 `&` 连接，含换行的命令拒绝 `INVALID_ARGUMENT`）。
- **完成判定**：收到匹配的 `D` 标记/哨兵行即记录 `exit_code` 并完成 run；不等待提示符出现。收到标记后 ShellTracker 转入 `Ready`（提示符探测异步更新 `last_prompt`）。若会话在标记前关闭/断线 → run 以 `status:"closed"` 结束（输出保留已捕获部分，不返回 `SESSION_CLOSED` 错误）。若 `run` 超过 `timeout` 未收到标记 → 返回 `timeout` 状态（不中断命令，状态仍 `Running`，4.5.2）。
- **Ctrl-C 中断兜底**：交互式 shell 收到 Ctrl-C 时可能连同包装列表一起中止（不会输出 `D` 标记，只回到提示符）。对当前 run 发送中断（`session.input` 中的 `0x03` 或 `session.signal interrupt`）后，daemon 解除该 run 的捕获并在屏幕重新出现提示符时（最后非空行等于 run 前的提示符，或匹配 `#`/`$`/`%`/`>` 启发式）立即以 `status:"completed", exit_code:130` 完成该 run；若中断后 200ms 已过且终端连续 400ms 无新输出、屏幕仍为提示符，也会完成。程序忽略 SIGINT 且未回到提示符时 run 保持 `Running`（不会误判完成，Agent 可再次 signal 或 kill）。
- **命令崩溃/退出 shell**：命令执行 `exit`/导致 shell 退出时不会有 `D` 标记，输出泵见 EOF → 会话进入 Disconnecting，进行中的 run 以 `status:"closed"` 完成并返回已捕获输出（`exit_code` 可为 null），随后 `session.closed` 携带可取得的 `exit_code`（若有）。
- **安全**：nonce 使用 `rand::rngs::OsRng` 生成，非密钥但防碰撞；标记内容只含退出码与 cwd，避免夹带敏感路径时泄露到日志（cwd 属会话元数据，不出现在 daemon 日志）。

### 4.4.3 建立后 root 切换（AUTH-10）

- `SessionActor` 对带 `root_switch` 的 SSH 会话（仅非 root 用户名；本地会话与 root 用户忽略）执行一次性状态机，阶段为 `AwaitShellPrompt → AwaitPasswordPrompt → AwaitRootPrompt`；在每次终端输出经过解码/过滤并写入影子终端后调用 `advance_root_switch` 读取屏幕最后非空行，不依赖提示符置信度。`run()` 对初始 pending 输出同样走该路径。
- 状态机与检测规则、超时（初始提示符 20s、等待提示符 30s、自动密码后等待 root 提示符 15s、手输密码等待 120s）、失败文案与安全约束见 03 §3.4.5。切换状态持有 root 密码的 `Zeroizing<String>`；自动发送一次后立即置空释放，`terminate` 时亦清空；自动发送直接调用传输通道写入，不进入终端回显/广播/日志/`run` 捕获。
- 失败通过 `emit_system_notice` 在会话终端写入并广播 `[RSHELL] 自动切换 root 失败：<原因>（可手动执行 su 或 sudo su）`（同时写会话日志若启用，内容不含敏感信息），随后允许会话继续；不自动重试。
- 切换期间 `root_switch.is_some()` 使 `is_busy()` 为真、`is_ttl_paused()` 为真（TTL 暂停），`next_deadline()` 纳入切换 deadline；`run.exec`/`run.start` 返回 `SESSION_BUSY` 且 `details.switching_root = true`；GUI 键盘输入与 `session.input` 不被阻断，以支持未保存密码时手动输入。
- 测试要点（单测）：root 提示符/密码提示识别、失败文案识别（认证失败/权限不足/非错误文本不误判）、已保存密码只发送一次、无密码时等待手动输入后成功、超时状态与 `SESSION_BUSY` 细节、终止清空。

### 4.4.4 登录后预设命令（AUTH-11）

- 仅 SSH 会话：`SshCreateParams.login_commands: Vec<String>` → `SpawnParams.login_commands` → actor 启动状态 `LoginCommandsState`；本地会话、CLI 直连/跳板链路不执行。`resolve_profile_source` 从 profile `connection.loginCommands` 读取已校验的非空命令列表；profile 校验在 `config_ops::normalize_profile` 完成（逐行去除首尾空白、忽略空行、最多 64 条、每条 ≤4096 字符、禁止 NUL/CR/LF，非法返回 `INVALID_ARGUMENT`）。
- 新会话启动、出现初始 shell 提示（20s 超时）后进入登录命令状态：若配置了 root 切换，先等待 AUTH-10 成功；root 切换成功后才发送预设命令；若 root 切换失败或超时，跳过预设命令并通过系统通知提示（不重试）。无 root 切换时直接等待初始 shell 提示。
- 命令按保存顺序逐条发送：每条直接通过传输通道写入 `trim(command) + "\r"`（由远端 shell 正常回显/执行，不进入 `run` 捕获，也不做脱敏）；每条之间无需等待（远端 shell 按序接收），发送完成后状态清零，每次新会话仅执行一次。
- 等待/切换/发送期间 `login_commands.is_some()` 使 `is_busy()` 为真、`is_ttl_paused()` 为真，`next_deadline()` 纳入对应 deadline，`run.exec`/`run.start` 返回 `SESSION_BUSY`（details 含 `running_login_commands: true`），GUI/输入通道不被阻断；`terminate` 清理状态。
- 覆盖需求 AUTH-11；测试要点：命令校验/trim/空行/上限、顺序发送、root 切换成功后的先后顺序、root 切换失败跳过并提示、无 root 切换等待初始提示后发送、超时、busy/TTL/terminate 清理。

## 4.5 `run` 执行语义

### 4.5.1 执行流程（`run.exec` / `run.start`）

1. daemon 校验权限（CLI 控制器）与会话状态：会话不存在/正在结束 → `SESSION_NOT_FOUND`/`SESSION_GONE`；`busy` → `SESSION_BUSY`（`details.current_run`）；`timeout` 必须 > 0 且 ≤ 24h，默认 120s（CLI `--timeout` 覆盖；daemon 配置可设上限）。
2. 生成 `RunId`（UUID v7）与 nonce；创建 `RunRecord`；按适配器生成包装文本并写入 PTY（`session.input` 同一写入路径，串行化）。
3. 输出泵从 `S` 标记起把去 ANSI 的文本累积进该 run 的捕获缓冲（上限 `capture_max_bytes`，默认 **8 MiB**，保留**末尾** 8 MiB 并置 `truncated=true`；终端影子缓冲不受此限制，受滚动行数限制）；同步喂影子终端供实时观察。
4. 收到 `D` 标记：记录 `exit_code`、`cwd`、`finished_at`；RunRecord 置 `Completed`；等待中的 `run.exec`/`wait.run` 获得结果；`busy=false`；更新 `last_activity`。
5. `run.exec` 返回结构（对应 CLI-05 `--json` 字段）：

```json
{
  "session_id": "…", "run_id": "…", "status": "completed",
  "exit_code": 0, "output": "...", "truncated": false, "duration_ms": 123
}
```

`status ∈ {"completed","timeout","closed"}`；`run.start` 立即返回 `{run_id}`，结果由 `wait.run` 获取（`wait.run` 阻塞至终态或超时返回 `WAIT_TIMEOUT`，不返回 `running`）。

### 4.5.2 超时语义（CLI-05）

- `run.exec --timeout` 到期未完成：返回 `status: "timeout"`, `exit_code: null`, `output` 为已捕获部分（同样 8MiB 截断规则），`duration_ms = timeout`；**不向远端发送中断/信号，不关闭会话**，命令继续运行，ShellTracker 仍为 `Running`。
- 超时后该会话上的新 `run.*` 返回 `SESSION_BUSY`，直到命令自行结束或 Agent 调用 `signal`/`send`（如 Ctrl-C）使其结束（标记到达后转 Ready）。Agent 也可 `session.kill` 销毁整个会话（终止远端进程）。
- `run.start` + `wait.run` 的超时只结束等待，不影响运行；`wait.run` 超时返回 `WAIT_TIMEOUT`。

### 4.5.3 RunRecord 与内存预算（SRV-04）

- 每会话保留最近 **16 条** RunRecord 元数据；已完成 run 的输出在**会话总捕获预算 32 MiB** 内保留，超出按最旧完成记录淘汰捕获输出（置 `evicted=true`，`wait.run` 仍可返回元数据与空输出），防止 Agent 反复执行大输出命令导致内存无限增长。进行中的 run 永不淘汰。
- 所有捕获仅存内存；会话销毁即释放（SRV-04）。`run.exec` 完成后输出随响应返回；CLI 进程退出后 daemon 不保留跨连接的历史查询接口用于已销毁会话。
- 输出清洗：捕获文本去除 ANSI CSI/OSC/单字符转义（除被剥离的 6973）、`\r` 进度行按终端解析后的“有效行”处理（逐行覆盖语义：同一行多次 `\r` 保留最后覆盖后的文本，不把中间进度帧全量拼进 output），CRLF 归一化为 `\n`；无效 UTF-8 按解码策略（07 文档）以替换字符表示。终端画面保留全部原始 ANSI 语义。`--ansi` 只影响 `capture`（从影子终端提取），不影响 `run` 结果（CLI-09）。

### 4.5.4 输入与等待原语（CLI-06/07）

| op | 语义 |
| --- | --- |
| `session.input` | `{mode: "text", data, append_newline?}` 写入 UTF-8 文本（`append_newline=true` 追加 `\r`）；`{mode: "keys", keys: ["ctrl-c","ctrl-d","tab","esc","up","down","left","right","enter","backspace",...]}` 映射字节/序列（见文档 07 的键表；`ctrl-c`=`0x03`、`ctrl-d`=`0x04`、`ctrl-z`=`0x1a`、`tab`=`\t`、`esc`=`\x1b`、方向键按 DECCKM 模式选择 `ESC[A` 或 `ESC OA`）。写入不等待回显，PTY 流控由内核/SSH 窗口自动背压（写半通道有界队列）。 |
| `session.signal` | 支持 `interrupt`（发送 `0x03` Ctrl-C）、`eof`（`0x04`）、`suspend`（`0x1a`）、`quit`（`0x1c`）；等价于注入控制字节，对本地/SSH 会话一致（Windows ConPTY 同样处理 Ctrl-C 字符；对 cmd/PowerShell 的 Ctrl-C 由 ConPTY 注入）。 |
| `wait.pattern` | `{regex, timeout, include_current?}`：`regex` 用 `regex` crate（RE2 风格，禁用回溯爆炸，长度 ≤4KiB）；在**请求之后**到达的终端文本流（去 ANSI，跨分块保留尾部 64KiB 匹配窗口）中查找；命中返回 `{matched:true, match:"…", elapsed_ms}`；超时返回 `WAIT_TIMEOUT`。`include_current=true` 先匹配当前屏幕文本。可在 `run` 执行期间使用（交互程序场景）。 |
| `wait.idle` | `{idle_ms, timeout}`：若请求时距最后一次输出已达 `idle_ms` 立即成功；否则等待连续 `idle_ms` 无输出后返回 `{idle:true, idle_ms:…}`；期间会话关闭返回 `SESSION_CLOSED`；超时 `WAIT_TIMEOUT`。 |
| `wait.exit` | `{timeout}`：等待会话进入 Disconnecting/Closed，返回 `{reason, exit_code?}`；已关闭则立即返回；超时 `WAIT_TIMEOUT`。 |
| `capture`（`session.capture`） | `{scope: "screen"\|"scrollback"\|"all", ansi: bool}`：从影子终端提取文本。`screen` 当前屏幕（按行，去尾随空格；保留行间空行）；`scrollback` 回滚历史；`all` 回滚+屏幕；`ansi=true` 按行输出 SGR（颜色/加粗/斜体/下划线/反显等）与制表符展开后的文本，不输出光标移动/清屏序列；`ansi=false`（默认）纯文本。响应 `{text, truncated?}`（文本上限 4 MiB，超出时保留开头 4 MiB 并置 `truncated=true`；与 `run` 保留末尾不同，便于排查命令开头）。 |

- 所有 wait/run 等待均在 SessionActor 内注册 waiter，带超时定时器；客户端断开时其未完成等待自动取消（不取消已启动的命令）。并发 wait 数量每连接 ≤64，超出 `RESOURCE_LIMIT`。
- 交互程序（vim/top/REPL/sudo 密码提示）不需要 `run`：Agent 用 `session.input` 输入、`wait.pattern` 等提示、`capture` 取屏幕、`session.signal` 发送 Ctrl-C（CLI-07）。`run` 仅用于“shell 执行一条命令并在完成后返回退出码”的场景；`run` 执行期间仍允许 `session.input`（对同一 Agent 会话，CLI 可向交互中的命令输入，例如 sudo 密码提示由 Agent 用 input 应答后 run 最终返回）——设计明确允许，input 不改变 Running 状态。`signal` 同理。
- `shell.query`：返回 `{shell, ready, busy, current_run?, cwd?, prompt?, prompt_confidence, last_exit_code, size}`（仅 CLI 控制器；权限见文档 02）。

## 4.6 `shell.query` 与提示符信息

- `cwd` 来源优先级：最近一次 run 标记中的 cwd > 提示符启发式解析（POSIX 的 `~` 展开为 `$HOME`? daemon 不解引用未知 home，保留原文不加猜测）> `null`。`cd` 由用户通过 GUI 输入时（用户会话不开放 query）不影响 Agent 会话；Agent 会话里通过 `session.input` 发送 `cd` 后 `cwd` 更新需等下一条 run 的 S 标记（或提示符启发式识别）。文档明确此限制。
- `prompt` 最多 256 字符、去 ANSI、截断时尾部加 `…`；不得包含换行；不缓存历史提示符，只保留最近一次。
- `shell.query` 不产生会话活动记录（不重置 TTL，不计入 `last_activity`）。

## 4.7 空闲 TTL 与自动关闭（SRV-01、OBS-08）

- **定义**：`idle_timeout`（TTL）= 会话“无操作”达到该时长后由 daemon 自动销毁并释放全部资源；**Agent/CLI 会话默认 600s（10 分钟）**，GUI 创建的用户会话默认 **0（不限时）**。每个会话创建时可来自：CLI `--ttl`（Agent 会话，秒/带单位，范围 60s–7d；显式值覆盖配置）、`session.create` 显式 `ttl_seconds`（0 表示不限时），或 daemon 全局配置 `daemon.default_ttl_seconds`（默认 600s，合法值 60–604800s，仅用于未显式指定 TTL 的 Agent/CLI 会话；无效值回退 600s）；CLI `session.set_ttl` 可修改 Agent 会话 TTL（空闲超时，不是绝对寿命；保持原 `last_activity` 计算 `expires_at = last_activity + ttl`，若新 ttl 已过期则立即进入关闭流程）。
- **活动定义**（`last_activity` 刷新条件）：接受终端输入（`session.input`/`signal`/GUI 键入/键输入）、PTY 产生输出字节、run 开始/结束、resize（`session.resize`/GUI 窗口调整），以及 CLI 对 Agent 会话的交互类操作（`run`、`send`、`signal`、`resize`、`capture`，含 `wait.run` 的完成查询，CLI-13）。**不刷新**：`session.list`、`session.status`、`shell.query`、订阅建立/续流（读取快照）、观察窗口开关/聚焦/滚动/复制、GUI 只读查看、`ui.show_session`。理由：观察者轮询与只读查看不能阻止 TTL 到期，否则 Agent 遗留会话会被 GUI 观察页无限续命（OBS-05 明确关窗不改变 TTL）。
- **等待中的 CLI 操作与执行中的命令**：会话正在执行 run（`ShellTracker` 为 `Running`）或存在未完成的 CLI `run.exec`/`wait.run`/`wait.pattern`/`wait.idle`/`wait.exit` 等待者时，**TTL 暂停**（CLI-13：正在等待的 run/wait 不计为空闲；长构建/交互程序运行中不因无输出被误杀）。run 结束（标记到达/命令完成）或最后一个 CLI 等待结束/取消时，以当前时间作为新的 `last_activity` 重新计时（即使期间无输出）。若 run 因超时返回而命令仍在执行，仍视为 Running，TTL 暂停；命令结束后才恢复计时。`wait.exit` 在会话关闭前一直保持暂停，因此不会出现“等待中的会话被 TTL 关闭”的歧义。这样不会出现“Agent 启动长任务后等待期间会话因 TTL 被误杀”。
- **检查实现**：SessionActor 内 `sleep_until(expires_at)` 的可取消定时器（TTL 变化时重置）；到期且 Ready、且距 last_activity ≥ ttl → 以 `idle_timeout` 进入 Disconnecting 强制销毁（不等待 2s 优雅退出，直接关闭 channel/连接/进程）。
- **通知与清理**：订阅者先收到最终 `session.closed { reason: "idle_timeout" }`（02 第 2.5.2 节可靠控制队列），随后观察窗口立即移除对应页签并清空该页签本地终端缓冲（OBS-08）；daemon 删除会话注册项与所有内存数据，之后任何 `session.status/capture/observer.subscribe` 返回 `SESSION_NOT_FOUND`（不保留墓碑/历史）。
- GUI 创建的用户会话默认 `ttl_seconds=0`（不限时），不继承 Agent/CLI 的全局默认 TTL；用户输入/输出仍刷新活动记录。若调用方显式传入非 0 `ttl_seconds`，则按同一空闲规则生效（GUI 默认路径不传）；已存在会话仅 Agent 可 `set_ttl`。

## 4.8 断线、异常与资源回收（SRV-05/06）

### 4.8.1 SSH 断线与 keepalive

- 输出泵/读取任务发现 SSH channel EOF、传输错误或 keepalive 连续 `max_missed` 次未响应：标记连接失效 → 会话进入 Disconnecting（`reason: ssh_disconnected`）→ 关闭本地资源并注销。
- 断线时若有进行中的 run：先排空已到达的输出并将其归入该 run 的 `output`，run 以 `status:"closed"` 返回（`exit_code` 若有则保留，否则 null）；随后推送 `session.closed`。
- GUI 用户会话页签在收到 `session.closed` 后立即移除并弹出简短原因提示（SRV-06：断线会话不保留死页签）；Agent 观察页签同理移除（OBS-08）。
- 不自动重连、不保存会话历史用于重连（SRV-06 明确不提供崩溃/历史恢复）；用户需重新创建会话。

### 4.8.2 GUI / daemon 异常

- **GUI 崩溃或断开**：daemon 检测到该 GUI 连接关闭 → 关闭 `owner_conn_id` 匹配的全部用户会话（`reason: gui_disconnected`），不触碰 Agent 会话（SRV-06）；观察窗口抑制状态按 02 第 2.3 节处理（异常断线不修改抑制状态）。GUI 重启后重新连接 daemon，Agent 会话仍在，观察窗口按 `observer_mode` 状态与显式操作决定是否显示。
- **daemon 被杀/崩溃**：全部 SSH 连接/本地进程由操作系统随进程退出关闭（SSH 连接 TCP 断开，远端 shell 收到挂断；本地 ConPTY 子进程由 Windows 作业对象/ConPTY 销毁保障）；会话全部丢失。下次 CLI 调用自动拉起新 daemon（文档 05 的 `ensure_daemon`）；GUI 侧显示 daemon 断开并自动重连新 daemon（旧会话页签清空，无恢复）。不实现会话恢复或日志回放。
- **daemon 优雅退出**（`rshell daemon stop` / 服务管理器停止）：停止接受新连接与创建；向所有会话发送 `daemon_shutdown` 终止流程（关闭连接/进程，等待最多 2s）；向连接广播 `daemon.shutdown` 事件；刷新日志、删除 token 文件（或保留供下次覆盖）、释放单实例锁后退出。

### 4.8.3 关闭流程细节

```
terminate(reason, exit_code?):
  通知订阅：session.closed{reason, exit_code?}（可靠队列，尽力发送）
  通知 SessionActor 内部 waiters：
     - wait.exit 立即完成
     - 进行中的 run.exec/wait.run → status closed（若有最终输出）
     - wait.pattern/wait.idle → SESSION_CLOSED
  关闭附加资源：SFTP 客户端与传输任务（09）、
                日志文件（用户会话，11）、本地进程树（ConPTY close + 超时 kill）
  关闭 SSH channel → 关闭 SSH 连接（含跳板链 JumpChain Drop/显式关闭）
  从 SessionRegistry 移除；释放影子终端（drop 清空格子）、捕获缓冲 zeroize/drop
  （SSH 连接关闭前对已处理字节不再保留）
  结束
```

- 句柄稳定性验收（SRV-05）：创建/销毁 100 次后 daemon 的句柄计数（进程句柄、socket、PTY、文件）不增长；所有 SFTP 任务与相关句柄必须在关闭路径逐一断言清理。
- 资源回收顺序保证：先停止接收新请求并从注册表移除（防止新订阅/输入竞态），再关闭 I/O，再释放内存；并发操作返回 `SESSION_NOT_FOUND`。

## 4.9 本地 Shell 会话（CLI-08、TERM-08、GUI-05 支撑）

- `LocalShellKind`：`Auto`（探测顺序：`pwsh.exe` → `powershell.exe` → `cmd.exe`）、`PowerShell`（区分 pwsh/powershell 由可执行文件探测）、`Cmd`、`Wsl { distro: Option<String> }`、或显式可执行文件路径。CLI：`rshell new --local [--shell auto|powershell|cmd|wsl[:distro]] [--cwd <dir>]`；GUI 的本地会话配置同样支持（文档 08/10）。
- **启动**：`portable-pty` 以 ConPTY 启动进程（伪控制台）；环境变量继承用户环境并设置 `TERM=xterm-256color`（WSL/PowerShell）、`COLORTERM=truecolor`、可选 profile 环境覆盖（不覆盖敏感变量到日志）。`cwd` 不存在 → `INVALID_ARGUMENT`。启动失败（可执行文件不存在等）→ `CONNECT_FAILED { stage: "local_spawn" }`。
- **进程与终止**：本地会话持有 ConPTY master 与 child；关闭时先发送 Ctrl-C? 设计：`session.kill`/TTL 直接关闭 ConPTY master（Windows 会向附加进程发关闭/终止信号）并等待 1s，子进程未退出则 `TerminateProcess` 进程树（通过 `JobObject` 在启动时绑定 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`，保证 shell 的子进程也随会话清理，无孤儿进程）。正常 shell `exit` → EOF → `local_exit`。
- **Shell 包装**：PowerShell/cmd/WSL 用 4.4.2 对应适配器；本地 PowerShell 退出码 `$LASTEXITCODE` 逻辑一致；cmd 哨兵行；WSL 内部走 POSIX 包装（`wsl.exe` 启动交互 shell 后经 ConPTY 输入包装命令，Windows 主机不解释 WSL 内命令）。本地 Bash（Git Bash 等显式路径）按 POSIX 适配器。
- **能力边界**：本地会话支持终端显示、交互原语、run、capture、用户会话日志（TOOL-08）与套用快速命令/高亮/触发规则（仅用户会话）；不支持 SFTP、Zmodem（除非后续明确）、远程主机密钥。Agent 本地会话（`rshell new --local`，owner=cli）同样只读观察、受 TTL 管理。
- 自动探测：本地启动的进程类型由 `LocalShellKind` 决定，无需猜测；WSL 内具体是 bash/zsh 由启动参数决定（`wsl.exe` 默认 shell），适配器统一 POSIX。

## 4.10 需求覆盖对照

| 需求 | 设计位置 |
| --- | --- |
| SRV-02 | 4.1.2、4.1（所有权与角色；与 02 第 2.6 节一致）、4.1.1 注册表 |
| SRV-03 | 4.3 输出泵与 SessionActor 非阻塞投递、4.5.4 等待取消；02 第 2.5.2 节 |
| SRV-04 | 4.1 设计决定（纯内存）、4.5.3 缓冲预算、4.7/4.8.3 销毁即释放、不落盘 |
| SRV-05 | 4.1 每会话独占连接、4.8.3 资源回收、4.6 清理顺序、4.5 客户端断开不取消 Agent 会话 |
| SRV-06 | 4.8.1 断线、4.8.2 GUI/daemon 异常、4.8.3 关闭流程、TTL 关闭 |
| CLI-03 | 4.1、4.2 生命周期、4.3 初始 PTY/shell、并发创建与上限 |
| CLI-04 | 4.1 会话元数据/名称、4.6 query、4.7 TTL 语义、02 的 list/status |
| CLI-05 | 4.4.2 完成标记与退出码、4.5.1 结果结构、4.5.2 超时、4.5.3 截断字段 |
| CLI-06 | 4.5.4 input/signal/wait/capture、4.2 状态、4.3 屏幕快照 |
| CLI-07 | 4.5.4 交互程序路径（input/wait.pattern/capture/signal 可组合，run 期间仍可 input） |
| CLI-08 | 4.4.1 自动探测、4.4.2 各 shell 适配器、4.9 本地会话（PowerShell/cmd/WSL） |
| OBS-02 | 4.3 影子终端/实时输出广播、4.4.2 包装命令如实回显、02 订阅流 |
| OBS-05 | 4.7 观察操作不刷新 TTL、4.8.3 关订阅不影响会话、02 协议 |
| OBS-07 | 4.3 seq 与快照基准、02 第 2.5.1 节快照续流、文档 06 实现 |
| OBS-08 | 4.2/4.7/4.8.3 会话结束即移除并释放全部缓冲、不提供历史接口 |
| AUTH-10 | 4.4.3（建立后 root 切换状态机、busy/TTL/deadline、系统失败提示）；协议与凭据见 03 §3.4.5、10 §10.3.2 |
| AUTH-11 | 4.4.4（SSH 登录后预设命令状态机、与 root 切换先后关系、busy/TTL/deadline、系统提示）；配置字段见 08 §8.3.2–§8.3.3 |
| NFR-01/02/06 | 4.3 合批与不阻塞、4.8 资源与错误语义、4.10 测试要点 |

## 4.11 测试要点

- **单元**：ShellTracker 状态转换（标记先到/迟到/错 nonce/无提示符）、run 包装器转义（含引号、`&&`、多行、末尾分号、空命令）、退出码解析（0/1/127/255/PowerShell 无 LASTEXITCODE/cmd `%errorlevel%`）、捕获清洗（`\r` 覆盖、ANSI 剔除、尾部截断标记）、TTL 时钟与 `busy` 暂停、RunRecord 淘汰；root 切换提示符/密码提示/失败文案识别与发送次数/无密码手动路径测试（03 §3.4.5）；登录后预设命令校验/trim/空行/顺序发送/与 root 切换先后/失败跳过/超时/清理测试（4.4.4）。
- **集成**（本地/容器 SSH 服务器 + 每种 shell 夹具）：
  - 创建→run 普通命令/非零退出码/多行输出/大输出截断/超时后仍在执行→signal 中断→再次 run；CLI 退出后会话存活，另一 CLI 复用执行。
  - bash/zsh/sh/PowerShell/cmd 各跑通 exit code、cwd 变化、交互程序（top/sudo 模拟/REPL）用 input+wait+capture+signal 操作。
  - TTL：默认/自定义 TTL 到期自动关闭、观察者轮询不续命、busy 中不关闭、完成后重新计时；kill 并发幂等。
  - SSH 断线、daemon 被杀、GUI 断开（Agent 会话存活、用户会话关闭）；资源回收 100 次循环句柄稳定。
  - 慢订阅者（4MiB 溢出）不影响 run 延迟与输出正确性（配合 02 测试）。
