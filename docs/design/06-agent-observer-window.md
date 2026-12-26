# 06 Agent 观察窗口（只读页签）

> 父文档：[DESIGN.md](../../DESIGN.md)
> 覆盖需求：OBS-01、OBS-02、OBS-03、OBS-04、OBS-05、OBS-06、OBS-07、OBS-08；支撑 CLI-10、CLI-11、GUI-03（观察窗口页签部分）、GUI-07（观察窗口关闭语义；用户 GUI 不提供观察窗口入口）、SRV-02、SRV-03、NFR-01、NFR-02、NFR-03。
> 相关文档：[02 IPC 协议](./02-ipc-protocol-and-security.md)、[04 会话引擎](./04-session-engine.md)、[05 Agent CLI](./05-agent-cli.md)、[07 终端与渲染](./07-terminal-and-rendering.md)、[08 主窗口与用户会话](./08-gui-shell-and-profiles.md)

---

## 6.1 职责与组成

观察窗口是**独立于用户主窗口**的只读终端观察界面，只展示 `owner == cli` 的 Agent 会话。它不创建、不控制、不向任何 Agent 会话发送数据；关闭它只解除视图订阅，不影响会话生命周期、CLI 操作或 TTL（OBS-05）。

| 组件 | 位置 | 职责 |
| --- | --- | --- |
| `ObserverCoordinator` | `rshelld`（`rshell-core::observer`） | 维护抑制状态、观察窗口打开状态、自动拉起/冷却、向 GUI 推送页签增删、处理 `ui.show_session`/`ui.observer_opened`/`ui.observer_closed` 与 `ui.command` |
| `ObserverSubscription` | `rshelld`（`SessionActor` 内） | 只读订阅：快照生成、实时事件流、独立有界队列与背压（02 第 2.5 节） |
| `ObserverApp` 观察窗口入口与窗口 | `rshell-gui`（Tauri） | 复用唯一前端入口 `index.html`（`main.tsx` 按启动模式路由到 `ObserverApp`）；label=`observer` 的独立 WebviewWindow；页签栏、只读终端、搜索栏、本地右键菜单、提示 Toast |
| `ReadOnlyTerminal` | `rshell-gui` 前端 | 封装 xterm.js：`disableStdin`、输入/粘贴/拖放/鼠标上报过滤、快照写入与续流、本地滚动/选择/搜索 |
| `ObserverClient` | `rshell-gui` 前端 IPC 桥 | GUI 连接上的 `observer.subscribe/unsubscribe`、`ui.observer_opened/closed` 事件处理、断线重连与重订阅 |

**进程模型**：每个 GUI 窗口由独立 `rshell-gui.exe` 进程承载（与 08 第 8.1.2 节一致），每个进程只有一条到 daemon 的 IPC 连接。主窗口进程以 `hello {client:"gui", window_id:"win-<pid>-<nanos>"}` 连接，只拥有自己的用户会话；观察窗口由独立进程 `rshell-gui.exe --observer` 启动，以 `hello {client:"observer", window_id:"observer"}` 连接，只承载只读观察页签，不拥有用户会话、不创建托盘。观察窗口可脱离主窗口单独运行；主窗口已运行（可见、最小化或隐藏到托盘）时若观察窗口未打开，daemon 仍必须拉起独立的观察窗口进程，绝不能把主窗口连接当作观察窗口连接（`ObserverCoordinator` 在 `gui_conns` 中标记 `is_observer`，仅 `client="observer"` 且已上报 `ui.observer_opened` 的连接进入 `open_gui`，只有这些连接可接收 `ensure_observer` 命令）。主窗口连接断开只关闭该连接拥有的用户会话（02 第 2.6 节），不影响 Agent 会话与观察窗口；观察窗口连接断开/关闭只影响抑制状态（仅由显式 `ui.observer_closed` 修改持久化抑制，异常断线只清运行时状态）。

**daemon 侧不保存任何已结束会话的终端内容**（OBS-08）：Agent 会话销毁时其影子终端、输出缓冲、Observer 订阅一并释放；daemon 日志/配置/数据库均不落终端内容（日志脱敏见 10 文档）。

---

## 6.2 窗口、页签与生命周期

### 6.2.1 窗口属性

