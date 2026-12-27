# 02 IPC 协议、角色与安全

> 父文档：[DESIGN.md](../../DESIGN.md)
> 覆盖需求：SRV-02、SRV-03、NFR-03（本地 IPC 安全与权限部分），以及 OBS-02/03/07、CLI-09、CLI-14、CLI-15 的协议支撑。
> 相关文档：[01 架构总览](./01-architecture-and-daemon.md)、[04 会话引擎](./04-session-engine.md)、[05 Agent CLI](./05-agent-cli.md)、[06 观察窗口](./06-agent-observer-window.md)、[10 凭据与安全](./10-profiles-keys-credentials-lock.md)、[12 非功能与错误码](./12-packaging-nfr-testing.md)

---

## 2.1 传输层

| 项 | 设计 |
| --- | --- |
| 传输 | Windows 本地命名管道；**不监听任何 TCP/UDP 端口** |
| 管道名 | `\\.\pipe\rshell-<userSID>-v1`（`<userSID>` 为当前用户 SID，版本后缀随协议不兼容变更递增） |
| 访问控制 | 创建管道时显式设置安全描述符：DACL 仅允许当前用户 SID 完全控制；拒绝其他用户/匿名；`FILE_FLAG_FIRST_PIPE_INSTANCE` 创建首实例 |
| 认证 token | daemon 每次启动生成 32 字节随机 token（64 位十六进制），写入 `%LOCALAPPDATA%\RShell\daemon.token`（ACL 仅当前用户可读写，临时文件原子替换）；所有请求携带 token，daemon 使用常量时间比较校验；token 不写日志 |
| 客户端类型 | 首请求 `hello` 声明 `client: "cli" | "gui"`，daemon 记录连接类型，后续所有请求的权限判定依赖该类型；类型错误/未 hello 返回 `PROTOCOL_ERROR` |
| 单实例 | 管道首实例 + 命名互斥量 `Local\RShellDaemon-<userSID>` 双重保证 daemon 单实例（文档 01 第 1.5.2 节） |
| 最大并发连接 | 默认 64（设置可调），超限拒绝新连接并记录日志 |

> 设计边界：同一 Windows 用户下的任意进程本就能读取该用户令牌文件；token 与 ACL 的目标是防止其他用户、跨会话及非预期网络通道，不是防御已在本用户上下文运行的恶意软件（后者由 Windows 用户隔离与系统安全负责）。观察者只读则通过**协议权限**在同一用户内强制（见 2.6）。

## 2.2 帧格式与信封

- 编码：UTF-8 JSON Lines，每个帧为一个 JSON 对象 + `\n`（JSON 字符串内的换行会转义，故换行分隔安全）。
- 单帧上限：**16 MiB**（解码前检查字节数；超限返回 `PROTOCOL_ERROR` 并关闭连接；超大终端快照通过 `snapshot.chunk` 拆分，每块原始文本 ≤ 256 KiB；终端输出事件 `data` 单帧 ≤ 64 KiB 原始字节）。
- 版本字段 `v: 1` 出现在所有客户端→服务端请求中；版本不符返回 `PROTOCOL_ERROR`。
- 信封：

```json
// 请求（客户端 → daemon）
{ "v": 1, "id": 17, "token": "<64 hex>", "op": "session.input",
  "params": { "target": "s_0193...", "mode": "text", "data": "ls\r" } }

// 成功响应（daemon → 客户端）
{ "v": 1, "id": 17, "ok": true,
  "result": { "written": 3 } }

// 失败响应（daemon → 客户端）
{ "v": 1, "id": 17, "ok": false,
  "error": { "code": "SESSION_BUSY", "message": "会话已有运行的 run", "details": { "run_id": "r_0193..." } } }

// 事件（daemon → 客户端，主动推送）
{ "v": 1, "event": "term.output", "sub_id": 3,
  "payload": { "seq": 42, "data": "\u001b[32mok\u001b[0m\r\n" } }
```

- 请求 `id` 由客户端生成，连接内唯一（建议递增）；同一连接允许多个在途请求，响应可乱序，按 `id` 关联。
- 响应与事件共享连接；事件不带 `id`，以 `event` 字段区分。
- 未知 `op` 返回 `PROTOCOL_ERROR`；请求参数反序列化失败返回 `INVALID_ARGUMENT` 并指出字段；为向前兼容，允许请求对象中出现未知的可选字段（不因此报错），但必填字段缺失或类型错误必须拒绝。
- 所有错误对象结构统一为 `{ code, message, details? }`；错误码完整表见文档 12 第 12.7 节。

