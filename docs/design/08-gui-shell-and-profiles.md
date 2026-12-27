# 08 图形界面主窗口、会话管理与桌面集成

> 父文档：[DESIGN.md](../../DESIGN.md)
> 覆盖需求：GUI-01、GUI-02、GUI-03、GUI-04、GUI-05、GUI-06、GUI-07、GUI-08、GUI-09、GUI-10、GUI-11；GEN-01、GEN-02、GEN-04（界面侧）；AUTH-10（认证页 root 切换参数与面板布局）、AUTH-11（SSH 登录后预设命令字段）；TERM-03/05/08（界面入口）；KEY-02（管理界面入口）；TOOL-06（锁定界面入口）；NFR-04/05/07（界面与桌面行为）。
> 相关文档：[02 IPC 协议](./02-ipc-protocol-and-security.md)、[04 会话引擎](./04-session-engine.md)、[06 观察窗口](./06-agent-observer-window.md)、[07 终端与渲染](./07-terminal-and-rendering.md)、[09 SFTP 文件管理](./09-sftp.md)、[10 凭据/密钥/安全](./10-profiles-keys-credentials-lock.md)、[11 终端工具](./11-terminal-tools.md)、[12 非功能/打包/测试](./12-packaging-nfr-testing.md)

---

## 8.1 GUI 进程结构与状态管理

### 8.1.1 分层

```
rshell-gui (Tauri 2, 每窗口独立进程，单 WebviewWindow)
├── Rust 后端 (src-tauri/src/main.rs)
│   ├── IpcClient：独占一条到 rshelld 的 Named Pipe JSON Lines 连接，
│   │   负责握手、request/response 路由、事件读取、断线重连与自动拉起 daemon
│   ├── 启动参数与窗口：按 --observer/--new-window/--attach-session/--bounds/--focus-session 创建唯一 WebviewWindow
│   ├── 主窗口几何：读写 gui-state-main.json（仅主窗口，不读写旧 gui-state.json）
│   └── Tauri commands：ipc_request、startup_info、窗口/拖拽/断开控制、toggle_observer_fullscreen 等白名单命令
└── React + TypeScript 前端（扁平源码，自写 i18n.ts，无额外状态/拖拽/编辑器框架）
    ├── main.tsx：按启动模式（main/observer）路由到 MainApp / ObserverApp
    ├── MainApp.tsx：主窗口外壳、会话树、标签/窗格、终端、认证、工具与设置
    ├── App.tsx：ObserverApp 只读观察窗口（06 文档）
    ├── M3Panels.tsx：SFTP、密钥、主机密钥、工具等面板
    ├── ipc.ts / types.ts / terminal.ts / i18n.ts / filter.ts / styles.css：IPC 封装、类型、终端、i18n、过滤与样式
    └── 共享：Ant Design 6 主题封装、daemon 客户端封装、通用组件
```

- 每个 GUI 窗口进程独占一条 daemon 连接（主窗口连接类型 `gui`、握手见 02 第 2.3 节；观察窗口为 `observer`），连接只承载本进程的窗口与用户会话；跨窗口拖拽通过 `session_move_window` / `ui.window_*` 协调迁移会话归属，不依赖共享连接；每个会话的 `window_id` 用于归属、窗口关闭清理与界面路由。
- 前端不直接访问 Named Pipe：React 通过 `invoke("ipc_request", { op, params })` 发送请求、通过 `listen("ipc:event")` 接收事件（另有 `ipc:disconnected`/`ipc:reconnected` 等生命周期事件）；Rust `main.rs` 负责与 daemon 的 JSON Lines 编解码、token、断线重连与事件桥接（07/02 文档）。终端数据流事件按 `sub_id`/`session_id` 分发到本窗口 Webview。
- 前端状态按窗口隔离，由 `MainApp`/`ObserverApp` 的 React state 持有：
  - 主窗口标签/页签状态：`TabModel[]`、活跃标签、每标签的 `sessionId`、连接状态、错误、未读 bell、终端引用与窗格布局。
  - 面板/停靠状态：可见性、宽度、高度、停靠位置与选中页签；变化防抖 300ms 按 `window_id` 写回 daemon `config.window_states.set`（SQLite 独立表 `window_states`）。
  - 会话树/快速连接/属性编辑、设置、模态队列由主窗口 React state 与 daemon `config.*` 同步；前端不使用独立 Zustand store。
  - 主窗口几何（位置/大小/最大化）由 Rust 保存到 `gui-state-main.json`，不写入配置表；观察窗口固定全屏，不持久化几何。
- **状态单一事实来源**：窗口内标签的**会话状态**以 daemon 事件（`session.state`/`term.resized`/`session.closed`）为准，前端状态只缓存展示态；会话是否存活、尺寸、TTL 由 daemon 持有，不在前端臆造。

### 8.1.2 多进程窗口模型

- 每个 GUI 窗口由独立 `rshell-gui.exe` 进程承载、每进程单 WebviewWindow、独占一条 daemon 连接（正常 primary 启动通过 `tauri-plugin-single-instance` 复用已有主窗口；`--new-window`/`--attach-session`/`--observer` 不参与该单实例锁，保持独立进程）：主窗口以固定 label `main` 创建，标题 `RShell`，`window_id` 为 `win-<pid>-<nanos>`，握手 `client="gui"`；观察窗口由独立进程 `rshell-gui.exe --observer` 启动，窗口标题 `RShell 观察窗口`，`window_id="observer"`，握手 `client="observer"`，默认全屏、不创建托盘、不拥有用户会话（见 06 文档）。主窗口已运行（可见/最小化/隐藏到托盘）且观察窗口未打开时，daemon 仍拉起独立观察窗口进程。
- 首个主窗口（不带 `--new-window`/`--attach-session`/`--observer` 参数，`primary=true`）创建系统托盘；后续 `--new-window` 主窗口 `primary=false`，不创建托盘。`--attach-session <session_id>` 用于“分离到新窗口”。
- **正常启动单实例复用**：正常启动（`primary=true`）在任何其他插件之前注册 `tauri-plugin-single-instance`。当已有 primary 进程（窗口可见、最小化或已隐藏到托盘）时，新进程的启动参数转交给已有进程并调用 `show_main_window` 还原/显示/聚焦已有主窗口，随后新进程在进入 Tauri app setup 前退出：不连接 daemon、不创建窗口、托盘图标或任何会话，因此不会出现第二个托盘图标或重复创建会话错误。`--new-window`/`--attach-session`/`--observer` 不注册也不触发该单实例锁，仍可启动独立进程；崩溃后被结束的 primary 进程会随其互斥体释放而消失，下次正常启动重新成为 primary。
- 每个主窗口拥有独立 React 根、独立标签/布局状态；会话树与设置通过 daemon 配置保持一致，跨窗口变更以 daemon 广播事件（`config.changed`、见 8.9）刷新。
- 主窗口加载后调用 `ui.window_opened { window_id }` 登记自身并接收该窗口所属的用户会话；窗口真正关闭时调用 `ui.window_closed { window_id }`，daemon 关闭该窗口拥有的所有用户会话（Agent 会话不受影响；见 8.8 与 02 第 2.6 节）。观察窗口握手后调用 `ui.observer_opened` 登记，不登记用户窗口、不拥有用户会话。

---

## 8.2 主窗口布局与面板（GUI-01）

### 8.2.1 整体布局

```
┌──────────────────────────────────────────────────────────────────────────────┐
│ 顶部栏：RShell | 会话 密钥 主机 设置 新窗口 | 文件 视图 窗口 工具 帮助          │
├──────────────────────────────────────────────────────────────────────────────┤
│ 工具栏：[快速连接][增加会话][工具面板][同步输入][同步目标][批量发送][会话排列] … [查找][保存为会话][记录日志] │
├──────────────────────────────────────────────────────────────────────────────┤
│ 标签栏 [会话1×][会话2×][+新建]                                                │
│ ┌──────────────────────────────────────────────────────────────────────────┐ │
│ │ 终端工作区（当前活跃标签 TerminalView；无标签显示欢迎页）                  │ │
│ │   ┌─ 浮动工具窗口（会话管理/密钥管理/主机密钥/设置）────── × ─┐  │ │
│ │   │ 标题栏可拖动；点击顶部菜单切换内容；无遮罩、叠放在终端之上         │  │ │
│ │   └──────────────────────────────────────────────────────────────────┘  │ │
│ └──────────────────────────────────────────────────────────────────────────┘ │
├──────────────────────────────────────────────────────────────────────────────┤
│ 快速命令栏：[分组选择][命令按钮…][管理]（固定在会话窗口最底部）               │
├──────────────────────────────────────────────────────────────────────────────┤
│ 状态栏：会话名 | 连接状态 | host | 终端 cols×rows | 编码 | 操作提示/错误       │
└──────────────────────────────────────────────────────────────────────────────┘
```

- **顶部菜单栏**（应用内 Ant Design 横向 Menu，文案走 i18n；最左侧为品牌 `RShell`）：
  - 顶部管理入口（固定在最前）：**会话、密钥、主机、设置**（不提供“最近连接”功能）；点击后打开对应的浮动工具窗口（见下文），当前打开的入口高亮（`selectedKeys = [nav-<toolWindow>]`）。
  - 新窗口：顶部菜单栏直接入口（位于设置与文件之间，key=`newWindow`），点击调用 `open_new_main_window` 打开新主窗口（等价于 文件 > 新建主窗口）；工具栏不再提供“新窗口”按钮。
  - 文件：快速连接…、新建会话…、新建文件夹…、本地终端…、导入 Xshell 会话…、新建主窗口、退出。
  - 视图：显示/隐藏工具面板、重置布局、搜索终端、语言（简体中文/English）、主题（跟随系统/深色/浅色）。
  - 窗口：垂直排列、水平排列、瓷砖排列、合并所有排列（作用于当前主窗口的会话标签窗格，见 8.4.3）。
  - 工具：密钥管理、主机密钥、设置、配色方案、高亮规则、触发规则、工作区锁定设置、立即锁定工作区（不提供打开观察窗口入口）。
  - 帮助：关于 RShell。
- **工具栏**：左侧为快速连接、增加会话、工具面板开关、同步输入开关/同步目标、批量发送与会话排列下拉；**不设“本地终端”按钮**（本地终端配置对话框仍可从菜单“本地终端…”、欢迎页和会话树进入）；右侧为终端操作（查找、保存为会话、记录日志等）；**不提供复制/粘贴按钮**（终端内选中自动复制、右键自动粘贴，见 07 文档）与观察窗口按钮，也不提供“新窗口”按钮（已移至顶部菜单栏）；按钮是否对当前上下文可用按状态禁用（观察窗口没有主工具栏）。“增加会话”按钮紧邻“快速连接”之后，点击直接追加一个默认本地终端空白标签（见 8.6）。
- **自定义右键菜单**：主窗口禁用 WebView2 默认浏览器右键菜单（不显示“另存为 HTML/刷新/打印/检查”等无效浏览器项）；非可编辑区域的 `contextmenu` 一律阻止默认行为，只显示应用自定义菜单（终端、标签页、会话树等）；文本输入控件保留系统复制/粘贴菜单。
- **浮动工具窗口**（替代常驻左侧会话管理器）：点击顶部“会话/密钥/主机/设置”菜单项后，在主窗口内打开独立浮动窗口（`.tool-window`，不遮罩、不阻塞终端工作区），承载原侧栏四个面板内容；同一时刻仅显示一个，点击其他顶部入口切换内容，点击标题栏 × 关闭。
  - 结构：标题栏（标题 + × 关闭，按住标题栏可拖动，位置限制在当前视口内）+ 可滚动内容区；`role="dialog"`；宽度/高度为预设固定值（会话管理 760×620、密钥管理 760×600、主机密钥 760×600、设置 760×660），初始在视口居中。
  - 层级：`z-index: 900`，位于终端/主窗口之上、Ant Design Modal/Message 之下，因此从浮动窗口内触发的属性/确认对话框仍覆盖其上。
  - 交互：打开时不遮挡区域仍可点击；新建/打开会话成功时自动关闭浮动工具窗口；语言、主题、终端会话切换不影响已打开窗口内容；浮动窗口的打开状态不跨重启保存（只持久化右侧可停靠面板状态）。
  - 内容：会话管理（8.3 会话树/文件夹/搜索/新建/本地终端入口）、密钥管理（10 文档）、主机密钥（10 文档）、设置（8.7 服务器设置/外观/终端/本地/日志/锁定等）；原从左侧栏进入的所有操作均保留。