- 独立顶层窗口（无父窗口），独立进程 `rshell-gui.exe --observer`，label `observer`，标题 `RShell 观察窗口`（i18n）；**启动即全屏展示**（覆盖整个显示器）；按 **F11** 可在全屏与窗口模式之间切换（窗口模式保留最小 800×500；F11 是本地窗口切换，不发送 IPC、不改变会话 PTY 尺寸）；观察窗口不读取/保存主窗口几何文件 `gui-state-main.json`（不读写旧 `gui-state.json`，`--bounds` 不作用于观察窗口），每次启动/重开均默认全屏。
- 窗口工具栏：只读徽标（锁图标 +“只读观察”）、页签栏、搜索按钮；**无输入框、无发送按钮、无快捷命令栏、无 SFTP/日志入口**。主窗口的快速命令/触发规则/高亮（用户会话工具）不出现在观察窗口。
- 启动参数：`rshell-gui.exe --observer [--focus-session <id|name>]` —— 启动后直接显示观察窗口（主窗口不显示）；`--focus-session` 在加载完活跃会话页签后选中对应页签。仅 daemon 自动拉起（首次/抑制已解除的新 Agent 会话）或 CLI 显式 `--show`/`rshell show`（`ui.show_session`）可打开观察窗口；用户主窗口的工具栏、菜单、托盘均不提供“观察窗口”入口。
- 自动拉起失败（无图形环境、spawn 失败、连接超时 5s）只写 daemon 日志并在 60s 冷却期内不再尝试自动拉起；对 CLI 保持静默（OBS-06、CLI-10）。显式 `rshell show` 不受冷却限制，失败返回 `GUI_UNAVAILABLE`（CLI-11、05 第 5.6.7 节）。

### 6.2.2 页签模型

- 每个活跃 Agent 会话对应一个只读页签；同一观察窗口内按会话 `created_at` 升序稳定排序，新建会话追加到末尾。
- 页签标题：有 `name` 用名称，否则 `user@host`（本地会话用 `local:<shell>`）；副标题/悬浮提示显示会话 ID 短码与状态。状态点：`connected`（绿）、`reconnecting/resync`（黄，仅订阅重同步中）、`error`（红，短暂显示）。页签**没有**“断开/重连/关闭会话”按钮；页签关闭按钮（×）只关闭本地视图。
- **新会话不抢焦点**：观察窗口已打开时新会话到达只新增页签并在后台订阅，不改变当前活动页签、不调用窗口 `set_focus`；页签可显示未读小点（该页签非活动时收到输出）。仅 `ui.show_session`（`rshell show`/`--show`）或手动打开指定会话时选中并聚焦对应页签。
- **打开/重开窗口（仅 daemon 自动拉起或 CLI 显式触发）**：daemon 在没有任何已打开观察窗口连接时，即使主窗口连接存在也启动独立的 `rshell-gui.exe --observer` 进程（显式 `rshell show`/`--show` 附带 `--focus-session <target>`）。观察窗口连接后查询当前活跃 Agent 会话列表（`session.list`，GUI 连接可见的元数据），为每个会话创建页签并由页签组件发起 `observer.subscribe { target, include_scrollback: true }`；随后发送 `ui.observer_opened` 解除抑制。列表后新建的会话通过 daemon 仅推送给已打开观察窗口连接的 `ui.command { ensure_observer, target, focus:false }` 增量补齐；列表与推送竞态用幂等页签键（session_id）去重。用户打开主窗口不自动打开观察窗口，主窗口/托盘不提供入口。
- **关闭单个页签**：仅发送 `observer.unsubscribe` 并销毁该页签的 xterm 实例（释放本地缓冲），会话继续运行、其他页签不受影响。关闭最后一个页签时**窗口保持打开**并显示空态“暂无活跃的 Agent 会话”；不触发窗口关闭抑制。
- **关闭整个窗口（X/Alt+F4/菜单）**：先对全部页签 `observer.unsubscribe`，再发送 `ui.observer_closed`（daemon 持久化抑制状态并更新运行时窗口状态），销毁窗口；页面卸载不依赖 `beforeunload` 异步完成，IPC 写入在 Tauri 窗口关闭事件中同步等待（≤500ms）后关闭。若主窗口未打开且托盘未驻留，GUI 进程随后退出。
- **GUI 异常退出/断线**：daemon 检测 GUI 连接断开，仅把运行时 `observer_open=false`，不修改持久化的 `suppressed` 状态（不是用户显式关闭窗口，02 第 2.2 节）；下次新建 Agent 会话按当前抑制状态决定是否自动重新拉起。
- 页签/会话结束：daemon 向订阅发送 `session.closed { reason, exit_code? }` 后立即释放会话；GUI 收到后显示一条 3s 内的短暂提示（本地化原因，例如“会话已销毁 / TTL 到期 / SSH 连接断开”），立即移除页签并释放 xterm 缓冲。之后重开窗口/重新订阅均无法再看到该会话（daemon 返回 `SESSION_NOT_FOUND`）。

### 6.2.3 自动弹出与抑制状态机（OBS-06）

状态持久化：daemon 配置库 `settings` 表键 `observer.suppressed`（bool）。**初始值 `false`**（“从未被用户关闭”）。运行时另有 `observer_open: bool`（GUI 上报，非持久化）。

**不变量**：观察窗口处于打开状态 ⇒ `suppressed == false`（任何打开动作——自动弹出、`--show`/`rshell show`——都会解除抑制并持久化；只有用户关闭窗口才置 `true`）。用户 GUI 无任何打开观察窗口的入口。