## 2.3 握手与连接生命周期

1. GUI/CLI 启动 pipe 连接；若连接失败先 ensure-daemon（文档 05 第 5.2 节）。
2. 读 token 文件，发送首个请求 `hello`：
   ```json
   params: { "client": "cli" | "gui", "version": "0.x.y", "protocol": 1, "window_id": "main|observer|null" }
   result: { "daemon_version": "0.x.y", "protocol": 1, "pid": 1234, "started_at": "..." }
   ```
3. `hello` 成功后连接类型固定；其余请求仍需携带 token。
4. 连接关闭：
   - daemon 清理该连接的所有在途请求等待者、订阅（`unsubscribe`）。
   - 若连接是 **GUI**：关闭 `owner_conn_id == conn.id` 的全部用户会话（优雅终止本地子进程/SSH 连接，停止日志与 SFTP 传输）；不关闭任何 Agent 会话（文档 01 第 1.9.3 节）。若此前观察窗口处于打开状态且 GUI 是正常退出并已发送 `ui.observer_closed`，按显式关闭处理；异常断线不修改抑制状态。
   - 若连接是 **CLI**：仅取消该连接上挂起的 `run.exec`/`wait.*` 等待（同步请求返回前连接已断）；Agent 会话本体继续存在（SRV-05）；运行中的远端命令继续直到完成（结果保存在 RunRecord），TTL 恢复计时（文档 04 第 4.8 节）。
5. daemon 退出前向所有连接发 `daemon.shutdown` 事件后关闭管道。

## 2.4 操作（op）总览

> 完整参数与返回结构分散在各功能文档中；本表定义 op 命名、归属与权限类别。权限判定见 2.6。

### 2.4.1 连接与进程

| op | 说明 | 允许连接 |
| --- | --- | --- |
| `hello` | 握手，登记连接类型 | 所有（未认证仅可发此 op） |
| `daemon.ping` | 返回版本/pid/启动时间/活跃会话数 | 所有 |
| `daemon.stop` | 优雅停止 daemon（`rshell daemon stop`、卸载脚本） | CLI/GUI（有效 token） |
| `daemon.set_log_level` | 运行期调整日志级别（诊断） | GUI |

### 2.4.2 会话与终端（详见文档 04/05）

| op | 说明 | 权限类别 |
| --- | --- | --- |
| `session.create` | 创建 SSH 或本地会话；CLI 调用得到 owner=cli，GUI 调用得到 owner=gui（绑定连接与 `window_id`） | 控制器创建（按连接类型决定 owner） |
| `session.list` | 列出会话元数据：CLI 仅 agent 会话；GUI 可列 agent（只读元数据）+ 自己 GUI 连接拥有的用户会话 | 只读 |
| `session.status` | 查询某会话元数据（状态、TTL 剩余、shell、尺寸、活动时间） | 只读（可见范围同 list） |
| `session.input` | 向 PTY 写入文本/按键（`mode: text|keys`，可选追加回车） | 控制（owner 控制器） |
| `session.signal` | 发送中断信号（PTY Ctrl-C，`signal:"interrupt"`） | 控制 |
| `session.resize` | 修改 PTY cols/rows（并更新影子终端） | 控制 |
| `session.clear_scrollback` | 清空影子终端的回滚历史（保留当前屏幕、alt screen、光标与终端模式；不影响 PTY/日志文件；GUI 用户终端“清空缓冲”与 07 文档 7.2.3 使用） | 控制 |
| `session.capture` | 从影子终端提取当前屏幕/含回滚文本（纯文本或含 ANSI） | 读（仅控制器；观察者用订阅快照） |
| `session.set_ttl` | 调整 Agent 会话 TTL | 控制（CLI） |
| `session.set_encoding` | 修改会话终端字符编码（后续字节生效） | 控制 |
| `session.kill` | 立即销毁会话（别名 close） | 控制 |
| `run.exec` | 发送命令并同步等待结果（可带超时、可排队） | 控制 |
| `run.start` | 异步启动命令，立即返回 `run_id` | 控制 |
| `wait.run` | 等待某个 RunRecord 完成 | 控制（读） |
| `wait.pattern` | 等待正则匹配终端输出 | 控制（读） |
| `wait.idle` | 等待终端输出静默达到指定时长 | 控制（读） |
| `wait.exit` | 等待会话结束 | 控制（读） |
| `session.subscribe` | CLI 控制器订阅会话输出（用于 `--follow`），返回 `sub_id` + 快照事件 + 实时事件 | 控制订阅（仅 CLI 控制器） |
| `session.unsubscribe` | 取消任意订阅 | 订阅者自身 |

