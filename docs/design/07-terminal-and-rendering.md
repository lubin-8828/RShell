# 07 终端引擎、渲染与输入

> 父文档：[DESIGN.md](../../DESIGN.md)
> 覆盖需求：TERM-01、TERM-02、TERM-03、TERM-04、TERM-05、TERM-06、TERM-07、TERM-08；支撑 AUTH-01、CLI-06、CLI-07、OBS-02、OBS-04、OBS-07、TOOL-04（二进制旁路）、GUI-05、GUI-06、NFR-01/02。
> 相关文档：[03 SSH 传输](./03-ssh-transport-auth-hostkeys.md)、[04 会话引擎](./04-session-engine.md)、[06 观察窗口](./06-agent-observer-window.md)、[08 主窗口与用户会话](./08-gui-shell-and-profiles.md)、[10 凭据与安全](./10-profiles-keys-credentials-lock.md)、[11 终端工具](./11-terminal-tools.md)

---

## 7.1 终端数据流与双引擎职责

RShell 对每个会话（SSH 用户会话、SSH Agent 会话、本地 ConPTY 会话）维护**两套终端引擎**，各自职责明确：

| 引擎 | 所在位置 | 职责 |
| --- | --- | --- |
| **影子终端** `ShadowTerminal` | `rshelld`（`rshell-terminal` crate，基于 `alacritty_terminal`） | 解析解码后的 UTF-8 终端流，维护屏幕网格、回滚历史、光标与终端模式；为 `capture`/`run` 输出提取、`wait.pattern` 文本、观察窗口快照、日志脱敏提供**权威文本状态** |
| **显示终端** | `rshell-gui` 前端（`@xterm/xterm`） | 用户会话终端与观察页签的像素级显示、本地滚动/复制/搜索、键盘/IME/鼠标输入（仅用户会话）、配色字体渲染；观察页签严格只读（06 文档） |

```
PTY/SSH 通道原始字节
  → [Zmodem 旁路检测（TOOL-04，见 11 文档）]          二进制传输期间不进入终端
  → 流式字符解码（会话编码：UTF-8/GBK/GB18030/…，TERM-04）
  → ShadowTerminal 解析（alacritty_terminal）
      → 权威网格/回滚/模式 → capture / snapshot / wait.pattern / 日志
  → 事件 seq（UTF-8 终端流，已剔除私有 OSC 6973）
      → GUI 用户终端 xterm（仅 owner=cli 的 Agent 会话走观察只读 xterm；用户会话由 GUI 直接渲染）
      → CLI --follow / 观察订阅
```

**为什么双引擎而不是只用一个**：

- daemon 不能依赖 GUI 连接存活来维护会话状态：CLI 的 `capture/wait/run` 与观察快照必须在无 GUI 时仍可工作（SRV-02、SRV-04），因此权威文本状态必须在 daemon 内。
- 显示层需要成熟的浏览器终端渲染器处理字体连字、选区、IME、滚动条、高 DPI、搜索高亮（TERM-01/05），xterm.js 是 Web/Tauri 生态事实标准；`alacritty_terminal` 是高性能 Rust 终端核心，适合 daemon 内无 UI 的网格解析。
- 两者**必须语义一致**：用同一终端语料（vttest 核心用例、vim/top/tmux 会话录制、CJK/ANSI 边界用例）做黄金测试，比较影子终端提取文本与 xterm.js 屏幕文本；差异视为缺陷修复；不确定的宽度/边界行为以测试语料为准并在 12 文档记录限制。

**编码原则**：daemon 在解码层把字节流转换为 UTF-8 Unicode 后同时驱动影子终端与所有订阅/捕获（TERM-04）；GUI xterm 永不接收原始字节做字符集猜测，始终接收 UTF-8 终端流。因此 GUI 显示与 CLI `capture` 天然使用同一解码结果。

---

## 7.2 显示终端：xterm.js 配置与功能（TERM-01）

### 7.2.1 依赖与集成

- `@xterm/xterm`（当前 v6.0.0 系列）+ 插件：`@xterm/addon-search`（已集成，用于观察窗口当前实现）；`@xterm/addon-fit`、`@xterm/addon-webgl`（可选渲染加速，失败回退内置 DOM）、`@xterm/addon-web-links`（仅用户会话可点击链接，经安全外部打开白名单，默认仅 http/https）在 M2 用户终端接入时安装。不加载 `@xterm/addon-unicode11`（其 peer 依赖要求 xterm 5.x，与当前 xterm 6 冲突）；宽度差异通过黄金测试校正。
- React 封装（`TerminalView` 用于用户会话，`ReadOnlyTerminal` 用于观察页签，见 06 文档）：组件挂载时创建 `Terminal` 实例并 `open(container)`，卸载时 `dispose()` 释放监听器与纹理；每个页签独立实例（保留各自滚动位置与搜索状态，切换页签不重建）。
- 终端实例只由 `SessionTerminalController` 驱动：所有写入 `write(utf8Stream)` 来自 daemon 的 `term.output` 或快照流；用户输入经控制器发送 `session.input`；`resize` 仅由用户终端 FitAddon 触发（7.6）。
- 可选 WebGL 渲染器：初始化失败/上下文丢失（`webglcontextlost`）时销毁 addon 并继续 DOM 渲染，不中断会话或丢数据；对观察窗口同样可用（只读）。

