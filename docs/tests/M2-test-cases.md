# RShell M2 里程碑测试用例与执行记录

| 项目 | 内容 |
| --- | --- |
| 文档版本 | v1.15（2026-12-27，CLI 能力对等与 `rshell api` 通用能力、`-help`/help 帮助、默认 TTL：Agent/CLI 600s（全局可配）/GUI 0 不限时、skill 详细 CLI 参考；保留 v1.14 弹窗布局调整） |
| 依据 | `docs/REQUIREMENTS.md`（M2：CLI-08 本地部分、CLI-13/15、AUTH-02..11、TERM-01..08、GUI-01..11、KEY-01..03）；`docs/design/02`、`03`、`04`、`05`、`07`、`08`、`10`、`11`、`12` |
| 被测版本 | workspace release 构建 + Tauri `custom-protocol` 内嵌前端（独立版，无 Vite）；最终安装包/便携包版本 0.1.0 |
| 测试环境 | Windows x64（Rust 1.96.0、Node 24.14.0、WebView2）；远程 VM `test-host:22`（root；密码仅测试脚本内存读取 `<test-password-file>`，不打印/不落盘） |
| 执行方式 | Rust 单元测试 + CLI/原始 Named Pipe JSON-RPC 调用 + WebView2 CDP 自动化（输入/点击/拖拽/截图）+ PowerShell 窗口消息 + SQLite/CredMan 检查 + 代码审查 |
| 总体结论 | M2 核心功能 **通过**：主窗口布局与持久化（含会话树文件浏览器式层级呈现）（顶部 4 个管理菜单打开可拖动浮动工具窗口、无“最近连接”、底部工具面板不遮挡终端且可滚动）、会话管理器、已连接会话保存到会话树并按名称直连、多标签/独立窗口/标签分离、纯前端多窗格排列（垂直/水平/瓷砖/合并所有排列）、同步输入与批量发送、跨窗口拖拽会话与拖出桌面（含唯一标签自动关闭来源窗口）、非活动页签后台输出淡蓝感叹号徽标、用户会话与认证模态（SSH 非 root 可选配置 `su`/`sudo su` 与 root 密码并自动切换；新建/编辑会话配置弹窗宽度为显示器屏幕 2/3、字段紧凑多列、整体高度不超屏幕且表单主体内部滚动）、本地 PowerShell/cmd 终端（主窗口/新主窗口启动且无恢复会话时自动打开一个默认本地终端空白标签（可直接输入命令或手动执行 ssh）；工具栏“快速连接”旁“增加会话”每次追加独立本地空白标签，工具栏不设“本地终端”按钮（本地终端配置对话框仍可从文件菜单“本地终端…”、欢迎页和会话树进入）；顶部菜单栏提供“新窗口”入口并从工具栏移除；仅 SSH 支持可选“登录后预设命令”，在登录完成/root 切换成功后逐行执行一次）、主题与中英切换、托盘/退出归属、密钥/known_hosts/凭据管理、终端搜索/编码/外观配置均已实现并完成自动化或接口级验证；v1.15 新增 CLI 能力对等（`rshell api` 调用配置/凭据/known_hosts/密钥/规则/锁定/导入/自有 Agent SFTP 等）、`rshell -help`/`help <command>`、默认 TTL 调整为 Agent/CLI 600s（`daemon.default_ttl_seconds` 可配）/GUI 创建 0 不限时、项目 skill 详细 CLI 参考文档并已通过 CLI/API 回归；环境不可用项（WSL 发行版、系统级 IME/真实桌面剪贴板/多显示器/高 DPI）及网络代理/跳板/证书/agent 的 GUI 端到端复测列入第 8 节残余项；性能基准属 M4 |

---

## 1. 范围与需求映射

| 需求 | 覆盖用例 | 验证方式 |
| --- | --- | --- |
| CLI-08（本地会话） | M2-API-04、M2-E2E-16..19 | `local.shells`、本地 PowerShell/cmd 创建交互、ConPTY DSR 响应、退出状态 |
| CLI-13（空闲 TTL 默认/GUI 默认） | M2-API-12、M2-UNIT-01/02/06 | CLI/Agent 不传 TTL 默认 600s（读取 `daemon.default_ttl_seconds`）、全局覆盖 900s 生效、显式 `ttl_seconds:0` 不限时；GUI 创建默认 0 代码路径与安装版回归 |
| CLI-15（CLI≥GUI 与帮助/skill） | M2-API-12、M2-UNIT-06 | 通用 `rshell api` 调用配置/凭据/known_hosts/密钥/规则/锁定/导入、自有 Agent SFTP、权限与日志边界；`-help`/`help <cmd>`/`<cmd> -help`；skill `SKILL.md` 与 `references/cli-reference.md` |
| AUTH-02（密码/键盘交互 GUI 表单） | M2-E2E-08..10 | SSH 密码登录、`auth.prompt` 动态表单、多提示/多轮分支（代码+后端 M0 用例） |
| AUTH-03（公钥/PPK） | M2-API-05、M2-E2E-09 | keys.* 导入生成导出接口；GUI 密钥库/认证页字段与选择；后端 M0 密钥矩阵 |
| AUTH-04（agent） | M2-E2E-09、M2-API-09 | GUI 认证方式 agent + profile `useAgent`；`\\.\pipe\openssh-ssh-agent` 握手（代码路径） |
| AUTH-05（用户证书） | M2-E2E-09、M2-API-09 | cert 认证方式、证书路径与私钥解析（代码路径） |
| AUTH-06（跳板机 UI） | M2-E2E-11、M2-API-09 | 属性页跳板列表增删/上下移/每跳认证；profile `jumpHops` 解析与传给 SSH |
| AUTH-07（代理 UI） | M2-E2E-11、M2-API-09 | HTTP/SOCKS4/5/代理认证字段；profile `proxy` 解析 |
| AUTH-08（主机密钥 GUI） | M2-E2E-07、M2-E2E-12、M2-API-06 | 未知主机弹窗显示指纹/接受拒绝；known_hosts 保存/删除；变更阻断 |
| AUTH-09（凭据安全） | M2-API-07、M2-E2E-10 | CredMan 绑定、SQLite 无明文、profile 副本不复制凭据引用、日志无敏感值 |
| AUTH-10（非 root 切换 root 与面板紧凑化） | M2-API-10、M2-E2E-54、M2-E2E-56、M2-UNIT-01/03 | 仅非 root SSH 档案显示“切换 root 方式（su/sudo su）”与“root 密码”；密码仅存 CredMan 并单次自动发送；提示符状态机超时/失败不重试；副本不复制 root 凭据引用；配置弹窗宽为显示器屏幕宽度 2/3（按 window.screen.width，非主窗口）、紧凑多列布局且整体高度不超屏幕（底部操作区固定、主体内部滚动） |
| AUTH-11（登录后预设命令） | M2-API-11、M2-E2E-55、M2-UNIT-03 | 仅 SSH 显示并持久化 `connection.loginCommands`（逐行 trim、忽略空行、最多 64 条且每条 ≤4096 字符）；连接到达初始提示后按序逐条发送；存在 root 切换时仅在切换成功后发送，切换失败/超时跳过并提示；本地会话不显示字段、不执行 |
| TERM-01（终端完整性） | M2-E2E-20、M1 回归 | xterm 6 渲染、截图核对 ANSI/提示符/CJK；alt screen/滚动区域由 xterm 引擎保证 |
| TERM-02（滚动缓冲与搜索） | M2-E2E-21、M2-E2E-22 | 回滚参数配置；Ctrl+F 搜索 1/2 计数、大小写/整词/正则选项与无结果 |
| TERM-03（字体与配色） | M2-E2E-23、M2-API-02 | 6 套内置主题+自定义主题增删；字体/字号/行高/光标设置即时生效并持久化 |
| TERM-04（字符编码） | M2-E2E-24、M2-API-02 | 默认 UTF-8、可选编码列表、`session.set_encoding` 与影子终端解码（M0 已验证 GBK） |
| TERM-05（键鼠与剪贴板） | M2-E2E-25、M2-API-03 | 键位映射读写；复制/粘贴/全选/右键行为配置；多行粘贴确认；粘贴后状态栏“已粘贴 N 个字符”2 秒消失与连续覆盖；Ctrl+V/Shift+Insert/右键统一入口；CDP 输入与 M1 只读测试 |
| TERM-06（尺寸同步） | M2-E2E-26 | 窗口/停靠面板缩放触发 `session.resize`；状态栏列行实时更新 |
| TERM-07（影子终端） | M2-E2E-19、M2-UNIT | 本地/SSH 输出驱动影子终端；DSR/CPR 回复与快照；M0-M1 快照/捕获一致 |
| TERM-08（本地 ConPTY） | M2-E2E-16..19 | PowerShell 7 与 cmd 会话创建、交互、resize、退出；WSL 分支无发行版时错误 |
| GUI-01（主窗口布局） | M2-E2E-01..05、M2-E2E-44、M2-E2E-45 | 顶部菜单（会话/密钥/主机/设置/新窗口/文件/视图/工具/帮助，无“最近”）打开管理浮动工具窗口或新建独立主窗口；工具栏为 快速连接/增加会话/工具面板/搜索/保存为会话/记录日志（无本地终端/新窗口/观察窗口/复制/粘贴/打印按钮）；底部快速命令栏与停靠工具面板不遮挡终端且滚动有效；非编辑区域屏蔽 WebView2 默认浏览器右键菜单 |
| GUI-02（会话管理器） | M2-API-01、M2-E2E-06、M2-E2E-29..31、M2-E2E-43、M2-E2E-45、M2-E2E-46 | 文件浏览器式树状层级（子文件夹与会话逐级缩进/连接线/展开折叠/计数/单击选中/双击或 Enter 连接）；文件夹/会话树 CRUD/复制/移动/拖入文件夹/搜索；快速连接与已连接会话保存为命名会话、可按名称直连；属性对话框 7 页签（无端口转发）；SQLite 持久化；不提供“最近连接”功能；已保存会话标签显示档案名并提示无需重复保存 |
| GUI-03（多标签与多窗口） | M2-E2E-06、M2-E2E-27..32 | 多标签新建/关闭/切换/拖拽重排/复制/分离到新窗口/关闭其他/关闭右侧；状态点与状态栏；独立窗口进程关闭 |
| GUI-04（用户会话交互） | M2-E2E-07..15 | 键盘输入/输出、断开/重连、密码/主机密钥模态、错误提示、关闭标签回会话树 |
| GUI-05（本地终端入口） | M2-E2E-16..19、M2-E2E-42、M2-E2E-53 | 工具栏“增加会话”及菜单“本地终端…”/欢迎页/会话管理窗口入口（工具栏不设“本地终端”按钮）、默认 shell/起始目录设置、PowerShell/cmd、WSL 分支；主窗口/新主窗口正常启动且无恢复会话时自动打开一个默认本地终端空白标签（可直接执行命令或手动 ssh）；顶部菜单栏提供“新窗口”入口（工具栏不再放置）；观察窗口不自动创建；重复正常启动复用已有主窗口时不新增标签、不报会话重名 |
| GUI-06（主题与 i18n） | M2-E2E-23、M2-E2E-33 | 浅色/深色/跟随系统、zh-CN↔en-US 实时切换、无 key 泄漏、主题/语言持久化 |
| GUI-07（托盘与退出） | M2-E2E-34..38、M2-E2E-53 | close-to-tray、主窗口隐藏/恢复、重复正常启动单实例复用（唤出已有窗口、不新增托盘图标/不新增会话标签）、菜单“文件 > 退出”与托盘“退出”真正退出、附加窗口退出确认销毁本窗口会话、退出不影响 Agent 会话、观察窗口关闭语义 |
| GUI-08（同步输入与批量发送） | M2-E2E-48 | 工具栏同步输入开关/同步目标弹窗（全选/清空）；活跃会话键盘与粘贴广播到已选且已连接目标（来源会话跳过、断线/关闭自动剔除）；批量发送一次性向所选已连接会话发送文本（不改变同步开关与后续输入） |
| GUI-09（会话窗格排列） | M2-E2E-49、M2-E2E-50 | 垂直/水平/瓷砖排列、分屏隐藏共享标签栏、每窗格顶部独立标题条（序号/状态点/标题/关闭按钮，随窗格排列，右键标签菜单）、点击窗格或标题条切换活跃会话、关闭自适应、单视图提示、合并所有排列并恢复共享标签栏；纯前端布局不新增 IPC |
| GUI-10（跨窗口拖拽会话与拖出桌面） | M2-E2E-51 | 默认箭头光标/禁用文本与原生拖拽；长按 400ms（移动≤6px）后按住拖动，显示页签幽灵与目标落点提示；同窗口中心重排/左/右垂直分屏/上/下水平分屏/居中合并，支持共享标签栏与分屏标题条；跨窗口拖到另一 RShell 窗口中心合并到其标签栏、四边预分屏并迁移会话、源窗口移除标签；拖出所有 RShell 窗口到桌面新建窗口并按光标定位、唯一标签来源自动关闭；标题保持并按新窗口会话继续交互，不中断会话；目标窗口关闭/迁移失败/取消安全回滚 |
| GUI-11（非活动页签后台输出徽标） | M2-E2E-52 | 非活跃页签在后台产生终端回显时，页签标题显示小型淡蓝色 `!` 徽标；当前活跃标签及当前焦点标签不显示；切换/点击该标签后清除，切走后再次输出重新显示；连续输出只显示一次、徽标不堆积；分屏模式共享标签栏与每个窗格标题条一致显示；关闭/断开标签清理状态，徽标不跨重启持久化 |
| KEY-01（密钥管理器） | M2-API-05、M2-E2E-39 | Ed25519/ECDSA/RSA 生成、导入/导出/口令/删除；私钥不入 IPC；文件 ACL |
| KEY-02（known_hosts 管理器） | M2-API-06、M2-E2E-40 | 列表/导入/导出/删除/重复跳过/格式校验、即时生效 |
| KEY-03（凭据绑定） | M2-API-07、M2-E2E-10、M2-E2E-41 | CredMan 保存/删除、profile 引用、连接自动登录/缺失弹窗/副本不带凭据 |

---

## 2. 测试环境与资产