### 2.4.3 观察窗口、窗口与 UI 协调（详见文档 06/08）

| op / event | 方向 | 说明 |
| --- | --- | --- |
| `observer.subscribe` | GUI→daemon | GUI 以 Observer 角色订阅 Agent 会话：返回 `sub_id`，发送快照+实时事件；**唯一**允许 GUI 读取 Agent 终端内容的入口（只读） |
| `observer.unsubscribe` | GUI→daemon | `{ sub_id }`：取消本连接创建的观察订阅（仅能注销自身订阅）；只释放视图，不销毁会话、不影响其他订阅，也不刷新会话 TTL |
| `session.attach` | GUI→daemon | `{ session_id, window_id }`：为指定主窗口/页签建立用户会话视图订阅（快照+续流），仅限当前 owner 连接拥有的用户会话且 `window_id` 属于本连接；窗口迁移完成后由新窗口重新 attach |
| `ui.window_opened` / `ui.window_closed` | GUI→daemon | `{ window_id, hwnd? }`：登记/注销 GUI 主窗口；`hwnd` 为原生窗口句柄十进制字符串（可选，用于拖拽定位，注销/连接断开时同步清理 `gui_hwnds` 映射）；`window_opened` 返回 `{ owned_sessions: [...] }` 供窗口重载后重建标签（仅本连接拥有的用户会话）；`window_closed` 销毁 `owner_window_id == window_id` 的本连接用户会话（已迁移到其他窗口者除外），Agent 会话不受影响 |
| `ui.session_move_window` | GUI→daemon | `{ session_id, target_window_id }`：把 GUI 用户会话窗口归属迁移到另一已登记窗口；调用者可以是当前 owner 连接（原窗口）或目标窗口连接（新窗口），目标窗口必须属于调用连接或已登记的其他 GUI 连接；daemon 更新 `owner_conn_id` 为 `target_window_id` 所属连接、`window_id` 为 `target_window_id`，返回 `{ moved, window_id, session }`（`session` 为完整会话信息，新窗口可随后 `session.attach`）；不销毁会话 |
| `ui.session_moved` | daemon→GUI 事件 | `{ session_id, from_window_id, target_window_id }`：会话归属已迁移到目标窗口，原窗口连接收到后移除对应标签并释放本地视图（不 kill 会话）；目标窗口由 `ui.session_move_window` 返回值建立标签并 attach |
| `ui.window_locate` | GUI→daemon | `{ hwnd }`：按原生窗口句柄查找已登记的 RShell GUI 主窗口；返回 `{ window_id: string\|null, is_self: boolean }`（`is_self` 表示目标窗口属于当前 GUI 连接或即当前窗口），未命中返回 `window_id=null`；仅 GUI 主窗口连接可调用 |
| `ui.drag_hover` | GUI→daemon | `{ target_window_id, source_window_id, session_id, x, y, active }`：来源窗口向目标窗口发送拖拽悬停/离开（`active=false` 清除高亮）；daemon 校验 `source_window_id` 与当前连接匹配且目标窗口已登记，向目标连接发送事件 `ui.drag_over`（payload 为 `{ source_window_id, session_id, x, y, active }`，其中 `x`/`y` 为光标相对目标窗口客户区的 CSS 坐标）；仅 GUI 主窗口连接可调用 |
| `ui.drag_drop` | GUI→daemon / daemon→GUI 事件 | 请求（来源窗口连接）：`{ target_window_id, source_window_id, session_id, x, y }`；daemon 校验来源连接拥有该 GUI 用户会话且目标窗口已登记，向目标连接发送同名 `ui.drag_drop` 事件（payload `{ source_window_id, session_id, x, y }`）；目标窗口按落点执行合并或四边分屏并可随后迁移归属；仅 GUI 主窗口连接可调用 |
| `ui.show_session` | CLI→daemon | 对应 `rshell show -s <id>` / `--show`：强制显示观察窗口并聚焦页签（清除抑制；已有已打开观察窗口连接时仅向观察窗口发 `ui.command`，否则拉起独立 `rshell-gui.exe --observer` 进程——即使主窗口连接已存在，也不把主窗口当作观察窗口） |
| `ui.observer_opened` | 观察窗口连接→daemon | 仅 `client="observer"` 的观察窗口连接可上报；解除抑制并持久化，登记到 `open_gui`；主窗口连接上报返回 `PERMISSION_DENIED` |
| `ui.observer_closed` | 观察窗口连接→daemon | 仅 `client="observer"` 的观察窗口连接可上报；用户关闭整个观察窗口/正常退出时进入抑制并持久化（多观察窗口时仅最后一个关闭才置抑制）；主窗口连接上报返回 `PERMISSION_DENIED` |
| `ui.command` | daemon→观察窗口连接事件 | `ensure_observer {target, focus, reason}`：仅发给 `open_gui` 中已打开的观察窗口连接，要求显示/聚焦观察窗口并定位页签；主窗口连接不会收到 |
| `notify` | daemon→GUI 事件 | 非会话终端事件（触发规则通知、日志写入错误等，`kind: trigger\|log_error\|log_warning`；payload 见文档 11）；Zmodem 进度/提示走 `zmodem.*` 事件 |