### 7.2.2 必须正确支持的终端能力（TERM-01）

xterm.js 默认解析器覆盖下列能力，逐项纳入验收语料（vttest 核心用例 + 录制会话）：

| 能力域 | 覆盖内容 | 验收场景 |
| --- | --- | --- |
| 颜色 | 16 色、256 色（`38;5;n`/`48;5;n`）、24-bit truecolor（`38;2;r;g;b`）、反显/暗色 | `ls --color`、`git diff`、真彩色脚本、vttest 颜色页 |
| SGR 属性 | 粗体、淡色、斜体、下划线（单/双/波浪线按 xterm 支持）、上划线、闪烁（可配置忽略）、反显、隐藏、删除线、重置 | 属性矩阵脚本、vim 语法高亮、tmux 状态栏 |
| 屏幕模式 | 主/替代屏幕（47/1047/1049）、清屏/插删行、滚动区域 DECSTBM、保存/恢复光标 | vim、top/htop、less、tmux |
| 光标 | 形状（块/下划线/竖线）、闪烁、可见性、DECSCUSR 改变形状、光标定位/制表/保存恢复 | vttest 光标页、vim 模式切换 |
| 鼠标与焦点 | 鼠标上报模式（1000/1002/1003/1005/1006/1015）、焦点事件（1004）；**仅用户会话发给远端** | vim mouse、htop 点击、观察页只读过滤（06） |
| 粘贴模式 | 括号粘贴（2004）；仅用户会话粘贴时生效 | vim 插入模式粘贴多行 |
| 字符宽度 | CJK 宽字符（W/F）、组合字符（零宽附加）、Emoji（宽度按 Unicode 11 表与终端协商）、区域指示符、制表符、制表符/边框线、零宽连接符 | 中文目录/Emoji/日本語混排、`vim` 中文、宽字符覆盖重绘 |
| 控制字符/序列 | CR/LF/BS/TAB、OSC 0/2 标题、OSC 7（shell 集成见 04）、OSC 52 忽略（10 安全）、私有 OSC 6973 由 daemon 消费不下发、设备属性查询由 xterm 自身答复（仅用户会话） | 终端测试脚本、`printf` 各类转义 |

- 使用 xterm.js 6 内置宽度表（不加载外部 Unicode11 插件）；CJK/Emoji 等宽度差异纳入黄金测试，发现偏差时在渲染前按 daemon 影子终端的宽度计算做校正。
- xterm 主题：构造 `ITheme`（见 7.7），初始与动态切换时 `terminal.options.theme = theme` 并重绘。
- 窗口标题：解析 OSC 0/2 更新页签副标题/tooltip（不改变会话名/文件配置）；会话关闭恢复。
- 观察页签的输入模式过滤、`disableStdin`、OSC 52 处理见 06 第 6.3.2/6.5 节；用户会话允许 OSC 52 写入剪贴板只在开启安全策略允许时生效（默认**禁用**，10 文档）。

### 7.2.3 回滚与搜索（TERM-02）

- 回滚行数：按会话配置 `scrollback`（默认 **10000**，`0` 表示禁用回滚；上限 100000，下限 0）。daemon 的 ShadowTerminal 与 GUI xterm 使用同一设置：创建会话时随参数下发；`scrollback=0` 时两者都不保留历史（capture/rollback 搜索仅当前屏幕）。
- 本地搜索（用户会话与观察页签共用搜索组件）：Ctrl+F 或菜单/工具栏打开搜索栏（位于终端区域顶部浮层，不改变终端行列）；输入即时查找并高亮所有匹配、当前匹配用不同样式；`Enter` 下一个、`Shift+Enter` 上一个、`Esc` 关闭并清除高亮；选项：区分大小写、全词匹配、正则（非法正则输入框提示且不执行）。使用 `@xterm/addon-search` `SearchAddon`；搜索范围包含回滚缓冲与当前屏幕；结果定位滚动视口到匹配行；单个匹配最大长度/高亮数量由 addon 限制（默认高亮上限 1000，超出仅保留当前匹配高亮，防止大缓冲卡顿）。
- “清空缓冲”动作（用户会话右键菜单/菜单/命令面板）：清空 GUI 本地回滚 + 发送 `session.clear_scrollback` 让 daemon 清空该会话影子终端的回滚历史（保留当前屏幕、alt screen、光标与模式，不改变 PTY、不产生输出、不影响日志文件已有内容）。观察页签不提供清空缓冲入口（06 文档只保留本地复制/搜索/滚动）；Agent 会话的滚动缓冲由 CLI `capture --scope` 读取，无 CLI 清空命令（超 TTL/kill 即丢，SRV-04）。
- 搜索性能：xterm 本地缓冲上限 10000 行典型文本搜索 <50ms；大粘贴行（单行 >1MB）不截断参与搜索，由搜索 addon 处理；搜索纯本地，不阻塞 IPC。

---

## 7.3 影子终端（TERM-07）

### 7.3.1 模型与实现