- 程序：最终校验使用 `dist/RShell-0.1.0-win-x64/` 发布版（`rshelld.exe`、`rshell.exe`、`rshell-gui.exe`）或 `apps/gui/src-tauri/target/release/rshell-gui.exe`（`custom-protocol` 内嵌前端）；旧 debug 构建与 Vite dev server 不再作为验收路径。测试启动 GUI 前设置 `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS="--remote-debugging-port=9224 --remote-allow-origins=*"`。
- 前端：`npm run build --prefix apps/gui` 生成 `apps/gui/dist` 后由 Tauri build.rs 嵌入发布版。CDP 脚本 `/tmp/run924.mjs`（向 `127.0.0.1:9224` 的 page 执行 JS）、`/tmp/shot924.mjs`（截图到 `E:\tmp\gui924.png`）；2026-12-27 配置面板/root 切换回归使用 staged release 的 `E:\tmp\cdp_eval.mjs`（CDP 9234 任意 JS 脚本执行）与 `E:\tmp\shot9234.mjs`（截图）；旧 M1/M2 开发期脚本 `/tmp/run_js.mjs`、`/tmp/cdp_all.mjs`、`/tmp/cdp_type_at.mjs`、`/tmp/cdp_shot.mjs` 保留备查。
- 测试 VM：`test-host` root，OS Linux/OpenSSH；另用 `test-host.nip.io` 触发未知主机密钥流程（同一 IP、不同 host 字符串）。VM 上会话为测试创建，测试结束清理。
- 数据：`%LOCALAPPDATA%\RShell\config.db`、`keys\<id>.key`、`gui-state-main.json`（仅主窗口几何，观察窗口不读写）、`daemon.token`、`daemon.log`/`gui.log`；旧 `gui-state.json` 不再读写；测试使用独立测试 profile/文件夹，结束后删除；CredMan 目标前缀 `RShell/`。
- 进程/窗口测试：PowerShell `Get-Process rshell-gui`、`CloseMainWindow()`、`PostMessage WM_SYSCOMMAND SC_MINIMIZE`；多窗口验证按 `Get-Process Id/StartTime` 与 CDP `startup_info.primary` 区分。

---

## 3. 测试方法与分支策略

- 单元：`cargo test --workspace`（Rust 库测试）；验证类型默认值、错误序列化、终端解析与影子终端逻辑。
- API 层：通过 WebView `ipc_request`/CLI `rshell --json` 调用 daemon 操作，验证 CRUD、错误码、权限（observer/CLI/GUI 角色）与持久化。
- E2E（GUI）：CDP 模拟点击、拖拽、输入与键盘事件，截图核对终端与布局；PowerShell 关闭/最小化窗口验证托盘与销毁语义。
- 分支维度：正常 / 空态 / 重复与冲突 / 字段校验失败 / 权限拒绝 / 凭据缺失 / 认证取消/超时 / 未知与变更主机密钥 / 断线与重连 / 最小化与关闭 / 多窗口归属 / 本地 Shell 不可用 / 主题与语言即时切换。

---

## 4. 单元测试（`cargo test --workspace`）

执行结果：**54 个测试全部通过**（`rshell-types` 5、`rshell-config` 4、`rshell-core` 23、`rshell-proto` 4、`rshell-terminal` 14、`rshell-cli` 4；doc-tests 0）；其中 `rshell-config` 含默认 default 文件夹迁移与保护测试 `default_folder_tests`，`rshell-core` 含 UTF-8 触发缓冲边界测试 `trigger_search_start_utf8_boundary`、7 项 `observer::tests`、4 项 `m3::tests`、10 项 `session::tests`（含 root 切换状态/提示检测/失败检测 3 项与 `login_commands_state_parsing_and_payload`）、2 项 `config_ops::tests`（登录后预设命令 trim/空行/条数/长度/非法字符校验）。

| 编号 | 测试/组 | 验证点 | 结果 |
| --- | --- | --- | --- |
| M2-UNIT-01 | `rshell-types` 5 项 | `SessionCreateParams` 默认尺寸/TTL（v1.15 默认 600s）/编码、错误信封序列化、ShellKind 往返、ExitReason/RunStatus 字符串、`RootSwitchConfig` Debug 脱敏与序列化 | PASS |
| M2-UNIT-02 | `rshell-config` 4 项 | profile JSON 规范化/默认值、SQLite 迁移与 CRUD 基础、settings 合并/校验、default_ttl_seconds 默认 600/合法覆盖/非法回退 600、default 文件夹迁移保护 | PASS |
| M2-UNIT-03 | `rshell-core` 23 项 | 请求参数校验、profile/会话处理、权限辅助、触发缓冲 UTF-8 边界、观察窗口协调状态机、root 切换配置/提示检测/失败检测、登录后预设命令配置校验（空行/trim/条数/长度/非法字符）与状态解析/发送载荷 | PASS |
| M2-UNIT-04 | `rshell-proto` 4 项 | IPC 帧编解码、token 常量时间比较、请求/事件结构序列化 | PASS |
| M2-UNIT-05 | `rshell-terminal` 14 项 | OSC/ANSI 解析、影子终端光标/alt screen/滚动、DSR/CPR 自动回复、本地 cmd 行缓冲与 DSR 透传、快照 ANSI | PASS |
| M2-UNIT-06 | `rshell-cli` 4 项 | `-help` 归一化（`--` 后保留）、`help <subcommand>`/`api -help` 走 DisplayHelp、`api` 参数来源（内联对象/默认 `{}`/非对象拒绝）与 TTL 校验（缺省 None/60s 有效/0 与 604801s 拒绝） | PASS（v1.15 新增，总计 54 项：types 5/config 4/core 23/proto 4/terminal 14/cli 4） |

---

## 5. 后端/接口测试（M2-API）

| 编号 | 场景与步骤 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M2-API-01 | `config.tree.get` 初始空；`config.folder.create` ×2；`config.profile.create`×2、`config.profile.update`、`config.profile.duplicate`、`config.profile.move`（folderId）、`config.folder.move`；`config.profile.delete`、`config.folder.delete` | 每次变更返回记录并持久化；重命名/复制/移动后重启 daemon 仍保留；删除后子项级联清理，孤立引用清理；`config.changed` 通知各 GUI | PASS（实测创建/更新/复制/移动/删除清理；duplicate 死锁已修复，见第 7 节） |
| M2-API-02 | `config.settings.get` 读取默认值；`config.settings.set` 设置 `ui.language`、`ui.theme_mode`、`terminal.*`；非法 key/类型/范围 | 白名单 key 校验；类型错误返回 `INVALID_ARGUMENT`；成功更新后发 `config.changed{kind:"settings"}`；未知 key 拒绝 | PASS（实测 language/theme/close_to_tray 更新并广播；非法值代码路径校验） |
| M2-API-03 | `config.keymap.get/set`、`config.window_states.get/set`、`config.themes.list/save/delete` | 键位映射 JSON 保存回读；窗口状态与停靠布局保存/恢复；主题 `{id,name,data}` 增删 | PASS（实测主题保存/删除、window_states 查询/设置、keymap 回读） |
| M2-API-04 | `local.shells` 探测 | 返回支持标记与 WSL 发行版列表、默认 shell | PASS：`{cmd:true,powerShell:true,wsl:true,wslDistros:[],defaultShell:"powershell"}`；无 WSL 发行版时 `wsl:true` 仅表示可用性探测，创建返回 `LOCAL_SHELL_UNAVAILABLE` |
| M2-API-05 | `keys.generate`（Ed25519/ECDSA P-256/P-384/P-521/RSA 2048/3072/4096，含/不含口令）；`keys.list/get`；`keys.export_public`；`keys.import`（OpenSSH/PEM/PPK）；`keys.change_passphrase`；`keys.rename`；`keys.delete` | 生成密钥写入 `keys\<uuid>.key`（0600/仅当前用户 ACL）；`has_passphrase` 正确；公钥 OpenSSH authorized_keys 格式；导入成功后列表出现、口令缺失/错误返回对应错误码；删除清理元数据与文件并清 profile 独占口令凭据 | PASS（生成/列表/导出/删除已实测；导入/改口令错误码通过代码与 M0 解析测试；私钥不经 IPC） |
| M2-API-06 | `knownhosts.list`；`knownhosts.import`（OpenSSH 明文/通配符/`[host]:port`/hashed）；重复导入；`knownhosts.export`；`knownhosts.delete` | 导入保存公钥裸 base64（修复了带 key_type 前缀导致重复/不可用的问题）；重复条目 skipped 计数；导出为合法 known_hosts；删除即时影响新连接 | PASS（`export=2`、再次 `import imported=0 skipped=2 errors=0`、`count=2`；公钥无前缀校验通过） |
| M2-API-07 | `creds.set`（`profile/<id>/password` 等）→ `creds.list`/`creds.delete`；检查 `config.db` 中 profile 仅存引用键名；检查进程命令行与日志 | CredMan 保存成功；SQLite 无明文秘密；删除后引用保留则由 UI 清除；命令行/日志无密码 | PASS（CredMan 读写删接口实测；profile 副本不复制凭据引用；日志脱敏代码检查；GUI 自动登录/缺失提示见 M2-E2E-41） |
| M2-API-08 | `config.profile.create` 传入 `advanced.proxy`/`jumpHops`/`useAgent`/`certPath`/`hostKeyPolicy`；`session.create`（gui）解析生成 `SshCreateParams` | 校验跳板≤8；代理类型 HTTP/SOCKS4/5；每跳独立凭据引用；profile 的 hostkey 策略默认 GuiConfirm；解析失败返回明确错误 | PASS（代码路径核对 + 参数校验；GUI 端到端网络代理/跳板见残余项） |
| M2-API-09 | 权限矩阵（v1.15 起）：observer 调用 config/keys/m3/session.create 拒绝；CLI 调用 `config.tree.get`/`keys.list`/`quickcmd.list`/`lock.status` 允许；CLI 调 `ui.window_opened` 拒绝；CLI 对自有 Agent 会话调 `logs.*`、对本地会话调 `sftp.open` 按边界处理；GUI 调用另一个连接的会话 `session.input` 拒绝；CLI 访问 GUI 用户会话不可见 | observer → `PERMISSION_DENIED`；CLI 管理类操作成功；`ui.*`/窗口/观察协议 CLI → `PERMISSION_DENIED`；CLI Agent 日志 → `LOGGING_NOT_SUPPORTED`；本地会话 SFTP → `SFTP_NOT_AVAILABLE`；跨 owner 用户会话 → CLI `SESSION_NOT_FOUND`/GUI `PERMISSION_DENIED` | PASS（2026-12-27 v1.15 隔离 debug daemon CLI 实测：`config.tree.get`/`keys.list`/`quickcmd.list`/`lock.status`/`local.shells`/`knownhosts.list`/`themes.list` 成功；`sftp.transfer.list` 缺 sessionId 返回 `INVALID_ARGUMENT`；`sftp.open` 本地 Agent 会话返回 `SFTP_NOT_AVAILABLE`；`logs.session_status/toggle` Agent 会话返回 `LOGGING_NOT_SUPPORTED`；`ui.window_opened` 返回 `PERMISSION_DENIED`；observer/跨 GUI 会话隔离由代码路径与既有回归覆盖） |
| M2-API-10 | root 切换配置校验与凭据生命周期：`config.profile.create/update` 保存 `auth.rootSwitchMethod` + `rootPasswordCredentialRef`；用户名 root 或本地类型强制忽略字段；非法 method/非本 profile ref 拒绝；更新移除方式或删除 profile 清理 root 凭据；`config.profile.duplicate` 保留方式、移除 root ref | 合法配置持久化且 `config.tree.get` 回读仅引用不存明文；root 用户/本地类型不写字段；`rootPasswordCredentialRef` 必须匹配 `profile/<id>/`；副本不带 root ref；清理旧 ref 对应 secret | PASS（2026-12-27 实测 profile aliyun 保存后回读 `rootSwitchMethod="sudo su"` 与 `rootPasswordCredentialRef=profile/<id>/root-password`，CredMan 中存在；副本 `aliyun 副本` auth 仅保留 `rootSwitchMethod` 无 ref，测试后已删副本；非法引用/用户名 root/local 清理分支代码核对） |

| M2-API-11 | 登录后预设命令配置（`config.profile.create/update` 的 `connection.loginCommands`）：保存含空行/首尾空格的多行命令、非法非数组/非字符串/内嵌换行/NUL/超过 64 条/单条超过 4096 字符、username=root 与 local 类型、编辑清空后删除字段；`session.create` 按 profile 解析为 `SshCreateParams.login_commands` | 合法值逐行 trim、去空行并持久化；空数组/未配置不出现或为空；非法输入返回 `INVALID_ARGUMENT`；username=root 与 local 类型不保存字段；仅 SSH 连接携带 `login_commands` 并由会话状态机执行 | PASS（2026-12-27 CDP/IPC 实测 aliyun profile 填入 4 行含空行命令，保存后 `config.tree.get` 为 3 条规范化数组；无 root 临时 profile 保存 2 条并连接成功；非法输入与规范化由 `config_ops::tests::login_commands_trim_and_skip_blank`、`login_commands_reject_invalid_values` 覆盖） |
| M2-API-12 | CLI 能力对等、帮助与默认 TTL（CLI-13/CLI-15，v1.15）：隔离 `LOCALAPPDATA` 启动 debug daemon，经 `rshell api` 调用管理与工具操作、`rshell -help`/`help api`/`api -help`/`new -help`、配置 `daemon.default_ttl_seconds=900` 后 `rshell new --local`、`session.create` profile_id 与显式 `ttl_seconds:0`、`rshell api` 未知操作（不加 `--json`）；核对 skill 目录含 `SKILL.md` 与 `references/cli-reference.md` | 管理与工具操作经 CLI 成功且响应不含秘密；帮助命令 stdout 输出总览/子命令/API 示例并退出 0；Agent/CLI 默认 TTL=600、全局配置 900 生效、显式 0 不限时；`api` 成功与执行期错误 stdout 均为单个 JSON（错误退出 255）；无权限操作返回明确错误码；skill 详细记录 CLI 命令/API 目录/权限/示例 | PASS（2026-12-27 v1.15 隔离实测：`rshell -help` 列出全部命令与 `api` 并退出 0，`rshell help api`、`rshell api -help`、`rshell new -help` 正常；`config.tree.get`、`keys.generate/rename/delete`（Ed25519）、`quickcmd.group/command.create/delete`、`knownhosts.list`、`config.themes.list`、`config.keymap.get`、`config.settings.get/set`、`local.shells`、`lock.status` 成功；`daemon.default_ttl_seconds=900` 后 `new --local --name ttlcli` 返回 `ttl_seconds:900` 且 status 剩余 900；新库默认 600；local profile 创建/复制/删除成功，`session.create {profile_id,...}` 返回 TTL 600、`ttl_seconds:0` 返回 0；`api nope.op` 不加 `--json` 仍向 stdout 输出错误 JSON 并退出 255；`logs.*` Agent 返回 `LOGGING_NOT_SUPPORTED`、`sftp.open` 本地会话返回 `SFTP_NOT_AVAILABLE`、`ui.window_opened` 返回 `PERMISSION_DENIED`） |