| 当前状态 | 触发事件 | 动作 | 结果状态 |
| --- | --- | --- | --- |
| `suppressed=false`，窗口未开 | 新建 Agent 会话（`session.create` 成功） | 若没有已打开的观察窗口连接，则拉起独立观察进程 `rshell-gui.exe --observer`（无论主窗口是否已运行/隐藏）；仅当观察窗口已打开时向其 `open_gui` 中的观察连接发 `ui.command ensure_observer{focus:false}`；自动拉起路径不等待确认（5s 超时仅用于显式 `show`） | 窗口开，新增页签不抢焦点；`suppressed=false`（失败则保持未开，冷却 60s，静默） |
| `suppressed=false`，窗口未开 | CLI 复用已有会话执行 `run/send/capture/wait/signal/resize` | **不自动弹出**（避免批量自动化反复拉起）；仅当显式 `--show` 时走 `ui.show_session` | 状态不变 |
| `suppressed=false`，窗口未开 | CLI `rshell show` 或带 `--show` | `ui.show_session` → 清除抑制；若没有已打开观察窗口连接则拉起独立观察进程（即使主窗口已运行/隐藏）并等待 `ui.observer_opened`，否则仅向已打开观察窗口发聚焦命令 | 窗口开；`suppressed=false`；`rshell show` 失败返回 `GUI_UNAVAILABLE`，`--show` 仅警告 |
| `suppressed=false`，窗口已开 | 新建 Agent 会话 | daemon 推送 `ui.command ensure_observer{focus:false}`；新增页签，不抢焦点 | 窗口保持开；`suppressed=false` |
| `suppressed=false`，窗口已开 | 复用会话 / 其他 CLI 操作 | 无窗口动作（页签已存在） | 不变 |
| `suppressed=false`，窗口已开 | 用户关闭整个观察窗口 | GUI 退订并发送 `ui.observer_closed`；daemon 持久化 `suppressed=true` | 窗口未开；`suppressed=true`；会话全部继续（TTL/CLI 不受影响） |
| `suppressed=true`，窗口未开 | 新建或复用 Agent 会话（无 `--show`） | 不启动、不弹出 GUI，不写日志错误（debug 日志一条） | 不变 |
| `suppressed=true`，窗口未开 | CLI `rshell show` 或带 `--show` | 清除抑制（持久化 `false`）→ 拉起 GUI/打开观察窗口并聚焦页签 | 窗口开；`suppressed=false` |
| 任意，窗口已开 | CLI `--show`/`rshell show` 指定会话 | 若窗口非前台则聚焦窗口；选中对应页签（缺失则补建订阅）；不重载其他页签 | 窗口开/前端聚焦；抑制保持 `false` |
| 任意，窗口已开 | Agent 会话结束（TTL/kill/SSH 断线） | 移除页签，短暂提示原因；daemon 丢弃缓冲 | 窗口开；若页签清空显示空态 |
| 窗口已开 | 无图形环境/拉起失败 | 自动路径：日志 + 60s 冷却，静默；`rshell show`：`GUI_UNAVAILABLE` | 运行时未开；抑制值不变 |
| 窗口已开（GUI 进程崩溃） | GUI 连接断开 | 运行时 `observer_open=false`；不改 `suppressed` | 下次新建会话按当前抑制值处理（若在关闭前即为 `false` 可自动重拉，`true` 则否） |

**触发点实现**：`session.create` 成功（Agent 会话）后调用 `ObserverCoordinator::on_agent_session_created(session, allow_auto_launch)`（CLI `new --show` 传 `show:false` 跳过自动拉起，随后只走一次 `ui.show_session`，避免两个观察进程）。规则：观察窗口已打开（`open_gui` 中的观察窗口连接存活）时，无论 `observer.auto_show`、抑制状态或 `--no-show`，都只向这些已打开观察窗口发送 `ui.command ensure_observer{target, focus:false}` 增量加页签；没有已打开观察窗口时，仅 `allow_auto_launch && observer.auto_show && !suppressed` 才允许在冷却期外拉起独立观察进程（不看 `gui_conns` 是否有主窗口）。`ui.show_session` 调 `show_session(target)`（先清抑制并持久化；没有已打开观察窗口时拉起独立观察进程并等待 `ui.observer_opened` 确认，5s 超时返回 `GUI_UNAVAILABLE`；已有观察窗口打开时仅向观察窗口连接发送 `ui.command ensure_observer{target, focus:true}` 后立即返回，聚焦异步完成）；`ui.observer_opened`/`ui.observer_closed` 仅接受 `client="observer"` 的观察窗口连接（主窗口连接上报返回 `PERMISSION_DENIED`）；`observer_opened` 清抑制并加入 `open_gui`，`observer_closed` 从 `open_gui` 移除且仅在最后一个观察窗口关闭时持久化 `suppressed=true`。GUI 在窗口关闭流程中确保 `ui.observer_closed` 先于连接关闭送达；daemon 对连接断开再做一次运行时清理（不重复改持久化值）。