- 位置：`rshell-terminal` crate；每会话一个 `ShadowTerminal`，包装 `alacritty_terminal::term::Term` + `vte` 解析器（使用 alacritty_terminal 的 `Processor` 驱动）。
- 配置：`scrollback = 会话配置`（默认 10000 行，0 关闭）；列行数为会话当前 PTY 尺寸；term 的 `Config` 默认光标样式等仅用于状态。
- 状态：完整网格（每格字符 + 宽字符占位 + `CellAttributes`：前景/背景/`Flags` 粗体等/下划线色）、光标（位置/隐藏/形状）、回滚历史（`history_size` 行，环形/动态网格由 alacritty_terminal 管理）、终端模式（alt screen、app cursor keys、bracketed paste、mouse modes、insert mode、linefeed/newline mode、origin mode、wrap 等）。
- 输入：仅处理已解码 UTF-8 终端流（含 ANSI/VT 序列）；不负责键盘输入映射、不回复终端设备查询（DA/DSR 等查询原样转发给 GUI xterm，由 xterm 生成应答经用户输入链路发回 PTY；daemon 影子终端解析到这些查询时无副作用）。私有 OSC 6973（ShellTracker 标记）在与本文档管线汇合前由 daemon 提取消费，不进入影子终端、不下发。
- 异常韧性：解析器对任意字节序列不 panic（`vte` 保证）；非法 UTF-8 已由解码层替换；超长 OSC/DCS 序列由 vte 与解析状态机上限保护（最大 1 MiB，超限丢弃该序列直至终止符）；网格尺寸限制 1..=1000 列行；内存由 scrollback 行数 × 列数 × 单元格大小界定（默认 10000×120 约数十 MiB 量级上限，受会话并发总数上限约束，NFR-02）。

### 7.3.2 对外能力

| 能力 | 接口 | 说明 |
| --- | --- | --- |
| 屏幕/回滚文本提取 | `screen_text(scope)` / `text_range(marker)` | `capture`、`run` 输出提取、`wait.pattern` 窗口来源；纯文本提取规则见 04 第 4.5.3/4.5.4 节（宽字符只输出一次、组合字符附加、行尾空白裁剪、CR 覆盖、alt screen 处理） |
| ANSI 快照序列化 | `serialize_snapshot(include_scrollback)` | 观察窗口/日志回放所需的 ANSI 还原流（06 第 6.4.2 节）；保留 SGR、光标、显示模式；不包含输入模式与私有标记 |
| 光标/尺寸/模式读取 | `cursor()`、`size()`、`modes()` | 快照元数据、ShellTracker 提示符位置启发式（04 第 4.4 节）、`status` 展示 |
| PTY 尺寸变更 | `resize(cols, rows)` | 由会话引擎在 `session.resize`/GUI 用户 resize 时同步调用，alacritty_terminal 重排/重流；随后产生 `term.resized` 事件 |
| 清空回滚 | `clear_scrollback()` | 用户会话清空缓冲动作（`session.clear_scrollback`）；不清屏幕 |
| 重置编码后状态 | `reset_parser_state()` | 运行时切换编码时重置流式解码器（影子终端保留已解码内容，不重建） |

- **一致性保证**：所有文本输出（capture/snapshot/wait/run 清理后输出）全部源自同一 ShadowTerminal 快照/网格，避免“GUI 看到但 capture 看不到”或反过来的分叉；快照与 capture 在同一 `seq` 点的文本一致性作为集成测试不变式（06 第 6.4.2 节）。

### 7.3.3 与 xterm.js 的一致性策略

- 固定语料回归（按需引入夹具）：计划在 `tests/fixtures/term/` 存放终端序列脚本与期望屏幕（纯文本 + 属性摘要），daemon 影子终端与 headless xterm.js（Node 测试环境）分别渲染并比对；当前仓库未内置该目录，vttest 核心用例（光标移动、滚动区域、alt screen、颜色、字符集、宽字符、制表/换行）以外部/手工冒烟验证并记录。
- 典型应用冒烟：在测试 SSH 服务器上运行 `vim`（打开含中文+语法高亮文件并翻页）、`top`/`htop`（若可用）、`tmux`（分屏+状态栏）、`less`、彩色 `ls`、`git diff`；对比截图/文本提取与 xterm 屏幕（xterm `buffer.active` 文本）无错位/无缺行。
- 已知差异管理：xterm 与 alacritty 对极少数边缘序列（如某些 DEC private 模式、超宽 Emoji 宽度、模糊宽字符）处理可能不同；以清单方式记录在 `docs/design/12` 的已知限制，不阻塞验收的核心场景以 7.2.2 列表为准。

---

## 7.4 字符编码（TERM-04）

### 7.4.1 支持集合与设置