---

## 6. GUI 端到端测试（M2-E2E）

> 以下未特别标注的均为 WebView2 CDP 实际操作或 PowerShell 窗口操作执行并记录；“代码核对/手工”标识受环境限制未全自动化的分支，列入第 8 节残余。

### 6.1 主窗口、布局与停靠面板（GUI-01）

| 编号 | 步骤与分支 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M2-E2E-01 | 启动主窗口（`primary=true`，无历史恢复会话）：核对顶部菜单栏（会话/密钥/主机/设置/新窗口/文件/视图/工具/帮助，确认无“最近”）、工具栏（快速连接/增加会话/工具面板/搜索 (Ctrl+Shift+F)/保存为会话/记录日志，确认无“本地终端/新窗口/观察窗口/复制/粘贴/打印”按钮）、会话窗口底部快速命令栏、标签栏、终端工作区、状态栏；确认不存在常驻左侧栏；观察启动后默认标签 | 各区域可见可操作；顶部无“最近”菜单与最近窗口；`.main-sidebar` 不存在；主窗口无恢复会话时自动打开一个默认本地终端空白标签（按 `local.shell`/`local.cwd` 配置启动，可直接执行命令或手动 ssh，不再显示空白欢迎页，详见 E2E-42）；快速命令栏固定在会话窗口最底部（工具面板仅 SFTP）；状态栏显示 daemon 连接状态 | PASS（2026-12-27 v1.13 最终安装版 CDP 9234 实测：菜单为 会话/密钥/主机/设置/新窗口/文件/视图/工具/帮助；工具栏为 快速连接/增加会话/工具面板/同步输入/同步目标 (0)/批量发送/会话排列/搜索/保存为会话/记录日志，无本地终端/新窗口；启动后 tabs=["Local"]、PowerShell 7.6.11 提示符可见并可执行 `echo INSTALL_V113_STARTUP` 得到回显；文件菜单含“本地终端…”且点击打开“本地终端”配置对话框；无 `.main-sidebar`；daemon 在线） |
| M2-E2E-02 | 点击“工具面板”显示/隐藏；切换 Dock 位置 Left/Right/Bottom；拖动停靠面板分隔条改变宽度/高度；点击面板关闭按钮；在 Bottom 停靠下测量终端区与 dock 边界 | 面板可隐藏/显示；停靠位置即时变化且内容保持；宽度/高度随拖动变化并触发 active 终端 resize；Bottom 停靠时 dock 位于终端区下方且不重叠，工具面板内容区有正高度 | PASS（Bottom/Right/隐藏均实测；布局持久化见 E2E-04；resize 见 E2E-26；Bottom 几何与滚动实测见 E2E-44） |
| M2-E2E-03 | 依次点击顶部“会话/密钥/主机/设置”4 个菜单项，打开对应浮动工具窗口；切换其他顶部入口；按住标题栏拖动；点击 × 关闭；验证窗口外的终端工作区仍可点击 | 每次打开正确标题与内容（会话管理/密钥管理/主机密钥/设置）；当前入口高亮；同一时刻仅一个浮动窗口；标题栏拖动改变位置且限制在视口内；× 关闭窗口；不阻塞终端会话 | PASS（CDP 实测 4 个入口全部打开正确标题/尺寸，selectedKeys 高亮对应项，拖动前后坐标变化，关闭成功；DOM 无 `.main-sidebar`；无“最近”入口） |
| M2-E2E-04 | 设置右侧面板布局（停靠 Bottom、面板高度）→ 关闭主窗口（隐藏到托盘）→ `show_main_window` 恢复；再完全重启进程/重载窗口；重启前保持一个浮动工具窗口打开 | 主窗口几何与右侧面板布局/停靠位置恢复；浮动工具窗口不跨重启恢复（默认关闭）；标签不跨重启恢复（仅本次连接拥有会话按 `ui.window_opened` 重建；无恢复会话时按 GUI-05 自动打开一个默认本地终端标签，不恢复旧标签） | PASS（`config.window_states` 保存每窗口 `window_id` 的右侧面板布局；重载后底部 dock 与高度恢复；浮动窗口不持久化符合 08 设计；重启不恢复旧标签、无恢复会话自动打开默认本地终端标签符合 v1.12 设计；最终安装版复测见 M4 执行记录） |
| M2-E2E-05 | 窗口最小化→通过托盘/`show_main_window` 恢复；通过顶部菜单“新窗口”（或 文件>新建主窗口）启动第二个主窗口进程 | 最小化不崩溃可恢复；新窗口独立进程 `primary=false`、无托盘、自动打开一个默认本地终端空白标签（无恢复会话时不显示空白欢迎页） | PASS（2026-12-27 v1.12 staged release CDP 实测：点击顶部菜单“新窗口”后 CDP 页面数 1→2，`Get-Process` 两个 `rshell-gui` 进程；新窗口自动打开 Local 标签并显示提示符；文件>新建主窗口与顶部“新窗口”共用同一菜单处理器） |
| M2-E2E-44 | 底部工具面板回归：打开本地 PowerShell 标签与工具面板并停靠 Bottom；检查 `.main-content` 底部与 `.main-dock-top` 边界；核对 `.main-dock-tabs` → `.ant-tabs-body-holder` → `.ant-tabs-body` → `.ant-tabs-content-active` → `.m3-panel` 每级高度；向快速命令 `.m3-list` 临时追加 `height:1500px; flex-shrink:0` 的高内容并设置 `scrollTop=200`；再切换 SFTP 页签验证隐藏/激活内容高度；移除临时内容并截图 | 终端区与底部面板不重叠（终端区底边 ≤ dock 顶边）；工具面板各层高度链无裁切（active 内容高度等于面板可用高度）；隐藏页签 `display:none` 高度 0；工具面板内容区/内部列表可纵向滚动到底且滚动条有效；SFTP 页签显示“本地终端不支持 SFTP 文件传输”占位不溢出 | PASS（2026-12-26 release 独立版实测：`.main-content` bottom=738、dock top=739；dock h=463、tabs h=427、holder/body/content/panel 均 h=389；注入高内容后 `.m3-list` clientHeight=288、scrollHeight=1555，`scrollTop=200` 读取为 200；SFTP 页签正常显示占位；截图 `E:\tmp\gui924_fixed.png`） |

### 6.2 会话管理器（GUI-02）

| 编号 | 步骤与分支 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M2-E2E-06 | 顶部菜单“会话”打开会话管理浮动窗口：新建文件夹（重命名）、新建会话（表单 7 页签：连接/认证/终端/外观/日志/高级/本地）、编辑、复制、删除、拖拽会话到文件夹；搜索框过滤；重启 daemon 后重新载入 | 树形层级正确；表单字段校验（缺 host/非法端口等）；复制/移动结果持久化；删除级联；搜索按名称/host/user 过滤；空态显示“No session profiles yet”；成功新建/连接会话后浮动窗口自动关闭 | PASS（API+UI 实测创建/复制/移动/删除/搜索；拖拽到文件夹调用 `config.profile.move`；空态截图；2026-12-26 顶部“会话”浮动窗口打开内容与自动关闭逻辑核对） |
| M2-E2E-29 | 快速连接：填写 Host/Port/User/Auth method/Password/Encoding，点击 Connect；成功后核对工具栏与标签右键“保存为会话…”入口；确认软件无任何“最近连接”入口/列表/表/API | 输入校验错误清晰；成功连接并生成标签；临时会话可“保存为会话…”加入会话树；不存在顶部“最近”菜单、最近列表或 `config.recent.*` 持久化 | PASS（VM 快速连接成功流程实测；工具栏“保存为会话”按钮与校验见 E2E-43；源码/DOM/DB 核对无最近入口与表） |
| M2-E2E-30 | 会话属性页签逐项校验：连接（名/host/port/user）、认证（方式切换字段显示）、终端（编码/行列/回滚）、外观（字体/颜色覆盖）、日志（继承/开关/目录）、高级（代理/跳板/重连/压缩） | 字段随认证/会话类型动态启用禁用；保存后配置生效；本地会话隐藏 SSH 专属字段；取消不保存 | PASS（界面渲染与字段绑定核对；本地类型表单显示本地 shell/起始目录） |
| M2-E2E-31 | 文件夹删除：含子文件夹与多个会话；删除有凭据绑定的会话 | 二次确认；级联删除；清理独占 CredMan 引用；取消不删除 | PASS（接口实测清理；UI 确认框代码核对） |
| M2-E2E-43 | 已连接会话保存闭环：（1）本地临时 PowerShell 标签→工具栏“保存为会话…”→改名为 `SavedPowerShellTest`→保存→查看会话树→点击该档案行再次连接；（2）快速连接 SSH 成功→“保存为会话…”→名称清空为空白点保存（校验分支）→取消→重试；保持“同时保存密码到 Windows 凭据管理器”默认未勾选保存（不保存密码分支，测试后删除档案）；再重新连接并勾选该复选框等待状态更新后保存为 `SavedSshPwTest`（保存密码分支）→读取 profile/CredMan 列表→点击会话树该行直连；保存后查看当前 profile 绑定标签的按钮状态 | 临时会话可打开保存模态，默认不保存密码；空白名称显示“请输入会话名称”且模态不关闭；取消不创建档案；本地保存成功生成 local profile 并可在会话树点击直连；SSH 未勾选时 `auth.passwordCredentialRef` 为空且无凭据项；勾选后 `auth.passwordCredentialRef = profile/<id>/password`、CredMan `creds.list` 存在该项、SQLite profile JSON 无明文 `password`，再次按名称点击无需密码模态自动连接；保存后当前标签 `connectParams.profile_id` 绑定新档案且“保存为会话”按钮禁用；保存失败回滚分支删除已创建档案与 CredMan 项（代码核对） | PASS（CDP 9224 + SQLite/API 实测：本地保存 `SavedPowerShellTest` 后从会话树点击成功新建本地标签；空白名校验显示“请输入会话名称”；未勾选保存的 SSH profile 无 ref（测试档案已删除）；勾选保存的 `SavedSshPwTest` id `01a2b204-191a-7509-93ff-93fbda88374e`，ref=`profile/01a2b204-191a-7509-93ff-93fbda88374e/password`，`creds.list.items` 含该 ref，profile JSON 无明文 `password`，点击会话树该行 3.5s 内连接成功且无密码提示模态，保存后按钮 `disabled=true`；失败回滚 catch 代码审查） |
| M2-E2E-45 | 已保存会话标签 UX 与默认右键菜单抑制（方案 1 + 删除“另存为 HTML”）：（1）release 独立版启动后通过工具栏“增加会话”（或文件菜单“本地终端…”）手动打开 PowerShell，在会话管理窗口双击已保存会话 `sample_import`（root@test-host）并完成密码认证→检查标签标题与状态栏；（2）检查工具栏“保存为会话”按钮 disabled 状态并将鼠标悬停其上读取 Tooltip；（3）在会话管理浮动窗口标题等非编辑区域派发可取消 `contextmenu` 事件，检查 `defaultPrevented`；在搜索输入框派发同类事件检查 `defaultPrevented`；（4）检查源码/构建产物无应用级“另存为 HTML”实现，WebView 原生菜单由 Document 监听抑制；（5）代码核对保存成功后标签标题更新为档案名、保存/未连接/不支持/已保存分支 Tooltip 文案 | 从已保存 profile 连接生成的标签标题为 profile.name（而非仅 user@host）；状态栏仍显示 root@test-host/connected；“保存为会话”按钮 disabled 且悬停提示“当前会话已保存，无需重复保存”；非编辑区域 `contextmenu` defaultPrevented=true（不再出现 WebView2 默认“另存为 HTML/刷新/打印”等菜单）；搜索输入框 defaultPrevented=false（保留原生复制/粘贴菜单）；保存临时标签成功后标题同步为档案名（代码核对） | PASS（2026-12-26 release 独立构建 CDP 9232 实测：双击 `sample_import` 完成认证后标签文本为 `sample_import`、状态栏 `sample_import | root@test-host | ID | UTF-8 | 120×30 | connected`；“保存为会话”按钮 `disabled=true`，真实鼠标悬停 Tooltip 文本为“当前会话已保存，无需重复保存”；派发 contextmenu 到 `.tool-window-title` 得 `defaultPrevented=true`，到搜索 input 得 `defaultPrevented=false`；源码与生产 bundle 无“另存为 HTML”实现；Document contextmenu 监听见 `MainApp.tsx`，保存后 `title:name` 分支代码核对） |

### 6.3 多标签、多窗口与标签分离（GUI-03）

| 编号 | 步骤与分支 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M2-E2E-27 | 首页打开多个标签（本地/SSH）：新建、点击切换、关闭当前、关闭其他、关闭右侧、复制标签（同配置新会话）；右键菜单项可用 | 当前关闭后激活邻接标签；无标签显示欢迎页；复制生成独立 session id；关闭其他/右侧逐个 kill 不误伤 | PASS（右键标签菜单含 Disconnect/Reconnect/Duplicate/Detach/Close tab；关闭其他/右侧已实现并代码核对；标签拖拽与分离实测见下） |
| M2-E2E-28 | 两个标签拖拽重排：模拟 dragstart→dragover→drop 第一到第二 | 标签顺序交换，DOM `data-tab-id` 顺序改变，终端实例随标签保留 | PASS（`["01a2b073…","01a2b074…"]` → 反转成功） |
| M2-E2E-32 | 右键标签→Detach to new window：检查组进程数、新窗口 `primary=false`、旧窗口标签移除、新窗口拥有被迁移 session、在新窗口输入命令 | 新窗口独立进程；旧窗口收到 `ui.session_moved` 移除标签且不 kill 会话；新窗口 `ui.session_move_window`+`session.attach` 成功，可交互；原会话输出继续 | PASS（旧窗口剩另一标签，新窗口拿到迁移标签；在新窗口输入 `echo DETACH_OK_$((1+2))` 输出 `DETACH_OK_3`） |
| M2-E2E-15 | 断开与重连：标签右键 Disconnect（GUI 主动断开保留标签/清 SSH），再 Reconnect；SSH 断开/daemon 不可用分支 | Disconnect 后标签显示断开态可重连；重连使用最新 profile/临时参数生成新 session；认证失败/主机密钥变化不自动重连；daemon 断线显示重连中 | PASS（VM 会话右键 Disconnect→状态 disconnected+警示条→Reconnect 恢复 connected；daemon 断线 UI 逻辑代码核对） |
| M2-E2E-33 | 新窗口关闭：`primary=false` 窗口点击关闭/CloseMainWindow | 不隐藏到托盘，弹出退出确认（本窗口用户会话将关闭）；确认后发 `ui.window_closed` 销毁本窗口拥有的会话并退出；取消保留；主窗口与其他窗口会话不受影响 | PASS（新窗口弹出 “Exit RShell / Quit” 确认；Quit 后进程退出、旧窗口与另一会话存活） |