### 2.4.4 Xshell 工具与配置（详见文档 08–11）

| op 族 / 事件 | 说明 | 允许连接 |
| --- | --- | --- |
| `config.*` | 配置库统一入口（文档 08）：`config.tree.get`、`config.folder.create/update/delete/move`、`config.profile.create/update/delete/duplicate/move`、`config.settings.get/set`、`config.themes.list/save/delete`、`config.keymap.get/set`、`config.window_states.get/set`；事件 `config.changed` | GUI 主窗口与 CLI 均可（CLI 经 `rshell api` 同用户调用；响应不含秘密） |
| `local.shells` | 枚举本机可用 PowerShell/cmd/WSL 发行版 | GUI 主窗口与 CLI |
| `sftp.*` | `sftp.open/close/list_local/list_remote/mkdir/rename/delete/chmod/transfer.start/transfer.list/transfer.cancel/transfer.cancel_all/transfer.resolve_conflict/transfer.clear_finished/file.read/file.save`；事件 `sftp.transfer.progress`、`sftp.transfer.state`、`sftp.closed` | GUI：目标须为当前连接拥有的用户 SSH 会话；CLI：目标须为 CLI 自己拥有的 Agent SSH 会话（除 `sftp.list_local` 外均必须传 `sessionId` 并校验 owner；`transfer.cancel` 的 `transferId` 必须属于该 `sessionId`；本地/非 SSH/其他连接拒绝） |
| `keys.*` | 密钥生成/导入/导出公钥/改口令/删除/列表（永不经 IPC 返回私钥） | GUI 主窗口与 CLI（CLI 经 `rshell api`；生成/导入/改口令等阻塞操作同 daemon 校验） |
| `knownhosts.*` | 列表/删除/导入/导出 | GUI 主窗口与 CLI（CLI 经 `rshell api`） |
| `creds.*` | Credential Manager 凭据元数据/设置/清除（设置时传入明文一次，列表只返回 ref 与用户名） | GUI 主窗口与 CLI（CLI 经 `rshell api` 显式管理凭据库；CLI 临时/Agent 会话本身仍不会自动写/修改凭据，敏感参数避免命令行） |
| `quickcmd.*` / `highlight.*` / `trigger.*` | 快速命令、高亮规则、触发规则 CRUD/排序（文档 11） | GUI 主窗口与 CLI（配置/规则管理；实际发送/触发仍只作用用户交互会话，Agent 会话不执行发送类触发） |
| `zmodem.accept` / `zmodem.cancel` | 接受/取消待处理的 Zmodem 传输；事件 `zmodem.prompt/progress/finished` | GUI：当前 owner 用户 SSH 会话；CLI：自己拥有的 Agent SSH 会话（`transfer_id` 必须匹配；事件订阅者/观察窗口呈现提示与进度） |
| `logs.session_toggle` / `logs.session_status` | 会话日志开关/状态；事件 `log.status` | GUI：仅 owner=gui 用户会话（含本地）；CLI：仅可对自己的 Agent 会话发起但 session actor 返回 `LOGGING_NOT_SUPPORTED`（Agent 永不写日志，SRV-04；不可访问 GUI 用户会话） |
| `import.xshell` | 批量导入 Xshell 会话文件 | GUI 主窗口与 CLI（CLI 经 `rshell api`；导入写入配置库同 daemon 事务校验） |
| `lock.*` | `lock.status/lock/verify/set_password/remove_password/reset/activity/configure`；事件 `lock.state { locked, has_master_password, auto_lock_minutes }` | GUI 主窗口与 CLI 均可调用（校验在 daemon 完成，返回布尔；锁不阻止 CLI/Agent 会话运行） |
| `auth.answer` / `auth.cancel` / `hostkey.reply` | 应答/取消进行中的认证提示；确认未知主机密钥（`hostkey.reply { request_id, accept }`） | `auth.answer`/`auth.cancel`：发起对应 `session.create` 的连接（GUI 或 CLI）；`hostkey.reply`：仅 GUI 主窗口发起且同一连接 id（CLI 不交互确认主机密钥，使用 Strict/`--accept-new`） |