- 会话级 `encoding`，默认 `UTF-8`；可选：`UTF-8`、`GBK`、`GB18030`、`GB2312`（按 GBK 兼容处理）、`Big5`、`Shift_JIS`、`UTF-16LE`。配置文件/会话属性“终端/编码”选择；clap/协议接受规范名（大小写不敏感，别名 `cp936`→GBK、`utf8`→UTF-8）。
- 本地 ConPTY 会话固定 UTF-8（ConPTY 输出 UTF-8 终端流），GUI 中编码选项禁用；SSH 会话按配置生效。
- 实现：`encoding_rs` crate 在 daemon 解码层做流式解码（`Decoder` 保留跨 chunk 状态，处理多字节字符被 chunk 边界截断的情况）；UTF-16LE 处理 BOM（存在则跳过 BOM；无 BOM 按 LE 解码，孤立代理项替换 U+FFFD）；每会话解码器独占，随会话销毁释放；非法字节序列 → U+FFFD，不中断流。
- 控制字符（C0/C1、ESC 序列字节）不被字符集转换破坏：ANSI 转义序列本身是 ASCII 字节，解码器对 ESC 引导序列的 ASCII 部分保持单字节；对 GBK 等双字节编码中第二字节落在 0x40–0xFE 的字节由解码器正确成对消费，不会误判为 ESC（ESC=0x1B 不在 GBK 次字节范围）。UTF-16LE 输入中的 ESC 以 2 字节序列正确处理（终端内容流中 ESC 由解码后的 Unicode 转 UTF-8 输出给 xterm）。
- 会话输出路径：原始 PTY 字节 → 解码器 → UTF-8 流 → ShadowTerminal + `term.output` 事件（GUI xterm 与 CLI follow 接收到的已是 UTF-8，xterm 不做二次编码猜测）；因此 GUI 显示与 CLI capture 使用同一解码结果（TERM-04 验收）。
- 输入路径：用户输入（GUI 键入/粘贴）从 UTF-16/UTF-8 字符串按会话编码编码为字节后写入 PTY（`encoding_rs::Encoder`）；目标编码无法表示的字符以 `?` 发送，并在 GUI 本地显示一次性提示（不弹模态框）；控制键字节（Ctrl-C 0x03 等）按 ASCII 原样发送，不受编码影响。CLI `send` 文本默认按会话编码编码后发送，`--raw` 未列为需求可不提供；UTF-8 会话原样。

### 7.4.2 运行时切换与二进制旁路

- 会话属性修改编码（连接建立前）或运行时 `session.set_encoding { encoding }`（GUI 用户会话控制器、CLI 控制器对 Agent 会话，权限见 02 矩阵）：daemon 切换解码器、重置流式状态、向订阅者广播 `term.encoding`（观察端仅更新状态，不转码已有画面）；已显示内容保持原样，之后到达的字节按新编码解码；ShadowTerminal 继续累积解码后的 Unicode，capture 与 GUI 一致。
- Zmodem/二进制传输（TOOL-04，11 文档）：检测到 Zmodem 协商后，原始 PTY 字节流进入二进制传输通道，**绕过**字符解码、ShadowTerminal、终端输出事件与日志；传输结束恢复终端管线时重置解码器状态，避免半截多字节残留；传输期间的二进制内容不进入 capture/观察窗口/日志（符合 TERM-04 “Zmodem 等二进制传输绕过编码解码”）。
- 测试：构造 GBK/GB18030/GB2312/Big5/Shift_JIS/UTF-16LE 中文/日文/英文混合输出，在 chunk 任意边界切分喂入解码器；断言 ShadowTerminal 提取文本与预期 Unicode 一致、GUI 收到的 `term.output` 已是正确 UTF-8；`stty` 输出等 ASCII 控制流正常；GBK 双字节次字节 0x5C 等不与转义混淆。

---

## 7.5 键盘、输入法、剪贴板与粘贴保护（TERM-05）

### 7.5.1 输入路径与 IME

- 用户终端 `terminal.onData(data)` → `SessionTerminalController::sendInput(data)` → IPC `session.input { target, data, encoding: "utf8" }`；daemon 按会话编码转码后写入 PTY/SSH 通道（7.4）。用户终端不直接操作会话，所有输入经 daemon 权限校验（02 矩阵）。
- 中文 IME：依赖 xterm.js 隐藏 textarea 的 `compositionstart/compositionupdate/compositionend` 组合输入；不拦截合成事件；输入法候选窗随光标定位（`compositionView`）；组合期间按 Enter/方向键用于候选确认时不得发送到远端；`compositionend` 后提交的字符串经 `onData` 发送。Windows WebView2（Tauri）下验证微软拼音/搜狗拼音输入中文到 `bash`/`vim` 插入模式。观察页签拦截所有 composition 输入（06）。
- 默认按键编码遵循 xterm.js：方向键/Home/End/PgUp/PgDn/Insert/Delete/F1–F12 使用 VT 序列并随应用光标键模式（DECCKM）切换；Alt 作为 Meta 前缀；Ctrl+字母发送 0x01–0x1A 控制字节；Ctrl+Space NUL；Backspace 默认 DEL（0x7F）可配置为 BS（0x08）；Enter 发送 CR（0x0D）；Tab 0x09；AltGr 组合按文本输入处理。
- 可配置按键映射（TERM-05）：配置模型（全局默认 + 会话覆盖，GUI 设置/会话属性中编辑，校验后持久化）：