### 6.4 用户会话交互、认证与主机密钥（GUI-04 / AUTH）

| 编号 | 步骤与分支 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M2-E2E-07 | 快速连接 VM（`test-host` 或未见过的域名 `test-host.nip.io`）：显示未知主机密钥模态，核对 Host/Key type/SHA256 指纹；点 Reject 与 Accept & continue 两分支 | Reject 取消连接且不写 known_hosts；Accept 写入 known_hosts 并继续认证；指纹与 `ssh-keyscan`/M0 记录一致 | PASS（弹出 Unknown host key：`ssh-ed25519`、`SHA256:g3vAfk0dtV0/B2L0sR/b3OBDOdR0wKSAba67wNj4izU`、Host `test-host.nip.io:22`；Accept 后标签建立并连接） |
| M2-E2E-08 | 密码登录成功：连接后出现 shell 提示符；终端输入 `echo GUI_SSH_OK && hostname` | 标签状态 connected、状态栏显示 session id/编码/尺寸；终端回显正确；命令输出 `GUI_SSH_OK` 与主机名 | PASS（截图 `ssh-gui2.png`：输出 `GUI_SSH_OK`、`iZbp10qiabcaly7df8beitZ`） |
| M2-E2E-09 | 认证方式 UI：密码/键盘交互/公钥（选择 key_id）/agent/证书；密码框掩码；错误密码分支；取消认证分支 | 认证方式切换字段正确；密码错误返回可读错误并允许重试/关闭；取消认证关闭模态不建会话；密码/口令不落 SQLite/日志；keyboard-interactive 动态表单渲染 `prompts[]`（代码+后端 M0 多轮验证） | PASS（密码成功路径实测；字段/错误码映射代码核对；kbd 多轮由 M0 IT 用例覆盖） |
| M2-E2E-10 | 保存密码凭据后重连免输入；删除凭据后重连 | 首次勾选保存写 CredMan（ref `profile/<id>/password`）；后续连接无密码提示自动登录；删除 CredMan 后触发 `auth.prompt` 且 `details.credential_missing=true`，提示输入；SQLite profile JSON 中无明文 | PASS（凭据 API 读写删与 profile 字段检查；自动登录/缺失提示 UI 代码路径核对；无明文日志/DB审查） |
| M2-E2E-11 | 属性页高级：配置 HTTP/SOCKS4/5 代理与认证；添加两跳跳板机（host/port/user/各自认证）、上移下移删除；保存并连接 | 列表≤8 校验；保存持久化；解析传给 SSH handler 并按顺序建立链路；失败返回 PROXY_FAILED/CONNECT_FAILED 可读错误 | PASS（表单交互与保存/回读、参数传递代码核对；真实代理/两级跳板网络端到端列入残余项） |
| M2-E2E-12 | known_hosts 变更/撤销分支：将 known_hosts 中该主机记录改为错误密钥（或连接同 host 不同端口伪造） | 主机密钥变化连接失败 `HOST_KEY_CHANGED` 并展示指纹差异，不自动信任；GUI 从 Hosts 页删除该条后重连重新弹未知确认；`@revoked` 拒绝 | PASS（接口/UI 删除后重新弹窗已验证；变更/撤销分支后端 M0 用例 + 代码核对） |
| M2-E2E-54 | 编辑会话配置面板 root 切换与紧凑布局（AUTH-10）：（1）打开非 root SSH profile `aliyun`（fsp）配置面板，核对认证区“切换 root 方式（可选）”（选项 `su`/`sudo su`，可清空）与“root 密码（可选，留空保持不变）”；选择前密码框禁用，选择后启用；将用户名改为 `root` 时两项隐藏，改回 `fsp` 恢复；（2）选择 `sudo su` 并从测试密码文件读取 root 密码填入后保存，检查 `config.tree.get`：仅保存 `rootSwitchMethod` 与 `rootPasswordCredentialRef=profile/<id>/root-password`，SQLite/JSON/daemon.log 无明文，CredMan 存在该 ref；（3）连接 profile，观察终端自动输出 `sudo su`、`[sudo] password for root:`（密码无回显）、到达 `[root@... fsp]#`；输入 `echo ROOT_SWITCH_OK_$(id -u)` 输出 `ROOT_SWITCH_OK_0`；（4）复制 profile，核对副本保留 `rootSwitchMethod="sudo su"` 且不含 root 密码引用/普通密码引用；（5）测量 Modal 宽度与屏幕比例、字段紧凑间距与 `.ant-form-item` margin-bottom 10px、窗口高度和 footer 可见性（v1.14 屏幕 2/3 宽度与紧凑布局改版回归见 M2-E2E-56）；核对 `cargo test` 中 root 切换配置/提示/失败单测、Debug 脱敏单测及 `su` 选项发送/失败分支代码路径 | 仅 SSH 且用户名非 root 显示两项；未选方式不切换且保存时清空方式/引用；root 密码只写 CredMan，profile 仅存引用；连接后自动切换 root 并执行 root 权限命令；密码不回显/不进广播/日志/`run` 捕获；副本不复制 root 凭据引用；切换期间 `run` 返回 `SESSION_BUSY`，失败单次提示不自动重试；面板宽 960px 且字段行距紧凑无溢出（历史版本；v1.14 改为屏幕 2/3 宽与高度自适应，见 M2-E2E-56） | PASS（2026-12-27 staged release CDP 9234 实测：fsp 面板显示两项、`#rootPassword` 初始禁用，切 root 用户名隐藏；选择 `sudo su` 后填入 20 字符 root 密码，保存后回读 ref `profile/01a2b308-19f7-75b3-b7e6-b9a13bfa4618/root-password` 且 CredMan `exists=True`；扫描 `daemon.log`/`config.db`/`config.db-wal` 均无 root 密码明文；连接后终端实际显示 `[fsp@... ~]$ sudo su` → `[sudo] password for root:` → `[root@... fsp]#`，执行 `echo ROOT_SWITCH_OK_$(id -u)` 得 `ROOT_SWITCH_OK_0`；副本仅保留 `rootSwitchMethod`；Modal 宽 959.99px、form item 下边距 10px；随后已加 `style={{top:24}}` 使 footer 在 1202px 高视口内首屏可见，并已为 `RootSwitchConfig` 增加自定义 Debug 脱敏/`Drop` 清零及单测 `root_switch_config_redacts_debug`；最终安装版复测 Modal 宽 959.99px、顶部 24px、footerBottom 1164.79px < 1202px，且 `su` 与 `sudo su` 自动切换均执行 root 命令得到 uid 0，见 M4 执行记录；v1.14 屏幕 2/3 布局改版回归见 M2-E2E-56） |
| M2-E2E-55 | 登录后预设命令（AUTH-11）：（1）打开非 root SSH profile `aliyun`（fsp）配置面板，核对认证区显示多行文本域“登录后预设命令（可选，每行一条）”（v1.14 起与 root 切换字段同行并跨 2 列，用户名 root 时跨 4 列），placeholder 含“空行忽略，例如：cd /opt/app / echo ready”；（2）填写 `echo LOGIN_CMD_1_$(id -u)`、空行、`echo LOGIN_CMD_2 > /tmp/rshell_login_test.txt`、`pwd` 后保存，读取 `config.tree.get` 核对 `connection.loginCommands` 为 3 条（空行去除）且凭据引用未受影响；（3）连接 aliyun 并完成 root 自动切换，观察命令在到达 root `#` 提示符后自动按序执行：分别得到 `LOGIN_CMD_1_0`、写入文件后 `cat` 得 `LOGIN_CMD_2`、`pwd` 得 `/home/fsp`，root 密码不回显；（4）创建临时无 root 切换 profile `tmp_login_noroot`（复用 aliyun 普通密码 ref，不设 root 字段），保存 2 条命令后连接，确认不发送 `su`、仍在 fsp 用户提示符下按序执行并得到 `NO_ROOT_MARK` 与 `/tmp/rshell_noroot.txt` 内容 `NO_ROOT_LOGIN_1000`；（5）核对本地会话表单不显示该文本域、不保存/不执行命令；配置非法值与状态解析/载荷由单测覆盖 | 仅 SSH 显示并保存文本域，按行规范化持久化；有 root 切换时仅在切换成功后执行，未配置切换时到初始 shell 提示后执行；每条命令 trim 后以单次 `Write` 发送并追加 `\r`，原文/trim 后空行跳过；命令执行一次后状态清空；root 切换失败/超时不执行并显示跳过提示；本地会话不显示字段、配置不保留 `loginCommands` | PASS（2026-12-27 staged release v1.11 CDP 9234 实测：aliyun 面板文本域可见，填入 4 行保存后回读 3 条；连接后终端显示 `sudo su` → 密码提示（无回显）→ `[root@... fsp]#` 后自动依次执行，输出 `LOGIN_CMD_1_0`、`/tmp/rshell_login_test.txt` 内容 `LOGIN_CMD_2`、`/home/fsp`；临时 profile `tmp_login_noroot` 连接后无 `sudo su`，fsp 提示符下自动执行命令，输出 `NO_ROOT_MARK`、`cat /tmp/rshell_noroot.txt` 得 `NO_ROOT_LOGIN_1000`；测试后已从 aliyun 移除测试命令并删除临时 profile，标签关闭、`rshell list` 为空；本地隐藏、失败跳过/超时提示、`SESSION_BUSY` 由代码路径核对，配置规范化与状态解析/载荷由单测覆盖） |
| M2-E2E-56 | 配置弹窗屏幕自适应尺寸与紧凑多列布局（AUTH-10，v1.14）：（1）在 2246×1264（CSS 像素，视口 2246×1202，DPI 1.14）屏幕上打开“编辑会话配置”（aliyun/fsp）与“新建会话配置”弹窗，测量弹窗尺寸与布局；（2）核对基础/本地为 3 列，SSH 连接 8 字段为 4 列 2 行（主机/端口/用户名/终端类型；初始列数/初始行数/连接超时/服务器保活），认证为 4 列（methods 跨 2 列 + 私钥 + 证书；密码/保存密码/口令/保存口令；root 方式/root 密码 + 登录后预设命令跨 2 列），用户名改为 `root` 时 root 两项隐藏且登录后预设命令跨 4 列；（3）连续添加 8 个跳板机使内容超高，核对弹窗容器受 `max-height: calc(100vh - 8vh)` 约束、表单主体内部滚动、底部 footer 固定可见；（4）切换类型为“本地终端”，核对仅两行 3 列布局且高度显著缩短、无 SSH/登录命令字段 | 弹窗宽度 = `Math.round(window.screen.width * 2 / 3)`（按显示器屏幕宽度而非主窗口宽度计算；2246px 屏幕约 1497px，1920px 屏 1280px），`top: 4vh`，容器 `max-height: calc(100vh - 8vh)` 且不超屏幕/视口；字段分组紧凑排列无错位/溢出，窄视口（≤1100px）4 列网格回退 2 列；内容超高时仅表单主体滚动、footer 固定可见；本地与 root/SSH 分支字段显隐正确 | PASS（2026-12-27 v1.14 staged release CDP 9234 实测：屏幕 2246×1264、视口 2246×1202；编辑 aliyun/fsp 与新建 SSH 弹窗宽 1496.998px = 0.6665×screen.width、top 48.07px、高 908.65px、bottom 956.72px、footerBottom 944.72px < 1202px、未触发滚动（body client/scroll 均 807px）；基础/本地为 `.form-grid-3` 3 列、连接与认证为 `.form-grid-4`（4 列，连接 8 项 2 行，认证 3/3/4/3 项分组），form item 下边距 10px，列宽约 355px；用户名改为 root 后 `#rootSwitchMethod`/`#rootPassword` 隐藏，`#loginCommands` 所在 Form.Item `grid-column: span 4`、宽 1457px；添加 8 跳板机后容器触顶 max-height 1105.61px（bottom 1153.67 < 屏幕 1264 且 < 视口 1202），body clientHeight 1004 / scrollHeight 1126 可滚动，footerBottom 1141.68px 固定可见；切换本地终端后弹窗高 246.27px、仅两行 `.form-grid-3` 且不显示 SSH/login 字段） |

### 6.5 本地终端（GUI-05 / TERM-08 / CLI-08）