- **标签栏与终端工作区**：标签栏默认位于工作区上方，每个标签显示连接状态点（连接中旋转/已连接绿/已断开灰/错误红）、标题（会话名，右侧小字可显示 OSC 标题 tooltip）、关闭按钮；标签可拖拽重排（持久化顺序）；标签栏溢出时横向滚动/下拉列表；工作区同一时刻只渲染/显示当前活跃标签的终端，但保留所有标签的 xterm 实例与缓冲（隐藏用 CSS visibility/display，不 dispose），详见 07 文档。无标签时显示欢迎页（快速连接输入、新建本地终端、新建会话入口）。
- **会话底部快速命令栏**（TOOL-01，参考 Xshell）：固定在当前会话窗口最底部（终端区下方、状态栏上方），横向排列分组下拉、快速命令按钮（点击向当前活跃用户可发送会话发送命令，观察窗口/只读会话禁用）与“管理”按钮（打开分组/命令 CRUD 弹窗）；栏可折叠，但**不放在工具面板或页签中**。
- **可停靠工具面板**（默认隐藏，停靠右侧时宽 340px）：仅承载“SFTP 文件”树状浏览器（09 文档；支持拖拽上传、传输状态区仅显示进行中/失败并在成功后自动清除），停靠位置枚举 `right`/`left`/`bottom`，默认 `right`；通过面板标题栏菜单切换停靠位置，支持拖拽调整尺寸（左/右侧宽 260–600px，底部高 160–480px）、显示/隐藏与重置；**底部停靠时必须严格遵守 8.2.2 的 flex 高度约束，不得覆盖终端或裁切内容，面板内容超出时内部滚动**；不做独立浮动窗口；面板状态随窗口布局持久化。SFTP 面板内容见 09 文档；对话窗口不显示快速命令栏与主工具栏（06 文档）。
  - **底部停靠与滚动约束**（GUI-01）：主工作区（`.main-workspace`）为纵向 flex（`min-height:0; overflow:hidden`），终端/欢迎页区域（`.main-content`）始终占据剩余空间（`flex:1 1 0; min-height:0; overflow:hidden`），底部工具面板（`.main-dock-bottom`）为其下方独立 flex 子项，**不得覆盖或遮挡终端/会话区域**；底部面板高度限制在 160–480px 且不超过工作区剩余高度，整体 `overflow:hidden`。面板内部 AntD Tabs 的完整高度链（AntD 6 实际 DOM：`.ant-tabs` → `.ant-tabs-body-holder` → `.ant-tabs-body` → `.ant-tabs-content`（`active`/`hidden`）→ 内容；同时兼容 AntD 5 的 `.ant-tabs-content-holder`/`.ant-tabs-tabpane`）必须逐级 `flex:1 1 0; min-height:0; height:100%; overflow:hidden`；隐藏页签 `.ant-tabs-content-hidden { display:none !important; }`，激活页签 `.ant-tabs-content-active { display:flex; flex-direction:column; }`。由面板内容区（`.m3-panel` 等）自行 `overflow:auto` 或内部列表（如 `.m3-list` `flex:1; min-height:0; overflow:auto`）滚动，确保内容超长时出现可用纵向滚动条并可滚动到底（工具面板内容不得被裁切、不出现滚动条失效）。左右停靠同样遵循 `min-width:0`/独立宽度与内容滚动约束。
- **状态栏**：左侧当前会话名+连接状态；中部 host:port + `cols×rows` + 编码；右侧 TTL 剩余（仅 Agent 观察页签显示；主窗口用户会话无 TTL）或当前时间/网络状态；用户会话每次粘贴后在右侧临时显示“已粘贴 N 个字符”（2 秒后自动消失，连续粘贴覆盖上一次提示并重置计时）；错误 toast 与状态栏可点击查看详情。状态实时更新（`term.resized`、`term.encoding`、`session.state`）。
- **高 DPI 与多显示器**：
  - 全部使用逻辑像素（CSS px）与 Ant Design 栅格/flex 布局，Tauri WebView2 自动按系统 DPI 缩放；字体渲染使用 xterm.js 的 `devicePixelRatio` 自动适配；100%–200% 缩放下不出现布局溢出/遮挡；窗口位置/大小持久化用逻辑坐标，恢复时校验当前显示器工作区，若矩形完全落在不存在的显示器上则钳制到主显示器可见区域并保留尺寸上限；多显示器间拖动/跨屏缩放正常。
  - 最小窗口尺寸 960×600（主窗口），保证菜单/标签/终端可用；观察窗口最小 800×500、启动默认全屏（F11 切换窗口化全屏）；不强制固定宽高比。
- **布局持久化**（GUI-01）：主窗口**停靠面板状态** `{ rightPanelVisible, rightPanelWidth, rightPanelHeight, rightPanelDock, rightPanelTab }` 通过 `config.window_states.get/set` 按 `window_id` 存入 SQLite 独立表 `window_states`（变化防抖 300ms 写入）；**窗口几何** `{ x, y, width, height, maximized }` 由 Rust 侧写入 `%LOCALAPPDATA%\RShell\gui-state-main.json`，观察窗口不读写该文件，也不读写旧 `gui-state.json`。浮动工具窗口的打开状态与位置不持久化（重启后默认关闭），避免恢复过期管理视图。重启后仅恢复最近活跃的一个主窗口的几何与布局，不恢复标签页/会话（SRV-06）；新建主窗口时按窗口序号的上次几何创建并钳制到可见工作区。窗口几何变化（move/resize/maximize/unmaximize）由主窗口进程防抖保存；面板拖拽/切换防抖 300ms 写入；退出前 flush。
- **重置布局**：菜单“视图 > 重置布局”关闭当前浮动工具窗口、将右侧面板/宽度恢复默认值并保存，不改变会话与终端内容。

---

## 8.3 会话管理与会话属性（GUI-02）

### 8.3.1 会话树数据模型

```ts
type TreeNode =
  | { kind: "folder"; id: string; parentId: string | null; name: string; sortOrder: number; children: TreeNode[] }
  | { kind: "profile"; id: string; folderId: string | null; name: string; sortOrder: number; profileKind: "ssh" | "local"; host?: string; shell?: string };

interface SessionProfile {
  id: string;                 // UUID
  name: string;               // 会话名（非空，≤128）
  folderId: string | null;
  kind: "ssh" | "local";      // 本地预设也作为 profile 存入会话树（GUI-05）
  connection?: {              // SSH
    host: string; port: number;      // 默认 22，1..65535
    user: string; termType: string;  // 默认 xterm-256color
    connectTimeoutSecs: number;      // 默认 15
    serverAliveIntervalSecs: number; // 0 关闭，默认 60
    shell: "auto" | "bash" | "zsh" | "sh" | "powershell" | "cmd";
    initialCols: number; initialRows: number; // 默认 120×30，2..1000
    loginCommands?: string[];         // 仅 SSH；每行一条非空命令，最多 64 条每条 ≤4096 字符，登录后按序执行一次
  };
  local?: {                   // kind=local
    shell: "powershell" | "cmd" | "wsl"; wslDistro?: string; cwd?: string;
  };
  auth?: {                    // SSH 认证配置，凭据仅存引用键（10 文档）
    methods: ("publickey"|"cert"|"agent"|"password"|"keyboard-interactive")[]; // 默认全链
    keyId?: string;           // 引用 keys_meta
    certPath?: string;
    useAgent?: boolean;       // Windows OpenSSH agent / Pageant
    passwordCredentialRef?: string;   // CredMan 引用键，不存密文
    passphraseCredentialRef?: string;
    rootSwitchMethod?: "su" | "sudo su";  // 可选；仅非 root 用户生效
    rootPasswordCredentialRef?: string;    // CredMan 引用 profile/<id>/root-password，不存密文
    acceptNewHostKey?: boolean;       // GUI 默认 false；未知主机走弹窗确认，变化始终阻止
  };
  terminal?: {
    encoding?: TerminalEncoding;      // 缺省继承全局默认 UTF-8
    scrollback?: number;              // 缺省继承全局默认 10000
  };
  appearance?: Partial<TerminalAppearance>; // 字体/字号/行高/粗体/光标/主题 id（见 07 文档 7.7）
  logging?: Partial<LoggingConfig>;         // 见 11 文档 TOOL-08
  advanced?: {
    proxy?: ProxyConfig;              // 见 03 文档
    jumpHops?: JumpHop[];             // ≤8，见 03 文档
    keepalive?: boolean;              // 缺省 true
    compression?: boolean;            // 可选，默认 false
    reconnect?: { auto?: boolean; maxAttempts?: number; } // 默认 false（手动重连仍可用）
  };
}
```

- 存储：`profiles` 表按列存 `id/folder_id/name/kind/sort_order/created_at/updated_at` + JSON 列 `data`（完整 profile，凭据字段只允许引用键名）；`folders` 表 `id/parent_id/name/sort_order/is_default`；不提供最近连接功能，也不创建最近连接表。SQLite 访问一律经 daemon `config.*` 操作（前端不直接打开数据库），对应操作：`config.tree.get`、`config.folder.create/update/delete/move`、`config.profile.create/update/delete/duplicate/move`、`config.changed` 广播事件（02/10 文档补充操作表）。所有写操作带 schema 校验（UTF-8 长度、端口范围、shell 枚举、跳板数量、循环引用校验、凭据引用存在性等）；非法输入返回 `INVALID_ARGUMENT` 带字段说明，前端在表单字段内展示。
- 排序与拖拽：每一层（根/文件夹内）按 `sort_order` 升序；支持手动拖拽：
  - 拖拽条目到文件夹上（高亮目标）→ 移入该文件夹末尾；拖到条目上/下边缘 → 同级插入到前/后；支持文件夹嵌套（禁止把文件夹拖进自身或后代）。
  - 拖拽结束后前端乐观更新树并调用 `config.*.move` 提交新 `parentId` 与重排后的 `sort_order`（服务端事务批量更新）；失败回滚并 toast 错误。
  - 也提供右键“移到文件夹…”菜单作为无拖拽可达路径；选中条目后 Delete 删除（弹确认：删除文件夹需确认将同时删除其中 N 个会话；不删除任何凭据/密钥文件）。
- 支持排序模式：手动排序（默认，拖拽结果持久化）；右键菜单“按名称排序”“按主机排序”对当前文件夹一次性重排并写回（不改变后续手动顺序）。新建条目插入同级末尾。
- 会话搜索框：按名称/host/user/文件夹名过滤并高亮匹配，过滤状态不改变树结构；无匹配显示空态；Enter 连接首个结果。
- 会话树根节点包含虚拟“本地终端”分组（不可删除/重命名，位于最上方）：展示本地终端快捷入口（默认 PowerShell、cmd、WSL 已安装发行版的自定义本地配置来自 GUI-05 的本地配置，以及用户新建的 local 类型 profile），双击/右键连接。
- **字段命名约定**：`config.tree.get` 返回的文件夹对象必须使用 camelCase 的 `parentId` 与 `sortOrder`（后端 `FolderRecord` 序列化加 `#[serde(rename_all = "camelCase")]`），否则前端无法识别父子关系、所有子文件夹会退化显示为根节点。
- **默认文件夹**：初始化/迁移时自动确保存在唯一根级默认文件夹（名称 `default`，`is_default=true`，固定排在最前并显示“默认”徽标）；不可删除、重命名或移动（`config.folder.delete/update/move` 均返回 `PERMISSION_DENIED`，前端隐藏对应菜单并禁止拖拽）。未指定文件夹的新建会话、快速连接保存、复制、Xshell 导入与移动操作默认归入 default（`config.profile.create/update/move` 后端兜底归一化），数据库迁移将 `folder_id` 为空或失效的既有 profiles 归入 default；所有会话默认属于 default 文件夹，用户可手动移动到其他自定义文件夹。
- **文件浏览器式树形呈现**：文件夹行左侧有展开/折叠箭头（`▾`/`▸`，默认展开，折叠状态仅会话内记忆）、文件夹图标与子项计数；子文件夹与文件夹内会话统一渲染在父文件夹的 `.profile-folder-children` 容器内，不放入根级；每下一级缩进 16px 并绘制 1px 虚线层级连接线。会话行相对所属文件夹再缩进一级并带终端/主机图标；单击仅选中（高亮当前行，不发起连接），双击或选中后 Enter 才连接，避免双击触发两次连接；右键菜单仍为连接/编辑/复制/删除。搜索过滤时自动展开命中路径所在文件夹并高亮匹配文本。