```json
{
  "bindings": [
    { "key": "F2", "modifiers": ["shift"], "action": { "type": "sendText", "text": "\\u001b[12~" } },
    { "key": "c", "modifiers": ["ctrl", "shift"], "action": { "type": "copy" } },
    { "key": "v", "modifiers": ["ctrl", "shift"], "action": { "type": "paste" } },
    { "key": "f", "modifiers": ["ctrl"], "action": { "type": "search" } }
  ]
}
```

  - `action.type`：`sendText`（支持 `\uXXXX`/`\xNN` 转义，按会话编码发送）、`copy`、`paste`、`search`、`menu`（右键上下文）、`copyAndClearSelection`、`none`（吞掉）。`key` 使用 `KeyboardEvent.key` 规范名（大小写不敏感，` ` 空格/`tab`/`f1`…）；`modifiers` 子集 `ctrl/shift/alt/meta`（精确匹配）；会话级绑定按 `(key,modifiers)` 覆盖全局，重复定义后者覆盖前者。
  - 匹配在 `attachCustomKeyEventHandler` 中优先于默认 Xshell 风格行为；命中本地动作（copy/paste/search/menu）不向远端发送；`sendText` 阻止默认并发送指定文本；未命中的按键交回 xterm 默认处理。复制/粘贴/搜索默认快捷键见 7.5.2，确保无需配置即可使用。观察页签不加载用户按键映射（06）。
- 配置界面：设置页提供按键映射表（添加/编辑/删除/恢复默认/冲突提示），也允许导入导出 JSON；配置持久化到 `config.db` 的 `settings`（全局）与 profile 字段（会话）。

### 7.5.2 剪贴板与粘贴保护

- **选中即复制**：鼠标拖选/双击/三击选择后，选区变化（防抖 100ms）自动将选区文本写入系统剪贴板（Tauri clipboard 插件，保留换行，不附加 ANSI），不弹出复制按钮/提示；工具栏不提供“复制”按钮。`Ctrl+C`（有选区时）、`Ctrl+Shift+C`、`Ctrl+Insert` 仍可复制；有选区时按 Ctrl+C 不发送 SIGINT；无选区时按 Ctrl+C 发送 0x03 中断（同 Xshell/终端习惯，可在按键映射改用 `sendText`/`copy` 覆盖）。观察页签同样支持选中自动复制（只读本地操作）。
- **粘贴**：`Ctrl+V`、`Ctrl+Shift+V`、`Shift+Insert`、**在终端区右键单击（默认 behavior=`copy_paste`）自动读取系统剪贴板并粘贴**；工具栏不提供“粘贴”按钮。主窗口统一拦截这些粘贴入口并走同一 `pasteToActive` 流程（通过 Tauri clipboard 插件读取剪贴板，需 `clipboard-manager:allow-read-text` 能力，再调用 `terminal.paste(text)`）；`\n` 规范化为 `\r`，由 xterm.js 处理换行转换与括号粘贴包裹（远端 2004 时自动包裹 `ESC[200~...ESC[201~`）；不发送 UTF-16 代理项；本地 ConPTY 同样适用。若系统/辅助功能触发原生 `paste` 事件，也按当前终端状态走同一提示流程；观察页签完全无粘贴入口（06）。
- **粘贴保护**：默认对包含多行（文本中 `\n` 数量 ≥1）的粘贴弹出确认对话框（显示将粘贴的行数，按钮“粘贴”/“取消”）；设置项 `terminal.paste_multiline_confirm` 默认开启，可关闭以直接粘贴多行；确认后调用 `TabTerminal.pasteText`（内部聚焦终端并绕过模态框焦点守卫后调用 xterm `terminal.paste`，避免确认后焦点仍在弹窗导致输入被丢弃）。单行文本直接粘贴，不弹确认。所有粘贴入口（`Ctrl+V`/`Ctrl+Shift+V`/`Shift+Insert`/右键）行为一致。观察页签完全无粘贴入口（06）。
- **粘贴反馈**：每次实际粘贴（所有粘贴入口）后，在主窗口最下方状态栏右侧显示“已粘贴 N 个字符”（N 按 Unicode 码点计数，包含换行/空格；英文界面显示“Pasted N characters”），2 秒后自动消失；连续粘贴立即覆盖上一次提示并重置 2 秒计时；多行粘贴在确认后提示，取消不提示；不写入日志、不持久化。
- **右键行为**：默认 `terminal.rightClick = "copy_paste"`：在终端区右键单击直接粘贴系统剪贴板（仍受粘贴保护与多行确认），不再执行“有选区则复制”；可选设置 `menu`（上下文菜单含复制/粘贴/全选/查找/清空缓冲/重置终端尺寸）、`paste`（直接粘贴，受粘贴保护）；观察页签右键仅本地复制/搜索/滚动，不粘贴。
- **操作安全**：粘贴内容不写日志；剪贴板读取仅用户在终端内显式触发；从远程 OSC 52 写剪贴板默认禁用（10 文档）；外部链接仅允许 http/https 且需用户显式点击（`Ctrl+Click` 或确认），不自动打开。
- 测试：IME 中文输入到 bash/vim；拖选文本后剪贴板自动更新；工具栏无复制/粘贴按钮；右键终端区自动粘贴、多行粘贴弹保护确认后括号粘贴包裹、单行粘贴不弹；`Ctrl+V`、`Ctrl+Shift+V`、`Shift+Insert`、右键四个入口均走统一粘贴流程并受多行确认保护；粘贴后底部状态栏显示“已粘贴 N 个字符”并在 2 秒后消失，连续粘贴覆盖前一次提示并重置计时；无选区 Ctrl+C 中断 `sleep`；自定义按键映射生效/冲突覆盖；GBK 会话中文输入编码正确（回显中文）。