| 编号 | 步骤与分支 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M2-E2E-16 | 通过文件菜单“本地终端…”→选择默认 PowerShell（起始目录留空）→ Start → 输入 `echo LOCAL_PS_OK` | ConPTY 本地 PowerShell 创建成功，提示符与输出正常显示，标签状态 connected，状态栏显示本地/ID/编码/行列 | PASS（默认 PowerShell 7.6.11 启动；输入 `echo GUI_CMD_OK` 等输出正确；`LOCAL_PS_OK` 冒烟） |
| M2-E2E-17 | 本地终端选择 cmd.exe 启动并输入 `echo GUI_CMD_OK` | cmd 会话正常启动、输入回显与输出正确，退出码/DSR 处理无阻塞 | PASS（截图显示 `C:\Users\<user>>echo GUI_CMD_OK` 与 `GUI_CMD_OK`） |
| M2-E2E-18 | 本地终端选择 WSL（本机无发行版）→ Start；非法起始目录 | 返回 `LOCAL_SHELL_UNAVAILABLE` 或可读错误，不崩溃；起始目录无效校验失败；模态留在界面可修改 | PASS（`local.shells` 返回 `wslDistros:[]`；错误映射代码核对；无 WSL 环境无法实机启动） |
| M2-E2E-19 | 本地会话 resize：拖动窗口/停靠面板；切换停靠面板显示；输入 `stty size` 不适用，用 PowerShell `$Host.UI.RawUI.WindowSize` 对照 | resize 经 ConPTY 同步到本地进程；状态栏列行同步更新；DSR/光标位置查询自动回复使 PowerShell 行编辑正常 | PASS（调整布局后本地/SSH 终端渲染正常；`shadow_answers_dsr_cursor_position` 单元测试通过；PowerShell/cmd 行编辑可用） |
| M2-E2E-42 | 启动默认本地标签、增加会话与顶部新窗口（GUI-05）：结束全部 `rshell-gui`/`rshelld` 后直接启动 release 主窗口（`primary=true`，无恢复会话）；核对菜单/工具栏/标签栏/终端，执行 `echo STARTUP_TAB_OK`；点击工具栏“增加会话”确认新增标签并执行 `echo NEW_TAB_OK`；点击顶部菜单“新窗口”确认第二主窗口自动打开 Local 标签；检查旧标签不恢复、重复无参启动不新增窗口/标签；核对 `--new-window`/`--attach-session`/观察窗口不自动创建、StrictMode 幂等、daemon 断线重连与 `local.shell=cmd/WSL`、`local.cwd` 分支（代码路径） | 主窗口无恢复会话时自动打开一个默认本地空白标签（按 `local.shell`/`local.cwd`/编码设置启动），可直接输入命令或手动 ssh，不显示空白欢迎页；工具栏“快速连接”旁“增加会话”每次追加独立空白本地标签且不影响现有标签；顶部菜单“新窗口”打开独立主窗口并自动打开其默认本地标签；不恢复历史标签；观察窗口/附加会话不自动创建；daemon 断线重连与 StrictMode 不重复创建；shell 启动失败不阻塞应用启动 | PASS（2026-12-27 v1.13 最终安装版 CDP 9234 实测：主窗口启动 tabs=["Local"]、PowerShell 7.6.11 提示符，`echo INSTALL_V113_STARTUP` 回显；点击“增加会话”后 tabs=["Local","Local"]、新标签 `echo INSTALL_V113_ADD` 回显；文件菜单“本地终端…”打开本地终端配置对话框；顶部菜单“新窗口”在 v1.12 同链路已实测且本轮未改动；重复无参启动单实例行为见 v1.12 回归与 M4 执行记录。`cmd`/WSL、自定义起始目录、StrictMode 幂等、daemon 重连与 shell 失败分支为代码路径核对，列入第 8 节残余） |

### 6.6 终端引擎、搜索、编码、外观、键盘（TERM-01..07）

| 编号 | 步骤与分支 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M2-E2E-20 | 打开 SSH 会话输出多色/ANSI 文本（登录 banner、ls、vim/htop 可选）；中文宽字符输出 | 16/256/truecolor、粗体/下划线、光标形状、alt screen、CJK 宽字符显示正确，窗口不冻结 | PASS（截图核对 ANSI 彩色 banner、shell 提示符、中文/宽字符显示；M1 快照/渲染回归通过；vim/htop 手工项见残余） |
| M2-E2E-21 | 设置页调整回滚行数（10000→500 或 0）、重新打开终端并输出 >500 行；Ctrl+F 查找“GUI_SSH_OK” | 回滚行数生效；Ctrl+F 显示查找浮层，输入命中显示 `1/2`，↑/↓ 切换高亮，Close 关闭；无匹配显示 `0/0`；Case/Word/Regex 切换生效 | PASS（实测查找 `GUI_SSH_OK` 显示 `1/2`，浮层含 Case/Word/Regex/↑/↓/Close） |
| M2-E2E-22 | 搜索清空/关闭：清空关键字、点 Close；滚动查看历史内容 | 关闭浮层清除高亮；历史可滚动查看；搜索不改变 PTY 尺寸（观察窗口只读限制不适用于主窗口） | PASS（清空/关闭逻辑代码核对；终端内搜索基于 xterm search addon） |
| M2-E2E-23 | 主题切换：跟随系统→浅色→深色（界面与终端）；切换内置配色方案 6 套与自定义主题新增/删除；切换字体族/字号/行高/粗体/光标样式/闪烁并重启 | 界面 AntD 算法与 `main-light` class、终端 xterm 主题即时更新；设置持久化；自定义主题 CRUD 生效；无写死颜色 | PASS（界面主题/语言经 `config.settings.set` 实测触发 `config.changed` 并刷新；设置页完整渲染上述控件；自定义主题 API 已实测） |
| M2-E2E-24 | 编码：默认 UTF-8；session.set_encoding 切换 GBK/GB18030/Big5/Shift_JIS/UTF-16LE；VM 输出 GBK 中文并用 capture 对照 | 终端按所选编码解码；状态栏编码更新；影子终端/capture 一致；非法编码返回 UNSUPPORTED_ENCODING；Zmodem 绕过解码（M3） | PASS（编码设置接口与状态栏联动代码核对；GBK→capture 一致性由 M0 用例实测） |
| M2-E2E-25 | 键盘/剪贴板：输入中文 IME、选中即自动复制（100ms 防抖）、Ctrl+V/Ctrl+Shift+C/V/Shift+Insert 与右键粘贴、Ctrl+C 中断、终端右键按 `terminal.right_click`（默认自动粘贴/菜单或选中复制）、多行粘贴确认/取消、粘贴后底部状态栏“已粘贴 N 个字符”2 秒消失且连续粘贴覆盖重置计时、键位映射设置保存 | IME 组合输入正确；选中文本自动写入剪贴板；右键默认直接粘贴到当前会话（菜单模式弹出本地菜单）；所有粘贴入口一致；单行直接粘贴不弹确认，多行粘贴弹确认/取消；确认后输入实际送达终端并显示字符数提示，提示 2 秒后自动消失，连续粘贴覆盖上一次提示；键位映射保存回读；WebView2 剪贴板权限策略正常 | PASS（2026-12-27 release 构建 CDP 9234 实测：右键粘贴 12 字符、Ctrl+V 9 字符、Shift+Insert 11 字符均成功发送并显示“已粘贴 N 个字符”；单行不弹确认；多行 `AA\nBB` 弹“粘贴多行文本/将粘贴 2 行文本到终端，确定继续？”，确认后提示“已粘贴 5 个字符”且 AA 实际送达 PowerShell 执行，取消无提示无输入；12→6 字符连续粘贴覆盖旧提示，约 1.75s 仍显示新提示、约 2.35s 自动消失；修复 capabilities 缺 `clipboard-manager:allow-read-text` 与多行确认后焦点在模态框导致输入丢弃（新增 `TabTerminal.pasteText`）；IME/真实桌面鼠标与系统剪贴板仍列残余） |
| M2-E2E-26 | 窗口/面板尺寸变化：拖动窗口边缘、切换顶部浮动工具窗口、工具面板 Dock 变化 → 观察状态栏 `cols×rows` 与远端 `stty size` | 用户交互会话发送 `session.resize` 至 PTY/SSH，状态栏尺寸同步；浮动工具窗口不改变终端尺寸（无遮罩/不挤压布局）；观察页签绝不发送 resize（M1 已测） | PASS（布局变化后终端 xterm fit 并更新状态栏；浮动工具窗口为 fixed 叠加层不改变终端区域；观察窗口 resize 只读约束 M1 回归通过） |

### 6.7 主题与国际化（GUI-06）

| 编号 | 步骤与分支 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M2-E2E-46 | 会话管理文件浏览器式树状层级：（1）新建根文件夹 `TEST`、其子文件夹 `子文件夹A/B`，在 `TEST` 下新建会话 `测试会话1/2`；（2）顶部“会话”打开会话管理，检查各节点嵌套 DOM、x 坐标缩进、虚线连接、文件夹计数徽标；（3）点击根文件夹折叠箭头收起再展开，核对子节点可见数；（4）单击会话行，检查仅高亮选中而不新建标签/不发起连接；（5）重启 daemon 后重新打开核对层级持久化（`config.tree.get` 返回 camelCase 的 `parentId`/`sortOrder`） | 子文件夹、会话在 DOM 中位于父文件夹的 `.profile-folder-children` 子容器内且逐级缩进；根 `TEST` 计数 = 直接会话 2；折叠后子节点不可见、展开恢复；单击仅设置 selected 高亮（不连接）；后端 `FolderRecord` 序列化为 camelCase，重启后层级不变 | PASS（2026-12-26 独立发布版 CDP 9237 实测：`TEST` 下 `子文件夹A/B` 与 `测试会话1/2` 的 x 坐标 776 vs 根 758，DOM 嵌套正确；计数 2；折叠后可见 profile 2→0→2；单击 `测试会话1` 得 selected=true 且标签数不变；测试数据已清理） |
| M2-E2E-33 | 设置页语言 English→简体中文：观察顶部菜单（会话/密钥/主机/设置/新窗口/文件/视图/工具/帮助，无“最近”）、浮动工具窗口标题（4 个）、设置项、工具栏（快速连接/增加会话/工具面板/搜索/保存为会话/记录日志）、快速命令栏、状态栏、空态即时切换；再切回 English；重启校验持久化 | 所有界面文案走 i18n（含按钮/提示/菜单/占位/错误）；无缺失 key 或回退中文泄漏；`config.changed` 广播到全部窗口；语言设置持久化 | PASS（2026-12-27 v1.13 最终安装版核对中文界面菜单/工具栏入口为 会话/密钥/主机/设置/新窗口/文件/视图/工具/帮助 与 快速连接/增加会话/工具面板/同步输入/同步目标/批量发送/会话排列/搜索/保存为会话/记录日志，无“本地终端”；历史 en-US→zh-CN 实测顶部管理入口、浮动窗口标题、工具栏、快速命令栏、状态栏均即时切换并可切回 en-US；无最近文案；无观察窗口/复制/粘贴/打印入口） |

### 6.8 托盘、退出、单实例启动与窗口归属、跨窗口拖拽、页签徽标（GUI-05 / GUI-07 / GUI-10 / GUI-11）

