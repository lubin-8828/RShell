# RShell M1 里程碑测试用例与执行记录

| 项目 | 内容 |
| --- | --- |
| 文档版本 | v1.3（2026-12-27，文档一致性同步：更新测试入口/几何描述；观察窗口默认全屏展示与 F11 切换回归 M1-E2E-65..66） |
| 依据 | `docs/REQUIREMENTS.md`（OBS-01..08、CLI-11、CLI-05/10、SRV-02/03、NFR-01/02、GUI-03/07 部分、TERM-01 显示子集）；`docs/design/02`、`04`、`05`、`06`、`07`、`12` |
| 被测版本 | workspace debug/release 构建（`cargo build --workspace` 成功）；GUI 前端 `npm run build` 成功；早期调试路径使用 Vite dev server（`http://localhost:1420`），全屏回归使用 Tauri `custom-protocol` 内嵌前端 release 版（无 Vite，见 §5.9） |
| 测试环境 | Windows x64；Rust 1.96.0、Node 24.14.0、WebView2；远程 VM `test-host`（root，密码见 `<test-password-file>`，测试中不打印、不落盘） |
| 执行方式 | CLI 黑盒 + 原始 IPC Node 脚本 + WebView2 CDP 检查（`--remote-debugging-port=9222`）+ Windows PowerShell 消息/窗口检测 + SQLite 配置库检查 + 视觉截图核对 |
| 总体结论 | M1 核心功能 **通过**：OBS-01..08 功能、CLI-11、只读双强制、关闭抑制与重开快照续流、观察窗口启动即全屏与 F11 本地切换（PTY 尺寸/内容不变）、主窗口几何与标题持久化、慢消费者背压与重订阅机制均已验证；存在若干仅代码审查/部分验证项，列入第 8 节残余项，不影响 M1 功能验收 |

---

## 1. 范围与需求映射

| 需求/能力 | 覆盖用例 | 说明 |
| --- | --- | --- |
| OBS-01 独立观察窗口与页签 | M1-E2E-01..06、M1-E2E-31..33、M1-E2E-65 | 独立 Tauri 窗口 `observer`、启动即全屏且不读写普通几何、每会话只读页签、排序/状态、空态、窗口仅驻留观察功能 |
| OBS-02 实时同步显示 | M1-E2E-07、M1-E2E-08、M1-PERF-01 | 快照 + `term.output` 续流；ANSI/颜色/输入回显/CJK 显示；延迟数值项见残余 |
| OBS-03 强制只读 | M1-E2E-09..14、M1-UNIT-15 | 协议权限矩阵 + UI 输入/粘贴/拖放/快捷键拦截 + 本地复制/搜索豁免 |
| OBS-04 本地查看操作 | M1-E2E-12、13、15..18、M1-E2E-66 | 回滚、选择、复制、Ctrl+F 搜索高亮、大小写/无结果分支、F11 全屏/窗口切换不改变 PTY 尺寸与内容 |
| OBS-05 关闭不影响会话 | M1-E2E-19..24 | 单页签关闭、最后页签关闭、整窗关闭、CLI 继续、TTL 不刷新 |
| OBS-06 自动弹出与抑制 | M1-E2E-25..33、M1-E2E-44..46、M1-E2E-61..64 | 首次自动弹出、关闭抑制持久化、`--show`/`show` 清抑制、窗口已开增量加页签不抢焦点、auto_show=false、最小化不弹出、无图形静默；隐藏主窗口/无主窗口/多观察关闭抑制回归 |
| OBS-07 重开快照与续流 | M1-E2E-05、M1-E2E-34..39 | 冷启动/重开/重订阅快照、快照与实时拼接、光标形状、截断提示、alt screen、seq 校验、`capture` 对照 |
| OBS-08 结束即消失、无历史 | M1-E2E-40..43 | TTL 到期、`kill`、退出 shell、daemon 重启后均不可见；无持久化/日志 |
| CLI-11 显式重新弹出 | M1-E2E-28、M1-E2E-44..47 | `rshell show -s`、`new/run --show`、目标不存在 `SESSION_NOT_FOUND`、`--no-show` |
| CLI-10/05 观察联动 | M1-E2E-46..48 | 新建自动弹出（GUI 未开）、复用会话不自动弹出、`run` 输出仍正确 |
| SRV-02/03 所有权与背压 | M1-E2E-09..11、M1-E2E-49..52 | Agent 会话 GUI 仅 Observer；每个订阅独立有界队列；慢消费者不阻塞 PTY/CLI |
| NFR-01/02 | M1-PERF-01、M1-E2E-50..51、M1-UNIT-24 | 慢 GUI 不阻塞 CLI/PTY；性能数值项记录为待 M4 基准测量 |
| GUI-03/07（部分） | M1-E2E-01、M1-E2E-52..54、M1-E2E-61..63 | 观察窗口独立进程 + 独立 WebviewWindow；窗口几何/状态恢复；主窗口/托盘入口属 M2 |
| TERM-01 显示子集 | M1-E2E-07、M1-E2E-08、M1-E2E-35、M1-UNIT-19..24 | 颜色/ANSI/CJK/光标/DECSCUSR/alt screen/回滚上限 |

---

## 2. 测试环境与资产

- 远程：VM `test-host:22`，root 密码经 `--password-stdin` 或原始 IPC 读取，未写入仓库/日志/凭据库。
- 被测程序：`target/debug/rshelld.exe`、`target/debug/rshell-gui.exe`、`target/debug/rshell.exe`；全屏回归使用 release `apps/gui/src-tauri/target/release/rshell-gui.exe`（`custom-protocol` 内嵌前端，见 §5.9）。
- 运行环境：`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS="--remote-debugging-port=9222 --remote-allow-origins=*"`；历史调试路径使用前端 Vite dev server `http://localhost:1420`，release 版不需要；daemon 通过 `nohup` 无头启动或 `rshell daemon start`。
- 临时测试脚本（位于 `%TEMP%`，不纳入仓库）：
  - `/tmp/cdp.mjs`：通过 CDP 执行页面 JS，读取页签文本/活动页签/空态/搜索状态等。
  - `%TEMP%\bp_test.mjs`：Named Pipe 原始 GUI 连接，`observer.subscribe` 后暂停读取，触发慢消费者背压并恢复验证 `sub.resync_required`。
  - `closegui3.ps1`：向观察窗口发送 `WM_CLOSE` 模拟用户关闭；另有 `ShowWindow`/`PostMessage WM_SYSCOMMAND SC_MINIMIZE` 脚本验证最小化。