## 2.5 订阅、快照与背压

### 2.5.1 订阅建立

- **观察订阅**：GUI 发送 `observer.subscribe { target, include_scrollback?: true }`。daemon 校验：连接类型 GUI、目标会话 `owner == cli`（Agent 会话）；否则 `PERMISSION_DENIED`。成功后返回 `{ sub_id }`（此响应仅确认订阅；快照与实时事件随后作为事件帧到达，按顺序先快照后实时）。
- **控制器订阅**：CLI 发送 `session.subscribe { target, include_scrollback?: false }`，要求目标为 Agent 会话且连接类型 CLI（控制器）。用于 `--follow` 流式输出。
- 主题事件均带顶层 `sub_id`：
  - `snapshot.begin { snapshot_id, seq, cols, rows, title, cursor: {row,col,visible,shape}, modes: {alt_screen, app_cursor_keys, bracketed_paste, mouse_mode, ...}, history_lines, truncated }`
  - `snapshot.chunk { snapshot_id, data }`（ANSI 还原流，UTF-8；块边界在字符边界；客户端按序喂给已清空的只读 xterm，不产生本地 resize）
  - `snapshot.end { snapshot_id, seq }`
  - `term.output { seq, data }`（解码后的终端 UTF-8 流；包含 ANSI 序列；RShell 私有标记 OSC 6973 已由 daemon 消费，不发送给客户端/不显示）
  - `term.resized { seq, cols, rows }`
  - `term.title { seq, title }`
  - `term.encoding { seq, encoding }`（读取方据此显示，不改变已有渲染）
  - `term.bell { seq }`（可选铃声事件）
  - `session.state { state, reason? }`（仅订阅期间状态变化）
  - `session.closed { reason, exit_code? }`（订阅结束，随后 daemon 清理订阅）
  - `sub.resync_required { reason: "slow_consumer" | "buffer_overflow" }`（客户端必须丢弃当前 xterm 状态并重新发送订阅请求）
  - `sub.end { reason }`（订阅被取消/会话销毁）
- 序号 `seq`：每个会话内单调递增的 u64，覆盖所有终端事件（输出、resize、标题、编码变更、结束）；快照对应某一 `seq` 时刻的状态；快照之后发送的实时事件 `seq > snapshot.seq`。**顺序保证**：同一订阅内先 `snapshot.begin/chunk/end`（`end.seq = S`），随后按 `seq` 递增发送实时事件；`snapshot.end` 之后到达的首个输出事件为 `S+1` 起（若期间无事件则无间隙）。`term.resized` 也占 seq，因此序号连续可检测丢失。
- 快照生成与实时事件在 SessionActor 内排序：收到订阅请求时，SessionActor 固定当前 `S`，开始分块序列化当前影子终端（期间继续处理 PTY 输出并全量进入该订阅者队列，从 `S+1` 起），输出 `snapshot.begin/chunk.../end` 后继续刷新实时事件。由于所有事件经同一连接按顺序写出，客户端只需：`begin` 时清空终端并缓存后续实时事件；按序写入 `chunk`；`end` 后按序回放缓存的 `seq > end.seq` 事件并进入实时模式（实现见文档 06 第 6.4 节）。

### 2.5.2 背压与慢消费者

- 每个订阅者在 SessionActor 拥有独立有界队列：字节上限 4 MiB 或事件数 2048（先到为准）。SessionActor 仅执行非阻塞入队；**任何订阅队列满都绝不阻塞 PTY 读取、其他订阅者或 CLI 请求**（SRV-03、NFR-02）。
- 队列溢出时：该订阅被标记为 `stale`，后续事件丢弃；SessionActor 通过控制通道尽力发送 `sub.resync_required`（若控制帧发不出则在客户端下一次读取/写入失败时断开）。客户端收到后重新发起订阅（重新拿快照），随后续流。
- 实现口径（M1）：连接的订阅队列字节/事件计数记录在 `ConnHandle.counters_writer` 中，由 `writer_task` 在对应 JSONL 帧真正 `write_all + flush` 成功后扣减（而不是入队发送时扣减）；因此 GUI/CLI 读得慢时，会从 pipe 缓冲区回溯到连接任务再到订阅队列，最终触发 `slow_consumer`。慢订阅者只影响自己的队列与订阅，不阻塞 SessionActor 的 PTY 读取/其他订阅者/CLI 请求。
- GUI 写 pipe 的连接任务与前端消费：Tauri bridge 将事件 `emit` 给 Webview；xterm.js 自身的 `write` 缓冲接收数据，若渲染跟不上，Tauri/WebView 侧积压会使 daemon 连接写出变慢，daemon 的订阅队列达到上限后同样标记 `stale` 并触发重订阅/`sub.resync_required`（不无限占 daemon 内存）。窗口重载/重连后 GUI 清空本地终端并按快照重建，保证帧序正确、不渲染错位。
- 控制类响应与事件分开排队：每个连接有响应队列与事件队列；事件由各订阅队列直接写入连接输出（非阻塞/有界），响应优先通过短队列写出。`session.closed`/`daemon.shutdown` 等控制事件走可靠控制队列（小容量，不因终端输出洪泛丢失）。