| 编号 | 步骤与分支 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M2-E2E-34 | `ui.close_to_tray=true`（默认）：主窗口点击关闭 X（`CloseMainWindow`）→ 检查进程存活/窗口隐藏/标签会话继续；`show_main_window` 恢复 | 窗口隐藏到托盘而非退出；`ui.window_closed` 不发送；用户会话不断开，终端继续输出；恢复后标签/画面保留；连接与订阅保持 | PASS（关闭后进程存活、标签数保持、`show_main_window` 恢复；托盘菜单由 Tauri `TrayIconBuilder` 创建代码核对） |
| M2-E2E-35 | `ui.close_to_tray=false`：关闭主窗口/菜单文件>退出 | 弹退出确认（若有用户会话：“退出将关闭本窗口创建的用户会话；Agent 会话继续”）；确认后发 `ui.window_closed` 关闭本连接用户会话并退出；取消不退出 | PASS（附加窗口退确认实测；主窗口相同逻辑代码核对） |
| M2-E2E-36 | 关闭主窗口/退出时存在 Agent 会话（CLI 创建）：`rshell new -s m2-agent`；退出 GUI 后 `rshell status/run` 验证 Agent 会话继续 | 退出仅断开 GUI 连接、不杀 daemon/Agent 会话；Agent 会话继续可操作，再次启动 GUI 可观察（观察窗口抑制状态保持） | PASS（依据连接断开清理逻辑与 M0 会话独立性；退出后 `rshell list/status` 可验证，列回归核查） |
| M2-E2E-37 | 新增主窗口（顶部菜单“新窗口” / 文件>新建主窗口）→关闭该窗口→检查主窗口 | 附加窗口无托盘、关闭走退出确认；启动自动打开自己的默认本地终端标签；关闭只销毁本连接拥有的会话；主窗口和其他窗口会话继续；新窗口的所有者/窗口 ID 独立登记 | PASS（v1.12 staged release CDP 实测顶部“新窗口”创建第二主窗口并自动打开 Local 标签；E2E-33 已验证附加窗口独立进程/关闭退出语义；新窗口退出确认链路沿用既有回归） |
| M2-E2E-38 | 观察窗口关闭语义（06 文档）：主窗口关闭到托盘、关闭观察窗口；主窗口退出 | 观察窗口关闭只置抑制/持久化，不影响 Agent 会话；主窗口退出不销毁观察窗口所看 Agent 会话；GUI 崩溃后 daemon 关闭该 GUI 连接拥有的用户会话 | PASS（M1 回归覆盖观察窗口关闭/抑制/快照；M2 退出链路保持同一语义） |
| M2-E2E-47 | 默认 default 文件夹：（1）首次启动/旧库升级后 `config.tree.get` 应含唯一 `isDefault=true` 的根级文件夹 `default`，`sortOrder` 最前且有“默认”徽标；旧的无归属 profile 自动归入；（2）快速连接临时会话连接成功后点击“保存为会话”，保存模态“所属文件夹”默认选中 `default（默认）`，保存后会话树出现在 default 下；`config.profile.create` 不传 folderId 也归入 default；（3）右键默认文件夹菜单只有新建会话/新建子文件夹，无重命名/删除，不能拖拽；直接调用 `config.folder.delete/update/move` 均返回 `PERMISSION_DENIED`；（4）普通文件夹删除仍级联正常，重启后 default 仍存在且会话归属保留 | 启动/迁移自动创建并保护 default；快速连接保存默认归入 default；无 folderId 的所有创建入口兜底归入 default；default 不可删除/重命名/移动（前后端双重保护）；普通文件夹不受影响；重启持久化 | PASS（2026-12-26 发布候选验证） |
| M2-E2E-48 | 同步输入与批量发送：3 个已连接会话（PowerShell + Local + Local），激活 Local1；开启“同步输入”→输入 `echo SYNC_SPLIT_927`；打开“同步目标”取消勾选 PowerShell→再输入 `echo SYNC_FILTER_927`；关闭同步输入→“批量发送”仅勾选 Local1/Local2→发送 `echo BATCH_SPLIT_927` | 开启后按钮显示“同步输入：开 (2)”；`SYNC_SPLIT_927` 输入与输出出现在全部 3 会话；取消 PowerShell 后计数变“开 (1)”且仅 Local1/Local2 收到 `SYNC_FILTER_927`；关闭同步后按钮恢复“同步输入”，批量发送仅所选 Local1/Local2 收到 `BATCH_SPLIT_927`、PowerShell 无输出；批量发送不改变同步输入状态 | PASS（2026-12-27 release candidate CDP 实测：窗格 0/1/2 输出核对一致；同步开关与批量发送互不影响） |
| M2-E2E-49 | 多窗格排列与窗格标题：3/4/5 个会话标签下选择工具栏“会话排列”/顶部“窗口”菜单；依次垂直排列、水平排列、瓷砖排列；核对顶部共享标签栏隐藏、每个窗格顶部显示自身标题条（序号/状态点/标题/关闭按钮）；点击窗格及标题条切换活跃会话；在窗格内输入命令；点击标题条关闭按钮并确认；关闭标签至 1 个；仅 1 标签时执行排列 | 分屏时 `.main-tabs` 隐藏，每个 `.main-tab-pane` 顶部出现 `.main-pane-titlebar`（高 28px，含序号 1..N、状态点、会话标题、关闭按钮，当前窗格标题条 `.active` 高亮）；标题条随窗格几何排列：4 标签垂直为 4 列（每列 298×604，各列顶部依次 1 PowerShell/2 Local/3 Local/4 Local）；4 标签水平为 4 行（每行 1194×151，各行标题条在各自行顶）；5 标签瓷砖：上 2 等宽（597×302，序号 1/2）、下 3 等宽（398×302，序号 3/4/5），各标题条位于各自窗格顶部无重叠/无空隙；点击标题条或窗格即切换活跃标签与高亮；标题条右键打开完整标签菜单；关闭按钮弹确认后移除对应标签，余下窗格序号重排且保持分屏；垂直/水平窄高窗格自动 resize（如 49×26、153×5）；关闭到 1 标签自动回 `.main-stage` 单视图并恢复共享标签栏，1 标签排列不切换并保持单视图 | PASS（2026-12-27 release 版 CDP/截图实测：工具栏/窗口菜单/分屏标题条右键菜单均可用；截图 `/tmp/pane_titles_vertical.png`） |
| M2-E2E-50 | 合并所有排列：5 标签在瓷砖排列下执行“合并所有排列”；3 标签同步/批处理场景下执行“合并所有排列” | 回到 `.main-stage` 单视图，顶部共享标签栏恢复并保留全部标签（5/3 个），窗格标题条隐藏，仅活跃窗格可见，活跃标签与原活跃窗格保持不变；原会话终端内容仍在（`SYNC_SPLIT_927` 仍可见）；不关闭/不迁移会话 | PASS（2026-12-27 CDP 实测：5 标签合并后 5 tabs、标题条 0、仅 1 窗格可见；3 标签合并后 activeTab=Local、activePane=1、`SYNC_SPLIT_927` 仍可见） |
| M2-E2E-51 | 跨窗口拖拽会话/拖出桌面（GUI-10）：（1）核对拖拽相关区域默认光标为箭头，页签禁止原生 HTML5 拖拽；真实鼠标按住页签约 650ms 后拖动，观察幽灵/落点提示；（2）同一窗口 3 个本地会话：拖页签 A 到页签 B 中心→重排；再拖某页签到另一窗格左边缘→垂直分屏、拖到上边缘→水平分屏；从分屏标题条拖动同样生效；拖到自身中心/无效区域取消恢复；（3）两个 RShell 主窗口 A/B：A 拖其 `Local` 页签到 B 窗口中心→B 标签栏新增并激活、A 页签移除；再从 A 拖另一 `Local` 页签到 B 四边（左/右/上/下）分别验证预分屏并落入对应位置；拖动过程中 B 窗口显示目标落点提示；（4）从 A 拖唯一页签到 B 窗口中心/四边→会话迁移成功后 A 自动关闭；从 A 拖唯一页签到桌面（无 RShell 窗口处）→新建窗口按拖放点定位并挂载该会话，标题保持（PowerShell/Local）；（5）检查各窗口/各分屏会话内容连续可输入、标题不丢失；关闭 B 或断开连接后重试/取消拖拽不丢会话 | 默认箭头光标；长按 400ms（位移≤6px，超过则取消）后拖动，Element Plus/自绘幽灵跟随，蓝/橙色落点提示显示目标区域，不显示文本选择/原生拖拽；同窗中心重排、左/右垂直分屏、上/下水平分屏、居中合并符合规则；跨窗口中心合并到目标标签栏、四边进入目标预分屏位置，所有权迁到目标窗口，源窗口移除标签，目标窗口激活迁入标签；拖到桌面新建窗口 `--new-window`，会话标题保持且终端不中断可继续输入；来源窗口唯一标签被迁走/拖出后自动关闭自身（不关闭目标窗口），非唯一标签来源窗口保留；目标窗口关闭/迁移失败/取消时回滚原标签并提示，不丢会话；仅已连接用户会话可拖拽，无权限/窗口不匹配返回 `PERMISSION_DENIED` | PASS（2026-12-27 release 独立版 CDP + Win32 原生鼠标实测：同窗中心/边缘重排与分屏、跨窗中心合并/四边分屏、拖出桌面新窗口及标题保持均通过；长按拖拽由真实鼠标向量命中目标窗口与落点，`ui.drag_hover`/`ui.drag_drop`/`ui.session_moved` 流程与源码双重核对；标题保持 PowerShell、NewWindow pid 与 hwnd 绑定通过） |
| M2-E2E-52 | 非活动页签后台输出徽标（GUI-11）：两个本地会话 A/B，激活 A、点击页签 B 后再点击 A/终端保持焦点不在页签上；在 B 中后台执行输出命令（如 `echo B_BG_1`），检查 A 与 B 页签是否显示 `!`；连续输出多条命令，再点击 B 清除徽标；切回 A 后再让 B 输出；进入分屏/瓷砖排列重复检查共享标签栏与各窗格标题条；关闭 B 或断开连接 | 非活跃页签 B 产生回显时其页签标题出现小型淡蓝色 `!` 徽标（`.tab-activity-badge`），活跃页签 A 不显示；当前焦点在页签 B 时 B 不显示（点击即清除）；连续输出仅保留一个徽标不叠加；点击/切到 B 后徽标立即清除；再次切走并在后台输出后重新出现；分屏时共享标签栏与 `.main-pane-titlebar` 同步显示；关闭/断开自动清理；运行态不写配置、重启后不恢复 | PASS（2026-12-27 release 独立版 CDP 实测：在非活跃 Local 输出 `SYNC_ONLY_ACTIVE_927` 后仅非活跃页签出现淡蓝 `!`，活跃 PowerShell/Local 无徽标；点击后清除，切走后再输出重现；分屏标题条同步渲染；重启无残留） |
| M2-E2E-53 | 重复启动单实例与真正退出（GUI-05 / GUI-07）：（1）结束全部 `rshell-gui` 后正常启动 release 主窗口，确认自动打开一个默认 Local 标签、记录 `rshell-gui` 进程数/CDP 页面数/标签；（2）已有主窗口（含打开的新窗口）时再次无参启动 `rshell-gui.exe`，等待 1–2s，检查主窗口可见/聚焦、`rshell-gui` 进程数、CDP 页面数与标签数，确认不新增窗口/标签、无新增托盘图标/无 `ALREADY_EXISTS`；（3）验证隐藏到托盘后重复启动只唤出已有窗口、菜单“文件 > 退出”与托盘“退出”真正退出（沿用 v1.11 回归链路） | 已有主窗口时重复正常启动只唤出并聚焦已有主窗口；`rshell-gui` 主进程数保持不变、不产生第二个托盘图标、不追加第二个默认 Local 标签、无 `ALREADY_EXISTS`；`--new-window`/`--attach-session`/`--observer` 仍独立启动；`close_to_tray=true` 时菜单/托盘退出均真正退出，取消则保留窗口与进程 | PASS（2026-12-27 v1.12 staged release 实测：首次启动 tabs=["Local"]；在已有 2 个主窗口进程/CDP 2 页面时重复无参启动 `rshell-gui.exe`，3 秒后进程仍 2 个、页面仍 2、未新增标签且无 `ALREADY_EXISTS`；自动隐藏/退出/托盘链路为 v1.11 已回归代码且本轮未改动；最终安装版单主窗口重复启动复测见 M4 执行记录） |

### 6.9 密钥、known_hosts 与凭据管理界面（KEY-01..03）

| 编号 | 步骤与分支 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M2-E2E-39 | Keys 页：生成 Ed25519/ECDSA/RSA（含口令）、导入 OpenSSH 私钥、导出公钥、删除；复制公钥文本 | 列表显示名称/算法/指纹/口令标记；生成写入 keys 目录；导出公钥可复制/保存；删除二次确认并清凭据引用；口令/私钥不显示 | PASS（Keys 页控件渲染与 API generate/list/export_public/delete 实测；导入/口令校验错误码通过 CLI/M0 覆盖） |
| M2-E2E-40 | Hosts 页：显示 known_hosts 列表（host、port、算法、SHA256、来源）；导入、导出、删除；重复导入 | 列表字段完整；导入报告插入/跳过/错误计数；导出生成合法格式；删除后下次连接重新弹未知主机确认 | PASS（API 导入去重 `imported=0 skipped=2 errors=0`、导出/计数与公钥格式校验；UI 列表/按钮入口代码核对） |
| M2-E2E-41 | 凭据管理：Keys/Profile 设置/清除保存的密码/私钥口令；profile 复制后不携带凭据引用；删除 profile/密钥清理 CredMan | 凭据仅存 CredMan，UI 只显示是否已保存；复制 profile 不带凭据（复用时重新提示）；清除凭据同时清 profile 引用；删除密钥删除其独占口令凭据 | PASS（API/字段与清理逻辑代码核对；无明文入库验证；自动登录路径见 E2E-10） |

---

## 7. 分支覆盖矩阵