### 8.3.2 会话树操作

| 操作 | 入口 | 行为与校验 |
| --- | --- | --- |
| 新建文件夹 | 会话管理窗口（顶部菜单“会话”）按钮、右键菜单 | 名称非空≤64；同父级下不允许重名（区分大小写不敏感，重复提示）；插入末尾并进入行内重命名 |
| 新建会话（SSH） | 会话管理窗口按钮、顶部菜单“文件 > 新建会话…”、右键文件夹 | 打开会话属性对话框（新建模式，默认值：端口 22、用户当前 Windows 用户名、termType xterm-256color、超时 15s、keepalive 60s、尺寸 120×30、编码继承全局、方法链全选）；保存后加入对应文件夹；可“保存并连接”/“仅保存” |
| 新建本地会话配置 | 会话树“本地终端”分组右键 | 打开本地终端配置对话框（见 8.6），保存为 local profile 或更新默认配置 |
| 编辑属性 | 双击/回车/右键“属性”、F2 重命名 | 打开属性对话框（8.3.3）；重命名在树内行内编辑 |
| 连接 | 单击选中、双击会话、右键“连接”、选中后 Enter | 单击只选中高亮不连接；双击/Enter/右键在当前主窗口新建标签页连接（双击只触发一次）；右键“在新窗口中连接”另开主窗口连接；已在连接中/已连接时可再开新标签页（多会话） |
| 复制 | 右键“复制会话” | 以“<原名> 副本”复制为新 id 的 profile（重名自动追加序号），保留配置、keyId、agent 开关、root 切换方式与登录后预设命令；不复制已保存的密码/私钥口令/root 密码凭据引用（新 profile 凭据引用为空，连接时按需提示输入或手动输入 root 密码）；插入原条目之后 |
| 删除 | 右键删除、Delete 键 | 确认对话框（显示会话名/文件夹内会话与子文件夹数量）；事务内删除 profile，并清理其独占的 Credential Manager 引用（`profile/<id>/password`、`profile/<id>/key-passphrase`、`profile/<id>/root-password`）；密钥本体与 known_hosts 不受影响（10 文档） |
| 保存已连接会话 | 工具栏“保存为会话…”/标签右键菜单“保存为会话…”（仅对已建立连接且非 profile 绑定的临时 SSH/本地标签可用，见 8.3.4） | 打开保存会话模态，填写名称/文件夹并可选保存密码；保存为 profile 后加入会话树，可下次双击或按名称直接连接 |

### 8.3.3 会话属性对话框

模态对话框（宽度为显示器屏幕宽度 `window.screen.width` 的三分之二，按屏幕而非主窗口计算：如 2246px 屏幕约 1497px、1920px 屏幕 1280px；`top: 4vh`，容器 `max-height: calc(100vh - 8vh)`，头部与底部操作区固定、表单主体在 `flex` 布局内部纵向滚动，整体高度不超过屏幕/视口；表单采用紧凑多列网格：基础信息与本地终端各 3 列、SSH 连接与认证 4 列、终端与高级代理 3 列，窄屏时 4 列网格回退 2 列）、全部字段受控、保存前校验、未保存更改关闭时确认；分组及字段：

| 页签 | 字段与说明 |
| --- | --- |
| **连接** | 名称、所属文件夹下拉、连接类型（SSH/本地；编辑已有条目时类型只读，本地类型显示 8.6 对应字段）、主机、端口、用户名、终端类型、连接超时（1–120s）、服务端 keepalive 间隔（0 或 5–3600s）、初始列/行（2–1000，默认 120/30）、Shell 类型（auto/bash/zsh/sh/powershell/cmd，SSH）；名称/主机/用户必填，主机允许 IPv4/IPv6/主机名，端口 1–65535 |
| **认证** | 认证方法链复选与顺序（publickey/cert/agent/password/keyboard-interactive，至少一项；默认全链按 03 文档顺序）、私钥选择（来自密钥管理器的 keyId 下拉，可“管理密钥…”）、证书文件路径（*.pub 证书，存在性校验）、使用 ssh-agent（Windows OpenSSH agent / Pageant 自动探测状态展示）、保存的密码（绑定 CredMan：设置/更新/清除；输入框只写不读，不显示已存密文；清除后连接时弹密码框）、私钥口令绑定（设置/更新/清除）、记住口令选项、**切换 root 方式（仅 SSH 且用户名非 `root` 时显示，可选下拉 `su` / `sudo su`，可清空表示不切换）与 root 密码（仅选择切换方式后可填，可选；留空保持已有密码，输入仅写 CredMan `profile/<id>/root-password`，不显示已存密文；清空切换方式/删除配置时后端清理该引用与凭据；当前表单字段为 `rootSwitchMethod` / `rootPassword`，提交时保存为 `auth.rootSwitchMethod` / `auth.rootPasswordCredentialRef`）**、**登录后执行预设命令（仅 SSH 显示多行文本框，与 root 切换字段同行并跨 2 列，用户名 `root` 时不显示 root 字段则跨 4 列；每行一条、空行忽略，保存时逐行 trim 并最多 64 条每条 ≤4096 字符；新会话登录后按序执行一次；配置 root 切换时在切换成功后执行，root 失败/超时跳过并提示；本地会话不显示；表单字段 `loginCommands`，提交为 `connection.loginCommands`）**、未知主机密钥策略（固定“未知时弹窗确认、变化时阻止连接”；GUI 不提供自动接受未知主机选项，仅 CLI `--accept-new` 支持自动记录未知主机；`acceptNewHostKey` 不属于 GUI profile 字段）、跳板机（有序列表，最多 8 跳，每跳含 host/port/user/认证方式/私钥/密码凭据引用）与代理（SOCKS4/SOCKS5/HTTP CONNECT + 认证）在“高级”页签配置，认证页提供跳转链接，避免认证页过载 |
| **终端** | 字符编码（继承全局 / UTF-8 / GBK / GB18030 / GB2312 / Big5 / Shift_JIS / UTF-16LE；本地固定 UTF-8 只读说明）、回滚行数（继承全局 / 0–100000）、终端类型（同连接页字段，只读展示）、Shell 类型（同连接页）；说明更改对新连接生效，已连接会话的编码可在状态/终端菜单临时切换 |
| **外观** | 主题（继承全局/内置/自定义）、字体族（选择或输入 CSS 字体列表）、字号（6–40）、行高（0.8–2.0）、粗体开关、光标样式（block/underline/bar）、光标闪烁；提供实时预览区域；覆盖项可“恢复继承”；见 07 文档 7.7 |
| **日志** | 启用日志（覆盖全局）、目录、文件名模板、时间戳前缀、追加/覆盖、编码选择、脱敏规则引用（TOOL-08 见 11 文档）；仅用户会话生效，Agent 会话永不记录（UI 提示） |
| **高级** | 代理（类型、地址端口、用户名/密码绑定）、跳板机列表（每跳可独立认证，支持上移/下移/添加/删除）、自动重连（开关+最大尝试次数）、SFTP 面板随连接自动打开（默认关闭）、压缩开关；只读展示生效连接摘要 |

- 表单验证错误就地提示（字段下方红字），不关闭对话框；保存调用 `config.profile.update/create`，成功后 toast“已保存”并刷新会话树；若当前有使用该 profile 的已打开标签，**不**自动重连既定会话（配置对下次连接生效）；提示“新配置将在下次连接时生效”。
- 新建会话对话框额外提供“保存并连接”（保存后立即在当前窗口新标签连接；连接失败按 8.5 展示错误，标签保留错误态可重试/编辑）与“仅保存”；取消不落库。

### 8.3.4 快速连接与保存已连接会话

- 快速连接栏（会话管理浮动窗口顶部/欢迎页/工具栏弹层）：单行输入支持 `user@host`、`user@host:port`、`host`、`host:port`、`ssh://user@host:port`；未指定用户时默认当前 Windows 用户名，端口默认 22；解析失败在输入框下方提示格式说明。回车/点击连接：以临时 profile 新建标签页发起连接，不自动保存到会话树；认证按默认全链并弹出对应密码/口令/主机密钥对话框；成功后标签以 `user@host` 命名。本地终端统一通过本地终端入口与 local profile 启动，不在快速连接输入框解析 `local://` 协议。**软件不提供任何“最近连接/最近会话”功能**：没有顶部“最近”菜单入口与浮动窗口、没有欢迎页最近列表、没有 `config.recent.*` 操作与 SQLite 最近连接表，连接历史不落库。
- **保存已连接会话为命名会话**（GUI-02）：
  - 入口：主窗口工具栏“保存为会话…”按钮与终端标签右键菜单“保存为会话…”；仅当当前活跃标签已建立连接且为临时会话（快速连接 SSH、临时本地终端或重连产生的非 profile 标签，`connectParams.profile_id` 为空）时可用；profile 绑定的标签通过“编辑会话属性…”修改原档案。保存成功后该标签的 `connectParams.profile_id` 更新为新档案 id，标签标题更新为新档案名，后续同一标签的重连按档案最新配置执行。
  - 工具栏按钮禁用状态必须提供悬停提示（Tooltip）：profile 绑定标签提示“当前会话已保存，无需重复保存”；未连接/连接中提示“连接成功后可保存为会话”；无可用连接参数提示“当前会话不支持保存”。
  - 模态字段：会话名称（必填，1–64 字符，默认取当前标签标题）、所属文件夹下拉（根/已有文件夹）；SSH 会话只读展示将要保存的连接摘要（host、port、user、认证方式、跳板/代理/终端尺寸与编码等）；本地会话只读展示 Shell/WSL 发行版/起始目录。
  - **密码与口令**：仅当当前连接使用了用户在本次会话中输入的内存密码时，显示“保存密码到凭据管理器”复选框（默认**不勾选**；keyboard-interactive 答案永不保存）；勾选时先 `config.profile.create` 生成 profile，再以 `creds.set { ref: "profile/<id>/password", secret }` 写入 Windows Credential Manager，并 `config.profile.update` 将 `auth.passwordCredentialRef` 写回 profile；不勾选时 profile 的凭据引用为空，下次连接按需弹密码框。任何密码/口令明文不得写入 profile JSON 或 SQLite；若中途失败（如 `creds.set` 失败），前端调用 `config.profile.delete` 回滚已创建的 profile 并 toast 可读错误。
  - **认证材料**：SSH 临时会话的密钥认证若使用密钥库 `keyId` 则原样保存；若使用外部密钥文件路径，保存流程要求先将其导入密钥库（提示“外部私钥需先导入密钥库”）并引用新 keyId；证书路径按已有 profile 字段保存；`agent`/密码认证方式原样保存；不把私钥内容写入 profile。
  - **本地会话**：保存为 `kind:"local"` profile（`local:{shell,wslDistro?,cwd?}` 与外观覆盖），加入会话树“本地终端”分组，下次可按名称双击直接启动相同本地终端。
  - 保存完成后关闭模态、toast“已保存到会话树”、刷新会话树，新 profile 立即出现在会话树/属性编辑中；取消不落库。会话树中双击档案或选中 Enter 直接按名称/配置连接，即实现“下次通过名称直接连接”。