## 2.6 角色与权限矩阵

连接类型在 `hello` 固定；每个会话记录 `owner`（cli/gui）、`owner_conn_id`（仅 user 会话）。权限判定集中在 daemon `authorize(conn, target_session, action)`：

| 操作类别 | Agent 会话（owner=cli） | 用户会话（owner=gui） |
| --- | --- | --- |
| `session.create` | CLI 连接 → 创建 Agent 会话 | GUI 连接 → 创建用户会话，绑定 `owner_conn_id` 与 `window_id` |
| `session.input` / `signal` / `resize` / `clear_scrollback` / `set_ttl` / `set_encoding` / `kill` | 仅 CLI 连接；GUI → `PERMISSION_DENIED` | 仅当前 owner GUI 连接（会话迁移后 owner 变为目标窗口连接）；CLI 不可见（`SESSION_NOT_FOUND`）；其他 GUI 连接拒绝 |
| `session.attach` | 不允许（观察者仅 `observer.subscribe`） | 仅当前 owner GUI 连接；`window_id` 须为该连接已登记窗口 |
| `ui.window_opened` / `ui.window_closed` | 不允许（CLI 无主窗口） | 仅 GUI 连接；只能操作本连接登记窗口；`ui.window_opened` 的 `hwnd` 只登记本连接窗口句柄；`ui.window_closed` 仅销毁本连接拥有且归属该窗口的用户会话 |
| `ui.window_locate` | 不允许（CLI 无主窗口） | 仅 GUI 主窗口连接；只读查找已登记窗口并返回 `is_self` |
| `ui.drag_hover` / `ui.drag_drop` | 不允许（CLI 无主窗口） | 仅 GUI 主窗口连接；`source_window_id` 须与本连接登记窗口匹配，`target_window_id` 须为已登记窗口；`ui.drag_drop` 还要求来源连接为会话当前 owner |
| `ui.session_move_window` | 不允许（CLI 无主窗口） | 仅 GUI 连接；调用者须为会话当前 owner 连接或目标窗口所属连接；目标窗口须已登记 |
| `run.*` / `wait.*` / `session.capture` / `session.subscribe` | 仅 CLI 连接 | 不允许（`PERMISSION_DENIED`）；用户终端由 GUI 直接控制，无需这些 op |
| `observer.subscribe` / `observer.unsubscribe` | 仅 GUI 连接（只读） | 不允许（无观察窗口；返回 `PERMISSION_DENIED`） |
| `session.list` / `session.status` | CLI：agent 列表；GUI：agent 元数据（用于观察页签列表） | GUI：自己连接拥有的用户会话；CLI：不可见 |
| `session.kill` | CLI 可（销毁 Agent 会话） | 仅当前 owner GUI 连接可（关闭用户会话）；GUI 永远不能 kill Agent 会话 |
| `ui.show_session` | CLI 可（显示观察页签） | 不允许（无意义） |
| `ui.observer_opened` / `ui.observer_closed` | 不允许（CLI 无观察窗口） | 仅 `client="observer"` 的观察窗口连接可；主窗口连接（`client="gui"`）返回 `PERMISSION_DENIED`（只有观察窗口能上报打开/关闭状态） |
| `config.*` / `local.shells` / `keys.*` / `knownhosts.*` / `creds.*` / `quickcmd.*` / `highlight.*` / `trigger.*` / `lock.*` / `import.xshell` | GUI 主窗口与 CLI 均可调用（同用户全局配置/管理；观察者拒绝；CLI 不访问 GUI 用户会话；响应不含秘密） | GUI 主窗口与 CLI 均可调用；不涉及其他用户会话（CLI 无用户会话） |
| `sftp.*` | CLI：仅自己拥有的 Agent SSH 会话（除 `sftp.list_local` 外均按 `sessionId` 校验 owner；`sftp.transfer.*` 必填 `sessionId`，取消的 `transferId` 须属于该会话） | 仅当前 owner GUI 连接的用户 SSH 会话（同样按 `sessionId` 校验 owner；`sftp.transfer.*` 必填 `sessionId`）；非 owner/其他 GUI 拒绝；本地会话返回 `SFTP_NOT_AVAILABLE` |
| `zmodem.accept` / `zmodem.cancel` | CLI：自己拥有的 Agent SSH 会话（transfer_id 校验） | 仅当前 owner GUI 连接的用户 SSH 会话 |
| `logs.session_toggle` / `logs.session_status` | CLI：仅可验证 owner 后转发至自有 Agent 会话，session actor 返回 `LOGGING_NOT_SUPPORTED`（不写日志，SRV-04；不可访问用户会话） | 仅当前 owner GUI 连接的用户会话（含本地）；其他 GUI 拒绝 |

