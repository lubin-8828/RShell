# 11 终端工具、会话导入与日志

> 父文档：[DESIGN.md](../../DESIGN.md)
> 覆盖需求：TOOL-01（会话底部快速命令栏）、TOOL-02（高亮规则）、TOOL-03（触发规则）、TOOL-04（Zmodem 传输）、TOOL-07（导入 Xshell 会话）、TOOL-08（会话日志）；支撑 TERM-04（Zmodem 二进制旁路）、GUI-01/GUI-02（工具面板与属性）、OBS-03（观察窗口不提供发送入口）、NFR-03、CLI-15（工具/规则/导入/logs 能力的 CLI 对等与权限边界）。
> 相关文档：[02 IPC 协议与安全](./02-ipc-protocol-and-security.md)、[04 会话引擎](./04-session-engine.md)、[07 终端与渲染](./07-terminal-and-rendering.md)、[08 GUI 主窗口](./08-gui-shell-and-profiles.md)、[10 凭据与安全](./10-profiles-keys-credentials-lock.md)、[12 非功能/打包/测试](./12-packaging-nfr-testing.md)
> 说明：TOOL-06 工作区锁定见 [10 文档](./10-profiles-keys-credentials-lock.md) 第 10.6 节。

---

## 11.1 工具作用域与统一约束

| 工具 | 生效会话类型 | 执行位置 | 是否影响数据流 |
| --- | --- | --- | --- |
| 快速命令（TOOL-01） | 用户交互会话（SSH 用户会话、本地会话） | GUI → daemon `session.input` 编码发送 | 仅发送输入 |
| 高亮规则（TOOL-02） | 用户交互会话（含多窗口终端视图） | 前端视图 + 本地 `src-tauri` 正则匹配 | **仅显示**，不修改输出流/capture/日志 |
| 触发规则（TOOL-03） | 仅用户交互会话；Agent 会话永不触发 | daemon 会话输出管线 + GUI 通知/声音 | 可发送文本、通知、声音 |
| Zmodem（TOOL-04） | 仅 SSH 用户交互会话 | daemon 原始字节流旁路引擎 | 传输期间暂停终端解析/解码/日志 |
| 导入 Xshell（TOOL-07） | 配置导入，无会话 | daemon 只读解析源文件 + 配置层写入 | 不修改源文件、不导入密码 |
| 会话日志（TOOL-08） | 仅用户会话（SSH 用户/本地）；Agent 不记录 | daemon 日志写入任务 | 旁路复制输出，不阻塞终端 |

- 统一限制：所有规则/命令由 GUI 连接管理，daemon 校验长度/数量/正则（Rust `regex` crate，线性时间，模式 ≤ 512 字符、编译大小上限 64 KiB，禁止回溯灾难）；所有发送/触发仅在 `owner=gui` 的用户会话生效；Agent 会话（`owner=cli`）权限矩阵（02 第 2.6 节）拒绝 GUI 的 `session.input`/`tools`/写入类操作，而且触发/Zmodem/日志引擎在 Agent 会话上根本不挂载（双保险，OBS-03/TOOL-03/TOOL-08）。
- 观察窗口（同一前端入口按启动模式路由到 ObserverApp）不渲染快速命令栏、触发规则管理，仅保留滚动/复制/搜索（OBS-04）；观察窗口不加载快速命令栏组件。
- 持久化表（SQLite，归属 08 文档配置库；以 12 文档配置清单/表结构为准）：`quick_command_groups`、`quick_commands`、`highlight_rules`、`trigger_rules`；全局/会话作用域字段 `scope`（`global` / `profile` + `profile_id`）。规则与快速命令变更经 `config.changed` 事件通知所有窗口。

---

## 11.2 会话底部快速命令栏（TOOL-01）

### 11.2.1 数据模型

```sql
CREATE TABLE quick_command_groups (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, scope TEXT NOT NULL CHECK(scope IN ('global','profile')),
  profile_id TEXT,                  -- scope=profile 时指向 profiles.id（ON DELETE CASCADE）
  sort_order INTEGER NOT NULL, created_at INTEGER NOT NULL
);
CREATE TABLE quick_commands (
  id TEXT PRIMARY KEY, group_id TEXT NOT NULL REFERENCES quick_command_groups(id) ON DELETE CASCADE,
  name TEXT NOT NULL,               -- 显示名（可空则显示文本截断）
  text TEXT NOT NULL,               -- 发送内容（UTF-8，≤ 8192 字节）
  send_newline INTEGER NOT NULL DEFAULT 1, -- 点击后是否追加回车
  sort_order INTEGER NOT NULL, created_at INTEGER NOT NULL
);
```

- 作用域语义：`global` 组对所有用户会话可见；`profile` 组只在对应会话（或同 profile）的终端标签活跃时显示。**会话级列表**= 当前活跃用户会话关联 profile 的 profile 组；**全局列表**= 所有 global 组。未保存的快速连接（无 profile）只有全局组；可将当前命令保存到新 profile 组需先保存会话配置。
- 数量/大小限制：全局+每 profile 组 ≤ 100，命令总数 ≤ 2000，组名 ≤ 64 字符，命令名 ≤ 64，发送文本 ≤ 8 KiB（编码前字符数 ≤ 8192）；禁止 NUL；超过校验返回 `INVALID_ARGUMENT`。排序采用连续整数 `sort_order`，重排时事务内重编号。
- 变量：不做文本变量替换（发送原文；如“组合栏”需要连续发送多条可使用多条命令或触发规则）；保持可预测性，文档明确。

### 11.2.2 UI 与交互

- **位置（固定，不放入工具面板/页签）**：在当前主窗口会话终端的**最底部、状态栏上方**渲染横向快速命令栏（参考 Xshell Quick Command Bar），仅主窗口用户终端显示；观察窗口与观察页签不显示。栏高约 36–44px，可点击折叠/展开并记住状态。
- **布局**：左侧为当前分组下拉（含“全部/全局/各 profile 组”及“管理…”入口）；中间为横向排列的快速命令按钮（按 `sort_order`，按钮文案显示名称，hover 显示文本与“自动回车”标记；溢出横向滚动，不挤压终端）；右侧可提供“快速命令栏开关”菜单入口；UI 使用全局主题色与紧凑按钮样式。
- **点击发送**：按钮点击调用 `session.input { session_id, data }` 向当前活跃的用户交互会话发送预设文本（`send_newline=true` 时追加 `\r`），走会话输入编码、所有权与 Zmodem 输入阻断逻辑；无活跃用户会话、活跃页签为 Agent 观察页/只读或会话不可发送时按钮禁用并 tooltip 提示。
- **管理**：栏内“管理”按钮打开弹窗：分组输入框（新建分组/重命名当前分组）、当前分组下拉、分组上移/下移/删除；命令列表支持上移/下移/编辑/删除；新增或编辑表单含按钮名称、命令文本、自动回车复选框及“添加命令/保存修改/取消编辑”；保存校验并即时刷新栏；关闭弹窗后仍停在当前分组；会话属性“高级”仍可进入当前 profile 组的快捷管理。
- **发送规则**：沿用下文 11.2.3 的 `quickcmd.*` 操作与 `config.changed` 广播；多窗口各自显示同一配置；窗口布局持久化保存分组选中项/折叠状态（仅非敏感 UI 状态）。
### 11.2.3 协议操作（`quickcmd.*`，GUI 与 CLI 均可管理）

| op | 请求 | 返回 |
| --- | --- | --- |
| `quickcmd.list` | `{ scope?: "global"|"profile", profile_id? }` | `{ groups: [{ id, name, scope, profile_id, sort_order, commands: [...] }] }`（全量用于面板/管理） |
| `quickcmd.group.create` / `.update` / `.delete` / `.reorder` | `{ name, scope, profile_id? }` / `{ id, name? }` / `{ id }` / `{ ids: [] }` | `{ group }` / `{}` |
| `quickcmd.command.create` / `.update` / `.delete` / `.reorder` | `{ groupId|group_id, label|name, text|command, sendEnter|send_newline? }` / `{ id, ... }` / `{ id }` / `{ ids: [] }` | `{ command }` / `{}` |