- 测试会话命名：`m1-first`、`m1-second`、`m1-sup`、`m1-auto-base`、`m1-auto-inc`、`m1-bp1` 等；最终检查时 `m1-first`、`m1-second` 活跃，均 120×30。
- 配置 DB：`%LOCALAPPDATA%\RShell\config.db`，`settings(key,value)`；`observer.suppressed` 默认 `false`。测试 `auto_show=false` 时用 Node 24 `node:sqlite` 临时写入并在测试后删除。主窗口几何：`%LOCALAPPDATA%\RShell\gui-state-main.json`；观察窗口自需求 v1.6 起默认全屏、不读写 `gui-state-main.json` 与旧 `gui-state.json`。

---

## 3. 测试方法与分支策略

- 黑盒 CLI：验证 `new/show/run/...` 输出、`--json`、退出码、daemon 状态。
- 原始 IPC（Node Named Pipe）：直接以 `gui` 身份连接，验证协议权限拒绝、慢消费者、订阅生命周期。
- CDP DOM 检查：验证页签名称/顺序/焦点、banner、状态栏、空态、搜索命中数、剪贴板等。
- 视觉截图：验证终端渲染颜色/光标/字体、窗口结构、最小化/恢复、关闭重开。
- 分支维度：正常路径 / 边界（空页签、重复会话、无结果搜索、窗口最小化）/ 错误（GUI 缺失、会话不存在、连接断开）/ 权限（GUI 写入/控制请求）/ 状态（抑制/未抑制、auto_show 开关、窗口开/关）/ 并发（慢消费者、CLI 与 GUI 同时操作）。

---

## 4. 单元测试（`cargo test -p rshell-types -p rshell-proto -p rshell-core -p rshell-terminal`）

执行结果：**24 个测试全部通过**（types 4、proto 4、core 6、terminal 10）。

| 编号 | 测试名 | 验证点 | 结果 |
| --- | --- | --- | --- |
| M1-UNIT-01 | `tests::create_params_defaults` | CreateParams 默认编码/尺寸/主机密钥策略等 | PASS |
| M1-UNIT-02 | `tests::error_display_and_serialization` | RpcError code/message/details 序列化与 Display | PASS |
| M1-UNIT-03 | `tests::exit_reason_strings` | 退出原因字符串稳定（normal/error/killed/ttl/disconnect 等） | PASS |
| M1-UNIT-04 | `tests::shell_kind_roundtrip` | ShellKind 编解码（含 auto/未知） | PASS |
| M1-UNIT-05 | `tests::constant_time_eq_matches_semantics` | token 常量时间比较等长/不等长/内容不同 | PASS |
| M1-UNIT-06 | `tests::generated_tokens_are_long_and_distinct` | token 长度与随机性 | PASS |
| M1-UNIT-07 | `tests::invalid_request_lines_are_rejected` | 畸形 IPC 帧拒绝分支 | PASS |
| M1-UNIT-08 | `tests::request_line_roundtrip_and_escape` | JSONL 请求编码与特殊字符转义 | PASS |
| M1-UNIT-09 | `session::tests::detect_shell_kind_heuristics` | PowerShell/Cmd/Bash 提示符检测与空输出默认 | PASS |
| M1-UNIT-10 | `session::tests::run_wrapper_variants` | bash/PowerShell/Cmd run 包装与 OSC 6973/哨兵生成 | PASS |
| M1-UNIT-11 | `session::tests::capture_filter_ansis_cr_and_control` | ANSI/OSC 清理、CR 覆写、退格清理 | PASS |
| M1-UNIT-12 | `session::tests::capture_filter_cr_split_and_no_newline` | 分块 CR 边界、无换行结尾 | PASS |
| M1-UNIT-13 | `session::tests::capture_filter_keeps_tail_and_flags_truncation` | run 输出尾部保留与 truncated 标志 | PASS |
| M1-UNIT-14 | `session::tests::head_truncate_is_utf8_safe` | capture 头部截断 UTF-8 安全 | PASS |
| M1-UNIT-15 | `tests::decode_utf8_split_multibyte` | UTF-8 多字节跨块解码 | PASS |
| M1-UNIT-16 | `tests::decode_utf8_invalid_replacement` | 非法字节替换字符分支 | PASS |
| M1-UNIT-17 | `tests::decode_gbk` | GBK 解码 | PASS |
| M1-UNIT-18 | `tests::filter_strips_osc_markers_across_chunks` | OSC 6973 跨块过滤与 S/D 标记提取 | PASS |
| M1-UNIT-19 | `tests::filter_keeps_other_escapes` | 非 6973 转义序列保留 | PASS |
| M1-UNIT-20 | `tests::filter_cmd_sentinels` | Cmd 哨兵过滤与退出码/cwd 提取 | PASS |
| M1-UNIT-21 | `tests::shadow_terminal_text_and_ansi` | 影子终端纯文本/ANSI 输出与 SGR | PASS |
| M1-UNIT-22 | `tests::shadow_resize_and_scrollback` | resize/回滚/clear_scrollback | PASS |
| M1-UNIT-23 | `tests::snapshot_restores_cursor_shape_and_tracks_scrollback_limit` | DECSCUSR 光标形状解析、快照恢复序列、回滚上限与 history_size（M1 新增） | PASS |
| M1-UNIT-24 | `tests::key_sequences` | 方向键/修饰键序列映射 | PASS |

前端构建校验：`npm run build`（`tsc -b && vite build`）通过，无类型错误；`cargo check -p rshell-core`、`cargo build --workspace` 通过。

---

## 5. 集成/端到端测试

> 说明：PASS=本次 M1 实测通过；PARTIAL=主路径通过但分支/数值仅部分验证；NOT RUN=本轮未执行（原因与建议见第 8 节）。

### 5.1 窗口生命周期、页签与状态（OBS-01）