**首次启动细节**：daemon 启动时不主动启动 GUI（避免无会话时弹窗）；只有在“新建 Agent 会话且 `suppressed=false`”或显式 `ui.show_session` 时才拉起。

**焦点与窗口**：自动弹出/`--show` 拉起新 GUI 进程时窗口需显示并获得前台（Windows `SetForegroundWindow` 限制下由 Tauri 窗口 `set_focus` + 必要时 `request_user_attention` 兜底）；新会话在已打开窗口新增页签时不抢焦点（6.2.2）。

---

## 6.3 双重强制只读（OBS-03）

### 6.3.1 协议层（权威）

- 观察窗口复用 GUI 连接，daemon 统一 `authorize(conn, target, action)`（02 第 2.6 节）。对 `owner == cli` 的 Agent 会话：
  - **允许**：`observer.subscribe`（只读快照+事件流）、`session.list`/`session.status`（仅元数据，用于页签列表）、`ui.observer_opened`/`ui.observer_closed`、`ui.show_session` 仅 CLI 可调。
  - **拒绝**（`PERMISSION_DENIED`，安全日志记录 conn/op/target）：`session.input`、`run.exec`、`wait.*`、`session.capture`、`session.resize`、`session.signal`、`session.kill`、`session.set_ttl`、`session.set_encoding`、`session.subscribe`（控制器订阅）等任何写/控制/等待类 op；来自任何 GUI 连接对 Agent 会话的此类请求一律拒绝，与窗口前端是否“只读”无关。
- `observer.subscribe` 只登记只读订阅并返回 `sub_id`，不返回任何写入句柄；订阅协议中没有任何客户端→daemon 的终端输入消息类型。`observer.unsubscribe` 只注销视图。
- 拒绝路径不泄漏终端内容（错误 details 仅含 op 名与错误原因）；权限判定在任何会话状态读取之前执行。
- 验收测试：在 GUI 观察页上下文直接构造 `session.input`/`resize`/`signal`/`kill`/`run.exec`/`session.capture` 请求（绕过 UI）均收到 `PERMISSION_DENIED`，且会话输出/PTY 尺寸/生命周期无变化。

### 6.3.2 界面层（纵深防御，OBS-03/04）

`ReadOnlyTerminal` 对 xterm.js 的封装约束：

- 创建 xterm 时设置 `disableStdin: true`；**不注册** `onData`/`onBinary`（即使注册也为空实现，永不发送 IPC）；不挂任何将用户输入转成 IPC 的桥。xterm 内部产生的终端应答（DA/DSR/OSC 52 等）全部被该空 sink 丢弃，不能写回会话。
- 键盘：终端区域获得焦点时，window/pane 级 `keydown` 处理器仅处理**本地查看快捷键**；其余按键 `preventDefault()` 并丢弃，不传给 xterm 的输入解析。Ctrl+C：有选区时复制到剪贴板，无选区时什么都不做（不发送字节）；Ctrl+Shift+C / Ctrl+Insert 复制；Ctrl+A 仅本地全选（不发送）；Ctrl+F 打开搜索栏；**F11 切换观察窗口全屏/窗口模式**（调用 Tauri 本地窗口命令，不发送 IPC）；Esc 关闭搜索/菜单；方向键/PageUp/PageDown 仅在本地滚动查看；Tab/Enter/Backspace/Delete/功能键/F1–F12（F11 全屏切换除外）/Alt 组合/Ctrl+V 粘贴等一律拦截。
- 粘贴/拖放/输入法（IME）：`paste`、`drop`、`dragover`、`beforeinput`、`composition*` 事件全部 `preventDefault()`；不提供粘贴菜单项；无法通过右键菜单或拖放向终端写入。
- 鼠标上报：向 xterm 喂入数据前经过 `ObserverInputModeFilter`（仅过滤输入相关模式：鼠标上报 DECSET 1000/1002/1003/1005/1006/1015/9，focus reporting 1004，bracketed paste 2004，application keypad? 等输入模式），保证文本渲染不受影响、本地鼠标拖选与右键菜单始终可用；xterm 的鼠标事件只用于本地选择/滚动/菜单，不产生远程数据。
- OSC 52（写剪贴板）：观察端禁止远端通过终端序列写入系统剪贴板——xterm 注册 `registerOscHandler(52, 返回 true 忽略)`（用户会话也走 10 文档的安全策略）。
- 无输入框、无发送/快捷键按钮；右键菜单仅：复制（有选区）、全选、查找…；禁用项不显示粘贴/清屏/重置。
- 禁用浏览器默认右键菜单，自绘本地菜单（Tauri 原生菜单或 HTML 菜单）不触发终端输入。

---

## 6.4 快照与实时续流（OBS-02/07）