- 发送本身复用 `session.input { session_id, data }`（02/04 文档），不新增“快速命令发送”专用执行接口，避免绕过所有权校验与输入编码/触发规则/日志逻辑；`data` 包含末尾 `\r`（如 `send_newline=true`）。`quickcmd.*` 增删改排序可由 GUI 主窗口或 CLI（`rshell api`）管理，同用户全局配置；发送仍只作用于拥有权限的 GUI 用户活跃会话（快速命令栏不显示于观察窗口），CLI 不能把规则发送到 GUI 用户会话。
- 测试：全局/profile 组分开展示；点击向活跃用户会话发送文本与自动回车；观察页签/观察窗口禁用且无发送请求；切换标签后面板更新；增删改排序/分组持久化重启保留；profile 删除级联清理；长度/数量校验。

---

## 11.3 高亮规则（TOOL-02）

### 11.3.1 规则模型与存储

```sql
CREATE TABLE highlight_rules (
  id TEXT PRIMARY KEY, name TEXT NOT NULL,
  pattern TEXT NOT NULL,            -- 关键词（按字面匹配）或 Rust regex 语法，≤512 字符
  is_regex INTEGER NOT NULL DEFAULT 0,
  case_sensitive INTEGER NOT NULL DEFAULT 1,
  foreground TEXT,                  -- "#RRGGBB" 或 NULL（不改前景）
  background TEXT,                  -- "#RRGGBB" 或 NULL（不改背景）
  bold INTEGER NOT NULL DEFAULT 0,
  enabled INTEGER NOT NULL DEFAULT 1,
  scope TEXT NOT NULL CHECK(scope IN ('global','profile')), profile_id TEXT,
  sort_order INTEGER NOT NULL, created_at INTEGER NOT NULL
);
```

- 校验：颜色必须 `#RRGGBB`（alpha 不允许）；至少 foreground/background/bold 之一；关键词按字面；正则保存前用 `regex` crate 编译（`RegexBuilder` 大小/DFA 限制），非法正则返回 `INVALID_ARGUMENT` 含位置；数量 ≤ 200 条、每会话生效规则（global+profile）≤ 200；正则允许可匹配空串的表达式，但零长度匹配不产生高亮区间（直接过滤）。
- 作用域：global 规则应用于所有用户交互会话；profile 规则仅对应会话。启停/排序仅影响显示顺序；按 `sort_order` 从小到大依次匹配并注册装饰，**当前实现不做单元格级互斥**，重叠区段由后注册的装饰绘制在上层（以后绘制颜色为准，不修改底层文本）。规则只作用于屏幕显示，不改输出流。

### 11.3.2 渲染集成（显示层实现）

- 为什么在显示层做：高亮必须“不修改输出流、capture 或日志”，且不得破坏 ANSI 样式、光标、宽字符与 alt screen。daemon 的影子终端/输出事件/编码/capture/日志不感知高亮规则（daemon 仅存规则 CRUD，不参与渲染）。终端输出写入 xterm.js 后，由 GUI 依据 xterm 缓冲区的可见行做装饰渲染。
- 匹配管线：高亮完全在 GUI 前端 `apps/gui/src/terminal.ts` 执行，不经过旧 `GuiBridge`，也不调用 Tauri `highlight_match` 白名单命令。daemon 负责规则 CRUD 与 `config.changed` 同步，另提供 `highlight.match` RPC 供单行匹配/测试/管理页预览（当前终端渲染管线不调用）。前端 `setHighlightRules(rules)` 缓存启用规则；`scheduleHighlights()` 用 **150ms debounce**（同一时刻只保留一个定时器）；`refreshHighlights()` 先释放旧 marker/decoration，再遍历 xterm `buffer.active` 最近最多 **2000 行**，用浏览器端 JS `RegExp`（关键词字面转义，按 `caseSensitive` 使用 `g`/`gi`）匹配每条启用规则；每条规则每行最多 50 次匹配，跳过零长度匹配。匹配结果用 `term.registerMarker(y - curAbs)` + `term.registerDecoration({ marker, x, width, foregroundColor, backgroundColor, layer: "top" })` 绘制；颜色仅来自规则，当前未设置 `bold` 装饰样式。
- 流程与触发：在终端输出写入（`writeData`）、高亮规则更新（`setHighlightRules`）、清屏/清回滚（`clearScrollbackShown`）后调度重算；重算时清空旧装饰再按最近 2000 行重建。行文本用 `BufferLine.translateToString(true)` 读取（不含 ANSI 序列），按单行匹配（不跨行）；宽字符/emoji 位置目前按 JS 字符串索引与长度映射到单元格（存在宽字符列对齐偏差时需后续修正）；`registerDecoration` 不可用时静默跳过。alt screen/clear 后按 active buffer 重建或清空装饰。无独立滚动分帧、无 request id，规则量大或历史很长时由 150ms debounce 合并刷新。
- 兼容与性能：高亮不修改输出流、影子终端、capture 或日志；颜色按规则配置，不自动适配主题对比度；当前渲染性能边界为最近 2000 行 × 全部启用规则 × 150ms debounce（每条每行最多 50 次匹配），未实现分帧与每帧 16ms 硬保证；后续若需 10k 行/分帧优化再扩展。
- 不改数据流验证：高亮开启/关闭前后，`capture` 文本、日志文件字节、`observer` 输出事件、影子终端内容完全一致（自动化对比）；ANSI 样式测试（彩色文本中命中关键词只改匹配片段颜色，其余文本保持原色/属性）。

### 11.3.3 管理界面与协议

- 入口：工具 > 规则中心 > 高亮规则页签（或设置内）；列表列：启用勾选、名称、匹配（关键词/正则标记）、前景/背景色块、加粗、作用域（全局/会话名）、排序按钮/拖拽；操作：新建/编辑/删除/复制、启停、排序；编辑器：名称、类型（关键词/正则）、模式、大小写敏感、前景/背景颜色选择（含“无”清除）、加粗勾选、作用域（全局或选择会话 profile）、启用；保存时 daemon 校验正则并返回错误；实时预览：管理页可调用 daemon `highlight.match` 对示例文本预览（可选，不依赖真实终端，当前终端渲染不经过该 RPC）。
- 协议 `highlight.list/create/update/delete/reorder`（GUI 仅；请求/返回与表字段对应；profile 作用域校验 profile 存在；修改后 daemon 广播 `config.changed { scope: "highlight" }`，各窗口刷新规则并清除旧装饰重新匹配）。
- 测试：关键词/正则/大小写/颜色/加粗/无背景等组合；多规则优先级与重叠；启停/排序；全局与 profile 隔离；ANSI 彩色文本、CJK 宽字符、alt screen、回滚滚动/搜索高亮共存（搜索高亮独立层，不与规则冲突）；规则变化即时重绘；高亮前后 capture/日志/shadow 一致；非法正则/颜色/超长/超量拒绝；性能测试 200 规则×10k 行滚动无明显卡顿。

---

## 11.4 触发规则（TOOL-03）

### 11.4.1 规则模型

```sql
CREATE TABLE trigger_rules (
  id TEXT PRIMARY KEY, name TEXT NOT NULL,
  pattern TEXT NOT NULL, is_regex INTEGER NOT NULL DEFAULT 0,
  case_sensitive INTEGER NOT NULL DEFAULT 0,
  scope TEXT NOT NULL CHECK(scope IN ('global','profile')), profile_id TEXT,
  enabled INTEGER NOT NULL DEFAULT 1,
  once_per_session INTEGER NOT NULL DEFAULT 0,  -- 仅一次 / 每次
  cooldown_ms INTEGER NOT NULL DEFAULT 1000,    -- 0..=600000
  actions_json TEXT NOT NULL,                   -- [{type:"send", text, send_newline?}, {type:"notify", title?, message}, {type:"sound", sound?}]
  sort_order INTEGER NOT NULL, created_at INTEGER NOT NULL
);
```