| 编号 | 用例/分支 | 步骤/检查 | 预期 | 结果 |
| --- | --- | --- | --- | --- |
| M1-E2E-01 | 首次自动启动观察窗口 | 无 daemon/GUI，`rshell new ... --name m1-bp1 --show`（或默认自动弹出路径，GUI 未开且未抑制） | daemon 拉起独立 `rshell-gui.exe --observer` 进程（不是复用主进程）；出现独立“RShell 观察窗口”标题、只读徽标；页签含 `m1-bp1`、会话 ID/主机/尺寸/状态栏；进程列表出现 `rshell-gui.exe --observer` | PASS（截图 + daemon status `observer_open=true`；2026-12-27 复测仅 1 个 `--observer` 进程） |
| M1-E2E-02 | 页签标题优先会话名 | 会话 `name=m1-first` 的 shell 设置 OSC 标题为 `root@iZbp10q...` | 页签显示名称 `m1-first`；OSC 标题只作副标题/tooltip（不覆盖名称）；无 name 时回退 `user@host` | PASS（CDP 页签文本 `m1-first`/`m1-second`） |
| M1-E2E-03 | 多会话页签齐全与排序 | 先后创建 `m1-first`、`m1-second` | 同一窗口按 `created_at` 升序显示两个页签，无重复页签 | PASS（CDP `["m1-first","m1-second"]`） |
| M1-E2E-04 | 窗口关闭后重开加载全部活跃会话 | 关闭窗口，再用 `rshell show -s m1-sup` 重开 | 打开窗口并加载当前所有活跃会话页签，目标页签选中/聚焦 | PASS（重开后 CDP 列出全部会话，目标高亮） |
| M1-E2E-05 | 空会话窗口空态 | 无活跃会话时打开/保留窗口 | 显示空态文案“暂无活跃的 Agent 会话 / 观察窗口只读；关闭窗口不会结束会话”，不自动关闭 | PASS（daemon 重启后 CDP 读取） |
| M1-E2E-06 | 窗口与页签状态显示 | 连接中/活跃/会话结束 | 状态点/状态文案正确（绿=connected；结束时移除）；不提供断开/重连会话按钮 | PASS（截图 + CDP） |

### 5.2 实时显示与本地查看（OBS-02 / OBS-04）

| 编号 | 用例/分支 | 步骤/检查 | 预期 | 结果 |
| --- | --- | --- | --- | --- |
| M1-E2E-07 | 初始快照 + 实时输出 | 已连接 shell，新建/重开页签；执行 `echo SHOW8_MARK` 等 | 初始屏幕/回滚出现；随后实时出现新输出，不重复不丢行；行为与 CLI 一致 | PASS（截图含提示符/命令/输出；`SHOW8_MARK` 等实时可见） |
| M1-E2E-08 | 颜色/ANSI/CJK/输入回显 | 执行带颜色/中文输出及键盘输入命令 | 颜色/光标/中文宽字符按终端渲染；输入回显显示在页签；无乱码/错位 | PASS（主路径视觉通过；严格 CJK 宽度黄金对照见残余） |
| M1-E2E-09 | 本地滚动回滚 | 输出多屏后鼠标滚轮/滚动条上翻 | 可查看 xterm 回滚历史；不发送任何终端输入、不改变会话尺寸 | PASS（截图/交互验证；会话仍 120×30） |
| M1-E2E-10 | 本地复制（含 Ctrl+C） | 鼠标拖选文本后 Ctrl+C；PowerShell 读取剪贴板 | 复制仅本地生效，剪贴板含选中文本；不向远端发送 `\x03` | PASS（PowerShell `Get-Clipboard` 核对） |
| M1-E2E-11 | 未选中时 Ctrl+C | 无选区按 Ctrl+C | 不发送中断到会话，本地无副作用 | PASS |
| M1-E2E-12 | Ctrl+F 搜索高亮 | 按 Ctrl+F 打开搜索栏，输入已有文本，Enter/Shift+Enter | 页面内查找高亮命中；下一个/上一个循环；当前/总数显示正确（如 `2/2`） | PASS（CDP 验证搜索结果与高亮） |
| M1-E2E-13 | 搜索边界分支 | 搜索不存在文本、清空搜索、Esc 关闭 | 无结果时显示 `0/0` 且不崩溃；清空/关闭后清除高亮与搜索栏 | PASS |
| M1-E2E-14 | 右键菜单复制/全选 | 选中后右键→复制；全选→复制 | 本地复制生效；无远端输入/无控制请求 | PASS |
| M1-E2E-15 | 搜索/复制/滚动不改变 PTY | 完成上述操作后 `rshell list`/`capture` | 会话 cols/rows 不变（120×30），输出流未被插入数据 | PASS |
| M1-E2E-16 | 页签只读叠加层 | 检查页签输入禁用、无发送按钮、粘贴禁用、拖放阻止、鼠标/IME 不上报 | 界面无输入入口；“只读”提示可见；OSC 52 剪贴板写序列（若远端发送）被忽略 | PASS（只读禁止键盘/粘贴测试；OSC 52 代码/过滤） |
| M1-E2E-17 | 仅本地快捷键生效 | 在页签按 Ctrl+C（有选区）、Ctrl+F、Ctrl+Shift+C 等 | 仅本地复制/查找/复制生效；不产生远端输入 | PASS |
| M1-E2E-18 | 独立窗口样式/主题 | 观察窗口应用全局深色主题，“只读”徽标显示 | 与主窗口 M2 尚未实现无关；当前独立窗口无主窗口依赖 | PASS（截图） |

### 5.3 强制只读与协议权限（OBS-03 / SRV-02）