---

### 7.5.3 多会话同步输入与批量发送（GUI-08）

- **同步输入（持续广播）**：主窗口工具栏提供“同步输入”开关与“同步目标”选择（仅列出已连接用户会话页签，不含观察窗口、错误页签与 Agent 会话）。开启后，当前活跃会话的每次键盘输入与粘贴先发送给来源会话一次，再按目标集合广播到所有其它已选会话；来源会话不重复接收。广播在 `onData` 出口统一执行（键盘输入、IME 提交、`terminal.paste` 均经同一路径），写入每个目标会话时按各自编码发送；若同步目标包含当前页签则自动跳过以避免重复。目标会话断线、关闭或变为非 connected 时自动从目标集合剔除；关闭同步开关后立即恢复单会话输入。
- **批量发送（一次性）**：工具栏“批量发送”弹窗可多选目标会话、填写文本并勾选“自动回车”（默认开启）；确认后一次性向所有选中会话发送文本（`\n` 规范化为 `\r`，自动回车时在末尾补 `\r`，已以 CR/LF 结尾不重复补），发送完成后不开启/不改变同步输入状态，后续键盘输入仍只进入当前活跃会话。批量发送复用 `session.input` 权限校验，不写日志。
- **状态与持久化**：同步开关/目标集合为窗口内临时交互状态（不写入配置）；页签关闭/会话断开时清理目标列表；无目标开启同步时保持单会话输入并在工具栏提示目标数为 0。

---

## 7.6 窗口尺寸同步（TERM-06）

- **用户会话**（GUI 主窗口）：
  - 创建会话前由 TerminalView 根据容器计算初始 `cols/rows`（FitAddon `proposeDimensions()`，最小 2×1 且限制 ≤1000），作为 `session.create` 的初始尺寸；空白/隐藏容器回退 120×30。
  - 容器尺寸变化（窗口缩放、分栏拖动、面板停靠、最大化/还原、DPI 变化）：`ResizeObserver` 触发，经 `requestAnimationFrame` 合并（≤1 次/帧），调用 FitAddon 更新 xterm cols/rows；若与当前会话尺寸不同，发送 `session.resize { cols, rows }`。隐藏页签（`display:none` 或零尺寸）跳过 fit，重新激活时再计算并发送差值。
  - daemon 收到用户会话 resize（校验 owner=创建它的 GUI 连接）→ 更新 ShadowTerminal（reflow）→ 更新 PTY：SSH 经 `window-change` 请求通知远端（触发 SIGWINCH），本地 ConPTY 调用 `ResizePseudoConsole`；随后更新会话记录并向订阅者发 `term.resized`。
  - 菜单“重置终端尺寸”强制重新 fit 并发送当前尺寸（用于布局异常恢复）。
  - 尺寸范围 2..=1000（协议 1..=1000；GUI 最小保护 2 列/1 行）；相同尺寸不重复发送；会话关闭后的变更忽略。
- **Agent 会话 / 观察页签**（TERM-06 第二句、OBS-04/07）：
  - 观察页签 xterm 网格固定为 daemon 会话的 `cols/rows`（`snapshot.begin`/`term.resized` 驱动）；窗口/分栏尺寸变化只改变本地 CSS 缩放/视口（06 第 6.5 节），**从不**调用 `session.resize`、从不改变 PTY 列行；daemon 不因观察订阅改变尺寸。
  - CLI `rshell resize` 是 Agent 会话尺寸的唯一 Agent 侧变更入口：daemon 更新 PTY 与 ShadowTerminal，发 `term.resized`，观察页签随之更新网格；`capture`/`run` 能在新尺寸下正确换行/提取。
- 测试：用户终端多窗口尺寸变化下远端 `stty size`/`tput cols` 与窗口一致（SIGWINCH 收到）；分屏/标签切换不产生错误尺寸；观察窗口任意调整/最大化/最小化后 `session.status` 的 cols/rows 不变、远端 `stty size` 不变；CLI resize 后观察网格与 `capture` 换行一致。

---

## 7.7 外观、配色与配置持久化（TERM-02/03）

- **字体与外观**（全局默认 + 会话覆盖，profile 字段）：
  - `fontFamily`（CSS 字体列表，默认 `Cascadia Mono, Consolas, "Microsoft YaHei Mono", monospace`）、`fontSize`（默认 14，范围 6–40）、`lineHeight`（默认 1.2，范围 0.8–2.0）、`fontWeight`/`fontWeightBold`（默认 normal/bold，可选数值 100–900）、`cursorStyle`（block/underline/bar）、`cursorBlink`（bool）、`letterSpacing`（可选）。
  - 变更即时生效：更新所有继承该作用域的已打开 xterm 实例的 `terminal.options`（字体/行高/光标变化后由 xterm 重排渲染并触发 FitAddon 重新计算用户终端尺寸；观察页签仅重绘，不发送 resize），持久化到配置库；会话级覆盖优先于全局，删除覆盖回落全局。连接中的会话与新会话均生效，不需要重连。