- 校验：pattern 同高亮（Rust regex，≤512，编译限制，无 NUL）；动作 1..=5 个，顺序执行；`send.text` ≤ 4096 字节（加换行时 `\r` 另外编码；空文本+newline 可表示仅回车，允许）；`notify` 标题≤128/正文≤512 字符；sound 支持内置短提示音 ID（默认 `"notify"`；不要求用户自定义音频文件；未识别 ID 回退默认）；`cooldown_ms ∈ [0, 600000]`；规则数 ≤200/会话；once/every 默认每次（0）。
- 作用域：global 规则对所有用户交互会话生效；profile 规则只对该 profile 的用户会话生效。**Agent 会话（owner=cli）不创建触发引擎，不加载规则**；即便规则为全局也永不匹配/执行（TOOL-03 验收“观察会话不触发任何发送”）。
- 匹配引擎（daemon SessionActor 内，用户交互会话专属）：
  - 输入：会话**解码后的可打印输出文本**（在 PTY/SSH 原始字节经会话编码解码之后，ANSI 控制序列剥离后的文本流），即用户可见内容；输入/用户按键回显也作为输出文本进入（终端回显属输出）。
  - 缓冲与跨块匹配：每会话维护滚动文本缓冲（保留最近 8 KiB 未扫描尾部 + 扫描窗口最多 64 KiB），以绝对偏移记录各规则 `scan_pos`；每次新文本到达，对每条启用规则在窗口内从 `scan_pos` 开始查找匹配（线性时间）；
    - 命中：执行动作，记录 `scan_pos = match_end`；同一 chunk 可继续寻找后续匹配（每次匹配都受冷却/一次限制）；避免同一文本重复触发。
    - 未命中：`scan_pos` 推进到 `max(0, len - 8KiB)`（保留尾部以支持跨 chunk 的匹配，最长模式 512 + 安全余量），丢弃更早文本。\n    - UTF-8 安全：滚动缓冲超 64 KiB 时按字符边界裁剪；扫描窗口起点由 `scan_pos` 回溯最多 1024 字节得到，必须前进到 UTF-8 字符边界后再切片（`is_char_boundary`），否则中文等多字节输出会触发 panic 并导致会话任务终止、终端“卡死”；不允许按原始字节偏移直接切片文本。
    - 冷却：规则命中后进入 `cooldown_ms` 冷却（按会话/规则记录 `last_fired_at`）；冷却期间匹配被**忽略但不入队**（更新 scan_pos 越过该匹配避免解冻后补触发旧内容）；冷却结束后只有新到达文本中的匹配可触发。
    - 仅一次（once_per_session）：首次命中后本会话内不再匹配（按会话记录 fired_once；规则配置保持不变，下一次会话重新生效）；GUI 状态可显示本会话已触发（非必需，仅日志/规则列表状态提示可选）。
  - 动作执行顺序与隔离：按 actions 数组顺序**异步顺序**执行（send 通过会话输入管线写 PTY/SSH，等同用户输入，按会话编码编码；notify/sound 发 `notify` 事件给 GUI；动作失败记录日志，不中断其他动作）；执行在触发任务中但不阻塞输出处理/PTY 读取（发送队列有界；若队列满丢弃该次 send 并记录日志）。发送文本触发的回显/输出会再次进入匹配——冷却用于防循环；用户应设置合适冷却；极端循环时 daemon 每会话触发次数安全上限（如 100 次/分钟，超过后本会话禁用该规则并 `notify` 警告，非需求但防失控；写入测试）。
  - 触发动作执行者身份：daemon 以用户会话自有输入路径发送（视为用户自动化输入），仍受 04 文档输入串行化/编码影响；Agent 会话不经过此路径。
- 动作语义：
  - `send`：发送文本，`send_newline` 默认 true 解析为追加 `\r`（回车，等同按 Enter；不追加 `\n` 避免远端 shell 二次换行）；文本仅允许可打印字符与 `\t`（不得包含 NUL 或其他 C0 控制字符），违规返回 `INVALID_ARGUMENT`；自动应答需要控制键时用快速命令或键盘输入，不开放任意控制序列以防误发 Ctrl+C。
  - `notify`：daemon 发 `notify { kind:"trigger", session_id, rule_id, title, message }`（02 文档事件）；GUI 在拥有该会话的主窗口显示 toast/通知中心，未聚焦时在未锁定状态发 Windows 系统通知（Tauri notification 插件；缺权限/失败仅应用内提示）；通知只显示规则配置的静态标题与正文，不含终端原文或匹配片段；锁定期间丢弃界面通知与声音，解锁后不补发；触发 `send` 动作不受锁影响。
  - `sound`：GUI 收到事件后播放内置短提示音（Web Audio 合成/内置音频资源；音量跟随设置 `ui.sound_enabled` 默认 true；多触发按冷却防密集）
- 触发规则管理 UI：工具 > 规则中心 > 触发规则页签；列表：启用、名称、模式、动作摘要、作用域、一次性/每次、冷却毫秒；新建/编辑对话框：名称、关键词/正则/大小写、作用域、启用、触发方式（每次/仅一次）、冷却输入、动作列表（添加发送文本/界面通知/声音；发送文本可选自动回车；通知标题与正文；声音 ID；可删除动作/排序），说明“仅用户交互会话生效，Agent 会话永不触发”；测试输入框可用于规则匹配自测（前端/daemon 校验语法；不实际执行动作，可选）；
- 协议 `trigger.list/create/update/delete/reorder`（GUI 仅，校验 profile/规则；变更广播 `config.changed { scope:"trigger" }`）与运行时统计不强制暴露；`notify` 事件在 02 文档已列，payload 在本节定义；测试：`login:` 提示自动输入用户名+回车、`Password:` 自动密码（密码输入经规则发送需注意会存储在 SQLite 明文！**安全决策**：触发规则 send.text 存入 SQLite，若用户在其中写密码会造成明文落库；UI 在触发规则编辑器显示安全提示“发送文本会明文保存在配置中，请勿填写密码；请使用凭据管理器/认证功能”，且不允许变量引用凭据；文档与帮助声明。测试自动应答用非敏感文本）；冷却防循环（如触发文本回显又匹配自身规则，只按冷却次数触发）；仅一次；每次；启用/禁用/排序；Agent 会话运行产生匹配文本时不触发任何 send/notify/sound；用户会话匹配后进度不卡、输出不丢失；无效正则/控制字符/超长度/超动作数拒绝；锁定期间通知/声音抑制、解锁后不泄露；触发发送在会话断开/关闭时安全忽略。

---

## 11.5 Zmodem 传输（TOOL-04）

### 11.5.1 总体架构与接入点

- 作用域：**仅 SSH 用户交互会话**（owner=gui 的 SSH shell 会话；本地 ConPTY 会话、Agent 会话不支持不检测）。Zmodem 引擎 `rshell-zmodem` 位于 daemon，与 SessionActor 协作。
- 管道位置（对应 07 文档 7.4.2 二进制旁路）：SSH channel 原始字节 → **Zmodem 检测/旁路分流器**（在解码器之前）→ 解码器 → ShadowTerminal/输出事件/日志/触发。检测器在用户 SSH 交互会话的输出流上以原始字节运行；检测到合法 Zmodem 协商头后，SessionActor 将会话切到 `zmodem` 子模式：
  - 从检测到 header 的起始位置起，原始字节全部转入 Zmodem 协议引擎，**不再进入**字符解码器、ShadowTerminal、`term.output` 事件、capture、日志、触发规则（TOOL-04/TERM-04）。此前已输出的字节（如用户回车后远端回显的 `rz`/`sz` 命令文本或提示）可能已显示在终端；终端界面显示冻结的屏幕 + 覆盖的 Zmodem 传输面板。
  - 引擎写出的协议应答字节（ZRINIT/ZFILE/ZDATA/ZFIN/ZCAN 等）直接写入 SSH channel（原始字节，绕过输入编码与键盘队列）；不写入终端、不进入日志。
  - 会话输入（键盘、快速命令、触发发送、粘贴）在 zmodem 模式下被阻止（丢弃并提示；自动触发 send 也暂停/拒绝，避免污染协议流）；UI 提供取消按钮（发送 ZCAN 中止）和冲突/保存选择交互。
  - 结束（完成/失败/取消/超时）：引擎清理状态、关闭句柄/临时文件、向 GUI 发 `zmodem.finished`、恢复 SessionActor 正常输出管线并重置解码器状态（清除半截多字节序列，07 文档要求）、重新启用输入；终端继续可用。残余协议尾部字节被引擎消费，不进入终端。