### 6.4.1 订阅与状态机

页签组件创建只读终端（空缓冲），先发送 `observer.subscribe { target: session_id, include_scrollback: true }`；收到响应 `{sub_id}` 后进入同步态，按 02 第 2.5.1 节的事件序列消费：

1. 缓存 `term.output/term.resized/term.title/term.encoding` 等实时事件（按 `seq` 排序）；同时按 `snapshot.begin` 的 `cols/rows/cursor/modes/history_lines/truncated` 重置本地终端状态：清空缓冲、设置列行（与 daemon 影子终端一致）、禁用自动 fit/resize 反馈；`snapshot.begin` 中的 `modes` 只应用到显示相关模式（alt screen、app cursor keys、新行模式等），输入相关模式被忽略。
2. 逐块将 `snapshot.chunk` 的 ANSI 还原流写入 xterm；块边界在 UTF-8 字符边界，写入顺序严格。
3. 收到 `snapshot.end { seq: S }`：丢弃所有 `seq <= S` 的缓存事件（去重），按 `seq` 升序回放 `seq > S` 的事件；校验 `S+1` 起连续（缺失则立即重订阅，见 6.4.3）。
4. 进入实时态：后续事件按序写入；`term.resized` 更新本地 xterm 网格尺寸（仅视觉网格，绝不发送 `session.resize`）；`term.title` 更新页签/窗口标题提示（若启用）；`term.encoding` 仅更新状态展示，不转码已有画面（所有流已是 UTF-8 终端流）；`term.bell` 观察端不发声（忽略）。
5. `session.closed`：移除页签（6.2.2）；`sub.resync_required` 或检测到 seq 缺口：丢弃本地缓冲并重新订阅（重新快照），同步期间页签保留并显示同步中状态，不显示旧数据。

**服务端保证**：快照与实时事件在 `SessionActor` 内同一顺序点生成（02 第 2.5.1 节）；快照分块期间到达的 PTY 输出全部进入该订阅者队列且 `seq > S`，不会混入快照也不会丢失。快照生成不修改影子终端、不改变会话 PTY 尺寸、不触发 TTL 活动（OBS-05/07）。

### 6.4.2 快照内容与还原

- daemon 从影子终端（`alacritty_terminal` 网格 + 回滚历史）序列化：`\x1b[2J\x1b[H` 清屏 → 历史行（`include_scrollback=true` 时，最多 `history_lines` 行）→ 当前屏幕行，保留 SGR 颜色/加粗/下划线/反显等属性及宽字符占位 → 恢复光标位置/可见性与显示相关模式（alt screen 内容若处于 alt screen，则快照反映 alt screen 当前屏幕，历史行为进入 alt screen 前的回滚内容）→ 不包含 RShell 私有 OSC 6973 标记与输入相关模式序列。
- 快照序列化按行从网格读取，空行输出换行占位；宽字符（CJK、emoji）以原字符与正确列宽输出，观察端使用 xterm.js 6 内置宽度表（不加载 `@xterm/addon-unicode11`，避免与 xterm 6 peer 依赖冲突；歧义宽度/emoji 差异纳入黄金测试，必要时在渲染前按 daemon 宽度表校正）。快照同时恢复光标位置/可见性、光标形状（DECSCUSR）与显示相关模式；`snapshot.begin.cursor.shape` 取 `block|underline|bar`。
- 快照文本内容与同 seq 时刻的 `session.capture`（屏幕/回滚）去 ANSI 后的文本一致（按行比较；`capture` 的编码/换行规范化见 04 第 4.5.4 节）；验收测试用这一不变式校验不丢行、不重复、不错位。
- 分块大小 ≤64 KiB；`snapshot.begin/end` 携带同一 `snapshot_id`；`truncated` 仅在历史超出缓冲上限时置位（观察端仍显示剩余快照并提示历史已截断）。

### 6.4.3 丢失、重复与重同步

- 每个订阅内 `term.*` 事件按 `seq` 连续递增；GUI 记录 `last_seq`，收到 `seq > last_seq + 1` 即判定缺口：停止写入、发起新订阅（旧 sub_id 先 `observer.unsubscribe`），重新走完整快照流程。重复 `seq <= last_seq` 丢弃（幂等）。
- 收到 `sub.resync_required`（慢消费者队列溢出/缓冲溢出）执行同样的重订阅（清空本地终端→重新 `observer.subscribe`→按新快照续流）；订阅失败时在页签状态栏/错误提示中显示原因，保留窗口与会话，可再次手动重开或 `rshell show` 触发重建。
- GUI 侧消费（M1）：Tauri bridge 将事件 `emit` 给 Webview，前端按事件顺序写入 xterm.js（xterm 内部自带异步写缓冲/分帧解析）；若 Webview 渲染长期阻塞，daemon 连接写出变慢，订阅队列触顶后进入 `stale` 并由重订阅流程恢复，渲染从不反向阻塞 daemon 的 PTY 读取；renderer 级 rAF 合批与有界桥队列列为后续性能加固项。
- 重开窗口/页签（OBS-07）：每次页签创建都采用上述“新订阅+快照+续流”，复用相同的 `seq` 校验，不依赖任何本地历史缓存；大量输出进行中关闭再带 `--show` 重开，最终画面与同一时刻 `capture` 一致并能继续实时更新。