- **配色方案**（至少 6 套内置 + 自定义）：
  - 内置：`Solarized Dark`、`Solarized Light`、`Dracula`、`One Dark`、`Monokai`、`GitHub Light`、`Campbell`（Windows Terminal 默认，含 16 ANSI + 前景背景/光标/选区）；每套定义 16 个 ANSI 色 + `background/foreground/cursor/cursorAccent/selectionBackground`。
  - 自定义主题：GUI 设置页主题编辑器（取色器 + 十六进制输入，基于某内置主题复制修改），保存于 `config.db` 的 `themes` 表（id/name/colors JSON/builtin=0）；可重命名/删除（被引用时回退默认主题）。全局主题或会话覆盖主题变化即时 `terminal.options.theme` 更新，无需重连；观察窗口使用同一主题体系：观察页签始终使用应用全局终端主题，不读取 Agent 会话 profile 主题；用户会话按 profile/全局主题渲染。
- **持久化**：全局设置/主题/按键映射在 `%LOCALAPPDATA%\RShell\config.db` 的 `settings`/`themes` 表；会话覆盖在 profiles；读取在 daemon 启动时加载并提供给 GUI；GUI 窗口布局/字体即时预览写回。默认值内置为常量并在 12 文档配置清单列出。
- **i18n**：主题名/字体名产品名不翻译外，外观设置页与菜单文案全部 i18n（zh-CN/en-US）。

---

## 7.8 本地终端 ConPTY（TERM-08）

- **实现**：`rshell-pty` / `rshell-core::local` 使用 `portable-pty`（Windows ConPTY backend）创建伪控制台；启动器参数：

| 本地 Shell 类型 | 可执行文件与参数 | 说明 |
| --- | --- | --- |
| `powershell` | 优先 `pwsh.exe`（PowerShell 7，若安装），否则 `powershell.exe`；参数 `-NoLogo` | 自动探测顺序：`pwsh.exe`（PATH/Program Files）→ 系统 Windows PowerShell |
| `cmd` | `%ComSpec%` 或 `cmd.exe` | 默认 |
| `wsl` / `wsl:<distro>` | `wsl.exe [-d <distro>] [--cd <dir>]` | 未安装 WSL 时返回清晰错误 `LOCAL_SHELL_UNAVAILABLE`；distro 不存在由 wsl 报错并在会话结束原因/初始输出呈现 |
| `auto` | `powershell`（Windows 默认） | GUI-05 本地配置默认可选 powershell/cmd/wsl 发行版（枚举 `wsl -l -q`） |