- 并发/多会话：每会话独立引擎，可多会话同时 Zmodem；同一会话同时只允许一个 Zmodem 事务（检测器在非 zmodem 模式才检测；协议头部检测状态机避免重复触发）。

### 11.5.2 检测与方向判定

- 检测器（原始字节流，线性扫描）：识别 Zmodem 帧头：
  - 十六进制帧：`**` + ZDLE(0x18) + `B`（0x42）+ 2 字节 frame type + 4 字节 hex position/flag + 14 字节 hex data（CRC 等）；校验帧类型合法 + 十六进制字符合法 + CRC-16（若有）校验通过；
  - 二进制帧：`**` + ZDLE + `A`（0x41）+ frame type + 4 字节二进制 + data + CRC（含 ZDLE 转义与 CRC 校验）；
  - 保留循环缓冲（最近 4 KiB）以捕获跨 chunk 帧头；对 `rz\r` 等前置噪声仅作提示不单独触发，必须匹配完整合法帧头 + 校验；误报率极低。检测到帧类型：
    - `ZRQINIT`（0x00）：远端是发送方（如 `sz`）→ 下载方向（本端为接收方）。
    - `ZRINIT`（0x01）：远端是接收方（如 `rz`）→ 上传方向（本端为发送方）。
    - 其他帧出现在正常终端模式（如 ZFIN/ZACK 等）：忽略并尝试继续按普通输出处理（可能为误报或异常会话）；记录 debug 日志。
  - 检测到后立刻切换模式并暂停输出管线，将检测起始（`**`）至当前字节交给引擎。为保证协议字节绝不泄露到终端，原始字节先进入检测器：每 chunk 若无命中则整块传给解码器；若 chunk 末尾存在未完成的 header 候选前缀（`*`、`**`、`**\x18` 等），暂扣最多 3 字节待下一 chunk 确认；确认是普通文本则立即送入解码器（延迟至多一个网络包，毫秒级，满足 NFR-01），确认命中则暂扣前缀连同本 chunk 交给引擎，此前字节已正常显示。检测器维护 4 KiB 环形回看缓冲以捕获跨 chunk 帧头。
- 方向判定后，引擎与远端完成协议握手前需要用户交互（保存目录/文件选择），引擎以异步状态机等待 `zmodem.accept`（见 11.5.5）；若用户不响应，远端可能在若干秒后超时重发帧/断开；引擎可缓存/忽略重发的初始化帧，超时上限 5 分钟无用户操作则自动取消（发 ZCAN、清理、恢复终端并通知“Zmodem 传输超时未选择”）；

### 11.5.3 协议引擎（rshell-zmodem）