### 6.4.4 实时显示与性能（OBS-02、NFR-01/02）

- 输出路径：PTY 读取任务解码 UTF-8 后为每个 chunk 分配 `seq` 并**立即**发布给订阅队列（无轮询、无批处理定时器、无磁盘写入）；daemon 每次向连接事件队列写入该 chunk。
- GUI 端：Tauri event→前端桥在 Webview 主线程外接收，转入只读终端队列，在下一帧（≤16ms）写入 xterm；对超长输出（如 `yes`/`cat` 大文件）允许合并同帧多个 chunk，单帧写入上限约 256 KiB，超过则丢弃并触发重订阅（保持低延迟与视觉可读，不追求逐字节回放）。
- 延迟指标（NFR-01）：从 daemon 收到 PTY 字节到观察端 xterm 完成渲染，局域网 SSH 场景 95 分位 <100ms（不含 SSH 服务端与网络传输本身；测试在本地夹具上测量从写入 PTY 到前端可见的时间）。流控不阻塞 CLI/PTY（SRV-03）。
- 一致性：观察端不运行 ShellTracker 文本清理/ANSI 剥离，显示的是与用户终端一致的 UTF-8 终端流（含颜色/光标/CJK/ANSI）；Agent 通过 `send` 发送的输入和命令回显自然出现在终端流中（OBS-02）。唯一被移除的是 RShell 私有 OSC 6973 标记（daemon 已消费，不下发）。

---

## 6.5 本地查看操作（OBS-04）

| 操作 | 交互 | 实现与约束 |
| --- | --- | --- |
| 回滚滚动 | 鼠标滚轮、滚动条、PageUp/PageDown、Shift+PageUp/PageDown、Ctrl+Home/End（本地） | xterm 本地 `scrollback` 缓冲（上限 10000 行，与 daemon 回滚一致）；仅改变 `viewportY` 本地视口；不发送 IPC、不改变会话尺寸/输出/`seq` |
| 选择与复制 | 鼠标拖选、双击选词、三击选行；Ctrl+C（有选区时）、Ctrl+Shift+C、Ctrl+Insert、右键“复制”/“全选” | 文本来自 xterm 本地缓冲；经 Tauri clipboard 插件写系统剪贴板；含 CJK/换行原样；不发送任何数据；右键菜单无粘贴项 |
| 搜索 | Ctrl+F 或工具栏搜索按钮；输入关键字实时高亮全部匹配及当前项；Enter 下一个 / Shift+Enter 上一个 / Esc 关闭；选项：区分大小写、全词、正则 | `@xterm/addon-search` 在本地缓冲区检索并装饰高亮（不改终端内容）；正则非法时输入框标红；搜索栏打开/关闭不改变终端尺寸；仅在本地生效 |
| 本地缩放/外观 | 主题跟随应用（浅/深/系统）；观察窗口仅使用只读主题样式 | 外观设置只影响本地显示；不改变会话 `cols/rows`/字体设置（字体设置属于用户会话配置，不作用于 Agent 会话 PTY） |

**尺寸不变式**：观察窗口/Tab 容器任意调整大小（包括最大化/还原、F11 全屏/窗口切换/DPI 变化）都**不调用** `fitAddon.fit()` 改变 xterm 网格列行数来同步 daemon；xterm 网格始终等于当前会话的 `cols×rows`（来自 `snapshot.begin`/`term.resized`）。容器根据可用空间等比缩放/居中显示或允许滚动查看（`ReadOnlyTerminal` 的 `ResizeObserver` 只计算 CSS 布局/缩放比例，不改变 `Terminal.cols/rows`，不发送 `session.resize`）。因此观察页面操作不会改变 PTY 尺寸（OBS-04/07 验收）。

---

## 6.6 前端结构与交互细节