---

## 8.4 多标签与多窗口（GUI-03）

### 8.4.1 标签模型与状态机

```ts
type TabState = "connecting" | "connected" | "disconnected" | "error";
interface TabModel {
  tabId: string;                  // 前端生成 UUID
  windowId: string;               // 所属主窗口
  profileId: string | null;       // 快速连接为 null；按 profile 连接时为 profile id
  kind: "ssh" | "local";
  title: string;                  // 连接时生成：从已保存会话（profile）打开时为 profile.name（即使 core 返回的 SessionInfo.name 为空），快速连接/本地为 user@host/会话名；OSC 0/2 标题作为副标题 tooltip，不覆盖此名
  sessionId: string | null;       // daemon 会话 id（连接成功后）
  state: TabState;
  error?: { code: string; message: string; details?: unknown };
  agentPromptPending?: boolean;   // 认证进行中
  bellUnread?: boolean;
  ephemeralProfile?: SessionProfile; // 快速连接临时配置（连接用）
}
```

- 状态转换：点击连接 → `connecting`（标签显示加载骨架与“正在连接…”，认证/主机密钥确认模态属于 connecting 子阶段，不新建标签）；daemon 完成 SSH 认证与 shell 启动并发送 `session.state { state: "ready" }` 后标签置 `connected`；前端收到 `session.attach` 快照与首个 `term.output` 后聚焦终端并允许输入。
- 连接失败/中断 → `error` / `disconnected`：标签保留并显示错误面板（错误码、可读消息、可操作建议、重试/编辑配置/关闭）或断开横幅（重连/关闭）；SSH 链路断开时 daemon 发 `session.closed { reason }`，标签置 `disconnected`（原因为错误则为 `error`）并清空旧 sessionId；保留最后画面并覆盖半透明“已断开”遮罩；重连成功时替换终端内容。**标签不自动消失**（GUI-04）。
- 重连（GUI-04）：点击“重连”在同一标签创建新会话（新 session_id）；profile 连接使用最新 profile 配置，快速连接使用上次临时参数；profile 已删除时禁用重连并提示编辑/另存。重连中状态 `connecting`。自动重连开启时按 profile 的 `reconnect.maxAttempts` 指数退避（1s/2s/4s…上限 30s），手动点击立即重试并重置计数；认证失败、主机密钥变化、用户取消不自动重连。
- 关闭标签：标签关闭按钮/中键/Ctrl+W/菜单 → 存在 sessionId 时调用 `session.kill` 关闭会话（无需二次确认）；断开态无 sessionId 直接移除；销毁前端 xterm 实例释放内存。关闭当前活跃标签后激活相邻标签（右侧优先，否则左侧）；无标签显示欢迎页。
- 标签操作：新建（+ 按钮打开新建/快速连接菜单）、关闭、切换（点击/Ctrl+Tab/Ctrl+Shift+Tab/Alt+1..9 跳转前 9 个）、拖拽重排（顺序仅保存在当前窗口运行态，不跨重启持久化）、复制标签页（按相同配置/参数新建独立连接标签，不克隆运行进程）、分离到新窗口、关闭其他/关闭右侧（逐个调用 kill）。
- 标签显示：标题截断宽度自适应，完整标题 tooltip；状态点+图标：连接中（旋转 Loading）、已连接（绿点）、已断开（灰点）、错误（红色感叹号）；认证提示中显示锁/钥匙角标；铃铛（OSC 0/2/`\a` bell）未读时小圆点或标题高亮直到激活该标签。一个标签对应一个 daemon 会话（1:1）。
- 标签业务操作权限：标签由本 GUI 进程连接拥有；关闭 Agent 会话不允许（主窗口只显示用户会话；Agent 会话只在观察窗口以只读页签显示，见 06 文档）。

### 8.4.2 多窗口与标签迁移

- 窗口模型：每个主窗口运行独立的 `rshell-gui.exe` 进程并独占一条 daemon GUI 连接（`client_kind="gui"`）。首个主窗口（无 `--new-window`/`--attach-session`/`--observer` 参数启动，`primary=true`）负责创建系统托盘并在重复正常启动时复用已有主窗口；`--new-window` 启动的附加主窗口 `primary=false`，不创建托盘且不参与单实例复用。每个窗口在加载后发送 `ui.window_opened { window_id }` 登记自身，daemon 返回该连接拥有的用户会话列表；窗口持有的会话以 `owner_conn_id`（所属 GUI 连接）+ `window_id` 记录归属。
- 新建主窗口（顶部菜单栏“新窗口” / 文件 > 新建主窗口）：前端调用 Tauri command `open_new_main_window`，以 `--new-window` 启动新的 `rshell-gui.exe` 进程；工具栏不设“新窗口”按钮。新窗口加载后若无已有归属会话/附加会话，按 8.6 启动规则自动打开一个默认本地终端空白标签。
- **分离到新窗口**（把已有标签移入新主窗口）：
  1. 原窗口前端调用 Tauri command `detach_session_window(session_id)`，Rust 以 `--attach-session <session_id>` 启动新的 `rshell-gui.exe` 进程；原窗口不立即移除标签，也不 kill 会话。
  2. 新窗口加载后注册自身窗口并发送 `ui.session_move_window { session_id, window_id, target_window_id: window_id }`。daemon 校验调用连接为目标窗口的 GUI 连接、目标窗口已登记、会话为 GUI 用户会话且当前属于某个已登记 GUI 连接；将 `owner_conn_id` 更新为新窗口连接、`window_id` 更新为目标窗口，返回 `{ moved, window_id, session }`，并向原窗口连接发送 `ui.session_moved { session_id, from_window_id, target_window_id }` 事件。
  3. 新窗口用返回的 `session` 建立标签并调用 `session.attach { session_id, window_id }` 获取快照与实时续流；原窗口收到 `ui.session_moved` 后移除对应标签并释放本地 xterm 订阅，但不发送 `session.kill`。
  4. 迁移失败（会话已结束/daemon 拒绝/目标窗口无效）时新窗口不建立标签并提示错误，原窗口保留原标签；若会话已不存在则原窗口按断开态处理。
- 同一会话同一时刻只有一个窗口视图；会话的 `owner_conn_id` 决定连接断开或窗口关闭时是否被销毁（8.8）。
- 多窗口间设置/主题/语言/会话树变化通过 daemon 配置事件同步；终端字体等全局外观从 `settingsStore` 更新时各窗口各自应用到自身终端。

### 8.4.3 同步输入、批量发送与会话标签窗格排列（GUI-08/GUI-09）

- **同步输入（GUI-08，持续广播）**：工具栏“同步输入”开关处于开启状态时，当前活跃标签的终端输入（键盘、输入法提交、粘贴）在发送给来源会话后，同时广播到“同步目标”中所有已勾选且状态为 `connected` 的会话；来源会话按 `session_id` 去重只发送一次。
  - 目标集合：工具栏“同步目标”打开多选弹窗，仅列出当前主窗口内已连接的会话，支持全选/清空；开启同步时若尚未选择目标（或不含当前活跃会话以外的目标），默认选中当前全部已连接会话。来源会话自动跳过，当前活跃标签切换后仍按同一目标集合广播。
  - 生命周期：目标会话断开/关闭或标签移除时由前端自动从目标集合剔除；全部目标失效时同步保持开启但退化为单会话输入（工具栏接收目标计数显示 0）；再次关闭同步开关后恢复单会话输入，不影响会话本身。仅 `connected` 状态发送，`syncing`/`disconnected`/`error` 不参与。
  - 边界：观察窗口页签、Agent 会话与只读覆盖层不参与同步广播；快速命令栏（`QuickCommandBar`）仍只发送当前活跃会话，不触发同步输入；同步是窗口内运行态，不跨重启持久化。
  - 实现：`MainApp` 统一在终端 `onData` 出口和粘贴 fallback 中调用 `sendInputToTab`，仅当来源标签为该窗口当前活跃标签且同步开关开启时广播；状态读取使用 ref 避免事件回调闭包过期。
- **批量发送（GUI-08，一次性）**：工具栏“批量发送”打开弹窗，列出当前已连接会话（默认全选，支持全选/清空），输入一段文本并可勾选“末尾自动添加回车”（默认开启）；发送时仅向所选会话各发送一次，多行文本中的 `\n`/`\r\n` 统一规范化为 `\r`，勾选自动回车且文本末尾无 `\r` 时补一个 `\r`（不重复追加）。发送完成即关闭弹窗并提示数量，不改变同步输入开关、目标集合及后续输入行为；不回显到其他未选会话。
- **会话标签窗格排列（GUI-09，纯前端布局）**：仅改变当前主窗口中已有会话标签窗格的排布，不创建/销毁会话，不调用 Tauri 窗口命令或 daemon 协议，不改变任何操作系统窗口位置/大小；多主窗口与分离标签（8.4.2）保持原有语义。`paneLayout` 运行态取值 `single`（默认，单标签栏视图：仅当前标签占满舞台，其他标签保持挂载但隐藏）、`vertical`、`horizontal`、`tile`；切换布局只给 `.main-stage` 添加 `is-split` 与布局类并重排既有 `.main-tab-pane`（绝对定位 + 内联百分比坐标），不重建 `.main-term-host`/xterm 实例。
  - 垂直排列 `vertical`：每个标签一列，列宽相等（100%/标签数），全部占满舞台高度。
  - 水平排列 `horizontal`：每个标签一行，行高相等（100%/标签数），全部占满舞台宽度。
  - 瓷砖排列 `tile`：按行分区铺满舞台，`n<=3` 为单行，其余 `rows=floor(sqrt(n))`，各行窗格数均分且余数分配到靠后的行（5 个标签为上行 2 个、下行 3 个）；每行等高（100%/rows）、行内窗格等宽（100%/cols），无重叠且全部位于舞台内。
  - 窗格标题条：分屏排列（`is-split`）时隐藏顶部共享 `.main-tabs`，避免标签条与窗格位置无法对应；每个 `.main-tab-pane` 顶部显示该窗格自己的 `.main-pane-titlebar`，随窗格几何一起移动/排列，包含窗格序号（按标签顺序 1..N，用于区分同名会话）、状态点、会话标题（`tab.title`）、连接中 Spin 与关闭按钮（×）；标题条支持右键打开与标签栏一致的标签菜单（断开/重连/复制/保存/分离/关闭其他/会话排列等）。当前窗格标题条以 `.main-pane-titlebar.active` 高亮，非当前窗格标题条保持可见。
  - 交互与生命周期：点击任意窗格或标题条在 `mousedown` 即把 `activeId` 切换为该标签（同步工具栏/状态栏/快捷命令/搜索/同步输入来源），窗格边框与标题条高亮当前标签；所有窗格的 xterm 均可见并可独立输入、滚动、选中，`ResizeObserver` 自动 `fit` 并将新尺寸 `session.resize` 到各会话；分屏时通过点击对应窗格/标题条切换当前会话。关闭标签（标题条关闭按钮或标签菜单）移除其窗格，只剩 0/1 个标签时自动回到 `single`；新建、复制、重连或启动恢复的标签自动纳入当前窗格布局；断开/错误覆盖层在对应窗格内显示，不阻塞其它窗格。
  - **合并所有排列**：将 `paneLayout` 置为 `single`，恢复顶部共享标签栏，保留全部标签与会话，仅当前标签占满舞台；单标签/无标签或当前已是单视图时无副作用并给出提示。
  - 入口：工具栏“会话排列”下拉、顶部菜单“窗口”、分屏时窗格标题条右键“会话排列”（单视图时为标签右键菜单），均提供垂直排列/水平排列/瓷砖排列/合并所有排列；仅当前主窗口内操作，不涉及其他 RShell 主窗口。
  - 实现：`MainApp` 维护 `paneLayout` 状态与 ref，计算每个标签的窗格样式（`paneGeometry`）；`.main-stage.is-split` 下全部 `.main-tab-pane` 显示，按百分比坐标铺满，每窗格以 flex 列排列标题条与终端宿主；`isPaneSplit` 时渲染窗格标题条并隐藏 `<Tabs>`，`single` 时恢复 `<Tabs>` 与原 `.active` 显示规则。不新增 IPC/Tauri command。