补充规则：

- **角色不是自报权限**：观察者只读不依赖 GUI 主动“不发输入”；即使 GUI 观察页的 JS 被篡改后直接向 daemon 发送 `session.input`/`resize`/`session.kill`/`session.signal`/`run.exec`，都会因 `conn.kind == "gui"` 且目标为 Agent 会话而被拒绝并记录安全日志（OBS-03）。
- **Agent 会话不存在 GUI 控制通道**：协议中没有“observer 写入”类 op；`observer.subscribe` 处理路径只注册只读订阅，不返回任何写句柄。
- **CLI 能力对等（CLI-15）**：CLI 与 GUI 主窗口同为受信任的本机客户端角色，可调用配置/管理/规则/密钥/凭据/known_hosts/lock/import/SFTP（限自有 Agent SSH 会话）等非界面操作；但会话级操作始终按 `owner` 判定（CLI 只能操作 `owner.kind == Cli` 的 Agent 会话，GUI 只能操作自己的用户会话），观察者只读，Agent 会话永不写日志，`ui.*` 与窗口控制仅 GUI 主窗口可调用。
- **管理操作授权**：`config.*`/`keys.*`/`knownhosts.*`/`creds.*`/`quickcmd.*`/`highlight.*`/`trigger.*`/`lock.*`/`import.xshell`/`local.shells` 由 CLI 调用时按同一 daemon 用户/SID 与 token 认证，不因客户端种类被拒绝；敏感字段（secret/口令）仅单次 IPC 传入且响应与日志脱敏，CLI 不自动持久化凭据。
- **用户会话与 GUI 连接同生命周期**：GUI 连接断开即关闭该连接拥有的全部用户会话，防止孤儿会话与凭据留存；Agent 会话不绑定连接生命周期。
- 被拒绝操作返回 `PERMISSION_DENIED`（不泄漏目标终端内容）；日志记录连接 id、op、目标 id、结果码。

## 2.7 核心流程（协议视角）

### 2.7.1 CLI 同步 `run` 与 `--follow`（CLI-05/09/14）

1. CLI 连接、`hello(client:"cli")`、`session.create`（或复用已有 target）。
2. 同步：发送 `run.exec { target, command, timeout_ms?, queue? }`；daemon 在会话内串行化（见文档 04 第 4.8 节）。若已有活跃 run 且未 `queue` → `SESSION_BUSY`；`queue` 则在队列中等待。
3. `run.exec` 等待期间，连接上允许同一 CLI（或其它 CLI 连接）发送 `session.input`/`capture`/`wait`/`signal` 应对交互提示（CLI-14）：这些请求由连接任务独立处理，不阻塞在 `run.exec` 的等待上。
4. 连接断开时 daemon 取消该等待（不向远端发送中断），run 状态保留在 RunRecord 中；会话 TTL 恢复计算（文档 04 第 4.9 节）。
5. `--follow`：同一连接先 `session.subscribe` 获得控制器订阅；再 `run.exec`；CLI 同时读取订阅事件流，把 `term.output` 转为 NDJSON `{event:"output", data}` 输出，收到 `run.exec` 响应后输出 `{event:"result", ...}` 并退订/退出。

### 2.7.2 GUI 用户会话（AUTH/GUI 相关）