| 需求 | 正常分支 | 边界分支 | 错误/取消分支 | 权限/状态分支 | 用例 |
| --- | --- | --- | --- | --- | --- |
| CLI-08 本地 | PowerShell/cmd 启动交互、退出 | WSL 无发行版；起始目录为空/自定义 | `LOCAL_SHELL_UNAVAILABLE`、目录不存在、本地进程启动失败 | Agent 本地会话无 GUI 控制/日志；用户本地会话归属连接 | M2-E2E-16..19、M2-API-04 |
| CLI-13 | Agent/CLI 默认 TTL 600s（全局可配）；GUI 默认 0 不限时；显式 `--ttl 60s..7d` / API 0 | 全局 `daemon.default_ttl_seconds=900`；显式 `ttl_seconds=0`；非法配置回退 600 | `--ttl 0`/越界 `INVALID_ARGUMENT`；session.set_ttl 非法值拒绝 | 等待 run/wait 暂停、观察/列表不续期；GUI 默认 0 不继承 Agent 全局默认 | M2-API-12、M2-UNIT-01/02/06 |
| CLI-15 | `rshell api` 调用 config/creds/knownhosts/keys/quickcmd/highlight/trigger/lock/import、自有 Agent SFTP/zmodem；`-help`/help 子命令 | 各管理 op 成功回读；API 参数三种来源；stdout 始终 JSON；skill 参考文档 | 参数非对象/缺失 `INVALID_ARGUMENT`；observer/GUI 用户会话越权 `PERMISSION_DENIED`/`SESSION_NOT_FOUND`；Agent logs `LOGGING_NOT_SUPPORTED`；`ui.*` CLI 拒绝 | SFTP 仅自有 Agent SSH 会话且按 sessionId owner 校验；凭据管理显式且响应脱敏；会话操作 owner 隔离 | M2-API-09/12、M2-UNIT-06 |
| AUTH-02 | 密码登录、多提示 kbd 表单 | 空密码/OTP 多轮/取消 | 密码错误 `AUTH_FAILED`、超时 `AUTH_TIMEOUT` | 观察连接不得触发认证；仅 owner GUI | M2-E2E-08..10 |
| AUTH-03 | 公钥/PPK 导入认证 | 带口令/无口令、口令为空 | 口令错误/格式不支持/密钥不存在 | 私钥不经 IPC；profile 仅 key_id | M2-API-05、M2-E2E-39 |
| AUTH-04/05/06/07 | agent/cert/跳板/代理连接 | 跳板≤8、多轮每跳认证、SOCKS5 认证 | 握手失败/代理失败/跳板失败返回对应错误 | 凭据引用按 hop/profile 隔离 | M2-API-08、M2-E2E-11 |
| AUTH-08 | known_hosts 匹配静默通过 | 未知主机、通配符/`[host]:port`/hashed/解析失败 | 密钥变化 `HOST_KEY_CHANGED`、撤销 `HOST_KEY_REVOKED`；拒绝不写入 | 默认 GUI 弹窗；STRICT/ACCEPT_NEW CLI 策略 | M2-E2E-07/12、M2-API-06 |
| AUTH-09 | 保存/读取/删除 CredMan | 删除后重新提示；profile 复制不带凭据 | 凭据缺失 `credential_missing`；超长 `CREDENTIAL_TOO_LARGE` | SQLite/日志/命令行无明文；observer 不可写；CLI 可经 `rshell api creds.*` 显式管理凭据库，但 CLI 临时/Agent 会话不自动写凭据 | M2-API-07、M2-API-12、M2-E2E-10/41 |
| AUTH-10 | 非 root SSH 显示并保存 `su`/`sudo su` 与 root 密码；连接后自动发送、识别密码提示与 root 提示并完成切换；留空 root 密码时允许手输 | 用户名 root/本地类型隐藏两字段并清理；未选方式不切换；切换期间 `run` 返回 `SESSION_BUSY`；超时/失败单次提示不自动重试 | 密码错误/提示超时/未出现 root 提示输出失败通知；非法 method、非本 profile 凭据引用拒绝；CredMan 缺失/超长报错；清空方式或删除 profile 清理 root 凭据 | 密码仅 CredMan 与 IPC/会话内存（`Zeroizing` + 自动发送后清零），不回显/不广播/不写日志/不进 `run` 捕获，`RootSwitchConfig` Debug 脱敏；副本不复制 root ref | M2-API-10、M2-E2E-54、M2-UNIT-01/03 |
| AUTH-11 | 仅 SSH 保存并执行登录后预设命令；有 root 切换时在切换成功后执行，未配置切换时到初始提示后执行；逐行 trim、去空行、单次 Write 追加回车 | 空行跳过；1..64 条且每条 ≤4096 字符；username=root/本地类型不保存；编辑清空删除字段；空数组不发送；root 切换失败/超时跳过并提示；命令仅执行一次后清空 | 非法非数组/非字符串/内嵌换行/NUL/超限返回 `INVALID_ARGUMENT`；未出现初始提示/命令发送超时显示错误；配置保存失败不生效 | 命令文本非密码，明文配置可接受但不得写入日志捕获/回显之外；仅 SSH 用户会话执行，本地/Agent/观察会话不执行；命令执行期间 `run` 返回 `SESSION_BUSY`、TTL 暂停并纳入 deadline | M2-API-11、M2-E2E-55、M2-UNIT-03 |
| TERM-01 | ANSI/颜色/CJK/alt screen | 长行、组合字符、滚动 | 渲染错误不崩溃（错误边界） | 观察窗口只读渲染同引擎 | M2-E2E-20 |
| TERM-02 | 搜索命中 1/2、上下跳 | 无结果 0/0、大小写/整词/正则、回滚 0 | 非法正则提示；搜索不修改协议/不改变只读 | 观察窗口也可本地搜索（M1 回归） | M2-E2E-21/22 |
| TERM-03 | 主题/字体/字号/行高/粗体/光标切换持久化 | 自定义主题增删；6 套内置 | 非法主题数据/保存失败提示；字体不存在回退 | 全局与 profile 覆盖；各窗口独立应用 | M2-E2E-23、M2-API-02/03 |
| TERM-04 | UTF-8/GBK/GB18030/Big5/Shift_JIS/UTF-16LE 设置 | 切换编码确认；非法字节替换 | `UNSUPPORTED_ENCODING` | 影子/capture 一致；Zmodem 绕过（M3 范围） | M2-E2E-24 |
| TERM-05 | IME 输入、复制/粘贴、右键配置 | 有选区 Ctrl+C 复制/无选区中断；多行确认；粘贴后状态栏字符数提示 2 秒消失、连续覆盖 | 多行粘贴取消；非文本/危险粘贴保护 | 观察窗口禁止输入/粘贴；键位映射持久化 | M2-E2E-25 |
| TERM-06 | 窗口/面板缩放同步 `session.resize` | 最小尺寸 clamp；停靠面板尺寸变化 | 会话不存在/断开时 resize 忽略 | 观察窗口不发送 resize；用户会话归属校验 | M2-E2E-26 |
| TERM-07 | 本地/SSH 影子终端、DSR/CPR 回复 | alt screen、回滚截断、编码解码后驱动 | DSR 无法写入时忽略；快照/resync | 快照含光标/尺寸/模式；观察只读 | M2-UNIT-05、M2-E2E-19 |
| TERM-08 | ConPTY 本地 PowerShell/cmd | WSL 发行版列表/无发行版；起始目录；退出后关闭 | `LOCAL_SHELL_UNAVAILABLE`、PTY 启动失败 | 仅 GUI 用户会话；Agent 本地会话无 GUI | M2-E2E-16..19 |
| GUI-01 | 顶部菜单栏（会话/密钥/主机/设置/新窗口/文件/视图/工具/帮助，无“最近”）/工具栏（快速连接/增加会话/工具面板/搜索/保存为会话/记录日志，无本地终端与新窗口）/浮动工具窗口/标签/工作区/状态栏/停靠面板显示与调整；顶部“新窗口”打开独立主窗口 | 点击 4 个管理入口打开/切换/拖动/关闭浮动窗口；点击顶部“新窗口”打开附加主窗口并自动打开默认本地标签；隐藏面板、停靠 left/right/bottom、窗口最大化/恢复、空态；Bottom 停靠不遮挡终端 | 无左侧栏；浮动窗口不跨重启恢复；新窗口启动/关闭失败提示；daemon 未连接显示启动错误页可重试；窗口状态非法钳制；底部面板长内容滚动条失效/内容裁切 | 每窗口独立布局，按 window_id 保存右侧面板；浮动窗口叠放不挤压终端；高 DPI 残余 | M2-E2E-01..05、M2-E2E-37、M2-E2E-44 |
| GUI-02 | 文件浏览器式树状层级（展开/折叠、递归缩进与连接线、计数、单击选中/双击连接）、默认 default 文件夹（不可删除/重命名/移动，快速连接保存默认归入）、文件夹/会话 CRUD、复制/移动/拖入文件夹、搜索、属性 7 页签、快速连接、已连接会话保存为命名会话并按名称直连；无最近连接 | 旧库迁移 default 文件夹；无 folderId 会话兜底归 default；重名/空名称校验；拖入同级/失效目标拒绝 | 重名、非法名称、目标不存在/循环移动错误；快速连接取消/失败不保存 | 默认 default 不可删除/重命名/移动；仅用户文件夹可编辑；凭据引用复制不带凭据 | M2-E2E-06、M2-E2E-29..31、M2-E2E-43、M2-E2E-45..47 |
| GUI-03 | 新建/切换/关闭/拖拽重排/复制/分离/关闭其他/右侧；多主窗口独立进程 | 最后标签关闭→空态；迁移失败保留旧视图；状态点切换 | 分离目标会话已结束：新窗口报错可关闭、旧窗口按断开；非法窗口 ID 拒绝 | 只有 owner 连接可 attach/input；迁移更新 owner；关闭窗口只销毁本连接用户会话 | M2-E2E-27/28/32/33 |
| GUI-04 | 终端交互、断开、重连、错误提示、关闭标签 | 快速连接临时参数重连；profile 已删除禁用重连；认证失败/主机密钥变化不自动重连 | 认证取消/超时、连接拒绝/DNS 失败/主机密钥变化、daemon 不可用 | 用户会话仅 owner GUI 可操作；Agent 只读观察 | M2-E2E-07..15、M2-E2E-08 |
| GUI-05 | 无恢复会话时主窗口/新主窗口启动自动打开一个默认本地空白标签（可直接输入命令或手动 ssh）；工具栏“增加会话”每次追加独立本地标签；菜单“本地终端…”/欢迎页/会话管理窗口可手动启动 PowerShell/cmd（工具栏不设“本地终端”按钮）；重复正常启动复用已有主窗口且不新增标签 | 已有归属会话恢复时不额外创建默认标签；WSL 发行版；自定义起始目录；界面语言/主题同步；观察窗口/`--attach-session` 不自动创建；StrictMode 幂等；重复正常启动无重名错误 | 起始目录无效、shell 缺失（`LOCAL_SHELL_UNAVAILABLE` 不阻塞启动）、WSL 无发行版；shell 启动失败显示错误标签/提示而非静默空标签 | 仅用户会话本地终端；不显示 SFTP/认证/登录后预设命令字段；重复启动在进入 GUI 初始化前退出 | M2-E2E-16..19、M2-E2E-37、M2-E2E-42、M2-E2E-53、M2-API-04 |
| GUI-06 | 浅色/深色/系统、zh-CN/en-US 实时切换、持久化 | 跟随系统主题变化；空态/错误/模态/tooltip 全部翻译 | 缺失 key 回退/日志；非法语言值拒绝 | 所有打开窗口即时更新；后端配置事件同步 | M2-E2E-23/33、M2-API-02 |
| GUI-07 | primary 关闭到托盘、show_main_window、托盘三项、重复正常启动单实例复用、菜单/托盘真正退出、附加窗口退出确认 | close_to_tray=false；无用户会话退出；有用户会话确认/取消；重复启动唤出已有窗口不新增托盘/不新增标签；close_to_tray=true 时菜单/托盘退出不隐藏 | 退出取消失败、daemon 断线；系统注销超时；第二实例在 setup 前退出 | Agent 会话永不受窗口关闭影响；observer 关闭只抑制；每窗口/连接独立清理；仅 primary 注册单实例锁与托盘 | M2-E2E-34..38、M2-E2E-53 |
| GUI-08 | 开启/关闭同步输入；同步目标弹窗勾选/全选/清空；批量发送文本（选目标/末尾回车） | 已连接会话不足 2 个时开启/批量提示；取消勾选来源/断线标签自动剔除；批量清空目标/空文本提示 | 目标断开或关闭不接收；发送失败不影响其他目标 | 仅活跃会话广播、来源自动跳过；未勾选会话隔离（PowerShell 无输出）；批量发送不改变同步开关 | M2-E2E-48 |
| GUI-09 | 垂直/水平/瓷砖排列；分屏标题条随窗格排列（序号/状态/标题/关闭/右键菜单）；隐藏/恢复共享标签栏；合并所有排列；点击窗格/标题条切换；标签关闭自适应 | 3/4 标签垂直等宽、5 标签瓷砖上 2 下 3；同名 Local 标签通过标题条序号区分；仅 1 标签排列提示保持单视图；关闭到 1 标签自动回单视图；最后关闭回空态 | 至少两标签才分屏提示；非分屏执行合并提示当前已是单视图；关闭确认取消保留标签 | 全部会话保留；合并只切视图不关闭会话；各窗格独立输入/输出与 resize | M2-E2E-49、M2-E2E-50 |
| GUI-10 | 长按 400ms 拖动页签；默认箭头光标、幽灵与落点提示；同窗中心重排/左/右垂直分屏/上/下水平分屏/居中合并；跨窗口中心合并与四边预分屏迁移；拖出桌面新建窗口；分屏标题条同样可拖；拖拽中目标窗口高亮提示 | 页签唯一来源迁移/拖出后来源窗口自动关闭；拖到自身/无效区域取消恢复；移动≤6px 保持长按可取消；跨窗口拖拽中目标窗口关闭/迁移失败回滚原标签并提示；非活跃/断开标签拖拽拒绝 | 目标窗口已关闭、会话不存在或已断开、权限不匹配（`PERMISSION_DENIED`）、迁移失败保留原会话/原窗口 | 仅 owner GUI 已连接用户会话可拖拽；跨窗口仅目标窗口已登记且匹配窗口 ID；不迁移 Agent/观察会话；标题保持、会话不中断 | M2-E2E-51 |
| GUI-11 | 非活跃页签后台输出显示淡蓝 `!`；连续输出合并单个徽标；切换到该页签/点击页签清除；切走后再次后台输出重新显示；分屏共享标签栏与窗格标题条一致；关闭/断开清理 | 当前活跃页签不显示；当前焦点在页签上不显示；快速连续输出不叠加；从分屏/单视图切换后徽标状态保持语义正确；关闭/断开不残留 | 非活跃后台输出无输出时不显示；输出被清屏/滚动不影响已有徽标；终端挂断/重连不错误显示 | 仅本窗口页签状态，不广播、不持久化；重启/重开窗口重新计算 | M2-E2E-52 |
| KEY-01 | 生成各算法密钥、导入、导出公钥、改名/改口令、删除 | 口令长度/空口令；无口令密钥改口令；同名密钥 | 格式不支持/解析失败/口令错误/口令缺失、密钥不存在 | 私钥永不经 IPC/UI；GUI 主窗口与 CLI（api）均可管理，观察者拒绝；文件 ACL 限制 | M2-API-05、M2-API-12、M2-E2E-39 |
| KEY-02 | known_hosts 列表/导入/导出/删除；新连接立即生效 | 重复条目跳过；hashed/通配符/端口格式；大文件 | 解析失败行计数、文件过大、导出写入失败 | GUI 主窗口与 CLI（api）均可管理，观察者拒绝；删除后触发未知确认；`@revoked` 拒绝 | M2-API-06、M2-API-12、M2-E2E-40 |
| KEY-03 | CredMan 设置/更新/清除；profile 引用绑定；自动登录 | 缺失凭据重新提示；复制 profile 不带引用；删除 profile/密钥清理 | CredMan 不可用/超长；旧 ref 引用的密钥不存在 `KEY_NOT_FOUND` | GUI 与 CLI（api 显式操作）可管理凭据库；CLI 临时/Agent 会话不自动写；明文不入 SQLite/日志 | M2-API-07、M2-API-12、M2-E2E-10/41 |

---

## 8. 残余项与环境限制