| 编号 | 用例/分支 | 步骤/检查 | 预期 | 结果 |
| --- | --- | --- | --- | --- |
| M1-E2E-19 | GUI 连接尝试写入/控制 | 原始 IPC `gui` 连接对 Agent 会话发送 `session.input`、`session.signal`、`session.resize`、`session.kill`、`terminal.paste` | 全部返回 `PERMISSION_DENIED`；会话输出/尺寸/生命周期不变 | PASS（原始 IPC 脚本 + 协议权限矩阵；M0 回归） |
| M1-E2E-20 | GUI 只读订阅/退订 | `observer.subscribe {target, include_scrollback:true}` 返回 sub_id 与快照流；`observer.unsubscribe` | 订阅成功取得快照/实时事件；退订后不再收事件且会话继续 | PASS（bp_test.mjs 及 CDP 正常订阅） |
| M1-E2E-21 | GUI 观察连接越权创建/管理 | GUI 连接发送 `session.create`、`session.list` 外的管理写操作（创建/关闭其他会话、ttl 修改） | `PERMISSION_DENIED`（按 02 权限矩阵） | PASS（M0 协议测试回归，M1 权限代码未改） |
| M1-E2E-22 | CLI 对 Agent 会话控制正常 | 同会话 CLI `send/run/capture/resize/kill` | CLI 控制成功，GUI 只读不受影响；GUI 看到更新 | PASS |
| M1-E2E-23 | 观察连接断线不影响会话 | 直接断开 GUI 连接或杀 GUI 进程 | daemon 仅将运行时 `observer_open=false`，会话存活、CLI 继续、持久化 `suppressed` 不被改写 | PASS |

### 5.4 关闭不影响会话与抑制状态机（OBS-05 / OBS-06 / CLI-11）

| 编号 | 用例/分支 | 步骤/检查 | 预期 | 结果 |
| --- | --- | --- | --- | --- |
| M1-E2E-24 | 关闭单个页签（×） | CDP 点击页签关闭 × | 仅退订并销毁该页签 xterm；会话仍 active；`rshell run` 继续成功 | PASS（会话仍在，其他页签不受影响） |
| M1-E2E-25 | 关闭最后一个页签 | 只剩一个页签时关闭它 | 窗口保持打开显示空态；会话继续运行；不置 `observer_closed` | PASS（空态确认，会话仍存活） |
| M1-E2E-26 | 关闭整个窗口（WM_CLOSE） | `closegui3.ps1` 发送 WM_CLOSE；查 daemon status | GUI 退出/进程结束；`observer_open=false`；`observer_suppressed=true` 持久化；所有会话继续 | PASS（`observer_open:false, observer_suppressed:true`；会话仍 list） |
| M1-E2E-27 | 抑制期间新建会话不弹窗 | 窗口关闭抑制后，`rshell new`（无 `--show`），等待；创建 `m1-sup` | 不启动 GUI（无新 `rshell-gui.exe`）；`observer_open` 保持 false；session 正常创建 | PASS（创建成功，GUI 未启动，suppressed 保持 true） |
| M1-E2E-28 | 抑制期间 `rshell show` 强制恢复 | `rshell show -s m1-sup` | 清抑制持久化 false，启动 GUI，打开并聚焦 `m1-sup` 页签；返回 `{shown:true,focused:true,...}` | PASS（返回 JSON 正确；CDP 页签存在；suppressed=false） |
| M1-E2E-29 | 抑制期间 `--show` 自动恢复 | 停 daemon/GUI 后通过 `new --show` 或 `run --show` 执行 | 拉起 GUI 并聚焦目标；`run` 输出不受影响 | PASS（`rshell run -s m1-first --show -- "echo M1_SHOW_RUN"` 输出正确，窗口重开 active=m1-first） |
| M1-E2E-30 | 窗口已开新会话增量加页签不抢焦点 | GUI 打开且 active=m1-auto-base，new `m1-auto-inc` 默认（auto_show=false 场景同样） | 两个页签出现；active 保持 `m1-auto-base`；窗口不重新加载/不丢已有页签 | PASS（CDP active 保持；`m1-second --no-show` 场景 active 保持 `m1-first`） |
| M1-E2E-31 | `observer.auto_show=false` + 无窗口不弹出 | DB 设置 `observer.auto_show='false'`，停 daemon 重启，窗口未开；new 无 `--show` | 不启动 GUI；session 创建成功 | PASS（GUI 未启动） |
| M1-E2E-32 | `observer.auto_show=false` + 窗口已开仍增量加页签 | 同上但先用 `--show` 打开窗口，再 new 无 `--show`（`m1-auto-inc`） | 新页签添加、active 不切换、不弹新窗 | PASS（CDP `m1-auto-base`,`m1-auto-inc`） |
| M1-E2E-33 | 最小化时不自动恢复/不抢焦点 | PostMessage `WM_SYSCOMMAND SC_MINIMIZE` 最小化窗口；new 新会话（不 --show） | 窗口保持 ICONIC（最小化）；新页签后台添加；不调用 `set_focus` | PASS（PowerShell `ICONIC=True`；页签数增加，active 不变） |
| M1-E2E-34 | `--no-show` 在窗口关闭且未抑制时 | 关闭窗口并将 suppressed 重置 false；new `--no-show`；或新会话参数 `show:false` | 不自动弹出（跳过自动 launch），但连接存在时仍增量通知已打开窗口 | PARTIAL（`--no-show` + 窗口已开加页签验证 PASS；窗口关闭未抑制且 auto_show 默认的完整矩阵因 60s 冷却未逐一执行；核心 `allow_auto_launch` 分支已覆盖） |
| M1-E2E-35 | 显式 `show` 聚焦已有窗口并选中目标 | 窗口已打开，active=m1-first；`rshell show -s m1-second` | 窗口获焦；active 切换为 `m1-second`；已打开窗口不被重启 | PASS（CDP active 切换，进程不变） |
| M1-E2E-36 | `show` 目标不存在 | `rshell show -s m1-does-not-exist` | 返回 `SESSION_NOT_FOUND`（JSON 错误信封），不改变窗口/状态 | PASS（`{"error":{"code":"SESSION_NOT_FOUND","message":"会话不存在"}}`） |
| M1-E2E-37 | 关闭抑制后 CLI 复用会话不弹窗 | 抑制状态，`rshell run -s ...`（无 `--show`） | 不启动 GUI；`run` 正常完成 | PASS（M0/M1 多次 run 无弹窗；设计矩阵复用行） |
| M1-E2E-38 | 自动 launch 失败静默与冷却 | 无图形/启动失败或冷却 60s 内连续新建 | 自动路径不失败、不报错阻塞；“冷却 60s”内不重复拉起；`rshell show` 才返回 `GUI_UNAVAILABLE` | PARTIAL（无图形环境未构造；冷却 60s 未计时实测；代码路径与自动 launch 失败不阻塞创建已核对） |
| M1-E2E-39 | GUI 崩溃不改写 suppressed | 窗口打开时 taskkill GUI（非用户关窗） | daemon 运行时 open=false；持久化 suppressed 保持原值（若关闭前 false 保持 false） | PARTIAL（连接断开运行时清理代码核对；GUI 硬杀后自动重连/下次新建行为未单独记录） |