### 8.4.4 跨窗口拖拽会话与拖出桌面（GUI-10）

- **入口与手势**：标签栏页签与分屏窗格标题条不使用 HTML5 `draggable`，统一使用自定义 Pointer 事件：按下后进入“待开始”，长按约 400ms 且位移 <6px 才确认拖拽开始；提前松开、移动或指针取消则取消待开始状态，不触发拖拽。拖拽开始后页面显示跟随指针的半透明页签幽灵（标题副本，`pointer-events:none`），目标窗口显示落点提示/整窗高亮；页签与标题条光标保持默认箭头/文本，不出现抓取手型。鼠标通过 `setPointerCapture` 捕获到发起元素，同时以定时调用 `drag_probe` 轮询物理光标、根窗口 `hwnd` 与左键状态（约 35ms 间隔，适配鼠标移出窗口/跨进程场景）；松手、指针取消、失去捕获或异常时统一清理全局监听、幽灵、高亮与轮询定时器。普通点击切换/关闭/右键菜单在未达到长按阈值时保持原行为；拖拽成功后短时间抑制点击避免误切换。
- **同窗口投放**：落点由指针坐标相对 `.main-stage`/`.main-tabs` 的几何计算：落在标签栏 `.main-tabs` 中心区域 → 按指针位置重排标签（`reorderTabsArray`，含同标签前后移动）；落在窗格舞台的左/右边缘热区 → 垂直分屏（`paneLayout=vertical`）并把被拖标签放到对应列；落在上/下边缘热区 → 水平分屏（`paneLayout=horizontal`）并把被拖标签放到行首/行尾；落在某个窗格中心/终端区域 → 合并到该标签位置（必要时退出分屏为单视图），并设为活跃；落在同一窗格自身或空白/取消区域 → 取消拖拽。分屏/重排仅调整现有标签顺序、布局与几何，不销毁/重建 xterm、不中断 PTY。分屏时的窗格标题条与标签栏一样可长按拖拽；单视图隐藏的窗格不参与命中。
- **跨窗口投放（daemon 协调）**：每个主窗口在 `ui.window_opened` 上报 `window_id` 与原生 `hwnd`（十进制字符串；启动后补发带 hwnd 的 opened ）；daemon 维护 `gui_windows`（window_id→连接）与 `gui_hwnds`（hwnd→window_id，窗口注销/连接断开时清理）。拖动期间来源窗口调用 `drag_probe` 取 `cursor_x/cursor_y/hwnd/button_down`，并用 `ui.window_locate { hwnd }` 查询落点窗口：命中为自身时按同窗口坐标（物理像素除以目标窗口 DPR 并减去窗口屏幕原点换算为页面 CSS 坐标）执行同窗口投放逻辑；命中其他 RShell 主窗口时每约 55ms 或移动 >1.5px 调用 `ui.drag_hover { target_window_id, source_window_id, session_id, x, y, active:true }`，daemon 校验来源连接与目标窗口后向目标连接发送 `ui.drag_over` 事件；目标窗口按自身舞台几何计算落点并显示落点提示（中心/整窗/四边分屏）与高亮。离开目标窗口/切换目标/取消时发送 `ui.drag_hover { ..., active:false }` 清除提示。松手时来源窗口重新 `drag_probe` + `ui.window_locate`：若命中其他 RShell 主窗口且被拖标签有活动会话，调用 `ui.drag_drop { target_window_id, source_window_id, session_id, x, y }`；daemon 校验会话属于来源连接后向目标连接发送 `ui.drag_drop` 事件；目标窗口按落点执行合并（中心/整窗）或四边分屏并 `session.attach` 该会话，同时通过 `ui.session_move_window` 将 `owner_conn_id/window_id` 迁移到目标窗口；来源窗口收到 `ui.session_moved` 后无动画移除本地标签与订阅（不 `session.kill`），若被拖标签无活动会话（连接中/断开/错误覆盖层）则提示并取消跨窗口投放。
- **拖出桌面**：松手时若 `ui.window_locate` 未命中任何已登记 RShell 主窗口（`window_id=null` 或非 RShell 窗口），且被拖标签有活动会话，来源窗口调用 Tauri command `detach_session_window_at { sessionId, cursorX, cursorY }`，Rust 以 `--new-window --attach-session <id> --bounds "<cursorX>,<cursorY>,<物理宽>,<物理高>"` 启动新 GUI 进程；新窗口解析 `--bounds` 并在启动时按屏幕物理坐标定位（宽高取来源窗口当前内尺寸，光标落在新窗口左上角附近），加载后登记窗口、`ui.session_move_window` 认领会话并 attach；若被拖走的是来源窗口唯一标签，在会话成功迁移后来源窗口自动关闭自身（不弹退出确认）；存在其他标签时仅移除该标签，来源窗口保持原几何与其余标签。若迁移失败，来源保留标签并提示，不关闭来源窗口。
- **标题保持**：`session.create` 时前端将标签 `title` 写入 `SessionInfo.name`（本地会话未提供名称时由 daemon 按 shell 回退）；`session.attach`/`ui.session_move_window` 返回的会话信息始终携带 `name`，新窗口/重载/迁移标签优先采用 daemon 返回名称，避免新窗口初始 frontend 状态将其回落为 “Local”。
- **不变量与边界**：迁移只改会话归属与订阅，不重建 PTY/SSH、不丢回滚缓冲与运行中进程，终端尺寸在新窗口 attach 后按 `ResizeObserver` 与 daemon resize 重新同步；仅已连接用户会话可跨窗口/拖出，连接中、断开、错误覆盖层或 Agent/只读观察会话不参与；来源窗口若在迁移后被关闭，仅清理仍归属当前窗口的会话；取消拖拽、拖到自身、目标窗口中途关闭均无副作用。
- **实现落点**：前端 `MainApp` 维护 `pendingDragRef`、`dragSessionRef`、`dragGhost`（`tabDragUi`）、`dropHint`、`paneLayout`/`order` 与 `handleEvent` 的 `ui.drag_over`/`ui.drag_drop`；`ipc.ts` 封装 Tauri `drag_probe`、`dragProbe`、`detachSessionWindowAt`，daemon 协调统一通过 `ipcRequest` 调用 `ui.window_locate`/`ui.drag_hover`/`ui.drag_drop`；Rust `apps/gui/src-tauri/src/main.rs` 使用 `windows-sys` 实现 `drag_probe`（GetCursorPos/WindowFromPoint/GetAncestor/ClientToScreen/GetDpiForWindow/GetAsyncKeyState）、`detach_session_window_at` 与 `--bounds`/`--attach-session` 启动参数；core 新增 `gui_hwnds` 与 `ui.window_locate`/`ui.drag_hover`/`ui.drag_drop`；样式 `styles.css` 定义拖拽幽灵、落点提示、整窗高亮与 `tab-dragging` 状态。

### 8.4.5 非活动页签后台输出徽标（GUI-11）

- **显示条件**：`term.output` 事件到达时，若携带非空 `data` 且对应标签 `tabId !== activeIdRef.current`（不是当前活跃标签），将该 `tabId` 加入 `activityTabs` 集合；在顶部共享标签栏的该标签标题旁以及分屏时该标签独立标题条标题旁渲染淡蓝色小感叹号徽标（`.tab-activity-badge`，字符 `!`，圆角淡蓝描边/文字，`title="有新输出"` 走 i18n）。活动标签收到输出不标记、不显示徽标；后台输出只更新徽标，不改变 `activeId`、不抢焦点、不重置终端内容。
- **清除条件**：`useEffect` 监听 `activeId`：当活跃标签变化（点击标签、点击分屏窗格/标题条、快捷键切换、关闭当前标签后激活邻接标签、合并布局切换活跃等）立即从 `activityTabs` 移除新活跃标签；标签关闭/断开移除时随标签销毁；断线/错误覆盖层不额外生成徽标。分屏布局下每个窗格标题条独立读取该标签的 `activityTabs`，共享标签栏单视图同样读取；切换为单视图/分屏时状态保持，仅清除当前活跃标签。
- **实现**：`MainApp` 的 `activityTabs: Set<string>` 为窗口运行态（不持久化、不跨窗口共享）；`markTabActivity` 在标签已标记时返回原集合避免冗余渲染；`clearTabActivity` 在活跃标签变化时调用；徽标与连接状态点/Spinner 独立渲染，不改变标签点击、关闭、右键菜单与拖拽逻辑。
- **测试**：后台终端输出 → 非活跃标签标题出现 `!` 徽标、活跃标签不出现；点击该标签 → 徽标立即消失且变活跃；在活跃标签输入产生输出 → 无徽标；切换后台标签继续输出 → 再次出现；分屏时对应窗格标题条与共享标签栏按各自标签状态显示；关闭带徽标标签不残留。

---

## 8.5 用户会话交互与认证对话框（GUI-04）

### 8.5.1 连接流程与对话框

用户点击连接 → 前端调用 `session.create`（`kind:"gui"`，profile 配置/临时配置，`initial_cols/rows` 由终端容器预估或 profile 尺寸，window_id）→ daemon 返回 `session_id` 并开始异步连接/认证事件；会话事件经本窗口 Rust IPC 桥接（`ipc:event`）分发：

| 事件（daemon→GUI） | 界面响应 | 用户操作 → 请求 |
| --- | --- | --- |
| `auth.prompt { request_id, kind: "password"\|"key_passphrase"\|"keyboard_interactive", hop_index?, prompt?, echo?, instruction?, name?, prompts?: [{ label, echo }] }`（02/03 文档） | 弹出模态“身份验证 - user@host”（host/user 从发起中的 `session.create` 上下文获取）：密码/口令类用 `prompt/echo` 单输入框（`echo=false` 默认密码框、可切换显示）；keyboard-interactive 用 `prompts[]` 批量表单逐轮呈现（`name/instruction` 作说明）；普通 password 提供“保存到凭据管理器”勾选（keyboard-interactive 不保存） | `auth.answer { request_id, answers: [string] }`（密码/口令单元素数组；keyboard-interactive 按 `prompts[]` 顺序）；取消 → `auth.cancel { request_id }` → 会话进入失败态 `AUTH_CANCELLED` |
| `auth.prompt { kind: "key_passphrase", ... }` | 标题“私钥口令 - <key名>”；密码框；记住口令勾选（绑定 CredMan，10 文档） | 同上 `auth.answer`/`auth.cancel`（`request_id` 对应本次提示） |
| `hostkey.confirm { request_id, host, port, key_type, fingerprint_sha256, known: false, hop_index? }` | 未知主机密钥模态：展示 host:port、`key_type`、`fingerprint_sha256`（等宽字体分组）、来源提示；按钮“信任并保存并连接”/“取消”；不提供静默接受复选框（一次性确认）；`--accept-new` 仅 CLI 参数；**决定**：GUI 对未知主机始终显式弹窗，profile 不包含 `acceptNewHostKey` 字段，也不提供自动接受选项（符合 AUTH-08 GUI 弹窗）；`--accept-new` 仅用于 CLI | `hostkey.reply { request_id, accept: true\|false }`；接受后 daemon 写入 known_hosts（`source: "gui_confirm"`）并继续，拒绝 → `AUTH_CANCELLED` |
| 变更密钥：daemon 不发单独事件，`session.create` 直接以错误 `HOST_KEY_CHANGED` 失败（`details { host, port, key_type, fingerprint_sha256, known_fingerprints: [...] }`） | 阻止连接模态：“主机密钥已变化！可能存在中间人攻击”；展示旧/新指纹；按钮“取消连接”“打开 known_hosts 管理器”（用户删除旧条目后再重连）；不提供接受/覆盖按钮 | 无接受操作；仅关闭或打开管理器 |
| `session.state { session_id, state, error? }` / `session.closed` | 更新标签状态/错误面板；认证失败显示 `AUTH_FAILED`/`AUTH_CANCELLED`/`AUTH_TIMEOUT` 等可读消息 + 建议（检查密码/密钥/网络/known_hosts） | 重试/编辑配置/关闭 |
| `session.title`/`term.title` | 更新标签副标题 tooltip（不覆盖会话名） | — |