- 充分实现 lrzsz 兼容的 Zmodem 子集（验收以真实 `sz`/`rz` 测试）：
  - 帧层：十六进制（`ZPAD`/`ZDLE`/`ZBIN`?）与二进制帧编解码；ZDLE 转义（DLE 0x10/0x11/0x13/0x90/0x91/0x93/0x18 等加 0x40 转义）、CRC-16（`ZCRCW` 块尾等）与 CRC-32 支持；帧头 `**` 与 `ZHEX`/`ZBIN`/`ZBIN32`；发送/接收 CRC 校验并回 ZNAK 重传（限制重试次数，如 5 次后中止）；处理 `CAN`（连续 5 个 0x18）取消；控制字符转义。
  - 数据链路：发送方（上传）：等待 ZRINIT（含接收方能力：ZF0/ZF1/ZF2/ZF3 可选 8KiB 块=0x20? 支持 1024 与 8192 块按能力）、按 ZFILE（文件信息：文件名、长度、修改时间、权限、扩展字段；多文件逐个发送）→ 等待 ZRPOS/ZSKIP → 发送 ZDATA 块（1024/8192 字节数据 + ZCRCE/ZCRCG/ZCRCW/ZCRCQ 结尾，按 CRC-16/32）→ 收到 ZRPOS 可从中断偏移重发（实现字节偏移重发，支持对端请求重传）；文件结束发 ZEOF；收到 ZFIN 发 ZFIN 结束；多文件循环；收到 ZSKIP 跳过当前文件并处理下一文件/结束；收到 ZABORT/ZCAN 中止；超时重传。
  - 接收方（下载）：收到 ZRQINIT → 暂存（待用户选择后）→ 将模式切到下载应答：发送 ZRINIT（支持 CRC-32/8KiB 块能力、缓冲）、接收 ZFILE → 校验文件名/大小（过长文件名截断规则）→ 发送 ZRPOS（覆盖时先询问冲突或根据策略跳过发 ZSKIP）→ 接收 ZDATA 块写临时文件、校验 CRC、出错发 ZNAK 或 ZRPOS 重传 → 收 ZEOF 校验长度发 ZRPOS? 标准：收到 ZEOF 后校验字节数，若完整发送 ZRINIT 准备下一文件（标准接收方以 ZRINIT 或 ZFIN 结束；对照 lrzsz 行为：单文件结束后发送 ZFIN? 实践：接收完成后等待下一 ZFILE，或发送 ZFIN 结束会话；实现按 lrzsz 规范并用真实 `sz` 回归验证）；多文件依次接收；收到 ZFIN 回 ZFIN，关闭；异常/取消发 ZCAN（连续 CAN）。
  - 文件名/路径安全：仅取 basename（`/`、`\` 分隔截断）；拒绝 `..`、空名、控制字符、Windows 保留名（CON/PRN/AUX/NUL/COM1-9/LPT1-9 及带扩展名）→ 自动替换为安全名（如加前缀 `_`）并在 UI 展示实际保存名；不允许目录穿越/Zmodem 协议指定目录结构（Zmodem 可带路径，忽略路径部分）；本地文件下载目录由用户选择（默认上次使用目录，初始 `%USERPROFILE%\Downloads`）；同名冲突策略：询问（逐文件：覆盖/跳过/重命名）或统一应用；重命名规则 `name (1).ext`。
  - 大文件流式：接收写临时文件 `<目标>.rshell-zmodem.part.<uuid>`，完成后 `rename` 覆盖/命名；发送按偏移从磁盘分块读取（8KiB 缓冲）；内存恒定；支持空文件、二进制随机文件、多文件；发送文件不可读/消失时中止并清理；取消/失败/断线删除所有 `.part` 临时文件（断线尽力清理本地临时文件；远端发送方由连接断开自然中止）。
  - 进度/超时：`zmodem.progress` 每 100ms 或每块聚合（文件当前/总数、bytes、total、speed、eta）；块响应超时（如 10s，重传 5 次）或用户交互等待超时（5min）中止并清理恢复；取消通过 `zmodem.cancel` 或 UI 取消/关闭标签（关闭会话自然中止并清理）；取消时发送 `ZCAN`（8×CAN + 退格清理远端行）尽力中止远端 rz/sz，使 shell 恢复。
- 协议实现验收：以真实 lrzsz `sz`/`rz`（Linux 测试机/本地 SSH 夹具）互通，测试多文件、二进制、大文件（如 100MB 验证内存恒定）、取消、超时、文件名冲突/非法名、GBK 编码会话中传输后中文显示正常、传输后终端可继续执行命令（解码器重置无乱码残留）。若测试环境缺 lrzsz，可在 CI 容器安装（不改变产品要求）；协议层用捕获的真实字节流夹具做单元测试。

### 11.5.4 UI 交互

- 触发时前端在该终端标签显示模态/覆盖面板（冻结屏幕上覆盖，不切换会话；后台标签在标签上显示传输徽标，点击切回）：
  - 下载（远端 sz）：标题“Zmodem 下载”；列出远端将发送文件（引擎在 ZFILE 阶段解析后告知；或在用户选择目录后逐个显示）、选择保存目录（目录选择按钮，默认上次目录）、冲突策略选择；按钮“开始接收/取消”。用户确认后继续协议（发 ZRINIT/ZRPOS）。多文件逐个显示进度/结果；全部完成汇总。
  - 上传（远端 rz）：标题“Zmodem 上传”；“选择文件...”多选对话框（默认上次目录），列出待发送本地文件与大小，可移除；按钮“开始发送/取消”；确认后发送 ZFILE 队列。
  - 传输中：当前文件名/序号（第 x/y 个）、进度条、已传/总量、速度、剩余时间、取消按钮；输出面板不可输入；取消确认对话框（“取消将中止远端传输并恢复终端”）；完成后显示成功/失败/取消摘要与“关闭”按钮；失败/取消后终端恢复输入并显示 toast/提示；
  - 会话关闭/断开：面板提示连接断开，清理临时文件，随会话关闭。
  - 锁定期间：Zmodem 事件/面板被锁屏覆盖；等待用户确认的传输保持等待并继续计时，解锁后可继续操作，达到 5 分钟超时则自动取消；完成后结果在解锁后可见；不发送桌面通知（10.6.2）。
- 事件/ops 见 11.5.5；多个会话同时传输分别显示各自面板；观察窗口不出现 Zmodem（Agent 会话无 Zmodem）；用户会话没有观察页签，也不存在用户会话的 Observer 视图。

### 11.5.5 Zmodem 协议操作与事件

| op（GUI→daemon，owner 用户 SSH 会话） | 请求 | 返回/说明 |
| --- | --- | --- |
| `zmodem.accept` | `{ transfer_id, save_dir?, conflict_policy?, files? }` | `{}`：下载需 `save_dir` + 冲突策略（`ask`/`overwrite`/`skip`/`rename`）；上传需 `files: string[]`（本地路径，daemon 校验存在可读，≤ 2000 个，每个大小记录）；用户确认后引擎推进协议；错误 `ZMODEM_NOT_PENDING`/`INVALID_PATH` |
| `zmodem.cancel` | `{ transfer_id }` | `{}`：中止并发 ZCAN、清理部分文件、恢复终端；幂等 |

| daemon→GUI 事件 | 负载 |
| --- | --- |
| `zmodem.prompt` | `{ transfer_id, session_id, direction: "download"|"upload", files: [{ name, size, mtime? }] }`（下载：检测到 ZRQINIT 后先发 ZRINIT（协议要求），收到 ZFILE 后暂停在发 ZRPOS 前，发本事件带完整文件列表与保存选择；用户确认后发 ZRPOS，拒绝则 ZSKIP 并按协议结束） |
| `zmodem.progress` | `{ transfer_id, session_id, direction, state: "waiting"|"running"|"done_file"|"completed"|"failed"|"cancelled", file_index, file_count, file_name, transferred, total, speed_bps, eta_secs }`（100ms 节流；状态变化立即发） |
| `zmodem.finished` | `{ transfer_id, session_id, outcome: "completed"|"failed"|"cancelled", files: [{ name, saved_path?, size, outcome, error? }], message? }`；发后会话恢复交互 |

- 权限：GUI 仅拥有该用户 SSH 会话的连接；CLI 仅对自己拥有的 Agent SSH 会话调用 `zmodem.accept/cancel`（`zmodem.*` 请求经 session owner 校验且 `transfer_id` 必须匹配；提示/进度事件由 GUI/订阅者接收）；其他 GUI 或非 owner CLI → 拒绝。
- 提示事件：Zmodem 的状态与服务统一以 `zmodem.*` 事件为准，由 `zmodem.finished` 驱动 UI toast，不另发 `notify` 事件，避免重复；02 文档 `notify` 保留给触发规则与日志错误。

---


## 11.6 导入 Xshell 会话（TOOL-07）

### 11.6.1 入口与流程

- 入口：主菜单“文件 > 导入 > 从 Xshell 导入会话…”，或会话管理器右键导入；文件选择对话框（Tauri dialog）：选择一个或多个 `.xsh` 文件，或选择一个目录（递归扫描其中 `*.xsh`；跳过非 `.xsh`；最多 5000 个文件、单个文件 ≤ 2 MiB，超限文件列入失败/跳过报告；跳过符号链接目录避免循环）；目标文件夹选择：导入到所选文件夹；未选择时默认使用 `<根目录>/导入的会话`（不存在则创建），保留源目录相对文件夹层级作为 RShell 文件夹树。
- 流程：导入对话框选择源路径与目标文件夹（默认 `<根目录>/导入的会话`，不存在则创建；重名会话不覆盖，自动追加 ` (2)` 并报告 warning）→ `import.xshell { paths, target_folder_id? }`（paths 为所选目录/文件绝对路径，来自文件对话框；daemon 校验存在与扩展名/目录递归）→ 同步返回报告（GUI 等待期间显示不确定进度遮罩，不设进度事件）→ 报告对话框：总文件数、成功/带警告导入/跳过/失败数量；表格列：源文件相对路径、会话名、状态（成功/警告/跳过/失败）、原因列表/映射字段摘要；失败/跳过原因本地化（如“协议不支持：Serial”“文件二进制/解析失败”“加密密码未导入，请重新输入凭据”“不支持的认证方式”等）；按钮：打开导入文件夹、关闭；源文件不修改（只读打开；测试对比导入前后源目录哈希）。
- 取消：不提供取消操作。批量导入在 daemon 单任务中同步循环处理（每文件独立事务，上限 5000 文件保证最坏耗时可控），重复导入请求返回 `IMPORT_BUSY`。

### 11.6.2 `.xsh` 解析适配层与字段映射

- **格式适配层**（`xshell_import` 模块）：Xshell 各版本 `.xsh` 文件为文本型 INI 风格配置（不同版本/语言键名可能略有差异；以真实样本回归为准）。解析：检测编码（UTF-16LE BOM、UTF-8 BOM、UTF-8、回退 UTF-16LE/GBK 启发式）、去除 NUL 填充（若存在）、逐行解析 `[SECTION]` 与 `Key=Value`（大小写不敏感、保留值中 `=`、支持引号去除、忽略空行/注释 `;`/`#`）、支持重复键（后者覆盖前者或收集列表）；保留未知节/键到 `unmapped` 报告摘要。若文件含二进制头/无法解析为 INI → 失败 `PARSE_ERROR`（不尝试解密/猜测二进制）；绝不执行/解密任何加密字段；不修改源文件。
- **映射表**（键名以样本夹具校准，下列为基准映射与别名；找不到的字段跳过并在报告 warning 记录，不影响文件成功导入）。**版本化夹具（按需引入）**：计划在 `tests/fixtures/xshell/` 保存合法/加密密码/UTF-16/中文/隧道/不支持协议等导出样本（脱敏：主机名/用户名替换，密码保留密文格式），映射表随样本调整；当前仓库未内置该目录，产品验收使用外部/真实 Xshell 导出样本验证。