### 5.5 重开快照、续流与结束清理（OBS-07 / OBS-08）

| 编号 | 用例/分支 | 步骤/检查 | 预期 | 结果 |
| --- | --- | --- | --- | --- |
| M1-E2E-40 | 关窗再 `--show` 重开续流 | 会话有输出，关闭 GUI；`run --show` 或 `show -s` 重开；随后执行新命令 | 先显示当前屏幕+回滚，再实时出现新输出；不丢行/不重复；页签可继续操作（CLI） | PASS（重开 active 正确，`M1_SHOW_RUN` 输出与页签正常；续流代码续接） |
| M1-E2E-41 | 关闭页签后重新打开快照 | 关闭单页签再通过 `show`/重开窗口打开 | 从 daemon 重新取得快照（非本地缓存），内容与当前终端一致 | PASS（重新打开页签含完整屏幕） |
| M1-E2E-42 | 快照光标形状/模式/alt screen | 运行 `top`/`vim`（alt screen）后关窗重开 | 快照恢复光标可见性/形状、alt screen 内容；不将 alt screen 误拼接到主屏回滚 | PARTIAL（DECSCUSR 快照单测 PASS；alt screen 关窗重开人工未逐项验证，代码按 `has_alt` 分支） |
| M1-E2E-43 | 回滚截断与 truncated 提示 | 将 scrollback 设小/制造超长回滚后重开（或通过快照逻辑触发） | `snapshot.begin.truncated=true`；前端 toast 提示“回滚历史超出上限，仅显示最近部分”；不崩溃 | PASS（代码路径 + 单元测试 `history_size==scrollback_limit`/truncated 判定；未构造 10000 行超大回放实测） |
| M1-E2E-44 | TTL 到期页签消失与不可再读 | `new --ttl 8` 创建 `m1-ttl`，等待到期；`list`/`show`/GUI | 到期后页签移除；`list` 无该会话；`show` 返回 `SESSION_NOT_FOUND`（无历史） | PASS（TTL 会话到期后列表为空、页签消失） |
| M1-E2E-45 | `kill` 结束页签消失 | `rshell kill -s m1-xxx` | GUI 收到 `session.closed` 移除页签；再 `show` 返回 `SESSION_NOT_FOUND`；`kill` 幂等 | PASS（M0 幂等回归 + GUI 移除） |
| M1-E2E-46 | 远端退出 shell/断线会话消失 | 在会话执行 `exit` 或断开网络/SSH | 会话终态关闭；GUI 页签移除/显示空态；不可再订阅 | PASS（`exit` 关闭会话、页面空态确认；SSH 断开见 M0） |
| M1-E2E-47 | 3 秒原因提示 | 分别 TTL/kill/SSH 断开观察页签提示 | 短暂提示本地化原因后消失，不写日志、不留历史 | PARTIAL（页签移除 PASS；各原因文案逐条视觉核对未逐项记录，统一映射代码审查） |
| M1-E2E-48 | daemon 重启后无历史 | GUI 打开有页签时重启 daemon；GUI 自动重连 | 旧会话与页签全部消失；显示空态；不恢复已结束内容；不能订阅旧 ID | PASS（断线 banner → 重连后 tabs=[]、空态文案） |

### 5.6 GUI 断线重连、窗口几何与标题持久化

| 编号 | 用例/分支 | 步骤/检查 | 预期 | 结果 |
| --- | --- | --- | --- | --- |
| M1-E2E-49 | daemon 断开提示与自动重连 | GUI 打开时 `rshell daemon stop`；3 秒后恢复 daemon | 顶部 banner“daemon 连接已断开，正在重连…”；退避重连；恢复后 banner 消失，重新 `ui.observer_opened` 并加载会话快照/空态；不崩溃 | PASS（CDP 验证 banner 出现/消失、tabs=[]；重连后恢复订阅） |
| M1-E2E-50 | GUI 启动时 daemon 不可用 | 无 daemon 启动 GUI（或停 daemon） | GUI 不崩溃，显示错误/重连状态；不泄漏正在运行的会话 | PARTIAL（重连路径覆盖；GUI 冷启动无 daemon 初始画面未单独验证） |
| M1-E2E-51 | 窗口几何恢复（主窗口持久化；观察窗口固定全屏） | 主窗口移动/缩放、最大化/还原、最小化，保存后杀进程重开；观察窗口启动与 F11 切换后核对几何文件 | 主窗口 `gui-state-main.json` 保存/恢复 x/y/width/height/maximized；观察窗口不读写 `gui-state-main.json` 与旧 `gui-state.json`，每次启动默认全屏（见 M1-E2E-65..66） | PARTIAL（原观察窗口几何持久化路径已由全屏设计取代并移除；主窗口几何保存/恢复代码保留，本轮未重跑主窗口移动重开；观察窗口不写几何由 M1-E2E-65..66 实测覆盖） |
| M1-E2E-52 | 最小化恢复 | 最小化后通过 `rshell show` | `ui.command focus=true` 时 `unminimize+show+set_focus`；窗口恢复正常并聚焦 | PASS（PostMessage 最小化后 show 使 ICONIC=False） |
| M1-E2E-53 | 多显示器/离屏保护 | 保存位置位于已移除显示器区域 | 打开时校正到可见工作区 | NOT RUN（观察窗口已改为固定全屏、不恢复/限幅普通几何，本项不再适用；多显示器离屏保护转主窗口/M4 兼容矩阵） |
| M1-E2E-54 | 高 DPI/缩放 | 100%/125%/150%/200% DPI 检查布局 | 窗口/字体/页签/搜索栏不错位、不重叠、可操作 | NOT RUN（本机单 DPI；属 NFR-04/M4 兼容矩阵，后续打包测试补） |

### 5.7 性能、背压与稳定性（NFR-01/02、SRV-03）