- **认证超时**：daemon 等待回答 120s 超时（03 文档）后以错误 `AUTH_TIMEOUT` 结束会话（`session.state`/`session.closed`，不另发独立超时事件）；界面关闭对应 `request_id` 的模态并提示“认证已超时，请重试”。用户关闭模态 = 发送 `auth.cancel`。
- **模态作用域**：认证/主机密钥模态绑定到对应 `request_id` 与标签（host/user 从发起 `session.create` 上下文取）；同窗口多个会话同时等待认证时按到达顺序排队展示（一次一个认证模态，完成/取消后自动弹下一个），避免输入到错误会话；模态中明确显示 `user@host` 与会话标签标题。切换标签不丢失等待中的模态队列。
- **密码处理**：前端密码输入仅保存在组件局部 state，提交后立即清空 state；不写入 store/localStorage/日志/错误上报；保存到 Credential Manager 经 daemon `creds.set`（ref 为 `profile/<id>/password` 或 `profile/<id>/key-passphrase`，10 文档），前端不持久化。
- **连接错误展示**：标签内错误面板显示本地化消息（由错误码映射 + details），列出：错误码、简短说明、建议动作（如 `AUTH_FAILED`→检查用户名/密码/密钥；`CONNECTION_REFUSED`→检查主机端口/防火墙；`HOST_KEY_CHANGED`→核实主机并在 known_hosts 管理器删除旧条目后重连；`DAEMON_UNAVAILABLE`→后台服务未运行/重试；`DNS_FAILED` 等）；提供“重试”“编辑会话属性”“复制错误详情（不含敏感信息）”按钮。
- **断开与重连**：标签右键/会话菜单提供“断开并保留标签”（调用 `session.kill`，标签置 `disconnected` 并保留配置）与“关闭标签”（销毁会话并移除标签）；SSH 意外断线同样保留标签并置 `disconnected`/`error`；点击“重连”创建新会话（新 session_id）并重建终端内容。
- 用户会话输入（键盘/粘贴/鼠标/IME）与交互细节见 07 文档；**终端内选中文本自动复制到剪贴板，右键终端区默认自动粘贴（多行粘贴仍弹保护确认），不提供工具栏复制/粘贴按钮；每次粘贴后在底部状态栏右侧显示“已粘贴 N 个字符”，2 秒后消失，连续粘贴覆盖上一次提示并重置计时**；观察页签仅可选中复制、禁止粘贴；仅 `connected` 状态可输入，connecting/disconnected/error 状态禁用并显示遮罩；所有输入经 daemon 权限校验（仅该 GUI 连接拥有的用户会话）。

### 8.5.2 系统对话框与通知

- 使用 Tauri dialog 插件仅用于本地文件选择（密钥文件/证书文件、SFTP 本地目录、导入 Xshell 文件/目录、日志目录）；路径仅传用户显式选择结果，不执行任意 shell。
- 通知提示（toast）：连接成功/失败、配置保存失败、日志写入失败、触发规则通知（11 文档）、Zmodem 传输进度（11 文档）、后台服务重连中。Ant Design `message`/`notification` 与托盘 tooltip 组合；错误不自动消失过短（≥5s 或可手动关闭）。
- 所有确认对话框（删除配置、关闭已连接标签、退出）使用统一样式与 i18n 文案。

---

## 8.6 本地终端入口（GUI-05）

- **入口**：
  1. 菜单 文件 > 新建本地终端 > PowerShell / 命令提示符 / WSL 发行版列表（从 daemon `local.shells` 获取可用项；WSL 未安装时子菜单显示禁用项与说明）。
  2. 会话树“本地终端”虚拟分组：默认入口（PowerShell/命令提示符，以及已安装的 WSL 发行版）与用户保存的本地配置（local profile）；双击/右键连接。
  3. 欢迎页“本地终端”快捷按钮。
  4. 工具栏“快速连接”旁的“增加会话”按钮：不弹窗，直接按当前默认本地配置新建并追加一个空白本地终端标签（等价于以默认 `local.shell`/`local.cwd` 执行本地终端）。工具栏不设“本地终端”按钮。
- **本地终端配置**（设置页“本地终端”+ 文件菜单“本地终端…”打开配置对话框）：
  - 默认 Shell：PowerShell（优先 PowerShell 7，回退 Windows PowerShell）/ 命令提示符 / WSL；
  - 默认 WSL 发行版：下拉显示已安装发行版（枚举 `wsl.exe -l -q`，结果缓存并在每次打开设置时刷新；UTF-16LE 解码，跳过空行）；
  - 默认起始目录：文本框 + “浏览…”选择目录（默认 `%USERPROFILE%`）；
  - 自定义配置列表（local profile）：名称、Shell、WSL 发行版、起始目录、外观覆盖（继承/自定义）；增删改、拖拽排序；保存写 `profiles`（kind=local）并出现在会话树“本地终端”分组与菜单“新建本地终端”子菜单；
  - 启动时若所选 Shell 不存在/WSL 未安装，返回 `LOCAL_SHELL_UNAVAILABLE`，在标签错误面板清晰提示缺失组件与安装建议（不崩溃）。
- 启动本地会话流程：前端调用 `session.create { kind:"local", local: {shell,wslDistro,cwd}, initialCols/rows, appearance/profile }`；daemon 以 ConPTY 启动（07 文档 7.8），成功后标签显示终端；与 SSH 用户会话共用 TerminalView、搜索、外观、清屏、粘贴保护、日志（用户本地会话按 TOOL-08 配置写日志，Agent 本地会话永不写日志）、标签与托盘退出关闭语义。本地会话无认证模态/主机密钥/SFTP（09 文档：SFTP 入口禁用）；会话属性对话框对应字段按本地类型启用（连接页显示本地配置，终端/外观/日志/高级可用，认证项置灰说明不适用）。
- 起始目录校验：不存在/无权限时设备/dialog 前端提示；daemon 启动失败返回清晰错误；WSL 启动失败（发行版不存在）展示 wsl stderr 摘要（脱敏、长度截断）。
- **启动默认空白标签与“增加会话”**（GUI-05）：主窗口启动（正常 `primary=true` 主窗口与 `--new-window` 附加窗口）流程为 `getStartupInfo()` → `loadAll()` → 恢复 `ui.window_opened` 返回的已有归属会话并处理 `--attach-session`；恢复完成后若当前窗口没有任何标签，且启动参数不含 `--attach-session` 且无 daemon 连接错误，则自动调用 `session.create` 新建一个默认本地终端空白标签：`local.shell` 取设置 `local.shell`（默认 `powershell`），`local.cwd` 取设置 `local.cwd`（为空时省略，由 daemon 使用用户主目录），编码取 `terminal.default_encoding`（默认 `utf-8`）；`wsl` 设置转换为 `{ wsl: { distro: null } }`。该标签为可交互本地 Shell，可直接执行本地命令并通过 `ssh` 命令手动登录远程主机（不涉及 SSH 凭据/主机密钥模态）。已有归属/附加会话时保持原样、不额外创建空白标签；观察窗口（ObserverApp）不自动创建；`--attach-session` 迁移成功不创建、失败保留欢迎页并提示。自动创建需对 React StrictMode 挂载重放幂等（每个窗口至多执行一次启动引导；失败由 `createSession` 显示错误标签与 toast，不重复重试）。默认 Shell 不可用时返回 `LOCAL_SHELL_UNAVAILABLE`，在标签错误面板显示安装建议，不阻塞其他入口。工具栏“快速连接”旁的“增加会话”按钮每次点击调用同一默认本地终端构建逻辑并追加一个独立空白标签（不去重、不替换已有标签）。关闭全部标签后仍显示欢迎页，可由本地终端/会话树/快速连接等入口重新创建。重复正常启动由 Rust 单实例插件复用并唤出已有主窗口，不进入前端初始化、不新增标签或会话。

---

## 8.7 界面主题与国际化（GUI-06）

### 8.7.1 界面主题

- 三种模式：`light`、`dark`、`system`（默认 `system`）；保存在 `settings` 的 `ui.theme_mode`。
- `system` 模式通过 WebView `prefers-color-scheme` 媒体监听 + Tauri 窗口主题事件跟随 Windows 应用主题变化，实时切换无需重启；`light`/`dark` 强制覆盖。
- 实现：Ant Design 6 `ConfigProvider` + `theme.defaultAlgorithm`/`darkAlgorithm`（可微调 token：主色、圆角、字体），CSS 变量定义应用外壳/面板/状态栏颜色；设置页切换后即时生效并持久化；各主窗口与观察窗口（仅外壳，不是终端配色）同步更新（配置事件广播）；不强制重启。
- 终端配色属于终端术语（07 文档 7.7），独立于界面明暗主题；界面主题默认仅影响外壳与控件，不改写用户终端配色方案（避免干扰配色选择）。
- 高对比度/Windows 缩放：遵循系统缩放（NFR-04）；不破坏 WebView2 默认焦点可见性；AntD 组件焦点环保留。

### 8.7.2 国际化（zh-CN / en-US）

- 资源组织：自写 `apps/gui/src/i18n.ts` 导出 `Lang = "zh-CN" | "en-US"`、`normalizeLang(value)` 与 `tr(lang, zh, en)`；组件内通过 `t(zh, en)` 按当前语言返回文案，无独立 locale 资源文件与 key 命名空间。默认 `zh-CN`（不跟随系统），可在设置 > 外观/语言切换；切换后持久化到 `ui.language`。
- 文案规范：
  - 主窗口与观察窗口的用户可见文本（菜单、按钮、表单标签/占位/校验消息、提示、对话框、状态栏、空态、tooltip、aria-label、窗口标题）优先通过 `t()`/`tr()` 提供中英双语；允许代码注释与仅内部使用的调试/日志字符串。
  - 后端 daemon 返回的 `ApiError { code, message, details }`：`message` 为英文开发者信息，GUI 显示时按 `code` 映射本地化文案并代入 `details` 参数；未收录的错误码回退显示 `message`。认证提示文本来自远端服务器的 `instruction/prompt` 属于远端内容原样显示（不翻译），周围标签/按钮本地化。
  - 日期/时间/数字/相对时间可用 `Intl.DateTimeFormat`/`Intl.RelativeTimeFormat` 按当前 locale；终端内远端输出不翻译。
  - 原生托盘菜单当前由 Rust 以固定中文文案构建（打开主窗口/新建会话/退出），不随 `ui.language` 动态重建。
- 完整性门禁：无独立 `i18n:check` 脚本，也不使用 react-i18next；文本由自写 `i18n.ts` 的 `tr(lang, zh, en)` 提供。以 `npm run --prefix apps/gui build`（`tsc --noEmit` + Vite 构建）及中英文手工/CDP 冒烟检查为主，核心界面流程不得出现未翻译占位或 hardcode 混用；错误码映射与中英文案在前端同步维护。
- 默认语言 zh-CN；切换后已打开的主窗口/观察窗口随配置同步重渲染，无需重启；终端菜单/对话框随前端更新。

---

## 8.8 托盘与退出行为（GUI-07）

### 8.8.1 系统托盘

- 首个主窗口（`primary=true`）常驻托盘图标（Tauri tray-icon）；附加窗口与观察窗口不创建托盘。托盘菜单（当前原生菜单为固定中文文案：打开主窗口、新建会话、退出）：
  - **打开主窗口**：显示并聚焦主窗口（`show_main_window`，还原最小化/隐藏）。
  - **新建会话**：打开主窗口并弹出快速连接/新建会话入口（聚焦快速连接输入框；无主窗口则先创建）。
  - **退出**：真正退出当前主窗口进程（见 8.8.2）。