| RShell 字段（08 文档 `SessionProfile`） | Xshell `.xsh` 来源（基准键/别名，大小写不敏感） | 映射规则 / 限制 |
| --- | --- | --- |
| 会话名称 | 文件名（去 `.xsh`）；节内 `Name`/`SessionName` 忽略并记入 `unmapped_keys` | Xshell 会话名即文件名；重名（目标文件夹内或本次批次）自动追加 ` (2)`、` (3)` 并 warning |
| 协议 | `[CONNECTION] Protocol`（别名 `Protocol`/`ConnectionType`） | SSH/SSH2 → 导入；Serial/Telnet/Rlogin/其他 → **跳过** `UNSUPPORTED_PROTOCOL`（不创建会话） |
| 主机/端口 | `[CONNECTION] Host`（`HostName`/`Host`）、`Port` | 必填 Host（空 → 失败 `MISSING_HOST`）；Port 缺省 22，非法(1-65535) → 失败 `INVALID_PORT` |
| 用户名 | `[CONNECTION] UserName`（`User`/`UserName`） | 映射 `auth.username` |
| 认证方式 | `[CONNECTION:AUTHENTICATION]` / `[CONNECTION]` 的 `Method` / `AuthMethod` / `Authentication` | 映射：`Password`→密码；`PublicKey`/`Public Key`→公钥；`Keyboard Interactive`/`Keyboard`→keyboard-interactive；`None`→none；不支持/未知（GSSAPI、Kerberos、PKCS#11、SmartCard 等）→ 导入会话但认证链设为默认 `auto` 并 warning `UNSUPPORTED_AUTH_METHOD`；具体映射以夹具验证 |
| 登录密码/口令 | `[CONNECTION:AUTHENTICATION] Password`（及任何疑似密码/口令字段 `Passphrase` 等） | **永不导入、不尝试解密**；不论加密/明文，丢弃值；标记 profile `needs_credentials=true`、报告 warning `CREDENTIAL_REENTRY_REQUIRED`；GUI 导入完成后提示“已导入 N 个会话，密码/口令需重新输入”，不写 CredMan、不写日志/报告 |
| 公钥认证 | `UserKey` / `PrivateKey` / `KeyFile` | 仅记录警告 `KEY_SELECT_REQUIRED`：不自动导入/复制密钥文件（用户事后在密钥管理器导入并绑定）；认证方式保留 publickey + username；连接前需补选密钥 |
| 终端尺寸 | `[TERMINAL] Rows`/`Columns`、`[TERMINAL:WINDOW] Rows`/`Columns` | 校验范围（rows 1..=500，cols 1..=1000；默认 24×80；非法忽略+warning）映射 `terminal.rows/cols` |
| 回滚行数 | `[TERMINAL] ScrollBufferSize` / `ScrollLines` / `Lines` | 整数 0..=200000，映射回滚配置；0 允许 |
| 编码 | `[TERMINAL] Encoding` / `CharacterEncoding` / `CodePage` | 映射 UTF-8、GBK/GB2312、GB18030、Big5、Shift_JIS、UTF-16LE（别名大小写/连字符容错）；未知编码保持默认 UTF-8 + warning `UNSUPPORTED_ENCODING` |
| 字体/字号 | `[TERMINAL:APPEARANCE] Font`/`FontName`/`FontFace`、`FontSize`/`Size` | 映射终端字体族/字号（字号校验 6..=48 pt；非法忽略+warning）；尽量只映射字体名与大小，颜色主题部分映射（背景/前景/ANSI 16 色若键存在且合法则写入 profile 外观覆盖，否则用默认主题+warning） |
| 代理 | `[CONNECTION:PROXY]` / `ProxyType`/`ProxyHost`/`ProxyPort` 等（若样本存在） | HTTP/SOCKS4/SOCKS5 主机端口映射到 `proxy`（认证用户名可映射；代理密码丢弃 warning `CREDENTIAL_REENTRY_REQUIRED`）；不支持的代理类型 warning 跳过；无样本不改实现，夹具驱动 |
| 其他高级项 | 终端类型 `TERM`、保持连接 `KeepAlive`、初始命令、Xshell 特性其余字段 | `TERM` 映射 `terminal.term`（合理值 1..=64）；KeepAlive 布尔映射保持连接设置；其余未映射字段记入报告 `unmapped_keys`（仅键名，不含值/秘密）与 warning `PARTIAL_IMPORT`；绝不导入 Xshell 专有密钥/密码/脚本未知字段值 |
| 会话外观/日志设置 | `[TERMINAL:APPEARANCE]` 颜色、`[LOGGING]` 等（样本确认） | 仅映射明确安全字段（颜色主题基础、日志开关/目录/模板若样本键清晰则映射；否则保持 RShell 默认+warning），不因未映射失败 |

- 导入写入：每个 `.xsh` 独立事务：创建/复用文件夹路径（按源相对目录逐级 `folders`，目标根文件夹由用户选）；创建 `profiles`（`source="xshell_import"` 元数据可选）；校验失败回滚该文件；成功/警告结果写入报告（不写文件内容/秘密到日志）。导入会话**不保存密码/密钥口令**，导入后首次连接 GUI 将提示重新输入；若原配置绑定了密码但被丢弃，profile 认证仍可按用户名+密码方式连接并弹出输入框（`needs_credentials` 不阻止连接，仅 GUI 提示）。
- 报告统计定义：`imported`（成功且无 warning）、`imported_with_warnings`、`skipped`（协议不支持等未导入）、`failed`（解析/必填缺失/IO 失败）；总数 = 扫描到的 `.xsh` 文件；报告每文件 status 与 reasons；GUI 展示汇总与明细（表格支持复制文本）；不提供报告导出；来源文件只读打开并验证未修改。
- 协议 `import.xshell { paths: string[], target_folder_id?: string }`（GUI 主窗口与 CLI 均可经 `rshell api` 调用；在 daemon 单任务中同步处理，重复请求返回 `IMPORT_BUSY`；返回 `{ total, imported, imported_with_warnings, skipped, failed, results: [{ source_path, session_name?, status, reasons: [], warnings: [], unmapped_keys?: [] }] }`；不提供取消与进度事件，GUI 等待期间显示不确定进度遮罩；文件数上限 5000 保证最坏时间可控）。
- 测试：真实样本夹具（见上）导入字段断言；加密密码不泄漏（DB/日志/报告不含密文字段值；甚至不含任何密码值）；UTF-16/UTF-8/异常编码；重名/文件夹层级；不支持协议跳过/坏文件失败/必填缺失失败；多种隧道映射；导入后源目录哈希不变；重名自动后缀；导入后 profile 在 GUI 可见/编辑/连接提示重输凭据；导入报告统计准确；大批量（1000 文件）性能可接受且不阻塞 daemon 心跳/其他会话（分块让出/独立阻塞任务）。

---

## 11.7 会话日志（TOOL-08）

### 11.7.1 配置模型

- 作用域与开关（会话级/全局）：
  - 全局设置 `logging.*`（`settings` 表 JSON）：`enabled`（全局默认开关，默认 `false`）、`directory`（默认 `%LOCALAPPDATA%\RShell\logs\sessions`；可设为任意本地绝对目录，GUI 目录选择；仅展开 `%LOCALAPPDATA%` 前缀，拒绝相对路径、空路径与非法路径）、`filename_template`（默认 `${session}_${date}_${time}.log`）、`mode`（`append` 追加 / `overwrite` 覆盖，默认 `append`）、`timestamp`（`none` / `time` / `datetime`，默认 `none`；前缀格式：time=`[HH:MM:SS] `，datetime=`[YYYY-MM-DD HH:MM:SS] `）、`encoding`（UTF-8 默认 / GBK / GB18030 / UTF-16LE / Big5 / Shift_JIS，与终端编码选择项一致）、`flush_interval_ms`（默认 500）。
  - 会话级覆盖：`SessionProfile.logging: { enabled?: bool|null (`inherit` = 跟随全局), directory?, filename_template?, mode?, timestamp?, encoding? }`（08 文档属性“日志”页签；`null`/未设=继承全局；覆盖字段均可选，空串/非法校验）。有效日志配置 = 全局设置合并 profile 覆盖（字段级覆盖）。
  - **有效开启判定**：仅当 `session.kind` 为用户会话（owner=gui：SSH 用户会话或本地终端）且（profile.logging.enabled 非空 → 该值；否则全局 `logging.enabled`）为 true 时才在会话启动时自动开启日志。Agent 会话（owner=cli，SSH 或本地）**永不记录日志**：即使 profile 配置/全局开启，daemon 在创建 Agent 会话时不创建日志管线；GUI 对 Agent 会话查询/切换日志返回 `PERMISSION_DENIED`/`LOGGING_NOT_SUPPORTED`；OBS-08 明确 Agent 会话不生成日志。
  - 会话内开关：用户终端标签右键/工具栏/状态栏“开始记录日志/停止记录日志”调用 `logs.session_toggle { session_id, enabled }`（owner GUI 用户会话；CLI 可调用但对自有 Agent 会话仅返回 `LOGGING_NOT_SUPPORTED`，不可访问用户会话），仅改变当前会话运行时状态，不修改 profile/全局配置；状态变化事件 `log.status { session_id, active, path?, error?, bytes_written }` → GUI 状态栏显示日志红点/路径 tooltip；停止时 flush 并关闭；重新开始：`overwrite` 模式在同一会话内仅首次打开时截断（记住 `path` 与 `truncated`），再次开始用同一路径以追加方式继续，不重复截断；`append` 模式继续追加（符合重启后继续追加按配置）。