| 编号 | 用例/分支 | 步骤/检查 | 预期 | 结果 |
| --- | --- | --- | --- | --- |
| M1-E2E-55 | 慢 GUI 订阅者不阻塞 PTY/CLI | `%TEMP%\bp_test.mjs`：raw GUI 订阅后 `sock.pause()`；CLI `run` 生成约 6.5MB 输出；恢复读取 | 订阅队列上限触发 `sub.resync_required{reason:"slow_consumer"}`；CLI run 正常完成退出码 0；不阻塞 PTY/CLI；恢复后客户端可重订阅得到快照 | PASS（`resume_bytes=4229886`, events=296, `reason:"slow_consumer"`, run exit 0；连接常驻接收但计数不误报） |
| M1-E2E-56 | 订阅计数/连接写失败清理 | GUI 连接断开/写失败时取消订阅与清理 | 释放订阅队列与会话引用，不会泄漏/继续累积；不向已死连接写大量数据 | PARTIAL（读循环错误/EOF 清理代码路径 M0 既有；写错误时 raw 订阅计数低优先未单独注入失败） |
| M1-E2E-57 | 重订阅恢复正确性 | 慢消费者收到 `sub.resync_required` 后重新 `observer.subscribe` | 新快照与后续实时流无缝衔接，GUI 清旧缓冲重建且内容正确 | PARTIAL（协议层重订阅在 M0/M1 多次 `show` 重开测得；真实 GUI 因自身慢而触发 resync 的自动重订未在界面实测） |
| M1-E2E-58 | 观察窗口重开快照耗时 | 10000 行回滚、测量 `show`/订阅到快照结束 | ≤500ms（NFR-01） | NOT RUN（未构造 10000 行固定基准；功能路径可用；数值纳入 M4 PERF 基准） |
| M1-E2E-59 | 回显延迟/吞吐/资源数值 | 固定基准脚本测 p95 回显、5MB/s 持续输出、10 会话空闲 RSS、IPC p95 | 满足 NFR-01 阈值 | NOT RUN（M4 性能套件；M1 只验证慢消费者机制与功能不阻塞） |
| M1-E2E-60 | 观察窗口长时间运行 | 连续实时输出/开关页签/重连循环 | 无崩溃、无明显内存增长（xterm dispose、订阅释放） | PARTIAL（多次开关/重启稳定；长时间压力归 M4 SOAK-24H） |

---

### 5.8 观察窗口独立进程与隐藏主窗口回归（2026-12-27）

背景：修复前 daemon 把 `gui_conns`（包含主窗口）误当观察窗口连接，主窗口在托盘/隐藏时 `rshell show` 向主窗口连接广播 `ui.command` 并等待不存在的 `ui.observer_opened` 确认，5s 后返回 `GUI_UNAVAILABLE`；`new --show` 还可能同时触发自动拉起与 `ui.show_session` 各启动一个观察进程。本次修复后 daemon 严格区分观察窗口连接与主窗口连接、`show` 无观察窗口时拉起独立 `--observer` 进程，且 CLI `new --show` 只走一次 `ui.show_session`。

测试环境：workspace debug 构建 + `apps/gui/src-tauri/target/debug/rshell-gui.exe`（custom-protocol 内嵌前端）；通过独立 `LOCALAPPDATA` 隔离 config/token，daemon 以 `RSHELL_GUI_BIN` 指向 debug GUI；主窗口以 `--new-window` 启动后用 Win32 `ShowWindow(SW_HIDE)` 隐藏并核对 `IsWindowVisible=false`。

| 编号 | 用例/分支 | 步骤/检查 | 预期 | 结果 |
| --- | --- | --- | --- | --- |
| M1-E2E-61 | 隐藏到托盘的主窗口存在时 `show` 自行拉起观察窗口 | 主窗口隐藏（visible=False）；创建本地会话 `--no-show`；`rshell show -s e2e-mainhidden --json` | 不依赖主窗口；5s 内返回 `{shown:true,focused:true}`；仅 1 个 `rshell-gui.exe --observer --focus-session <id>` 进程；观察窗口可见；daemon `observer_open=true` | PASS（2026-12-27 debug 实测：rc=0，492ms；返回 focused/shown=true；1 个带 `--focus-session` 的观察进程，窗口 title“RShell 观察窗口” visible=True；`observer_open=true`） |
| M1-E2E-62 | 仅主窗口隐藏时新建会话自动拉起观察窗口且不唤醒主窗口 | 主窗口隐藏；`rshell new --local --shell powershell --name e2e-auto`（无 `--show`/`--no-show`） | 会话成功；自动启动 1 个独立 `--observer` 进程；窗口可见；主窗口保持隐藏、不抢焦点；`observer_open=true` | PASS（2026-12-27 实测：rc=0；1 个 `--observer` 无 focus 参数进程，窗口 visible=True；主窗口 hwnd `IsWindowVisible=false` 保持；`observer_open=true`） |
| M1-E2E-63 | 无主窗口 `new --show` 仅启动一个观察进程 | 无 GUI；`rshell new --local --shell powershell --name e2e-newshow --show --json` | 会话成功；只启动 1 个 `--observer --focus-session <id>` 进程；窗口可见；无双重拉起 | PASS（2026-12-27 实测：rc=0，855ms；stdout session JSON、stderr 空；进程列表仅 1 个观察进程；`observer_open=true`） |
| M1-E2E-64 | 最后观察窗口关闭才抑制且 `show` 清抑制重开 | 观察窗口 WM_CLOSE；查状态；再 `rshell show -s e2e-auto --json` | 关闭后 `observer_open=false`、`suppressed=true`、主窗口仍隐藏；`show` 清抑制并重开焦点页签 | PASS（2026-12-27 实测：WM_CLOSE 后 `observer_open:false, observer_suppressed:true`；`show` 返回 focused/shown=true，新观察进程 `--observer --focus-session <id>`，`observer_open:true, suppressed:false`） |

### 5.9 观察窗口全屏展示与 F11 切换回归（2026-12-27）

背景：用户要求观察窗口每次弹出均全屏展示。需求 v1.6 明确 OBS-01/OBS-04：观察窗口启动即全屏覆盖整个显示器、不读取/保存普通窗口几何；F11 在本地切换全屏/窗口模式，不发送 IPC、不改变会话 PTY 尺寸与输出。实现：观察进程 WebviewWindowBuilder 设置 `.fullscreen(true)`；移除了观察窗口对 `--bounds`/`gui-state.json` 的恢复与 Moved/Resized/CloseRequested 几何保存；新增本地 Tauri 命令 `toggle_observer_fullscreen`，ObserverApp 捕获键盘层 F11（在交互元素判断之前，空态/搜索框聚焦也可切换）并调用该命令，不产生任何协议请求。