- 托盘图标左键单击/双击：显示并聚焦主窗口；tooltip 显示“RShell”。
- **重复正常启动**：主窗口已运行（包括隐藏到托盘/最小化）时再次双击启动 RShell，由 Rust `tauri-plugin-single-instance` 在第一个 primary 进程中触发 `show_main_window` 还原、显示并聚焦已有主窗口，第二个进程在 app setup 前退出；托盘图标始终只由 primary 创建且不会新增第二个，前端不会再次初始化或创建会话。
- 最小化到托盘：设置项 `ui.close_to_tray`（默认 **true**），仅对 `primary=true` 的首个主窗口生效。
  - 点击主窗口关闭按钮（X）或菜单“文件 > 关闭窗口”：若 `primary=true` 且 `ui.close_to_tray=true`，调用 `hide_main_window` 隐藏窗口到托盘（不发 `ui.window_closed`，不关闭其用户会话，连接/订阅保持）；若当前是 observer 窗口，按 06 文档进入抑制并持久化；若 `ui.close_to_tray=false`（包括 `primary=false` 的附加主窗口），弹出退出确认：“退出将关闭本窗口创建的用户会话；由 Agent 创建的会话不受影响”，确认后执行 8.8.2 对本窗口的清理（发 `ui.window_closed { window_id }` 销毁本连接拥有的用户会话并退出进程），取消则保持窗口。
  - 菜单“文件 > 退出”与托盘“退出”始终执行 8.8.2 的真正退出流程，不隐藏到托盘：前端区分关闭请求 `handleWindowClose`（可隐藏到托盘）与退出请求 `requestExit`（确认后调用 `close_window` 销毁托盘/窗口并退出进程）；托盘“退出”先唤出主窗口再触发退出确认，设置页可切换 `close_to_tray` 并说明行为；Agent 会话永不受窗口关闭影响。

### 8.8.2 真正退出与观察窗口

- 真正退出入口：主窗口托盘“退出”、菜单 文件 > 退出、附加主窗口关闭确认、系统关机/注销（Tauri ExitRequested 捕获）。流程（仅作用于当前 GUI 进程及其连接）：
  1. 若本窗口存在已连接/连接中的用户会话，非直接退出入口（关闭附加窗口/退出确认）弹出确认对话框：“退出将断开 N 个用户会话；由 Agent 创建的后台会话不受影响，将继续在后台运行。”→ 确认/取消。
  2. 确认后对本连接已登记窗口发送 `ui.window_closed { window_id }`，daemon 关闭该连接拥有的用户会话、释放 SSH/PTY 与 SFTP 通道；同时取消进行中的用户认证。
  3. 观察窗口关闭由独立 observer 进程按 06 文档自行处理（用户关闭整个窗口时上报 `ui.observer_closed` 并持久化抑制；异常断线只清运行时状态）；主窗口进程退出/隐藏不关闭观察窗口，观察窗口进程也不影响主窗口与任何 Agent 会话。
  4. 保存窗口布局/设置（已防抖保存，退出前 flush），断开与 daemon 的连接，销毁托盘与窗口，进程退出码 0。其他独立主窗口进程及其用户会话、Agent 会话均不受影响。
  - **Agent 会话不因 GUI 退出而结束**（SRV-02/SRV-06）：daemon 保持运行，CLI 会话/TTL 继续；下次 GUI 启动重新连接 daemon 可再次观察 Agent 会话（若观察窗口未抑制/用户手动打开，06 文档）。
- 系统关机/会话注销：Windows 向各 GUI 进程发关闭信号，GUI 尽快执行退出清理（`ui.window_closed` 关闭用户会话、断开 GUI、flush 配置；daemon 由系统服务管理器停止时释放所有会话，SRV-06）；不阻塞关机超过 3s，超时强制退出但 daemon 仍在系统退出时终止（所有会话丢失符合定义）。
- GUI 崩溃/被结束进程：不调用 `ui.window_closed`；daemon 检测该 GUI 连接（独立命名管道）断开，按 04 文档语义关闭该连接拥有的用户会话（SSH 断开、释放资源；Agent 会话继续）；重启主窗口后不恢复历史标签/会话（SRV-06），按 GUI-05 启动规则自动打开一个默认本地终端空白标签（关闭全部标签后仍显示欢迎页），观察窗口仅在 Agent 会话或 CLI 显式请求时按 06 文档弹出（用户无打开入口）。
- 托盘菜单“新建会话”在无主窗口且观察窗口存在时仅打开主窗口（观察窗口不提供新建会话入口）；隐藏到托盘时 Agent 会话仍在后台运行并通过 daemon TTL/CLI 正常；托盘生命周期与 daemon 独立（不因 GUI 退出而结束 daemon）。**用户 GUI 不提供打开观察窗口入口（工具栏/菜单/托盘均无）；观察窗口仅由 Agent 自动弹出或 CLI `--show`/`rshell show` 触发。**

---

## 8.9 GUI 与 daemon 连接、配置同步与故障

- 连接建立：GUI 启动时确保 daemon 运行（同 CLI ensure-daemon 逻辑复用库，或 GUI 自己拉起；NFR：daemon 未运行时 GUI 负责拉起并等待就绪，失败显示启动错误页+重试，不崩溃）；握手 `kind:"gui"` + token（02 第 2.3 节）；daemon 对 GUI 连接维护 `window_ids` 集合：窗口创建/销毁时 GUI 发送 `ui.window_opened { window_id }` / `ui.window_closed { window_id }`，`session.create` 时记录 `owner_window_id`（必须属于本连接已登记的窗口），窗口关闭时仅销毁该窗口拥有的会话并校验属于本连接。
- 配置同步：`config.changed { scope, ids? }` 事件在任一窗口/CLI/daemon 修改配置后广播给所有 GUI 连接（及可能的 CLI 查询不订阅）；前端重建 profileStore/settingsStore/树；本窗口自身发起的修改可乐观更新并忽略重复广播；语言/主题/本地终端设置变化即时应用。配置操作清单（02 文档补充）：
  - `config.tree.get` → `{ folders, profiles, localDefaults }`；
  - `config.folder.create/update/delete/move`；`config.profile.create/update/delete/duplicate/move`；
  - `config.settings.get/set`（允许 key 白名单：`ui.*`、`terminal.*`、`logging.*`、`local.*`、`daemon.log_level` 等）；
  - `config.themes.list/save/delete`；`config.keymap.get/set`（07 文档）；`config.window_states.get/set`（SQLite `window_states` 表，按 `window_id` 保存停靠面板状态）；变更后 daemon 广播 `config.changed`。
  - 所有操作经 GUI 或 CLI 连接发送；仅本机当前用户 token 可访问；GUI 对配置可读写（与观察只读不同：配置属用户界面功能）。
- 连接断开（daemon 崩溃/重启/管道断开）：各窗口进程的 Rust IPC 桥接检测到连接断开后发送 `ipc:disconnected` 事件（不使用旧 `GuiBridge`）：主窗口显示常驻连接中断警示条（提供“重新连接”按钮），所有用户标签进入 `disconnected`（清空 sessionId、禁用输入/属性保存、保留错误遮罩），进行中的认证模态关闭并提示；观察窗口显示断线遮罩且不再重试旧会话（06/04 文档：daemon 重启后 Agent 会话全部丢失）。观察窗口自动指数退避重连（200ms→5s）；主窗口由用户点击“重新连接”触发 `reconnectIpc()` 手动重连，成功后重新 `config.*` 拉取配置与会话列表；不恢复用户会话（SRV-06 无历史恢复），用户可对标签点击“重连”重建新会话或关闭标签。daemon 重启后若观察窗口仍打开，重新注册窗口并获取活跃 Agent 会话列表（通常为空）；不擅自清除用户手动关闭观察窗口的抑制状态（保持在 settings，06 文档）。
- 崩溃隔离：前端 React 错误边界捕获渲染异常，显示当前窗口错误面板与“重新加载窗口”按钮；正常路径要求无未捕获异常，错误边界仅兜底并显示错误 ID 与日志路径。重新加载会重建 Webview 并丢失前端 store，但 daemon 持有的用户会话不终止：重新加载后前端以同一 `window_id` 重发 `ui.window_opened`，daemon 在响应中返回该窗口仍拥有的用户会话列表，前端为每个会话重建标签并调用 `session.attach` 获取快照续流。

---

## 8.10 数据模型与持久化（GUI 相关）

`config.db` 中与 GUI 直接相关表（其余表见 10/11 文档；统一由 daemon `rshell-config` 管理，`PRAGMA user_version` 迁移）：

```sql
CREATE TABLE window_states (
  window_id TEXT PRIMARY KEY, state TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE folders (
  id TEXT PRIMARY KEY, parent_id TEXT REFERENCES folders(id) ON DELETE CASCADE,
  name TEXT NOT NULL, sort_order INTEGER NOT NULL, is_default INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE profiles (
  id TEXT PRIMARY KEY, folder_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
  name TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('ssh','local')),
  sort_order INTEGER NOT NULL, data TEXT NOT NULL, -- JSON: SessionProfile（凭据仅引用键）
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE themes (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, colors TEXT NOT NULL, builtin INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE settings (
  key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at TEXT NOT NULL
);
-- ui.theme_mode / ui.language / ui.close_to_tray / terminal.* / local.* / logging.* 等存于 settings.value(JSON)；窗口停靠状态存于 window_states 表，窗口几何存于 gui-state-main.json
```

- 内置主题不落表（常量），主题表只存用户自定义主题；`config.themes.list` 合并内置+自定义并标明 `builtin`。
- 设置键命名空间与默认值统一列在 12 文档配置清单；settings 只允许白名单 key，`config.settings.set` 做类型/范围校验（如 `ui.theme_mode ∈ light|dark|system`、`ui.language ∈ zh-CN|en-US`、`ui.close_to_tray: bool`）。
- 所有写操作在事务中执行；文件夹移动禁止移动到自身或后代；默认文件夹受保护不可删除/重命名/移动（同一数据库最多一个 `is_default=1` 且必须位于根级，任何包含默认文件夹的级联删除都被拒绝）；删除普通文件夹会在同一事务内级联删除其全部子文件夹与 profiles（确认对话框明确显示数量），并清理被删 profile 的独占凭据引用（10 文档）；密钥与 known_hosts 不受影响；不维护最近连接记录。
- 写入频率控制：停靠面板拖拽/切换防抖 300ms 写 `window_states`（SQLite）；主窗口几何由 Rust 防抖写 `gui-state-main.json`；退出前 flush；防止频繁写入（配置表由 daemon 串行队列写入）。

---

## 8.11 需求覆盖对照