- 入口：与主窗口共用唯一前端入口 `index.html`，`main.tsx` 按启动模式路由到 `ObserverApp`；观察进程启动时由 `WebviewWindowBuilder` 创建 label=`observer` 的独立窗口（`.fullscreen(true).visible(false)`，构建完成后 `show()`）；窗口 label 固定，进程内重复打开复用已有窗口（`get_webview_window("observer")`）。
- React 结构：`ObserverWindow` → `ObserverToolbar`（只读徽标、页签栏、搜索按钮）→ `ObserverPane[]`（仅活动页签挂载/保留每个页签独立 xterm 实例以保留本地滚动位置，隐藏页签不销毁）→ `ObserverEmptyState` / `CloseToast`。每个页签状态：`{sessionId, title, subId, phase: subscribing|syncing|live|resync|error, lastSeq, unread}`。
- IPC 桥：订阅事件分发按 `sub_id` 路由到对应页签；`observer.subscribe` 的请求-响应用于确认订阅（快照/实时事件走事件帧）；`observer.unsubscribe` 在页签关闭/窗口关闭/重新订阅前发送。GUI 连接断开时：所有页签进入重连状态，不自动重新创建已结束会话，GUI 重连成功（自动重连：1s/2s/4s 退避）后对仍存在的会话重新 `observer.subscribe`（重新快照）；若观察窗口处于打开状态且重连成功，重发 `ui.observer_opened` 与当前会话列表重新同步。
- 窗口关闭事件：Tauri `on_window_event(CloseRequested)` 拦截，先执行异步清理（unsubscribe 全部 + `ui.observer_closed`，超时 500ms 后强制继续）再销毁窗口；若主窗口仍在，GUI 进程保持运行；若这是唯一窗口且托盘未驻留，则退出进程（退出前同样发送 `ui.observer_closed`）。窗口最小化不触发关闭抑制（窗口仍视为打开，新会话仍新增页签，但不抢焦点）。
- 主题/i18n（GUI-06 支撑）：观察窗口所有文案走 i18n（zh-CN/en-US），状态提示/错误文案不硬编码；只读徽标、空态、搜索栏、右键菜单、结束原因均双语。
- 可访问性/交互细节：空态说明“观察窗口只读；关闭窗口不会结束会话”；页签 tooltip 显示完整会话名/ID/主机；结束 Toast 仅在当前窗口显示 3s，不持久化，不进入历史。
- 全屏与窗口几何：观察进程创建 WebviewWindow 时直接以全屏方式显示，不加载 `--bounds`/`gui-state-main.json`，且窗口事件不写入几何文件（旧 `gui-state.json` 同样不读写）；`F11` 通过 IPC 之外的 Tauri 本地窗口命令 `toggle_observer_fullscreen` 在 `is_fullscreen`/`set_fullscreen` 之间切换，仅影响本地窗口覆盖范围，不触发页签重订或会话 `resize`；工具栏提示显示“F11 切换全屏”。

---

## 6.7 与服务端/其他模块的接口

| 接口 | 调用方 → 被调方 | 说明 |
| --- | --- | --- |
| `observer.subscribe/unsubscribe` | GUI → daemon | 只读订阅与非订阅；02 第 2.4/2.5 节 |
| `session.list`/`session.status` | GUI → daemon（观察窗口用元数据） | 页签列表初始化/重连同步；不返回终端内容（内容只经 `observer.subscribe` 快照/事件） |
| `ui.show_session` | CLI → daemon | 清抑制 + 确保 GUI 打开/聚焦；拉起 GUI 时等待 `ui.observer_opened` 或 5s 超时，窗口已打开时发送 `ui.command focus=true` 后立即返回 |
| `ui.observer_opened` / `ui.observer_closed` | GUI → daemon | 清/置抑制并持久化；开启时 `observer_open=true` |
| `ui.command ensure_observer` | daemon → GUI 事件 | 新建会话通知（不抢焦点）、强制显示定位（focus=true） |
| GUI 启动器 | daemon `ObserverCoordinator` | 查找同目录 `rshell-gui.exe`，以独立进程参数 `--observer [--focus-session <id>]` 拉起观察窗口；是否拉起只看是否存在已打开的观察窗口连接，不看主窗口连接；启动失败/超时冷却；`rshell show` 需等待确认 |
| 会话结束通知 | `SessionActor` → 订阅者 | `session.closed` 可靠事件后释放会话；观察窗口移除页签 |

daemon 配置项（可写入全局设置，GUI 设置页可调，均有默认值）：`observer.auto_show`（默认 true；关闭后不再自动拉起/打开观察窗口，但窗口已经打开时新会话仍按 OBS-06 增量加页签且不抢焦点，也不改变用户关闭触发的抑制持久化逻辑）、`observer.launch_timeout_ms=5000`、`observer.launch_cooldown_ms=60000`、`observer.search_max_results`（本地 UI 选项，默认 1000 高亮上限由 addon 处理）。

---

## 6.8 需求覆盖对照