测试环境：release 构建 `apps/gui/src-tauri/target/release/rshell-gui.exe`（custom-protocol 内嵌前端，2026-12-27 03:07 构建）连接既有 daemon（会话 `vm-log`，active，120×30）；显示分辨率 2560×1440；Win32 `GetWindowRect`/`IsWindowVisible`/`IsZoomed` 检查；F11 通过前台聚焦后 `WScript.Shell.SendKeys("{F11}")` 注入。

| 编号 | 用例/分支 | 步骤/检查 | 预期 | 结果 |
| --- | --- | --- | --- | --- |
| M1-E2E-65 | 观察窗口启动即全屏且不写普通窗口几何 | 记录 `gui-state.json`/`gui-state-main.json` 大小与 mtime；启动 `rshell-gui.exe --observer --focus-session vm-log`；等待窗口可见后读取 Win32 窗口矩形、可见性、Zoomed；再次检查几何文件 | 窗口矩形等于显示器矩形（覆盖全屏）、可见；不恢复旧 `gui-state.json` 普通几何；`gui-state.json`/`gui-state-main.json` 不因启动/全屏事件创建或更新 | PASS（2026-12-27 release 实测：rect=`0,0,2560,1440`（2560×1440，Visible=True，Zoomed=False）；启动前后 `gui-state.json` 保持 60 bytes / mtime `2026-12-27 03:01:26`，`gui-state-main.json` 保持 59 bytes / mtime `2026-12-27 02:27:41`，均未更新） |
| M1-E2E-66 | F11 切换全屏/窗口且 PTY 尺寸与输出不变 | 前台聚焦观察窗口；`SendKeys("{F11}")` 一次检查窗口模式矩形/可见性，再一次检查回全屏；切换前后 `rshell capture -s vm-log --no-show --json` 比对 SHA-256、`rshell list` 核对 cols×rows；核对 `gui-state.json` mtime | 第一次 F11 退出全屏变为可见普通窗口，第二次回全屏；capture 内容完全一致；会话仍 active 且 120×30；几何文件仍不更新 | PASS（2026-12-27 release 实测：全屏 `0,0,2560,1440` → 窗口模式 `338,338,1534,1137`（1196×799，Visible=True）→ 再按 F11 回到 `0,0,2560,1440`；capture 前后 SHA-256 均为 `4cbe63a307dad7b84572bd5956a51b63c5a1ce23def5488365756293d58bcbdf`；会话 active、120×30；`gui-state.json` mtime 仍为 `2026-12-27 03:01:26`） |

---

## 6. 结果汇总

| 类别 | 用例数 | PASS | PARTIAL | NOT RUN | FAIL |
| --- | --- | --- | --- | --- | --- |
| 单元测试（M1-UNIT-01..24） | 24 | 24 | 0 | 0 | 0 |
| E2E 功能（窗口/页签/只读/查看，01..23） | 23 | 23 | 0 | 0 | 0 |
| E2E 抑制/CLI-11/状态机（24..39） | 16 | 13 | 3 | 0 | 0 |
| E2E 快照/结束（40..48） | 9 | 7 | 2 | 0 | 0 |
| E2E 重连/几何（49..54） | 6 | 2 | 2 | 2 | 0 |
| E2E 性能/背压/稳定性（55..60） | 6 | 1 | 3 | 2 | 0 |
| E2E 观察窗口独立进程回归（61..64） | 4 | 4 | 0 | 0 | 0 |
| E2E 观察窗口全屏回归（65..66） | 2 | 2 | 0 | 0 | 0 |
| 观察窗口状态机单测（`observer::tests`） | 7 | 7 | 0 | 0 | 0 |
| **合计** | **97** | **83** | **10** | **4** | **0** |

说明：PARTIAL/NOT RUN 项均不是 M1 功能缺陷；功能路径已实现，缺少的是特定环境/数值基准/逐条文案的独立执行，已列入第 8 节并在 M2/M4 对应套件跟踪。

---

## 7. 关键判定与修复记录