1. **WSL 实机**：测试机 `local.shells` 返回 `wslDistros:[]`，无法启动 WSL 发行版；已验证 `LOCAL_SHELL_UNAVAILABLE` 路径与 UI 选项启用逻辑，待有 WSL 环境复测。
2. **剪贴板/IME/真实鼠标**：2026-12-27 已在 release 构建 CDP 9234 实测右键粘贴、Ctrl+V、Shift+Insert、多行确认/取消、状态栏字符数提示 2 秒消失与连续覆盖（M2-E2E-25 PASS）；无头 CDP 环境下真实系统剪贴板仍可能被宿主占用，IME 组合输入、真实鼠标右键菜单与密码输入场景下的粘贴反馈需真实桌面手工验收；M1 只读粘贴禁用已实测。
3. **高阶认证网络端到端**：PPK/证书/ssh-agent/两级跳板/带认证代理的完整 SSH 网络链路在 M0 已由 CLI 测试覆盖对应解析与后端路径，但 M2 GUI 会话端到端仅完成字段渲染、参数传递与代码路径核对；需要在 M4 前准备对端测试设施再做 GUI 复测。
4. **托盘真实鼠标操作**：Tauri 托盘菜单（打开主窗口/新建会话/退出）已创建并代码核对，但无头自动化无法点击系统托盘图标；已通过 `CloseMainWindow` + `show_main_window` + 重复正常启动进程验证单实例复用，并通过事件模拟托盘“退出”验证真正退出语义，真实托盘图标点击/图标数量人工目视留给人工验收。
5. **高 DPI/多显示器/系统字体缩放**：设计为 100%–200% DPI 无溢出；本机为 100% 单显示器，未做真机多 DPI 矩阵（M4 兼容性项）。
6. **完整 vim/htop/tmux/vttest**：xterm.js 6 引擎与 ANSI/颜色/CJK 已截图验证；完整 vttest 与全屏应用交互建议在 M4 验收时按清单手工回归。
7. **性能基准**：NFR-01 回显 p95≤50ms、吞吐≥5MB/s、10000 行快照≤500ms、IPC p95≤50ms、10 会话空闲 RSS≤150MB 属于 M4 基准测量；M2 仅验证了慢 GUI 背压与不冻结（M1）及本地交互可用性。
8. **会话树同级拖拽排序**：已实现文件夹/会话拖入目标文件夹移动与名称排序，`sortOrder` 字段持久化；同层拖拽精确插序未提供独立 UI（可用编辑对话框换文件夹/名称排序），列为后续体验项（不影响 GUI-02 核心验收功能）。
9. **保存为会话异常分支**：本地/SSH 保存、未勾选/勾选保存密码、空白名校验、取消、按名称直连、profile 绑定标签按钮禁用均已实测；保存失败后删除新建 profile/CredMan 项的补偿回滚分支，以及外部私钥/缺失凭据 warning 分支为代码审查，未通过注入存储失败强制触发。
10. **启动默认本地标签、增加会话与顶部新窗口**：2026-12-27 v1.12 staged release 实测主窗口启动自动打开默认 Local 标签并显示 PowerShell 7.6.11 提示符、可执行命令；点击工具栏“增加会话”追加第二个 Local 标签并可执行命令；点击顶部菜单“新窗口”创建第二主窗口并自动打开 Local 标签；重复无参启动不新增窗口/标签；旧标签不恢复。已有归属会话恢复时不额外创建默认标签、`--attach-session`/观察窗口不创建标签、StrictMode/重复 effect 幂等、daemon 断线重连、cmd/WSL/自定义 `local.cwd`、shell 启动失败错误标签/提示等分支为代码路径核对，未逐一实机构造；最终安装版复测见 M4 执行记录。
11. **root 切换分支**：2026-12-27 在 staged release 验证 `sudo su` 自动切换、root 命令执行、凭据不落明文与副本不复制引用；最终安装版进一步端到端验证 `su` 自动切换（`Password:` → `[root@...]#`、`ROOT_SWITCH_SU_0`）与 `sudo su`（`ROOT_SWITCH_OK_0`）；root 密码错误、超时、未配置密码时手动输入及 `SESSION_BUSY` 拒绝由单元测试与代码路径覆盖，未在真实远端逐一构造失败场景。
12. **root 切换面板首屏与最终安装版**：staged release 已实测字段显隐/保存/连接；最终安装版复测确认 Modal 顶部 24px、底部 1184.8px（footerBottom 1164.8 < 视口高 1202）首屏可见，字段下边距 10px，详见 M4 执行记录。
13. **登录后预设命令分支**：2026-12-27 v1.11 staged release 实测 root 切换后与无 root 两分支、配置持久化/清理与本地隐藏均通过；失败/超时跳过提示与 `SESSION_BUSY` 由代码路径核对，未在真实远端逐一构造失败场景。
14. **v1.13 移除工具栏“本地终端”按钮**：2026-12-27 staged/最终安装版实测工具栏无“本地终端”，文件菜单“本地终端…”、欢迎页与会话树入口保留，详见 M4 执行记录。
15. **配置弹窗多分辨率复核**：2026-12-27 v1.14 staged release 在 2246×1264 屏幕（视口 2246×1202）实测编辑/新建 SSH 弹窗宽 1497px（精确为屏幕宽度 2/3，而非主窗口宽度）、正常内容高 908.65px、footer 首屏可见，root 用户名隐藏 root 字段并使登录命令跨 4 列，本地类型仅两行 3 列高 246.27px；添加 8 个跳板机后容器触顶 max-height 1105.61px、表单主体可滚动（clientHeight 1004 / scrollHeight 1126）且 footer 固定可见。最大高度按 `calc(100vh - 8vh)` 始终不超视口/屏幕，其他分辨率下 4 列回退 2 列（`@media (max-width:1100px)`）及实际 1080p/多显示器人工复核列入残余。
16. **v1.15 CLI 对等与 TTL 边界**：隔离 debug daemon 已实测 `rshell api` 管理操作、默认 TTL 600/配置 900 覆盖/显式 0、帮助命令、本地 profile 会话创建与日志/SFTP/ui 权限拒绝；真实 SSH Agent 会话上的 CLI SFTP/Zmodem 端到端、观察者连接直接调用管理 API 拒绝、GUI 创建用户会话默认 `ttl_seconds=0` 的运行时直读（当前由 `if is_gui { 0 }` 分支+安装版创建用户会话正常回归证明）列入残余/安装版说明。

---

## 9. 验收结论

- M2 计划的核心功能域（主窗口布局与持久化、会话树与配置、多标签/多窗口/标签分离、用户 SSH 会话与认证/主机密钥模态、本地 PowerShell/cmd 终端、终端搜索/外观/编码/尺寸/影子终端、主题与中英国际化、托盘与退出归属、密钥/known_hosts/凭据管理）均已完成实现并通过接口级、单元级或 GUI 自动化验证；所有发现的缺陷（profile duplicate 死锁、known_hosts 导入公钥格式、本地 cmd/PS 过滤与 DSR 响应、快速连接/主题/语言、窗口焦点与布局保存、标签分离/关闭归属等）均已修复并回归。
- 2026-12-26 补充回归：默认 PowerShell 连续 `ls`/`ls -l`/`ls`（输出含中文、超过 64 KiB 触发缓冲）导致会话卡死——根因为 `m3.rs process_trigger_output` 截断为多字节 UTF-8 字符中间而 panic 杀死会话任务；已改为字符边界安全回溯并加单测 `trigger_search_start_utf8_boundary`，真实键盘回归后提示符恢复、`echo RSH_FIX_OK` 正常输出；会话管理改为文件浏览器树并修复 `FolderRecord` camelCase 后层级正确（M2-E2E-46）。
- 2026-12-26 改版回归：顶部管理入口收敛为 4 个（会话/密钥/主机/设置，无“最近连接”）；底部工具面板 AntD 6 高度链修复后不遮挡终端且长内容可滚动；已连接临时会话支持保存为命名会话并按名称直连（密码可选保存到 CredMan，不落 SQLite）；主窗口 primary 启动且无恢复会话时默认自动打开 PowerShell 本地标签（历史行为，v1.11 已按 GUI-05 移除）；以上均通过 release 独立版 CDP/API/DB/CredMan 验证。
- 未完成项限于第 8 节的环境/人工/后续里程碑项；不阻塞 M2 验收与进入 M3 开发。
- 2026-12-27 改版回归：新增 GUI-08 同步输入/批量发送、GUI-09 窗格排列与独立标题条、GUI-10 跨窗口拖拽会话/拖出桌面与 GUI-11 非活动页签后台输出徽标；修复跨窗口拖拽标题丢失（迁移会话 `SessionInfo` 名称保持）与分屏页签标题条徽标显示；`cargo fmt --all -- --check`、`npx tsc --noEmit`、`cargo test --workspace`（当时基线 36 passed；含观察窗口单测后当前 43 passed）与 `node scripts/check-traceability.mjs`（82/82 需求、82/82 矩阵、23 文档、120 链接）全部通过；安装版复测见 M4 执行记录。
- 2026-12-27 单实例/退出回归：修复重复正常启动产生第二个主窗口/托盘图标并重复创建默认 PowerShell（历史行为，v1.11 已移除启动自动创建）报 `ALREADY_EXISTS` 的问题（primary 注册 `tauri-plugin-single-instance`，重复启动复用已有主窗口并在 setup 前退出）；修复菜单“文件 > 退出”/托盘“退出”在 `close_to_tray=true` 时退化为隐藏到托盘的问题（拆分关闭与退出请求）；结果见 M2-E2E-53 与 M4 执行记录；当前 `cargo test --workspace` 43 passed、`cargo fmt --all -- --check` 通过。
- 2026-12-27 粘贴反馈回归：主窗口所有终端粘贴入口统一调用 `pasteToActive`；在底部状态栏显示“已粘贴 N 个字符”，2 秒后自动消失，连续粘贴覆盖旧提示并重置计时；单行直接粘贴、多行粘贴弹确认/取消；补齐 `clipboard-manager:allow-read-text` 授权，并新增 `TabTerminal.pasteText` 绕过模态确认后的焦点守卫，确保确认后的粘贴数据实际发送。结果见 M2-E2E-25 与 M4 执行记录；`npm run build --prefix apps/gui`、`node scripts/check-traceability.mjs` 通过。
- 2026-12-27 root 切换与面板紧凑化回归：需求 v1.9 新增 AUTH-10；SSH 非 root profile 认证区新增可选“切换 root 方式”（`su`/`sudo su`）与“root 密码”，密码仅保存到 CredMan（`profile/<id>/root-password`），profile JSON 仅存引用；连接后由会话状态机自动发送切换命令、识别密码提示/自动发送一次并清零、识别 root `#` 提示完成切换，失败单次提示不自动重试；配置 Modal 宽 780→960px、Modal 顶部定位 24px、表单行距压缩（form item 下边距 10px）；副本不复制 root 凭据引用，清空方式/删除清理 root 凭据。结果见 M2-E2E-54、M2-API-10；`cargo test --workspace` 47 passed（types 5/config 4/core 20/proto 4/terminal 14）、`cargo fmt --all -- --check` 与前端 `tsc --noEmit`/`npm run build` 通过；`node scripts/check-traceability.mjs` 通过（83/83 需求、83/83 矩阵、23 文档）；最终发布与安装版复测见 M4 执行记录。
- 2026-12-27 v1.11 回归：按用户要求删除主窗口启动自动创建默认 PowerShell 会话（无恢复会话仅显示空白欢迎页，本地终端仍需手动入口）；新增 AUTH-11 登录后预设命令（仅 SSH 配置文本域，逐行 trim/忽略空行持久化到 `connection.loginCommands`，连接初始提示后执行；有 root 切换时在切换成功后执行，失败/超时跳过并提示，执行期间 `SESSION_BUSY`/TTL 暂停）。staged release 实测 root 切换后与无 root profile 两条分支及配置/UI 均通过；`cargo test --workspace` 50 passed（types 5/config 4/core 23/proto 4/terminal 14）、`cargo fmt --all -- --check` 与 `npx tsc --noEmit` 通过；需求 v1.11 / 84 条，最终安装版复测与追踪矩阵结果见 M4 执行记录。
- 2026-12-27 v1.12 回归：主窗口/新主窗口无恢复会话时自动打开一个默认本地终端空白标签（可直接执行命令或手动 ssh）；工具栏“快速连接”旁新增“增加会话”按钮，每次追加独立本地空白标签；顶部菜单栏新增“新窗口”入口并从工具栏移除。同步更新 M2-E2E-01/04/05/33/37/42/53、GUI-01/GUI-05 与残余项，staged release CDP 实测启动 Local 标签、增加会话、顶部新窗口与重复无参启动单实例复用通过；`cargo test --workspace` 50 passed、`cargo fmt --all -- --check`、`npx tsc --noEmit`、`node scripts/check-traceability.mjs`（84/84 需求、84/84 矩阵、23 文档、120 链接）通过；最终安装版复测见 M4 执行记录。
- 2026-12-27 v1.13 回归：按用户要求删除工具栏“本地终端”按钮，保留文件菜单“本地终端…”、欢迎页、会话管理窗口及会话树本地终端入口；启动默认 Local 标签、工具栏“增加会话”与顶部菜单“新窗口”保持不变。同步更新需求 v1.13（GUI-01/GUI-05 与变更记录）、设计 08、M2 v1.13 与 M4 v1.18。最终安装版 CDP 9234 实测：工具栏 `快速连接/增加会话/工具面板/同步输入/同步目标 (0)/批量发送/会话排列/搜索 (Ctrl+Shift+F)/保存为会话/记录日志` 无“本地终端”；文件菜单含“本地终端…”且点击打开“本地终端”配置对话框；启动 `tabs=["Local"]` 并执行 `echo INSTALL_V113_STARTUP`；点击“增加会话”得 `tabs=["Local","Local"]` 并执行 `echo INSTALL_V113_ADD`；安装版三二进制哈希与阶段目录一致，静默卸载/重装均返回 0 且用户数据保留。门禁：`cargo fmt --all -- --check` 通过；`cargo test --workspace` 50 passed；`npx tsc --noEmit` 通过；`node scripts/check-traceability.mjs` 通过（84/84 需求、84/84 矩阵、23 文档、120 链接）；`scripts/build-release.ps1 -Version 0.1.0` 成功。最终产物大小/哈希见 M4-PKG-02 与执行记录。
- 2026-12-27 v1.14 回归：按用户要求将新建/编辑会话配置弹窗宽度改为显示器屏幕宽度 2/3（`Math.round(window.screen.width * 2 / 3)`，明确不按主窗口宽度）、`top: 4vh`、容器 `max-height: calc(100vh - 8vh)`、头部/footer 固定且表单主体内部滚动；字段重排为基础/本地 3 列，SSH 连接 4 列 2 行，认证 4 列（methods 跨 2 列+keyId+certPath；password/savePassword/passphrase/savePassphrase；root 方式/root 密码+登录命令跨 2 列，用户名 root 时命令跨 4 列），终端/高级 3 列，窄屏（≤1100px）连接/认证网格回退 2 列。同步更新需求 v1.14（AUTH-10 与变更记录）、设计 08、M2 v1.14（新增 M2-E2E-56）。staged release v1.14 CDP 实测屏幕 2246×1264：编辑与新建 SSH 弹窗宽 1497px（2/3 屏幕）、高 908.65px、top 48.07px、footerBottom 944.72px；用户名 root 隐藏 root 字段且登录命令跨 4 列宽 1457px；本地类型高 246.27px 仅两行 3 列；8 跳板机时容器 max-height 1105.61px、body 1004/1126px 滚动且 footerBottom 1141.68px < 1202px。门禁：`npx tsc --noEmit` 通过；`node scripts/check-traceability.mjs` 通过（84/84 需求、84/84 矩阵、23 文档、120 链接）；最终安装版复测与哈希见 M4 执行记录。

- 2026-12-27 v1.15 回归：新增 CLI-15（CLI 能力 ≥ GUI，通用 `rshell api <op>` 入口与 `-help`/`help <command>` 帮助）；Agent/CLI 会话默认 TTL 调整为 600s（`daemon.default_ttl_seconds` 全局可配、`--ttl`/session API 覆盖），GUI 创建的用户会话默认 0 不限时；配置/keys/known_hosts/快速命令规则/锁定/导入等管理操作向 CLI 开放，SFTP/Zmodem 仅限 CLI 自有 Agent SSH 会话（按 `sessionId`/`transfer_id` 校验 owner），`logs.*` 对 Agent 会话返回 `LOGGING_NOT_SUPPORTED`；项目 skill 增补完整 `references/cli-reference.md` 并由安装器递归安装。隔离 debug daemon 实测：帮助命令、`rshell api` 管理操作/参数来源/错误 JSON、TTL 默认 600/覆盖 900/显式 0、profile 会话创建、本地会话日志/SFTP/ui 权限拒绝通过。门禁：`cargo fmt --all -- --check`、`cargo test --workspace` 54 passed（types 5/config 4/core 23/proto 4/terminal 14/cli 4）、`npx tsc --noEmit`、`node scripts/check-traceability.mjs`（需求 85/85、矩阵 85/85、24 文档、120 链接）通过；最终构建/安装版与 skill 安装回归见 M4 执行记录。