- 文件名模板变量（展开于会话首次开启日志时，使用会话当时的上下文）：
  - `${session}`：会话显示名（profile 名或标签标题；未保存快速连接为 host/本地名），Windows 非法字符 `<>:"/\|?*` 与控制字符替换为 `_`，去尾随空格/点，空则 `session`；
  - `${host}`：主机名（本地会话为 `local`），同样清理；`${port}`：端口；`${user}`：用户名清理；
  - `${date}`：本地日期 `YYYY-MM-DD`；`${time}`：`HH-mm-ss`；`${datetime}`：`YYYYMMDD-HHmmss`；`${session_id}`：会话 id 完整值；`${short_id}`：会话 id 前 8 位；
  - 未知变量（如 `${foo}`）在配置保存时校验报 `INVALID_ARGUMENT`；模板中允许子目录（如 `${date}/${session}.log`）但规范化后必须仍位于 `directory` 内（拒绝 `..`、绝对路径、盘符、根路径；展开后检查）；展开后文件名为空或 Windows 保留名（CON、PRN、AUX、NUL、COM1..9、LPT1..9）时自动加前缀 `_` 并写 warning 日志；目标路径是已有目录时写失败通知；`directory` 仅接受已展开的绝对路径或 `%LOCALAPPDATA%` 开头的路径（展开后必须为绝对路径），拒绝相对路径；GUI 目录选择给出绝对路径。
  - 并发/重名保护：daemon `LogManager` 维护当前打开日志的规范化路径集合（含长路径规范化、大小写不敏感 Windows 比较）；新会话解析路径与已打开路径冲突时自动追加 `_2`、`_3`（在扩展名前）并 `notify { kind:"log_warning" }` 提示；不同会话使用不同 `${session}`/`${datetime}` 时可避免。追加/覆盖模式：`overwrite` 首次以 truncate 创建（原子性不作保证），`append` 不存在则创建，已存在则追加；写前创建父目录（`create_dir_all`），权限失败 → 日志开启失败（见 11.7.3）。
- 日志内容语义（与终端输出一致的定义）：
  - 数据源：会话解码器输出的 UTF-8 文本流（ShadowTerminal 相同输入），不包含 Zmodem 协议字节（zmodem 模式下日志暂停）、不包含 UI 本地交互（滚动/搜索/高亮）；用户输入在终端回显时作为输出被记录（echo off 的密码不回显故不记录）；服务器 banner 不进入终端输出（03 文档）故不记录；系统级提示（连接成功等）不作为终端输出，不记录。
  - 清洗：剥离 ANSI/CSI/OSC/DCS/ESC 序列及控制字符（保留 `\n`、`\t`，`\r\n` 归一化为 `\n`，孤立 `\r` 归一化为 `\n`? 终端进度条以 `\r` 覆盖同一行，日志按行记录更可读；**定义**：`\r\n`→`\n`，孤立 `\r` 保留为行分隔 `\n` 以避免合并），NUL 丢弃；结果与 `capture` 的纯文本（去 ANSI）逐行一致（`capture` 的换行处理应与日志统一，或测试按清洗规则比对；文档说明）。
  - 时间戳前缀：启用后在每个逻辑行开头写入 `[HH:MM:SS] ` 或 `[YYYY-MM-DD HH:MM:SS] `；跨 chunk 的行缓冲在写入时按行处理（行首前插入前缀；末尾未完行在 flush/停止时补前缀写入；空行也加时间戳前缀（所有由输出产生的行统一处理）；时间戳为写入时刻本地时间（非远端时间）。
  - 编码：按配置编码写入（UTF-8 无 BOM 默认；UTF-16LE 写 BOM 一次在文件创建时；GBK/GB18030/Big5/Shift_JIS 用 `encoding_rs` 流式编码，无法表示字符以 `&#...;`? `encoding_rs` 替换为数字字符引用/`?`；**决定**：编码器替换为 HTML 数字实体 `&#xNNNN;`（encoding_rs `encode` 默认行为）或直接替换字符；文档说明不可表示字符替换为 `&#...;` 数字实体，测试 GBK 中文正常）；解码/编码状态在流式写入中保持（UTF-16 编码无状态；GBK 逐字符编码）。
  - 写入方式：daemon 每会话 `LogWriter` 异步任务，接收文本块（bounded channel，容量 4 MiB 字节/1024 块，先到为准）；块在写入任务中清洗/加前缀/编码/写入 BufWriter（默认每 500ms 或 64KiB flush）；**绝不阻塞** PTY 读取、ShadowTerminal、输出事件、capture 或其他会话；队列满时丢弃该块并累计丢弃字节数，写一行标记 `[RShell 日志丢弃 N 字节：写入速度不足]\n`（清洗后按日志格式）并 `notify { kind:"log_error", session_id, code:"LOG_OVERFLOW" }`；写入失败（磁盘满/权限/路径变成目录/被删除句柄失效等）：停止该会话日志任务，关闭文件，发 `notify { kind:"log_error", session_id, code:"LOG_WRITE_FAILED", message }` 与 `log.status(active=false, error)`，GUI toast/状态栏警告；会话终端继续正常运行（TOOL-08）；失败不自动重试（用户可手动再次开启，重新解析路径并按最新配置打开文件）。进程退出/会话关闭：flush + 关闭前后顺序；daemon 崩溃可能丢失最多缓冲未 flush 内容（可接受，文档说明）。
  - 日志文件路径打开入口：`logs.session_status { session_id }` 返回 `{ active, path?, error?, bytes_written }`（GUI 状态栏/右键“打开日志文件夹”：Tauri 调用系统文件管理器打开目录，daemon 返回路径由前端校验/仅打开父目录）。
- 协议：
  - `logs.session_toggle { session_id, enabled }` → `{ active }`（GUI 仅 owner 用户会话可实际切换；CLI 经 owner 校验后对自有 Agent 会话返回 `LOGGING_NOT_SUPPORTED`；已结束会话 `SESSION_NOT_FOUND`；开启时若有效配置非法/路径不可创建返回错误 `LOG_OPEN_FAILED` 但会话不中断，也不断开会话）；
  - `logs.session_status { session_id }` → 状态（GUI 仅 owner 用户会话；CLI 查询自有 Agent 会话返回 `LOGGING_NOT_SUPPORTED`，不可查询用户会话）；
  - 全局/会话级配置走 `config.settings.get/set`（`logging.*` 白名单）与 `config.profile.update`（`logging` 字段校验），保存时 daemon 校验模板变量/编码/模式/目录/时间戳枚举，广播 `config.changed`；日志任务启动时读取并快照当前有效配置，运行中配置变更不影响活动日志任务（GUI 提示重启日志生效），停止后重新开启读取最新配置。 