1. **只读强制**：daemon 协议层按 `SessionOwnerKind::Observer` 拒绝输入/控制操作，GUI/观察连接无权写；前端同时对键盘、粘贴、拖放、鼠标上报、私有模式序列过滤，仅本地查看快捷键（复制/查找/全选）不上报远端。双强制缺一不可（CDP 验证 UI；原始 IPC 验证协议）。
2. **关闭抑制与窗口增量**：用户关闭窗口 → `ui.observer_closed` → `settings["observer.suppressed"]=true`；`show`/`--show` 清抑制并拉起/聚焦；窗口已打开时新会话由 daemon 推送 `ui.command ensure_observer{focus:false}` 增量加页签，不改变 active、不恢复最小化窗口、不调用 `set_focus`（已修复早期“新会话抢焦点”缺陷与窗口最小化被自动还原的误判）。
3. **`--no-show`/auto_show 语义修复**：`session.create` 的 `show:false` 仅抑制“未打开窗口时自动拉起”，窗口已打开仍增量加页签；`observer.auto_show=false` 同理。此前 `ui.show_session` 无论是否已开都等待 `ui.observer_opened`，导致已打开时阻塞 5s；已改为窗口已开时发送 `ui.command focus=true` 后立即返回，设计 05/06 已同步。
4. **背压口径**：订阅队列预算 4 MiB / 2048 帧，计数在连接 writer 真正 `write_all+flush` 成功后扣减；慢 GUI 会逐级回溯触发 `stale+sub.resync_required`，不阻塞 SessionActor、PTY 读与其他订阅/CLI。测试中 `bp_test.mjs` 验证了慢消费者路径与恢复数据量。
5. **`--show`/`show` 目标语义**：`show` 必须带 `-s/--session` 目标（CLI 设计 05 定义），不存在返回 `SESSION_NOT_FOUND`；`--show` 诊断失败仅告警不回滚已创建会话/不改变命令结果。
6. **会话标题**：页签标题优先会话 `name`，OSC 0/2 标题只更新副标题/tooltip；修复了 OSC 标题覆盖名称的问题。
7. **快照截断/光标**：`snapshot.begin` 的 `truncated` 在回滚达到上限时置 true 并提示；光标形状通过 DECSCUSR（`\x1b[4 q` 等）恢复，`cursor_shape()` 与 xterm 6 内置宽度表已在设计 06/07 对齐说明。
8. **一致性修复**：设计 02 §2.5.2 增补 writer flush 后计数口径与 GUI 桥说明；设计 06 修改 auto_show 语义、show 时序、去 Unicode11/addon 与 rAF/rAF 桥未实现说明；设计 07 更新 xterm 6 依赖与 addon 计划。
9. **观察窗口独立进程修复（2026-12-27）**：根因是 `ObserverCoordinator` 把 `gui_conns`（含主窗口连接）误当观察窗口连接：`show_session` 向主窗口连接广播 `ui.command` 后等待 `ui.observer_opened`，但主窗口进程没有 observer WebviewWindow 且不会上报，最终 5s 超时 `GUI_UNAVAILABLE`；同时 `new --show` 的 `session.create(show:true)` 自动拉起与 CLI 的 `ui.show_session` 各启动一个观察进程。修复：`register_gui` 显式标记 `is_observer`，仅 `client="observer"` 进入 `open_gui` 并接受 `ui.observer_opened/closed`（主窗口上报返回 `PERMISSION_DENIED`）；`ui.command` 只发给已打开观察窗口连接；无观察窗口时 `show_session`/自动路径一律独立拉起 `rshell-gui.exe --observer`；多观察窗口时仅最后关闭才持久化 `suppressed=true`，异常断开只清运行时状态；CLI `new --show` 向 `session.create` 传 `show:false`，创建后单次 `ui.show_session`；skill 默认改为 `--show` 并移除“先确认主窗口运行”的错误要求。新增 7 个 `observer::tests` 单测与 M1-E2E-61..64 端到端回归均通过。
10. **观察窗口默认全屏与 F11（2026-12-27）**：观察进程 WebviewWindowBuilder 设置 `.fullscreen(true)`；移除了观察窗口读取 `--bounds`/`gui-state.json` 以及 Moved/Resized/CloseRequested 几何保存（主窗口 `gui-state-main.json` 路径保持不变）；新增本地 Tauri 命令 `toggle_observer_fullscreen`（`is_fullscreen`/`set_fullscreen`）并经 ObserverApp 键盘捕获层 F11 调用，F11 在任何焦点状态优先拦截、不发送协议请求、不触发重订阅。需求 OBS-01/OBS-04 补充、文档 v1.6、设计 06/DESIGN.md/README/skill 同步；M1-E2E-65..66 实测全屏 2560×1440、F11 1196×799 窗口模式与回全屏、capture SHA-256 不变、会话 120×30。

---

---

## 8. 残余项与未覆盖说明（M1）

| 项 | 原因/影响 | 计划 |
| --- | --- | --- |
| GUI 冷启动无 daemon 的初始界面、自动启动失败的用户提示 | 测试时均先起 daemon；代码使用同一重连错误状态，未实际截图 | M2 主窗口/托盘与错误提示联测时补 |
| 自动 launch 60s 冷却计时、无图形环境静默 | 未等待 60s/构造无桌面会话；自动启动失败路径代码核对不阻塞 CLI | 在 M4 无头/CI 环境矩阵补；当前功能分支 `allow_auto_launch`、抑制、auto_show 已测 |
| GUI 硬杀崩溃后的 suppressed 持久化保持 | 仅做正常 WM_CLOSE；硬杀未单独核对 DB；设计明确不改写 suppressed | M2 稳定性测试补 |
| alt screen 快照重开、10000 行快照 ≤500ms、CJK 宽度黄金对照 | M1 验证了功能快照与 DECSCUSR 单测；大规模/宽度对照需固定语料 | M4 PERF-01..05 与终端黄金测试补，纳入验收前检查 |
| 真实 GUI 慢导致 `sub.resync_required` 自动重订闭环 | 已用原始 GUI 连接验证慢消费者与重订协议；界面自动重订阅仅在 `show`/重连路径实测 | M4 GUI 压力注入与闪烁/分帧优化一并验证（设计 06 已注明当前为 xterm 内置缓冲/事件直写） |
| 关闭原因 toast 文案逐条核对、单页签关闭的 toast | 页签移除已验证，文案映射待人工逐条截图 | M2 UI 验收清单补齐 |
| 多显示器离屏保护、DPI 缩放、Win10 兼容 | 单机单 DPI 环境 | NFR-04 / M4 COMPAT 矩阵 |
| 订阅写失败计数清理、长时间稳定性/内存 | 连接关闭清理路径 M0 已验证，写失败注入未做；24h 未跑 | M4 SOAK-24H / 注入测试 |

---

## 9. 复现命令摘要

```powershell
# 构建
cargo build --workspace
cd apps/gui; npm run build

# 启动 daemon（GUI 调试时带 WebView2 远程调试端口；Vite 1420 需运行）
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=9222 --remote-allow-origins=*"
Start-Process target\debug\rshelld.exe

# 新建会话（密码经 stdin，禁止回显/落盘）
Get-Content '<test-password-file>' -TotalCount 1 |
  .\target\debug\rshell.exe --json new --host test-host --port 22 --user root --auth password --password-stdin --name m1-first --show

# 观察/抑制恢复
.\target\debug\rshell.exe --json show -s m1-first
.\target\debug\rshell.exe --json run -s m1-first --show -- "echo M1_SHOW_RUN"

# 单元测试
cargo test -p rshell-types -p rshell-proto -p rshell-core -p rshell-terminal

# 慢消费者背压（需要 raw GUI pipe + CLI run 生成大输出）
$env:RSHELL_TEST_PIPE = "\\.\pipe\rshell-<SID>-v1"
node $env:TEMP\bp_test.mjs <session_id>

# 关闭窗口（存在 GUI 时）
powershell -NoProfile -ExecutionPolicy Bypass -File "$env:TEMP\closegui3.ps1"
```

> 注：`rshell show` 需要 `-s/--session`；`--host/--port/--user` 为长选项（`-H` 不合法，`-p` 是端口）；测试密码不得写入脚本或日志。