- **启动**：`cwd` 为用户指定目录（校验存在，不存在报 `INVALID_ARGUMENT`；缺省 `%USERPROFILE%`）；环境变量继承 daemon 的用户环境并设置 `TERM=xterm-256color`、`COLORTERM=truecolor`（对 WSL/Unix shell 生效；Windows 控制台程序由 ConPTY 处理 VT）；初始尺寸 `cols/rows`（默认 120×30）。
- **I/O**：`portable-pty::PtyPair` 的 master reader/writer 是阻塞 I/O，在独立专用线程中读写；reader 线程把原始字节块经有界通道送入 tokio 会话事件循环（与 SSH 通道输出进入同一 `SessionActor` 管线）；writer 接收输入字节；关闭时先关闭 writer 再终止子进程。避免阻塞 tokio worker（NFR-02）。
- **进程生命周期**：子进程加入 Windows Job Object（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`），daemon/会话销毁时终止整个进程树（含 cmd 启动的子进程）；子进程退出由等待线程捕获退出码并产生会话结束事件（`reason=local_exit`, `exit_code`），与 SSH 会话结束走同一清理流程（04 第 4.2/4.7 节）；kill 会话等价的用户关闭 = 终止 Job → 关闭 PTY → 释放影子终端。
- **Resize**：`session.resize`/GUI fit → `portable-pty::PtySize` 调整 master（ConPTY ResizePseudoConsole）→ 触发应用重绘；同时更新 ShadowTerminal；读取循环不受影响。
- **本地输出过滤**：`OutputFilter`（cmd_mode）仅暂存可能是哨兵 `__RSHELL_START_`/`__RSHELL_DONE_` 前缀的尾部；非哨兵候选的文本（包括无换行的 PowerShell 提示符与输入回显）立即转发驱动影子终端，避免提示符被无限扣留。
- **共享能力**：本地会话与 SSH 会话共用 ShadowTerminal、xterm 渲染、搜索/主题/日志/快捷键/清屏/粘贴保护、标签页与托盘行为；编码固定 UTF-8（7.4.1）；不支持 SFTP/跳板/认证/日志脱敏证书等 SSH 专属能力（菜单对应项禁用）；用户会话由 GUI 连接拥有，GUI 退出关闭本地进程（02 第 2.6 节）；CLI `--local` 创建的是 Agent 本地会话（由 daemon 持有、观察窗口可见、可 CLI run/capture，04 第 4.9 节）。
- **测试**：GUI 新建 PowerShell/cmd 会话交互执行命令、CJK 输出、resize 后 `$Host.UI.RawUI.WindowSize`/`mode con` 生效；WSL 已安装环境启动 bash 并运行 `stty size`；kill/关标签/退出 GUI 后子进程与孙进程全部终止（任务管理器/Job 检查）；CLI `rshell new --local --shell powershell` 后 `run "1+1"` 输出与退出码正确；cmd 回退/错误提示清晰。

---

## 7.9 需求覆盖对照

| 需求 | 设计位置 |
| --- | --- |
| TERM-01 | 7.2 xterm.js 能力矩阵（颜色/SGR/alt screen/滚动区域/光标/鼠标/括号粘贴/焦点/宽字符）、7.3 双引擎一致性、7.9 测试语料 |
| TERM-02 | 7.2.3 回滚 0–100000（默认 10000）、Ctrl+F 搜索/上下/大小写/正则/高亮/定位、清空缓冲（本地+session.clear_scrollback）、7.3.2 |
| TERM-03 | 7.7 字体族/字号/行高/粗体/光标样式、7 套内置配色+自定义主题、全局/会话覆盖即时生效与持久化 |
| TERM-04 | 7.4 支持编码集合、流式解码、按会话设置、影子终端/GUI 同源一致、输入编码、运行时切换、Zmodem 二进制旁路 |
| TERM-05 | 7.5 IME 组合、可配置按键映射、Ctrl+C 选区复制/无选区中断、Ctrl+V 粘贴、粘贴保护、右键行为可配置 |
| GUI-08 | 7.5.3 多会话同步输入（持续广播、来源不重复、断线剔除）与一次性批量发送（可选自动回车） |
| TERM-06 | 7.6 用户会话 Fit/ResizeObserver→resize→window-change/ConPTY SIGWINCH；观察页签永不 resize（06 文档） |
| TERM-07 | 7.3 ShadowTerminal（屏幕+回滚+模式）、ANSI/宽字符/alt screen 处理、capture/快照/清空/重置编码接口、一致性测试 |
| TERM-08 | 7.8 ConPTY/portable-pty、PowerShell/cmd/WSL 启动器、JobObject、resize、编码、共享能力 |
| AUTH-01/CLI-06/07 | 7.1/7.3/7.6 PTY 通道与尺寸同步、7.5 输入/按键、7.2 渲染 |
| OBS-02/04/07 | 7.1 同源影子终端快照（06 第 6.4 节）、7.6 只读尺寸不变 |
| TOOL-04 | 7.4.2 Zmodem 二进制旁路（11 文档） |
| GUI-05 | 7.8 本地终端配置与启动（08 文档界面入口） |
| NFR-01/02 | 7.2.3/7.3.1 性能与内存边界、7.8 独立线程避免阻塞 tokio |

## 7.10 测试要点

- **终端解析一致性**：固定语料（SGR 16/256/truecolor、属性、alt screen、DECSTBM、光标、制表、换行/CR、CJK/组合/Emoji、宽字符覆盖）在 ShadowTerminal 与 headless xterm 上分别渲染，屏幕文本与属性摘要逐行比对；vttest 核心用例通过。
- **应用冒烟**：SSH 夹具上 vim 中文高亮文件翻页、top/htop 刷新、tmux 分屏、less 搜索、彩色输出；比对截图/文本提取；`capture` 与观察快照一致性（06 测试）。
- **编码**：GBK/GB18030/GB2312/Big5/Shift_JIS/UTF-16LE 固定中文/日文语料 + 随机 chunk 边界解码；GUI 与 capture 同一正确文本；GBK 输入中文回显；切换编码运行时不破坏后续流；非法字节替换不崩溃；Zmodem 二进制旁路不污染解析器/日志。
- **键盘/IME/剪贴板**：WebView2 下微软拼音输入中文到 bash/vim；选区复制粘贴、各粘贴入口（`Ctrl+V`/`Ctrl+Shift+V`/`Shift+Insert`/右键）统一流程、多行粘贴保护确认/取消、括号粘贴模式、粘贴后底部状态栏显示“已粘贴 N 个字符”2 秒消失且连续粘贴覆盖并重置计时、无选区 Ctrl+C 中断、按键映射自定义/冲突/恢复默认、右键三种模式；OSC 52 禁用。
- **同步输入/批量发送**：选中 2 个以上已连接会话开启同步，在活跃会话输入与粘贴，各目标收到相同字节且来源只收到一次；取消勾选/目标断线或关闭后不再接收；关闭同步后仅活跃会话接收；批量发送仅发送一次、自动回车 CR 处理正确、不开启同步；非 connected/观察页签不可选。
- **尺寸**：用户终端窗口/分栏缩放后远端 `stty size` 同步（SIGWINCH）；隐藏页签恢复、聚焦不误发；观察窗口调整（窗口、最大化、DPI、停靠）后 `session.status` cols/rows 及远端 `stty size` 完全不变；CLI resize 更新观察网格/capture 换行。
- **外观**：字体/行高/字号/光标样式即时生效与重启持久化；7 套内置主题切换与自定义主题编辑/删除/回退、会话覆盖；高 DPI 渲染无错位。
- **本地 ConPTY**：PowerShell 7/Windows PowerShell、cmd、WSL 启动与交互；resize 生效；JobObject 清理（关闭标签/kill/退出 GUI/daemon 停止无残留子进程）；`rshell new --local --shell` CLI 流程；WSL 缺失/WSL 不存在错误可读。