- 测试：SSH 用户会话与本地会话日志开启/关闭/会话内切换；全局开关+profile override（inherit/on/off 组合）；Agent 会话（SSH/本地）即使全局开启也不生成日志且 toggle 被拒；日志内容包含所有输出（含中文编码 GBK/UTF-8 会话、彩色输出剥离 ANSI 后文本一致），时间戳前缀每行格式正确；换行清洗与 capture 对照；模板变量展开（`${session}/${host}/${date}/${time}/${datetime}/${session_id}`、子目录、非法字符替换、保留名、未知变量拒绝、目录穿越拒绝）；追加/覆盖/同会话重新开启不重复截断；重启后 append 可继续追加到同文件（新会话用时间模板跨秒唯一；固定名模板 append 继续）；编码输出 UTF-8/GBK/UTF-16LE 回读一致；多会话模板冲突自动 `_2`；写失败（只读/无效路径/磁盘满模拟）→ 不中断会话、通知提示、status error；队列溢出模拟 → 丢弃标记+通知、会话正常；Agent 会话日志不存在；关闭会话/daemon 退出前 flush 内容完整；日志脱敏（无密码/控制序列/二进制 Zmodem 数据）；Zmodem 期间不写日志、结束后恢复。

---

## 11.8 协议操作汇总（补充 02 文档 §2.4.4）

- `quickcmd.*`：list/group.create/update/delete/reorder/create/update/delete/reorder（11.2.3）。
- `highlight.*`：list/create/update/delete/reorder（11.3.3）。
- `trigger.*`：list/create/update/delete/reorder（11.4.3）。
- `zmodem.accept/cancel`（11.5.5）；事件 `zmodem.prompt/progress/finished`（`notify` 不用于 Zmodem）。
- `logs.session_toggle/session_status`；事件 `log.status`；`notify` kind 仅 `trigger`/`log_error`/`log_warning`（payload 见本章）。
- `import.xshell`（11.6.2）。
- 权限：`quickcmd.*` / `highlight.*` / `trigger.*` / `import.xshell` 允许 GUI 主窗口与 CLI（经 `rshell api`）管理；`zmodem.*` GUI 需目标为当前连接拥有的用户 SSH 会话，CLI 仅限自有 Agent SSH 会话且校验 `transfer_id`；`logs.*` 仅 GUI 用户会话可实际写日志，CLI 调用自有 Agent 会话返回 `LOGGING_NOT_SUPPORTED`，不可访问用户会话；观察者拒绝；观察窗口前端不暴露发送/工具入口，协议层由 02 权限矩阵兜底。

---

## 11.9 需求覆盖对照

| 需求 | 设计位置 |
| --- | --- |
| TOOL-01 | 11.2：全局与按会话（profile）快速命令组/命令 CRUD、分组、排序；**固定渲染在会话窗口最底部（状态栏上方）的 Xshell 风格横向快速命令栏**（分组下拉+横向按钮+折叠/管理弹窗，非工具面板页签）；点击向当前活跃用户交互会话发送预设文本（含自动回车选项，走 `session.input` 编码/所有权）；观察窗口无栏、观察页签/非用户会话禁用；`quickcmd.*` 操作；持久化表 |
| TOOL-02 | 11.3：关键词/正则规则（Rust regex 线性时间）、前景/背景/加粗、全局/profile 作用域、启停/排序；仅显示层装饰（xterm.js + `src-tauri` 匹配命令），不改输出流/capture/日志、不破坏 ANSI/CJK；`highlight.*`；管理 UI |
| TOOL-03 | 11.4：关键词/正则匹配后动作（发送文本/界面通知/声音）、启用禁用、仅一次/每次、冷却防循环；仅用户交互会话匹配，Agent 会话不挂载触发引擎（只读永不发送）；触发发送走用户会话输入管线；`notify` 事件；`trigger.*` 管理 |
| TOOL-04 | 11.5：SSH 用户会话原始字节流检测 Zmodem（ZRQINIT 下载/ZRINIT 上传），进入旁路模式暂停终端解析/解码/日志/输入，rshell-zmodem 兼容 lrzsz `sz`/`rz` 多文件/取消/流式大文件，保存/上传选择与进度 UI，结束/失败/取消清理 `.part`、ZCAN、恢复终端并重置解码器；`zmodem.*` 操作/事件 |
| TOOL-07 | 11.6：目录/多 `.xsh` 批量导入、`.xsh` 解析适配层与映射表（连接/认证基础选项/终端/外观/代理等）、绝不破解/导入加密密码并提示重输凭据、源文件只读不修改、成功/警告/跳过/失败统计与原因报告、文件夹层级/重名处理；`import.xshell` 操作；样本夹具与黄金测试 |
| TOOL-08 | 11.7：仅用户会话（SSH/本地）日志；全局与 profile/会话级开关、会话内切换；目录/模板变量（`${session}`/`${date}`/`${time}` 等）/时间戳前缀/追加覆盖/编码设置；异步旁路写入不阻塞会话，失败/溢出提示且不中断；Agent 会话永不记录；重启 append 继续；`logs.*` 操作与事件 |
| TERM-04 / OBS-03 / NFR-02 | 11.1/11.5 Zmodem 二进制旁路不进入解码/capture/日志/观察；11.2/11.3/11.4 观察窗口无快速命令、规则仅用户会话、Agent 触发禁用；11.7 异步日志不阻塞终端（NFR-02） |

## 11.10 测试要点汇总

- **快速命令**：全局/profile 组与命令 CRUD/分组/排序持久化；点击向当前活跃用户 SSH 会话与本地会话发送文本+自动回车；活跃 Agent/观察页签禁用且不发送；观察窗口无快速命令栏；切换标签面板跟随；双窗口独立活跃标签；超长/超量拒绝；profile 删除级联。
- **高亮**：关键词/正则、大小写、前景/背景/加粗/无颜色组合、优先级重叠、启停/排序、全局与 profile 隔离；ANSI 彩色、CJK/宽字符、alt screen、回滚/滚动、搜索高亮共存；规则变化即时重绘；非法正则/颜色/超限拒绝；高亮前后 capture/日志/daemon 影子终端字节一致；200 规则×10k 行性能（节流/分帧/超时丢弃）。
- **触发**：提示词自动应答（非敏感文本）发送+回车；界面通知与声音动作；仅一次/每次；冷却防循环（自匹配回显）；启停/排序/作用域；Agent 会话（SSH/本地）匹配文本不触发任何动作；观察端无发送；非法正则/控制字符/动作数/超长拒绝；触发发送失败不影响会话输出；每会话每分钟上限保护；锁定期间通知/声音抑制、解锁不泄露；规则 send 文本明文保存的安全性提示/文档。
- **Zmodem**：真实 lrzsz `sz` 下载/`rz` 上传（单/多文件、二进制、空文件、100MB 内存恒定、含空格/Unicode/非法名/Windows 保留名、同名冲突覆盖/跳过/重命名）；GBK/UTF-8 会话传输后终端显示正常且可继续命令；取消/超时/断线清理 `.part` 并恢复终端（发 ZCAN 后远端 rz/sz 退出）；上传文件选择多选/移除/不可读文件错误；协议错误/CRC 重传/ZNAK 模拟；Zmodem 期间不进入终端/capture/日志/触发/输入被阻断；观察/本地/Agent 会话不检测；并发多会话传输互不影响；锁定期间协议等待与超时。
- **导入**：真实 Xshell `.xsh` 样本夹具映射断言（连接/认证基础/终端/外观/代理）；加密密码字段值完全不出现于 DB/日志/报告/CredMan；UTF-16/UTF-8/异常编码；不支持协议跳过、坏文件失败、缺少 Host/端口非法失败、重名后缀、文件夹层级保留、重名/报告统计准确；导入会话后连接时提示重输凭据/选密钥；源目录哈希导入前后不变；1000 文件批量性能与 daemon 响应性；单导入任务并发 `IMPORT_BUSY`。
- **日志**：用户 SSH/本地会话自动与手动开关；全局/profile 覆盖（inherit/on/off）；Agent 会话永不记录且 toggle 拒绝；内容与清洗规则匹配（ANSI 剥离、`\r\n`/`\r` 归一、时间戳前缀每行、空行处理）；中文编码回读一致；模板变量/子目录/非法字符/保留名/未知变量/目录穿越；追加/覆盖/同会话重开不重复截断；重启 append 续写；同路径多会话自动 `_2`；写失败/溢出提示且会话不中断；关闭/退出 flush 完整；Zmodem 期间暂停日志且结束后恢复；日志无密码/二进制/控制序列。