1. GUI `session.create` 带 profile 连接参数与凭据引用（凭据明文不落库；daemon 从 Credential Manager 取）。
2. 认证过程中若需用户输入（密码/OTP keyboard-interactive/未知主机密钥确认），daemon 在**同一连接**上发事件：
   - `auth.prompt { request_id, kind: "password"|"key_passphrase"|"keyboard_interactive", hop_index?, prompt?, echo?, instruction?, name?, prompts?: [{ label, echo }] }`：密码/口令类含 `prompt/echo`；keyboard-interactive 含 `name/instruction/prompts[]`（每批一次提交）。
   - `hostkey.confirm { request_id, host, port, key_type, fingerprint_sha256, known: false, hop_index? }`（变更密钥不走确认，直接失败 `HOST_KEY_CHANGED`）。
   GUI 显示对应对话框：认证提示回 `auth.answer { request_id, answers: [string] }`（密码/口令为单元素数组）或 `auth.cancel { request_id }`；未知主机密钥回 `hostkey.reply { request_id, accept: bool }`。`session.create` 请求在此期间保持挂起，直至成功/失败/取消。
3. 对 CLI：不发起交互式弹窗；缺少应答时返回结构化错误（`AUTH_INTERACTIVE_REQUIRED` 含 prompts 列表或 `HOST_KEY_UNKNOWN`），详见文档 03/05。

### 2.7.3 观察窗口（OBS）

`observer.subscribe` 的完整快照/续流流程见 2.5.1 与文档 06；daemon 不向 GUI 提供任何 Agent 会话写操作。`ui.show_session` 不清空/不改变会话内容，只影响窗口显示与抑制状态。daemon 的 `gui_conns` 记录所有 GUI 窗口连接并标记 `is_observer`（`client="observer"`）；`open_gui` 只能包含已上报 `ui.observer_opened` 的 observer 连接，`ui.show_session`/自动弹出在 `open_gui` 为空时拉起独立观察进程，而不是向 `gui_conns` 中的主窗口广播 `ui.command`。

## 2.8 安全与诊断约束

- **敏感字段绝不入日志**：请求日志只记录 `op`、`id`、连接类型、目标会话、耗时与结果码；禁止记录 `params` 中的 password/key_passphrase/answers/text（输入文本可能含密码）等内容；调试级别也遵守。`creds.set`、`keys.*` 的处理器显式标记 `#[redact]` 参数。
- **内存安全**：密码/口令用可清零缓冲（`zeroize`）包裹；认证完成后尽早释放；不在错误 message 中回显秘密。
- **UI/Tauri 边界**：
  - `src-tauri` 只向 Webview 暴露白名单 Tauri 命令（`ipc_request`、`window_*`、`clipboard_*`、`dialog_*`、`print_*` 等），不暴露 shell 执行/任意文件访问；Webview 不得导航到远程 URL，CSP 仅允许 `self` 与打包资源；禁用 devtools 于发布版。
  - 观察窗口与主窗口共用同一套前端构建与入口 `index.html`，由启动模式路由到 ObserverApp；观察窗口只调用只读 IPC 与本地 UI 命令；即使前端被绕过，daemon 权限矩阵仍拒绝写操作（2.6）。
  - 所有路径型参数（SFTP 本地路径、日志目录、导入文件）在 daemon 侧校验/规范化；文件对话框由 `src-tauri` 弹出并返回路径。
- **DoS 防护**：单连接在途请求上限 64；单帧 16 MiB；订阅队列有界（2.5.2）；会话数默认上限 64；正则规则长度/数量与 match 时限制（文档 11）；Zmodem 采用流式读写与协议超时（文档 11），不设整文件内存缓冲；慢消费者只影响自身。
- **错误响应**：不返回 Rust panic 信息、绝对内部路径栈或 SQL 语句；统一 `INTERNAL_ERROR` 并记录日志关联 id。

## 2.9 需求覆盖对照

| 需求 | 实现位置 |
| --- | --- |
| SRV-02 | 2.3、2.6（角色矩阵与连接生命周期） |
| SRV-03 | 2.5（订阅/背压/乱序响应）、文档 01 第 1.7.1 节 |
| NFR-03 | 2.1（pipe/ACL/token）、2.6、2.8、文档 10 |
| OBS-02/03 | 2.5.1（只读订阅事件与序号）、2.6（GUI 写操作拒绝）、文档 06 第 6.3 节 |
| OBS-07 | 2.5.1（快照分块 + 续流序号）、文档 06 第 6.4 节 |
| CLI-09/14 | 2.7.1（同步 run 并发请求、--follow 事件流） |

（GUI-09 会话标签窗格排列/合并为纯前端会话舞台布局，不新增 IPC 操作或权限规则。）