| 需求 | 设计位置 |
| --- | --- |
| GEN-01/02/04 | 8.1 进程结构（Tauri/Rust/React/AntD/xterm.js）、8.1.2 Windows 多进程窗口模型；界面技术路线遵循 GEN-04 |
| GUI-01 | 8.2 布局（顶部菜单栏的四个管理入口与“新窗口”快捷入口、浮动工具窗口、工具栏（快速连接/增加会话，无“本地终端”与“新窗口”按钮）、标签/终端工作区、底部快速命令栏、状态栏、可停靠可调可隐藏 SFTP 工具面板及底部停靠不遮挡/内容可滚动约束）、布局持久化、多显示器高 DPI |
| GUI-02 | 8.3 父子文件夹树、拖拽排序/移入、增删改复制重命名、默认 default 文件夹（不可删除/重命名/移动，所有会话默认归属并按需迁移）、会话属性全部页签、快速连接栏、已连接会话保存为命名会话并可按名称直连、SQLite 持久化、校验与回滚；不提供最近连接 |
| AUTH-10 | 8.3.2–8.3.3 认证页非 root 条件下的 `su`/`sudo su` 与 root 密码输入、CredMan 引用保存/清理、复制不复制引用、面板加宽与紧凑行距；协议与凭据见 03 §3.4.5、10 §10.3.2 |
| AUTH-11 | 8.3.2–8.3.3 SSH 登录后执行预设命令多行字段、逐行 trim/空行忽略/上限校验、仅 SSH 显示、复制保留、根切换后执行；会话执行语义见 04 §4.4.4 |
| GUI-03 | 8.4 多标签（新建/关闭/切换/重排/复制/状态显示）、多窗口、标签分离到新窗口、窗口关闭归属 |
| GUI-08 | 8.4.3 同步输入（持续广播/目标多选/自动剔除/关闭恢复）与批量发送（一次性/文本+自动回车规范化/不影响同步状态）；07 §7.5.3 输入出口与测试要点 |
| GUI-09 | 8.4.3 会话标签窗格垂直/水平/瓷砖排列（无重叠铺满会话舞台）与合并所有排列（回到单标签栏视图、保留全部会话）；分屏窗格独立标题条随窗格排列（序号/状态/标题/关闭/右键菜单），合并恢复共享标签栏；纯前端布局，不改变 OS 窗口/会话归属，无新增 IPC |
| GUI-10 | 8.4.4 跨窗口拖拽会话与拖出桌面：自定义 400ms 长按 Pointer 拖拽（默认箭头光标、页签幽灵与落点提示）、同窗口重排与四边分屏、跨窗口 `ui.window_locate`/`ui.drag_hover`/`ui.drag_drop`/`ui.drag_over` 协调、`session_move_window` 迁移、拖出桌面 `--attach-session --bounds` 新建窗口、唯一页签自动关闭来源、daemon 会话名保持；02 §2.4.3/§2.6 协议与权限 |
| GUI-11 | 8.4.5 非活动页签后台输出徽标：仅非活跃标签收到 `term.output` 显示淡蓝色小感叹号（共享标签栏与分屏标题条），活跃标签不显示，切换活跃立即清除，纯前端运行态 |
| GUI-04 | 8.5 输入/滚动/选中自动复制与右键自动粘贴（07）、无工具栏复制/粘贴按钮、resize（07 文档 7.6）、断开/重连、密码/口令/键盘交互/主机密钥模态、连接失败错误面板与建议 |
| GUI-05 | 8.1.2/8.6/8.8 本地终端配置（PowerShell/cmd/WSL 发行版/起始目录）、菜单/会话树/欢迎页入口（工具栏仅保留“增加会话”，不设“本地终端”按钮）、本地 profile 与默认配置可编辑、主窗口正常启动自动打开默认本地终端空白标签（可执行命令并手动 `ssh`；已有归属/附加/`--attach-session` 保持原样；观察窗口不创建；关闭全部标签显示欢迎页）、工具栏“增加会话”每次新增默认本地空白标签、重复正常启动在单实例插件处复用不新增标签/会话、默认 Shell 不可用错误提示 |
| GUI-06 | 8.7 浅色/深色/跟随系统、AntD/CSS 变量实时切换、zh-CN/en-US i18n 全量走 key、错误码映射、语言即时切换与托盘重建、检查门禁 |
| GUI-07 | 8.1.2/8.8 正常启动单实例复用（已有主窗口唤出聚焦、不增加托盘图标/不新增窗口或标签/不创建会话）、托盘菜单（打开主窗口/新建会话/退出，无打开观察窗口入口）、关闭到托盘可配置、菜单“文件 > 退出”与托盘“退出”真正退出、用户会话关闭与 Agent 会话不受影响、观察窗口关闭语义（06） |
| TERM-03/05/08 | 8.2/8.6 入口与属性页联到 07 文档终端/外输入/ConPTY 设计；8.3.3 外观/终端页 |
| KEY-02/TOOL-06 | 菜单/设置入口联到 10 文档 known_hosts 管理器与工作区锁定界面 |
| NFR-04/05/07 | 8.2 高 DPI/多显示器、8.8 退出与系统关机、8.5 错误建议/日志目录入口 |

## 8.12 测试要点

- **布局**：顶部菜单/工具栏/右侧面板/状态栏可操作；顶部菜单栏“新窗口”可打开新主窗口，工具栏无“新窗口”按钮且“快速连接”旁有“增加会话”按钮；点击“会话/密钥/主机/设置”打开对应浮动工具窗口（无“最近”入口），标题栏可拖动、× 可关闭、点击其他入口可切换，浮动窗口操作不丢失终端会话；右侧停靠面板拖拽调宽/隐藏/停靠位置切换；底部停靠时终端区域完整可见、不被遮挡，工具面板长内容可滚动到底且滚动条有效；重启后窗口尺寸、位置、面板布局恢复（浮动窗口默认关闭）；高 DPI 无变形溢出。
- **会话树**：新建/编辑/复制/删除/重命名/拖拽同级排序/拖入文件夹/文件夹拖拽防循环；重启后树与顺序保留；删除确认与凭据清理；搜索过滤；快速连接格式解析；已连接临时会话“保存为会话…”（默认不保存密码，勾选后写 CredMan；保存后会话树出现档案，下次按名称双击直连）。
- **属性对话框**：8 个页签字段校验（必填/端口范围/密钥/证书路径/跳板≤8/凭据引用）；保存后新连接生效；副本不复制密码/口令/root 密码凭据引用；未保存关闭确认；日志页与本地类型字段正确禁用/展示；SSH 非 root 用户显示“切换 root 方式/root 密码”且用户名改为 root 或本地类型时隐藏，root 密码留空保持已保存、输入更新、清空切换方式后凭据与引用清理；配置弹窗宽度按显示器屏幕宽度 2/3 计算（非主窗口宽度）、`top: 4vh`、容器高度不超过屏幕/视口且表单主体可滚动、footer 固定可见；基础/本地 3 列、连接/认证 4 列、终端/高级 3 列字段紧凑排列无溢出，窄屏时连接/认证网格回退 2 列；SSH 非 root 的 root 字段与登录后预设命令同行布局。登录后预设命令字段仅 SSH 显示、本地不显示；多行输入逐行 trim/空行忽略、保存与回显、清空后不再执行；配置 root 切换时在 root 身份下先切换后执行，root 失败/超时跳过并给出提示。
- **多标签/多窗口**：新建/关闭/切换/拖拽重排/复制标签（独立会话）/状态点（连接中/已连接/断开/错误）/未读 bell；关闭当前标签激活邻接；多窗口各自独立标签；分离标签到新窗口后会话不中断、新窗口可交互、旧窗口标签消失；关闭窗口仅关闭其拥有的用户会话，不影响其他窗口与 Agent 会话；顶部菜单“新窗口”打开的附加窗口在无恢复/attach 会话时自动打开一个默认本地空白标签。
- **同步输入/批量发送（GUI-08）**：两个以上已连接会话时开启同步输入，活跃会话键入/粘贴广播到勾选目标且来源不重复；切换活跃标签后广播仍按目标集合执行；目标断开或关闭后自动剔除；关闭同步恢复单会话。批量发送多选目标+文本+自动回车只发一次，多行规范化、末尾不重复回车，发送后不改变同步开关或后续输入；观察/只读/Agent 会话不参与；不足两个会话开启同步有提示。
- **跨窗口拖拽与拖出桌面（GUI-10）**：长按页签或分屏标题条约 400ms 后显示页签幽灵与落点提示，光标保持默认箭头；同窗口拖到标签栏中心重排、左/右边缘垂直分屏、上/下边缘水平分屏、窗格中心合并；跨窗口拖到另一 RShell 主窗口中心合并或四边分屏，来源标签移除、目标出现并变为活跃、标题保持（不回落 Local）、会话不断开且可输入；拖到窗口外任意位置新建窗口位于光标附近并承载会话，来源仅一个标签时自动关闭、有多个标签时保留其余；取消拖拽/拖到自身/连接中断标签无副作用；普通点击/关闭/右键菜单与未拖拽前一致。
- **非活动页签后台输出徽标（GUI-11）**：在非活跃标签的终端输出（如 `echo BG` 或后台定时输出）后，标签标题旁显示淡蓝色小 `!` 徽标；当前活跃标签输出不显示；点击该标签或分屏标题条后徽标立即消失；再切走并产生输出时重新出现；分屏下各窗格标题条与共享标签栏按标签状态独立显示；关闭带徽标标签后无残留。
- **会话标签窗格排列/合并（GUI-09）**：在同一主窗口打开 2–5 个会话标签，分别验证垂直、水平、瓷砖排列在会话舞台内无重叠且铺满（5 标签瓷砖为上行 2、下行 3）；分屏时顶部共享标签栏隐藏，每个窗格顶部独立标题条随窗格排列，序号 1..N、状态点、会话标题和关闭按钮与窗格一一对应（同名会话可通过序号区分），当前窗格标题条/边框高亮；点击任一窗格或标题条后当前标签、状态栏、快捷命令、同步来源与高亮一致；标题条右键菜单可执行标签操作；每个窗格内终端可独立输入/输出/滚动；关闭标签后其余窗格自适应，剩 1 个自动回到单视图并恢复共享标签栏；“合并所有排列”后恢复标签栏单视图、全部会话仍可切换交互；断开/错误覆盖层、新建/复制标签纳入布局；单标签或无标签执行排列无副作用；OS 窗口位置/大小和其他主窗口不受影响。
- **认证对话框**：密码错误→错误面板可读；密码/私钥口令保存到 CredMan 后免弹；keyboard-interactive 多提示/OTP 表单与取消；未知主机密钥展示 SHA256 并确认/取消；主机密钥变化阻止并展示新旧指纹、可从 known_hosts 管理器删除后重连；认证超时关闭模态并提示；多个会话同时认证按队列正确绑定；密码不出现在日志/store。
- **断开/重连**：主动断开保留标签并重连；SSH 链路断开/daemon 被杀：标签置 disconnected + 警示条；GUI 自动重连 daemon 后不恢复旧会话；错误面板重试/编辑配置/关闭可用。
- **本地终端与启动空白标签**：菜单/会话树/欢迎页入口启动 PowerShell/cmd/WSL（工具栏不设“本地终端”按钮，“增加会话”直接创建默认空白标签）；**PowerShell 本地终端显示提示符与命令输出正常（无提示符被过滤丢失）**；主窗口正常启动（正常 primary/附加窗口/崩溃重启后）自动出现一个默认本地终端空白标签，可在其中执行命令并通过 `ssh` 手动登录；观察窗口不自动创建；已有归属/附加会话保持原样，`--attach-session` 成功不额外创建、失败保留欢迎页并提示；工具栏“增加会话”每次点击新增一个独立空白标签；关闭全部标签后显示空白欢迎页；重复正常启动仅唤出已有主窗口、已有标签保持不变、不新增标签或会话，StrictMode 下不重复创建；默认配置编辑与自定义 local profile 持久化；起始目录不存在/Shell 缺失/WSL 缺失错误可读；本地会话 resize/交互/日志（若启用）正常；属性页不展示无关 SSH 字段。
- **主题/i18n**：浅色/深色/跟随系统切换即时生效并重启保留；zh-CN↔en-US 切换主窗口与观察窗口文案、错误提示、空态、tooltip；原生托盘菜单当前固定中文；`npm run build` 通过；日期数字本地化；手工/CDP 冒烟无未翻译占位。
- **托盘/退出**：托盘三项菜单（打开主窗口/新建会话/退出，无打开观察窗口入口）；close_to_tray=true 关闭最后可见窗口隐藏到托盘且用户会话继续；关闭到托盘后再次正常启动 RShell 只唤出聚焦已有主窗口，进程数/托盘图标仍为 1，已有会话保持、不新增标签且无重复创建/重名错误；关闭其他窗口按规则销毁其会话；菜单“文件 > 退出”与托盘“退出”在 close_to_tray=true 时也真正退出（不隐藏），确认后用户会话全部断开、Agent 会话继续运行、再次启动 GUI 可重新观察 Agent 会话；close_to_tray=false 关闭最后窗口即退出；观察窗口关闭仅置抑制不影响任何会话；GUI 崩溃/被杀后 daemon 关闭其用户会话、Agent 会话不受影响；系统注销优雅清理。