| 需求 | 设计位置 |
| --- | --- |
| OBS-01 | 6.1 独立窗口/组件、6.2.1 窗口属性（启动即全屏、F11 切换、不读写普通几何）、6.2.2 页签模型与排序/关闭/重开加载全部活跃会话，主窗口互不干扰（独立 label/窗口、独立路由） |
| OBS-02 | 6.4 快照+实时事件（含 ANSI/颜色/CJK/输入回显）、6.4.4 延迟与一致性、6.2.2 不重复输出（seq 去重） |
| OBS-03 | 6.3.1 协议权限强制（写/控制全部 `PERMISSION_DENIED`）、6.3.2 前端只读拦截（无 stdin/粘贴/拖放/鼠标上报/IME/快捷键、无发送入口） |
| OBS-04 | 6.5 滚动/复制/搜索/F11 全屏切换本地操作、尺寸不变式（不 resize、不改 PTY/输出） |
| OBS-05 | 6.2.2 页签与窗口关闭流程、6.6 关闭清理；TTL/CLI 不受影响（04 第 4.7 节明确观察不计活动） |
| OBS-06 | 6.2.3 完整状态转换矩阵、持久化抑制、首次自动弹出、冷却与无图形静默、手动/--show 清抑制、新页签不抢焦点 |
| OBS-07 | 6.4.1–6.4.3 重开快照与续流、seq 连续校验、与 capture 一致性、不改变会话尺寸 |
| OBS-08 | 6.2.2 结束立即移除页签+短提示、6.1 daemon 不保存历史/不落盘、关闭后无法再订阅 |
| CLI-10/11 | 6.2.1/6.2.3 自动弹出静默与冷却、`--show`/`rshell show` 强制清抑制聚焦 |
| GUI-03/07 | 6.1/6.2.1 独立观察窗口进程（`client="observer"`）、6.2.2 无手动入口；主窗口/托盘见 08 文档 |
| SRV-02/03 | 6.3.1 观察者只读双强制、6.4.3/6.6 慢消费者重订阅与有界队列（不阻塞 PTY/CLI） |
| NFR-01/02/03 | 6.4.4 实时延迟与渲染预算、6.4.3 背压与内存上限、6.3 安全边界 |

## 6.9 测试要点

- **状态机单测**：6.2.3 表全部 11 行转换逐一验证（含持久化重启后抑制保持、`ui.observer_opened` 清抑制、自动启动失败冷却期间不再拉、GUI 异常断开不改抑制、`--show` 清抑制）；重点回归：主窗口连接已存在但无观察窗口连接时，新建会话/`ui.show_session` 必须拉起独立观察窗口进程而不是向主窗口发命令；主窗口连接调用 `ui.observer_opened` 必须 `PERMISSION_DENIED`。
- **协议安全集成**：从 GUI 连接对 Agent 会话逐个发送 `session.input/resize/signal/kill/set_ttl/run.exec/wait.*/capture` → 全部 `PERMISSION_DENIED`，会话输出/尺寸/生命周期/TTL 均不变；`observer.subscribe` 对用户会话返回 `PERMISSION_DENIED`。
- **快照/续流**：`yes`/大文件持续输出中反复关闭再打开观察窗口；比较重开后最终画面与 `capture` 文本一致、无缺行/重复/错位；CJK/ANSI/颜色/宽字符对齐；alt-screen 应用（vim/top）快照与续流；`sub.resync_required` 后重订阅恢复；慢消费者不阻塞 CLI `run`/PTY。
- **只读前端**（CDP 自动化或手工回归）：键盘任意输入、粘贴（Ctrl+V/右键/拖放/IME）、鼠标点击上报模式（`vim` 开启 mouse mode）均无 IPC 发送、会话无变化；Ctrl+F 搜索高亮、复制到剪贴板、滚动回滚、F11 全屏/窗口切换均正常且 PTY 尺寸不变（`session.status` 前后一致）；窗口缩放不改变 PTY cols/rows。
- **全屏启动与 F11 回归**：启动 `rshell-gui.exe --observer`/`rshell show` 后观察窗口覆盖整个显示器（Win32 窗口矩形等于显示器矩形）、可见且默认无普通几何恢复；`gui-state-main.json` 不因观察窗口移动/缩放/关闭产生或更新（旧 `gui-state.json` 同样不读写）；CDP 发送 F11 后窗口退出全屏（恢复窗口模式、仍可见），再次 F11 回到全屏；前后会话 `cols×rows` 与 `capture` 不变、无 `session.resize`；重新打开观察窗口再次默认全屏。
- **OBS-06 矩阵端到端**：干净环境 `rshell new` 自动弹出观察窗口；关闭窗口后新建/复用会话不再弹出（配置持久化）；`rshell show`/`--show` 恢复弹窗并聚焦页签；用户主窗口工具栏/菜单/托盘无观察窗口入口；窗口打开时新会话新增页签且不抢焦点；无图形/禁用 GUI 启动时 CLI 静默成功；关闭窗口后 CLI `run` 仍成功且 `list` 仍有会话。
- **OBS-08**：TTL 到期/kill/SSH 断线后页签立即消失并显示原因提示；重开窗口不再出现已结束会话；daemon 重启后无法恢复历史；检查配置库/日志中无终端内容残留。
- **性能**：本地夹具下测量写入 PTY 到观察页签渲染完成延迟 p95 <100ms；大量输出时前端帧率与内存有界（无事件积压无限增长）。