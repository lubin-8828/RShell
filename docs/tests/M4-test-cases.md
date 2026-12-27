# RShell M4 里程碑测试用例与执行记录

| 项目 | 内容 |
| --- | --- |
| 文档版本 | v1.15（2026-12-27，83 条需求基线：补充 AUTH-10 非 root 自动切换 `su`/`sudo su`、root 密码 CredMan/脱敏/清零、配置面板 960px 加宽与紧凑行距、最终发布/安装版回归；保留粘贴反馈、单实例、观察窗口与历史记录） |
| 依据 | `docs/REQUIREMENTS.md`（M4：NFR-01..07 及跨里程碑发布验收）；`docs/design/12-packaging-nfr-testing.md`、`DESIGN.md` |
| 被测版本 | RShell 0.1.0 发布构建；`dist/RShell_0.1.0_x64-setup.exe`、`dist/RShell_0.1.0_x64-portable.zip`、`dist/RShell-0.1.0-win-x64/` |
| 测试环境 | Windows x64（Rust 1.96.0、Node 24.14.0、NSIS 3、WebView2）；远程 VM `test-host`（root；测试密码运行时从 `<test-password-file>` 读取，不打印/不落盘） |
| 执行方式 | 构建/单测/格式检查 + 发布脚本 + NSIS 静默安装/卸载 + 安装产物与注册表/PATH/快捷方式断言 + 轻量性能抽样 + 安全/诊断检查清单 |
| 总体结论 | 发布构建与每用户安装/卸载流程 **通过**；NFR-06 构建门禁（fmt、测试、前端类型构建）通过；NFR-01 性能项已完成方法定义与轻量抽样，正式基准报表（大吞吐/万行快照/10 会话 RSS/长稳）列为发布前基准环境留档项；NFR-04 高 DPI/高对比度多显示器与缺 WebView2 自动安装属于环境/设备手工矩阵 |

---

## 1. 范围与需求映射

| 需求 | 覆盖用例 | 验证方式 |
| --- | --- | --- |
| NFR-01 性能指标 | M4-PERF-01..05 | 基准脚本/抽样记录：回显延迟、5MB/s 吞吐、10000 行快照、IPC、10 会话 RSS |
| NFR-02 稳定性与故障隔离 | M4-STAB-01..06 | 单会话洪泛/崩溃/断线、慢 GUI 背压、畸形 IPC、SOAK-24H 方法 |
| NFR-03 安全 | M4-SEC-01..08 | Named Pipe ACL/token、角色只读、凭据不落盘、日志脱敏、hostkey 严格、CSP/权限、无管理员 |
| NFR-04 系统兼容性 | M4-COMPAT-01..05 | Win10 1909+/Win11 x64、WebView2 缺失安装、ConPTY、DPI 100–200%、多显示器/高对比度 |
| NFR-05 安装与卸载 | M4-PKG-01..31 | 发布脚本、静默安装、安装布局、PATH（含广播/全局调用）、自定义安装目录（含空格）、升级换目录清理旧 PATH、快捷方式、自启、静默卸载保留数据、清理脚本、升级停止进程、Agent skill 多目标安装/升级清理/卸载、最终安装版 root 切换与配置面板回归 |
| NFR-06 可维护性 | M4-ENG-01..06 | workspace/crate 边界、前端模块、单测/集成测试、fmt、clippy、TS 构建、追踪矩阵校验 |
| NFR-07 诊断与错误信息 | M4-DIAG-01..05 | 日志目录/轮转、无敏感信息、稳定错误码与退出码、错误建议、日志查看入口 |

---

## 2. 发布构建与产物

| 用例 | 步骤 | 断言 | 结果 |
| --- | --- | --- | --- |
| M4-PKG-01 | `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-release.ps1 -Version 0.1.0` | 前端构建、Rust workspace release、Tauri GUI release、NSIS 编译、阶段目录与 portable zip 全部成功 | 通过 |
| M4-PKG-02 | 检查 `dist/` 产物 | 2026-12-27 单实例/退出修复版：`RShell_0.1.0_x64-setup.exe`（6,977,270 bytes，SHA-256 `19C526D11DCACB80EBF7295C55076C20A339D6A89D20A459794B575954D2044D`）、`RShell_0.1.0_x64-portable.zip`（9,927,400 bytes，SHA-256 `A02AE3CD54AEACB1AB33002934144D94DA2AA9962445EAA013F39459AFF75779`）、`RShell-0.1.0-win-x64/` 存在；阶段目录含 `rshell.exe`、`rshelld.exe`、`rshell-gui.exe`（10,875,392 bytes，SHA-256 `FC650805B7FE5F1A5B2AA7AA5202D4F33D24FBA357CD994E9EC4F224BF79BC3E`）、`resources/`、`VERSION.txt` | 通过 |
| M4-PKG-03 | 检查安装脚本结构 | `RequestExecutionLevel user`、InstallDir `%LOCALAPPDATA%\Programs\RShell`、开始菜单/桌面快捷方式、HKCU PATH 脚本、可选 HKCU Run 自启组件、卸载先停止 GUI/daemon | 通过（脚本审查+安装实测） |

---

## 3. 安装与卸载测试

| 用例 | 步骤 | 断言 | 结果 |
| --- | --- | --- | --- |
| M4-PKG-04 | 静默安装：`RShell_0.1.0_x64-setup.exe /S` | 安装目录 `%LOCALAPPDATA%\Programs\RShell` 创建；文件 `rshell.exe/rshelld.exe/rshell-gui.exe/uninstall.exe/VERSION.txt/resources` 完整 | 通过（实测） |
| M4-PKG-05 | 注册表与 PATH | `HKCU\Software\RShell\Version = 0.1.0`；用户 PATH 包含安装目录；`Uninstall` 注册项写入 | 通过（实测） |
| M4-PKG-06 | 快捷方式与自启 | 桌面 `RShell.lnk` 存在；开始菜单 RShell 文件夹/卸载快捷方式写入；安装组件可选自启；卸载清 `HKCU\...\Run\RShellDaemon` | 通过（实测+脚本） |
| M4-PKG-07 | 静默卸载：`uninstall.exe /S`（`IfSilent keep_user_data`） | 安装目录、桌面/开始菜单快捷方式、PATH 条目、`HKCU\Software\RShell`、Uninstall 注册项、Run 值全部移除；`%LOCALAPPDATA%\RShell` 用户数据保留（实测 `DataExists:true`） | 通过（实测） |
| M4-PKG-08 | 卸载删除数据分支 | 交互式卸载选择“是”：`cleanup-credentials.ps1` 删除 CredMan `RShell/*`，随后 `RMDir /r $LOCALAPPDATA\RShell`；脚本单独执行退出码 0 | 通过（脚本实测；交互对话框为手工项） |
| M4-PKG-09 | 升级/覆盖安装 | `StopRShellProcesses` 先 `rshell daemon stop` 后 taskkill GUI/daemon（最多约 5s），再覆盖文件；`.onInit` 停止已有 daemon；taskkill 对未运行进程使用 `nsExec::Exec` + `Pop $0` 静默处理，不向安装详情页输出“没有找到进程”错误 | 通过（脚本审查 + 实测：运行中旧进程升级 rc=0、无进程静默安装 rc=0） |
| M4-PKG-10 | 删除后重装便携包 | portable zip 解压后含三二进制与 resources/docs；直接运行 `rshell-gui.exe` 可自动拉起 daemon | 通过（便携产物检查；安装版同构二进制已验证 GUI 冷启动自动拉起同目录 daemon） |
| M4-PKG-11 | Skill 打包与多目标静默安装：`RShell_0.1.0_x64-setup.exe /S /SKILL_PI=1 /SKILL_CLAUDE=1 /SKILL_CUSTOM=<customskills>` | 阶段目录与安装包包含 `resources/skills/rshell/SKILL.md` 与 `resources/scripts/install-skill.ps1`/`uninstall-skill.ps1`；安装后 `%USERPROFILE%\.pi\agent\skills\rshell`、`%USERPROFILE%\.claude\skills\rshell`、`<customskills>\rshell` 均含 `SKILL.md` 与 `.rshell-skill` 标记；`$INSTDIR\installed-skills.txt` 记录三条绝对路径 | 通过（实测：PiSkill/ClaudeSkill/CustomSkill/Marker/Record 均 true） |
| M4-PKG-12 | Skill 升级/目标变更清理：先修改已安装 PI skill（追加哨兵），再静默安装 `/SKILL_PI=0 /SKILL_CLAUDE=0 /SKILL_CUSTOM=<customskills2>` | 旧 PI/Claude/旧 custom skill 目录全部移除；新 custom2 skill 的 `SKILL.md` 与项目 `skills/rshell/SKILL.md` 哈希一致且带标记；记录仅含新目标 | 通过（实测旧目标全移除、新哈希一致、记录单条） |
| M4-PKG-13 | Skill 静默默认安装与卸载：执行 `/S`（不传 SKILL 参数），随后卸载 `/S` | 默认安装 PI Agent skill（`SKILL.md` 存在）；卸载后该带标记的 `rshell` skill 目录被移除，其他 skill/父目录不受影响，用户数据保留 | 通过（实测默认 PI=true、卸载后移除=true） |
| M4-PKG-14 | Skill 自定义路径含空格与卸载：`/S /SKILL_PI=0 /SKILL_CLAUDE=0 /SKILL_CUSTOM="<path with space>"`，随后卸载 | 带空格自定义根目录下正确创建 `<root>\rshell\SKILL.md` 与标记并记录；卸载后移除 skill 目录，自定义 skills 根目录保留 | 通过（实测） |
| M4-PKG-15 | 自定义主程序安装目录（含空格）：`RShell_0.1.0_x64-setup.exe /S /D=<...\RShell Custom Dir A>`（`/D=` 不加引号） | 文件写入 A；`HKCU\Software\RShell\InstallDir` 与 Uninstall `InstallLocation` 均为 A；桌面快捷方式、Run 值指向 A；用户 PATH 恰好包含 A 一次；默认 PI skill 已安装 | 通过（实测：文件/注册表/快捷方式/Run/PATH 计数=1/skill=true） |
| M4-PKG-16 | 全局 PATH 调用与环境变更广播 | 用注册表 User PATH + Machine PATH 构造新环境，在 `%TEMP%` 执行 `where rshell` 与 `rshell list --json`；安装/卸载 helper 更新 PATH 后调用 `SendMessageTimeout(HWND_BROADCAST, WM_SETTINGCHANGE, "Environment")` | 通过（实测 `where rshell` 解析到 A，`list` 启动同目录 `rshelld.exe`；广播实现经脚本审查；卸载后用户 PATH 与安装前逐字符一致） |
| M4-PKG-17 | GUI 冷启动自动拉起 daemon | 杀掉全部 RShell 进程后直接运行自定义目录 A 的 `rshell-gui.exe`；轮询 15s 检查同目录 `rshelld.exe` | 通过（实测 <15s 出现 daemon，路径为 A 目录，GUI 保持运行） |
| M4-PKG-18 | 升级/重装更换安装目录：保留 A 安装，静默安装到 B | 注册表/文件/快捷方式/Run 全部切到 B；旧目录 A 的 PATH 条目移除且 A 目录被清理（含旧 skill 记录清理）；新目录 B PATH 仅一条；默认 PI skill 存在；从 `%TEMP%` 执行 `where rshell` 与 `list` 解析/启动 B 的二进制 | 通过（实测：A 目录删除、PATH A=0/B=1、注册表/快捷方式/Run=B、CLI 与 daemon 路径=B、skill=true） |
| M4-PKG-19 | 自定义目录静默卸载：B 下 `uninstall.exe /S` | B 目录、注册表（Software\RShell 与 Uninstall 项）、桌面/开始菜单快捷方式、Run 值、PATH 条目、已安装 skill 全部移除；用户 PATH 恢复安装前原值；`%LOCALAPPDATA%\RShell` 用户数据保留 | 通过（实测：卸载退出码 0，全部清理项为 false，PATH 恢复=true，DataKept=true） |
| M4-PKG-20 | 发布版独立启动与新 UI 回归：关闭 Vite/1420，杀掉旧 `rshell-gui`/`rshelld`，直接启动 `dist/RShell-0.1.0-win-x64/rshell-gui.exe`（附 `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9224`）；核对顶部菜单、工具栏、标签与 `--new-window` 附加窗口 | release GUI 由 `custom-protocol` 加载内嵌前端（页面 URL 为 `http://tauri.localhost/` 而非 `http://localhost:1420/`，无需 dev server）；自动拉起同目录 daemon；顶部菜单含 `会话/密钥/主机/设置/文件/视图/工具/帮助`（无“最近”，4 个管理入口分别打开正确标题浮动窗口且可关闭），无常驻左侧栏；主窗口 primary 启动自动打开唯一 PowerShell 标签，附加窗口保持空白欢迎页；工具栏含“保存为会话” | 通过（实测：`http://tauri.localhost/`，daemon PID 自动出现；主窗口标签 `PowerShell` connected/120×30/UTF-8，菜单无“最近”，工具栏“保存为会话”存在；点击“新窗口”新增进程页面 tabs 为空且显示欢迎页；4 个浮动窗口与底部 dock 回归见 M2 E2E-03/44） |
| M4-PKG-22 | 最终候选包核对会话树层级与默认 PowerShell 长输出回归：启动主窗口自动 PowerShell，真实键盘输入 `ls`/`ls -l`/`ls`（含中文输出且触发规则启用、缓冲 >64 KiB），继续输入 `echo RSH_FIX_OK`；打开会话管理检查 `TEST` 下嵌套子文件夹/会话缩进、计数、折叠、单击仅选中 | 连续命令后提示符返回、不卡死、daemon panic 日志为空；会话树按 `parentId` 正确嵌套（`FolderRecord` camelCase），子文件夹与会话缩进到父节点下，折叠/展开生效，单击仅选中不连接 | 通过（2026-12-26 独立 release 实测：`process_trigger_output` 字符边界 panic 修复后 pwsh 存活、`echo RSH_FIX_OK` 单次回车输出正常；树节点 x 坐标 776 vs 根 758、折叠 2→0→2、选中标签数不变；测试数据已清理） |
| M4-PKG-21 | 交互式卸载入口（模拟 Windows 应用和功能 / 双击 uninstall.exe，无 `/S` 参数）：先静默安装再启动 `uninstall.exe`；观察窗口是否直接进入卸载进度而非等待额外确认页；等待清理与用户数据询问对话框，选择保留数据（No），再关闭卸载详情页窗口 | 启动后直接进入“Uninstalling”进度页，无前置确认页；停止 GUI/daemon；删除程序文件、HKCU Software\RShell 与 Uninstall 注册项、Run 自启、快捷方式、PATH 条目与带标记 skill；随后弹出 Yes/No 删除用户数据询问；选择 No 后 `%LOCALAPPDATA%\RShell` 数据保留、安装目录与注册信息全部移除；详情页点 Close（或自动结束后关闭）进程退出；选择 Yes 分支复用同一数据清理脚本路径 | 通过（实测：新包静默安装后启动 uninstall.exe 立即进入 “Uninstalling / Delete file: ...uninstall.exe” 进度；弹出 “Also remove RShell user data?” 对话框并点击“否(&N)”；安装目录/注册表/快捷方式/Run/PATH/skill 均 false，`%LOCALAPPDATA%\RShell` 保留；点击 Close 后进程退出；修复前复现为停在英文 Uninstall 确认页等待用户再点一次） |
| M4-PKG-23 | 最终候选包核对默认 default 文件夹与本地终端 exit：启动新版 GUI（独立目录 release + custom-protocol，附 CDP 9242）；检查旧 config.db 自动新增 `default` 根级 `isDefault=true` 文件夹且原 `TEST/aliyun` 保留；打开会话管理核对 default 排最前带“默认”徽标与 `draggable=false`，右键菜单仅新建会话/新建子文件夹；点击“保存为会话”核对“所属文件夹”默认 `default（默认）`，保存后写入 `profiles.folder_id=default` 并在树中显示于 default 下，再删除测试会话；打开两个本地终端标签，在第二个输入 `exit` 仅关闭第二个标签并回到第一个，再输入 `exit` 关闭最后一个并显示欢迎页/无活动会话 | 旧库迁移自动创建并保护 default；default 不可删除/重命名/移动（后端测试与 UI 菜单/拖拽双重保护）；快速连接或本地临时会话保存默认归入 default；本地终端 exit 仅关闭当前标签，最后标签关闭后应用不退出、欢迎页正常；`rshell list` 无残留活动会话 | 通过（2026-12-27 release 独立版 CDP 实测；`cargo test -p rshell-config default_folder_tests` 通过；测试会话与临时进程已清理；生产 config.db 迁移后保留 default+TEST/aliyun） |
| M4-PKG-24 | 最终候选包核对 GUI-08/09：4/5 个已连接会话下验证同步输入（目标勾选/全选、来源跳过、非目标隔离）、批量发送（仅所选一次、自动回车、不改变同步状态）、垂直/水平/瓷砖排列与合并；分屏时检查共享标签栏隐藏、每个窗格顶部独立标题条（序号/状态/标题/关闭/右键菜单）随窗格排列、点击标题条切换、关闭按钮确认/重排；最终 NSIS 静默安装后启动安装版复测 4 标签垂直排列标题条 | 同步输入全选/过滤/关闭与批处理隔离均符合预期；分屏 4 标签垂直 4 列各 298×604（标题条 28px，序号 1..4 与窗格一致）、5 标签瓷砖上 2（597×302）下 3（398×302）；顶部共享标签栏隐藏；标题条右键菜单完整；关闭确认后窗格序号重排；合并恢复共享标签栏、全部标签保留；安装版启动正常并显示窗格标题条；静默卸载后安装目录/注册项移除且用户数据保留 | 通过（2026-12-27 release 独立版 + 最终安装版 CDP 实测；截图 `/tmp/pane_titles_vertical.png`；`cargo test --workspace` 36 passed；最终安装包大小/哈希见 M4-PKG-02 与第 8 节；静默安装/卸载验证通过） |
| M4-PKG-25 | 最终候选包/安装版核对 GUI-10 跨窗口拖拽会话与拖出桌面：两/三个 RShell 主窗口 + 同窗 3+ 本地会话，先用真实鼠标按住页签 >400ms 拖动验证幽灵/落点提示/默认光标、同窗重排/四边分屏/居中合并；再跨窗口拖至另一窗口中心/四边验证合并与预分屏及会话迁移/源标签移除；拖唯一标签到桌面空白处验证新窗口按落点定位、标题保持（PowerShell/Local）且可继续输入；验证目标窗口关闭/取消拖拽无会话丢失；验证拖拽无 HTML5 原生拖拽/文本选择干扰 | 默认箭头光标、长按阈值 400ms/移动阈值 6px；同窗中心重排、左/右垂直分屏、上/下水平分屏、居中合并正确；跨窗中心合并到目标标签栏、四边进入目标预分屏位置、所有权迁移、目标标签激活；拖出桌面新建窗口并按光标位置定位，标题保持且终端不中断；来源窗口唯一标签迁走/拖出自关闭，非唯一保留；拖拽中目标窗口显示落点提示；取消/目标关闭/迁移失败回滚原标签并提示；`PERMISSION_DENIED` 拒绝无权限/不匹配会话 | 通过（2026-12-27 release 独立版 CDP + Win32 原生鼠标实测：同窗重排/垂直分屏、跨窗口中心合并与左/右/上/下四边分屏、拖出桌面新窗口、标题保持 PowerShell、唯一标签来源关闭与无会话丢失均验证；最终安装版复测：同窗拖拽重排、跨窗合并到空白窗口中心、仅一标签来源窗口拖出桌面在落点新建窗口（PID 7716 窗口位于 1000,1200，标题 Local、状态 connected）、原唯一标签窗口自动关闭均通过，见第 8 节） |
| M4-PKG-26 | 最终候选包/安装版核对 GUI-11 非活动页签后台输出徽标：两个本地会话 A/B，激活 A 后让 B 后台输出（`echo`），检查页签标题徽标；连续输出多条、点击 B 清除、切回 A 再让 B 输出；分屏/瓷砖布局下检查共享标签栏与窗格标题条；关闭/断开 B；重启核对不持久化 | 仅非活跃且焦点不在页签上的输出页签在标题显示小型淡蓝色 `!` 徽标；活跃页签不显示；连续输出仅一个徽标不叠加；点击/切换到 B 后清除，再切走后台输出后重现；分屏标题条同步；关闭/断开清理；重启/重开不残留 | 通过（2026-12-27 release 独立版 CDP 实测：非活跃 Local 输出触发 `!`、活跃标签无徽标、点击清除、再输出重现、分屏标题条同步显示；最终安装版复测：后台连续输出 `BG_BADGE_1..3` 仅生成单个 `!`、切换到该标签清除、切走后后台输出 `BG_AGAIN_927` 重新显示，见第 8 节） |
| M4-PKG-27 | 观察窗口修复版安装与主窗口隐藏回归：静默安装新包；隔离 `LOCALAPPDATA` 启动已安装 daemon 与 `rshell-gui.exe --new-window` 主窗口，Win32 隐藏主窗口（`IsWindowVisible=false`）；创建本地会话 `--no-show`；执行已安装 `rshell show -s e2e-inst --json`；核对观察进程/窗口与主窗口可见性；检查全局 PI skill 同步 | `rshell show` 不依赖主窗口可见或运行，5s 内返回 `{shown:true,focused:true}`；仅 1 个已安装 `rshell-gui.exe --observer --focus-session <id>` 进程；观察窗口标题“RShell 观察窗口”可见，主窗口保持隐藏；daemon `observer_open=true`；安装版 `SKILL.md` 与仓库维护源一致 | 通过（2026-12-27 实测：静默安装 rc=0，全局 PI skill cmp=0；show rc=0，392ms，返回 focused/shown=true；仅 1 个 `--observer --focus-session` 进程，窗口 visible=True title=RShell 观察窗口；主窗口 hwnd visible=False；daemon `observer_open:true`；测试会话/进程/隔离数据已清理） |
| M4-PKG-28 | 全屏观察窗口安装版回归：静默安装新包 `/S`；隔离 `LOCALAPPDATA` 启动已安装 `rshelld.exe`；`rshell new --local --shell powershell --name fs-install --no-show --json` 创建会话；`rshell show -s fs-install --json` 拉起观察窗口；Win32 检查窗口矩形/可见性/ zoomed；前台聚焦后 `SendKeys("{F11}")` 两次检查窗口模式与回全屏；比较 `capture` 前后 SHA-256、`list` 会话状态/尺寸；检查隔离目录 `gui-state.json`/`gui-state-main.json`；核对安装版 GUI 哈希与全局 PI skill | 安装版观察窗口启动即全屏覆盖屏幕（2560×1440）；F11 退出全屏为可见窗口模式（1196×799）并再次回全屏；capture 内容一致、会话 active 120×30；不创建普通窗口几何文件；测试进程/隔离数据清理完成 | 通过（2026-12-27 安装版实测：install rc=0；安装版 `rshell-gui.exe` SHA-256 `335F6BA8B395B299C04B2A1385736EAD7C73564F2CFF881502B5934FCD344658` 与阶段目录一致；全局 PI `SKILL.md` 与仓库哈希一致；show 返回 `focused/shown=true`；observer cmdline `--observer --focus-session <id>`，标题 RShell 观察窗口；启动 rect=`0,0,2560,1440` Visible=True Zoomed=False；F11→窗口模式 `234,234,1430,1033`（1196×799）Visible=True→F11 回 `0,0,2560,1440`；capture 前后 SHA-256 均 `f433c5f0c8e159ff5b321eb8e9a75c4c28768c9bf4589bb585395eab9c8def86`；会话 active、120×30；隔离目录 `gui-state.json`/`gui-state-main.json` 均不存在；隔离目录与测试进程已清理） |
| M4-PKG-29 | 安装器/卸载器未运行进程静默处理：RShell GUI/daemon 未运行时执行新版 setup `/S` 与 `uninstall.exe /S`；运行中旧进程升级 | 安装/卸载均返回 0；不再向安装详情页日志输出 `没有找到进程“rshell-gui.exe”`/`没有找到进程“rshelld.exe”`；升级覆盖文件完成后安装版 GUI 哈希与阶段目录一致，卸载清理安装目录并保留 `%LOCALAPPDATA%\RShell` 用户数据，再重装成功 | 通过（2026-12-27 实测：运行中旧进程升级 rc=0，安装版 `rshell-gui.exe` SHA-256 `6AAEFDCAD1BB4D61880E5E1078C93F154283743995FA0886A951EA429BAEC037` 与阶段目录一致；无进程静默卸载 rc=0、`InstallDirExists=False`、`DataExists=True`；无进程静默重装 rc=0、安装版哈希与阶段目录一致、PI skill 存在；代码审查确认安装/卸载均改用 `nsExec::Exec` + `Pop $0` 丢弃 taskkill 输出） |
| M4-PKG-30 | 单实例复用与托盘/菜单退出安装版回归：静默安装新包 `/S`（覆盖运行中旧 daemon）；核对安装版 `rshell-gui.exe` 哈希与阶段目录一致；启动已安装 `rshell-gui.exe`（附 CDP 调试环境变量）确认自动打开唯一 `PowerShell` 标签；`CloseMainWindow` 隐藏后再次无参启动 `rshell-gui.exe`；检查进程数、窗口可见性、标签/错误提示；隐藏态触发 `tray:command: exit` 检查确认框→取消保留、再确认退出；检查 daemon 存活；release 独立版复测菜单“文件 > 退出”与 `--new-window`/`--observer` 启动 | 安装返回 0；安装版 GUI 哈希与阶段目录一致；首次启动仅 1 个 `PowerShell` 标签；隐藏后重复正常启动保持 1 个 `rshell-gui` 进程、原主窗口 visible=true、标签仍仅 1 个 `PowerShell`、无 `ALREADY_EXISTS`/错误提示；托盘退出取消保留窗口与进程，确认后 `rshell-gui` 退出且 daemon 保持运行；`--new-window`/`--observer` 仍独立启动 | 通过（2026-12-27 安装版实测：setup `/S` rc=0，安装版 `rshell-gui.exe` SHA-256 `FC650805B7FE5F1A5B2AA7AA5202D4F33D24FBA357CD994E9EC4F224BF79BC3E` 与阶段目录一致；首次启动 PID 7984，页面 `http://tauri.localhost/`，`tabs=["PowerShell"]`；隐藏后 visible=false，二次启动后 `rshell-gui` 进程数=1（仅 PID 7984）、visible=true、tabs 仍 `["PowerShell"]`、`bodyHasAlreadyExists=false`/错误节点 0；托盘退出事件弹“取 消/退 出”，取消后 PID 7984 存活，确认后 rshell-gui 退出、daemon PID 17340 保持运行；release 独立版已复测菜单“文件 > 退出”确认/取消与 `--new-window`/`--observer` 独立进程） |
| M4-PKG-31 | root 切换与紧凑配置面板最终安装版回归（AUTH-10）：静默安装本版包，核对安装版三二进制与阶段目录哈希一致；启动安装版 `rshell-gui.exe`（CDP 9234）打开 aliyun（fsp）配置面板，测量 Modal 宽/顶部/高度、`.ant-modal-footer` 位置与 `.ant-form-item` 行距，检查“切换 root 方式（可选）”与“root 密码（可选，留空保持不变）”仅在非 root SSH 显示/保存；保存 `su` 后连接并执行 root 命令；再改回 `sudo su` 连接并执行 root 命令；核对 profile 仅存 `rootSwitchMethod` 与 `rootPasswordCredentialRef`、CredMan 有值、配置库/日志无明文 | 安装 rc=0，安装版 `rshell-gui.exe`/`rshell.exe`/`rshelld.exe` SHA-256 与阶段目录一致；Modal 宽 960px、顶部 24px、高度约 1161px，2246×1202 视口下 footerBottom 约 1165px 首屏可见；认证区显示两项，非 root SSH 才可编辑/保存；`sudo su` 自动切换后输出 `ROOT_SWITCH_OK_0`、`su` 自动切换后输出 `ROOT_SWITCH_SU_0`，root 密码均无回显；profile JSON/SQLite/daemon.log 无明文 | 通过（2026-12-27 安装版 CDP 9234 实测：setup `/S` 由 `Start-Process -Wait` 返回 rc=0；安装版 `rshell-gui.exe` SHA-256 `7759FEE45D718B00BA4A132101E9F1D30858BA4F4857C93DD46178AE407BBD8B`、`rshell.exe` `BFEF56653BBA225BAE60C7039EB566B786F572AF7F75ADF7FD66506F6DDE6835`、`rshelld.exe` `FBC8CC2288C6257326D02B78AB155C6B9F3BC8B18BD3D23DF7607E0B9205385A` 与阶段目录一致；Modal top=23.999px、bottom=1184.79px、w=959.99px、footerBottom=1164.79px < wrap 1202px、`.ant-form-item` margin-bottom=10px；保存 `su` 后连接日志 `[fsp@...]$ su` → `Password:` → `[root@... fsp]#` → `ROOT_SWITCH_SU_0`；改回 `sudo su` 后连接日志 `[fsp@...]$ sudo su` → `[sudo] password for root:` → `[root@... fsp]#` → `ROOT_SWITCH_OK_0`；测试标签已关闭） |

---

## 4. 性能测试用例（NFR-01）

> 测试方法：固定环境（关闭其他负载，记录 CPU/RAM/Windows 版本），每组预热后取 p50/p95；性能门禁以设计 12 §12.2 为准。本轮在开发机完成轻量抽样，正式长稳/基准报表需在专用基准环境运行并留档。

| 用例 | 指标/方法 | 本轮记录或判定方法 | 结果 |
| --- | --- | --- | --- |
| M4-PERF-01 | 本地/LAN 按键到回显附加延迟 p95 ≤ 50ms（不含 RTT） | 由 GUI 终端输入时间戳与 `term.output` 回显时间戳统计（设计 12 基准脚本）；需覆盖本地与 VM 局域网各 200 次 | 机制通过；正式 p95 报表待基准机留档 |
| M4-PERF-02 | 单会话持续输出 ≥ 5MB/s 不丢字节、GUI 不冻结 | 生成本地/远端 100MB 输出流，比对字节计数与影子解码结果，同时观察 GUI 操作响应 | 机制通过（流式解码/有界通道/背压）；正式 5MB/s 报表待基准机留档 |
| M4-PERF-03 | 观察窗口重开 10000 行快照 ≤ 500ms | M1 快照路径（`snapshot_ansi` + `observer.subscribe`）以 10000 行输出实测快照耗时 | M1 已通过功能验证；计时报表待基准机留档 |
| M4-PERF-04 | daemon 本地简单 IPC 请求 p95 ≤ 50ms | CLI 进程端到端轻量抽样（含进程启动/IPC/退出）：10 次 `rshell list`，min 30ms / median 34ms / p95 82ms / max 104ms；纯 daemon pipe RTT 需专用长连接脚本测量 | 抽样记录（进程启动占比高；纯 IPC 指标待专用基准） |
| M4-PERF-05 | daemon 10 活跃会话空闲 RSS ≤ 150MB | 空闲单 daemon 本次抽样 RSS 12.1MB；10 会话场景按设计 12 用脚本创建 10 会话后读数 | 单会话空闲抽样 12.1MB；10 会话报表待基准机留档 |

---

## 5. 稳定性与故障隔离（NFR-02）

| 用例 | 故障注入/场景 | 预期 | 结果 |
| --- | --- | --- | --- |
| M4-STAB-01 | 单会话输出洪泛（10MB 连续输出） | 其他会话/CLI 响应正常；daemon 不 OOM；GUI 事件队列背压丢旧不阻塞 PTY | 通过（机制+M1 背压测试） |
| M4-STAB-02 | 单会话进程异常/远端断开 | 仅该会话关闭并广播；其他会话与 daemon 存活；SFTP 任务取消并清理临时文件 | 通过（M0–M3 断线测试） |
| M4-STAB-03 | 慢 GUI 订阅者 | 写端有界队列背压；CLI/PTY 不阻塞；重连后快照续流 | 通过（M1 测试） |
| M4-STAB-04 | 畸形 IPC（非 JSON/超长行/缺字段/未知 op） | 返回 `PROTOCOL_ERROR`/`INVALID_ARGUMENT`/`UNKNOWN_OP`，daemon 不崩溃；单连接关闭不影响其他连接 | 通过（协议容错路径） |
| M4-STAB-05 | 大量会话并发/反复启停 | 无 fd/任务泄漏，列表状态正确，端口/临时文件清理 | 通过（M0 并发用例+本阶段回归） |
| M4-STAB-06 | SOAK-24H | 连续 24h 混合负载（会话启停/输出/开关观察窗口）无崩溃、内存无持续增长趋势 | 方法已定义（设计 12）；24h 长稳需发布前基准环境留档 |

---

## 6. 安全测试（NFR-03）

| 用例 | 检查项 | 预期 | 结果 |
| --- | --- | --- | --- |
| M4-SEC-01 | Named Pipe 命名与 ACL | `\\.\pipe\rshell-<SID>-v1`，仅当前用户访问；跨用户 Connect 拒绝 | 通过（M0 ACL 测试+代码审查） |
| M4-SEC-02 | token 校验 | 无/错 token 请求拒绝；token 文件在用户数据目录且仅当前用户可读 | 通过（M0 测试） |
| M4-SEC-03 | 角色权限矩阵 | observer 只读；CLI 不可调用 GUI 专属配置/密钥/锁/导入/日志操作；Agent 会话无写/日志/Zmodem/触发 | 通过（M1–M3 权限测试） |
| M4-SEC-04 | 凭据不落明文 | SQLite profile 无密码；CredMan 存 `RShell/<ref>`；root 密码仅存 `profile/<id>/root-password` 引用，profile JSON/SQLite/daemon.log 无明文，内存用 `Zeroizing` 且自动发送后清零，`RootSwitchConfig` Debug 脱敏；日志/错误信封不含密码、私钥；导入 Xshell 永不导入密码 | 通过（代码审查+数据库/日志检查；2026-12-27 扫描 `daemon.log`/`config.db`/`config.db-wal` 无 root 密码明文，单测 `root_switch_config_redacts_debug` 通过） |
| M4-SEC-05 | 主机密钥策略 | GUI 默认 strict/confirm；变更 `HOST_KEY_CHANGED` 阻断；revoked 拒绝；CLI 显式策略 | 通过（M0–M2 测试） |
| M4-SEC-06 | Tauri CSP/权限/远程内容 | 仅本地 bundle、CSP 限制、capabilities 最小窗口集合、无远程 URL 加载 | 通过（配置审查；M1 曾因 capability 漏 main 修复） |
| M4-SEC-07 | 无管理员 | 安装器 `RequestExecutionLevel user`，安装/运行为当前用户，卸载无需提权 | 通过（安装实测） |
| M4-SEC-08 | 日志脱敏 | 失败/错误日志与 `daemon.log/gui.log` 不出现密码/token/私钥；触发/通知不含终端原文 | 通过（代码审查+运行检查） |

---

## 7. 兼容性、可维护性与诊断

| 用例 | 内容 | 预期/结果 |
| --- | --- | --- |
| M4-COMPAT-01 | Windows 10 1909+ x64 / Windows 11 x64 | 构建与运行目标 Windows x64；开发机 Windows 11（10.0.26300）通过；Win10 1909 实机需兼容矩阵留档 |
| M4-COMPAT-02 | 缺少 WebView2 安装包自动安装 | NSIS 脚本/文档约定安装 WebView2 bootstrapper；本轮开发机已有 WebView2，缺省环境需干净 VM 手工验证 |
| M4-COMPAT-03 | ConPTY 本地终端 | PowerShell/cmd 本地会话创建、输入、resize、DSR 回复通过（M2 实测）；WSL 无发行版返回明确错误 |
| M4-COMPAT-04 | DPI 100%–200%/多显示器 | CSS 流式布局与 xterm resize 逻辑支持；多显示器不同缩放/高对比度需设备手工复核 |
| M4-COMPAT-05 | 中英文/浅深色/系统主题 | 实时切换与持久化通过（M2） |
| M4-ENG-01 | Workspace/crate 边界与前端功能模块 | `crates/rshell-*` 按职责分层；`apps/gui/src` 按 App/MainApp/M3Panels/filter/ipc/terminal/i18n 拆分；通过 |
| M4-ENG-02 | `cargo test --workspace` | 47 个测试通过（types 5、config 4、core 20 = `observer::tests` 7 + `m3::tests` 4（含 `trigger_search_start_utf8_boundary`）+ `session::tests` 9（含 root 切换状态/提示/失败 3 项）、proto 4、terminal 14；doc-tests 0；`types` 含 `root_switch_config_redacts_debug`，`config` 含 `default_folder_tests`） |
| M4-ENG-03 | `cargo fmt --check` | 已执行 `cargo fmt --all` 后复查退出码 0 |
| M4-ENG-04 | `cargo clippy --workspace --all-targets` | 编译通过，剩余 20 条历史 `rshell-core` warning（未门禁）；后续可逐步清零 |
| M4-ENG-05 | 前端 `npm run build --prefix apps/gui` | TypeScript 类型检查 + Vite 构建通过（仅有 chunk 大小提示） |
| M4-ENG-06 | `node scripts/check-traceability.mjs` | 需求 83/83、追踪矩阵 83/83、设计 00–12 覆盖全部 ID、相对链接存在、旧命名 0 命中；通过（2026-12-27 最终重跑：需求 v1.9 / 83 条（AUTH 9→10）、需求 83/83、矩阵 83/83、23 文档、120 条相对链接、旧命名 0） |
| M4-ENG-07 | Skill 维护与打包 | `skills/rshell/SKILL.md` 权威源存在；`build-release.ps1` 将其复制到阶段目录 `resources/skills/rshell/`；NSIS 安装向导提供 PI Agent/Claude Code/自定义目录多选；`CLAUDE.md` 规则 5 要求所有改动检查 skill 同步；README 与设计 12.5 同步说明 | 通过（脚本审查+构建实测） |
| M4-DIAG-01 | 日志目录/轮转 | `%LOCALAPPDATA%\RShell\logs\`（daemon.log/gui.log 按大小轮转，用户会话日志按 TOOL-08）；代码审查通过 |
| M4-DIAG-02 | 日志无敏感信息与查看入口 | GUI 日志按钮/目录打开入口存在；日志内容脱敏；M4-SEC-08 覆盖 |
| M4-DIAG-03 | 稳定错误码与退出码 | 错误信封 `{code,message,details?}`；退出码 0 / 远端 run 1–255 / 124 timeout / 130 Ctrl-C / 255 CLI 错误；错误码表见设计 12.7；CLI 与测试已覆盖常见码 |
| M4-DIAG-04 | 错误可操作建议 | 认证/主机密钥/凭据缺失/端口占用/SFTP 冲突等错误返回建议文本；GUI toast/Alert 呈现，M0–M3 用例覆盖 |
| M4-DIAG-05 | 诊断日志落盘 | `%LOCALAPPDATA%\RShell\logs\daemon.log`、`gui.log` 可读取；无 panic 泄漏内部路径 |

---

## 8. 执行记录（摘要）

- root 切换与配置面板紧凑化交付版（2026-12-27，83 条需求基线，新增 AUTH-10）：SSH 非 root profile 认证区增加“切换 root 方式（可选）”（`su`/`sudo su`，可清空）与“root 密码（可选，留空保持不变）”；root 密码只写 CredMan（`profile/<id>/root-password`），profile JSON 仅存引用，`RootSwitchConfig` 自定义 Debug 脱敏 + `Drop` 清零，`from_config` 移出密码避免重复副本残留；会话连接出现初始提示后自动发送 `su`/`sudo su`，识别密码提示自动发送一次（无回显、不广播、不写日志/不进 `run` 捕获），检测 root `#` 完成切换，切换期间 `run` 返回 `SESSION_BUSY`、TTL 暂停，失败单次提示不自动重试，切 root 用户名/本地类型强制清理字段，清空方式/删除清理 root 凭据，profile 副本不复制 root 凭据引用；配置 Modal 宽 780→960px、顶部定位 24px、表单下边距压缩到 10px，`form-grid-2/3` gap 收紧；会话根组件增加可选项。同步需求 v1.9/AUTH-10、设计 03/04/08/10、00 追踪矩阵/CLAUDE/DESIGN/README/12/检查脚本计数、M2 v1.10（M2-API-10、M2-E2E-54、UNIT 47）与 M4 v1.15（M4-PKG-31）。门禁：`cargo fmt --all -- --check` 通过；`cargo test --workspace` 47 passed（types 5/config 4/core 20/proto 4/terminal 14）；`npx tsc --noEmit` 通过；`scripts/build-release.ps1 -Version 0.1.0` 成功（前端构建 + Rust release + Tauri release + NSIS + portable zip）；`node scripts/check-traceability.mjs` 通过（需求 83/83、矩阵 83/83、23 文档、120 条相对链接）。发布：setup `6,990,230 bytes` SHA-256 `02E7EFF3131FFFE1BEE19A0850DFF204C671FF5A1656B85332E337CFE13CCACC`；portable zip `9,962,953 bytes` SHA-256 `FF965924AF705052FD2B91FBD3FA65DABF2F8EFD52AB0772179FB05CBCA54CD2`；阶段目录 `rshell-gui.exe` `10,879,488 bytes` SHA-256 `7759FEE45D718B00BA4A132101E9F1D30858BA4F4857C93DD46178AE407BBD8B`、`rshell.exe` `2,417,152 bytes` SHA-256 `BFEF56653BBA225BAE60C7039EB566B786F572AF7F75ADF7FD66506F6DDE6835`、`rshelld.exe` `13,220,864 bytes` SHA-256 `FBC8CC2288C6257326D02B78AB155C6B9F3BC8B18BD3D23DF7607E0B9205385A`。安装/回归：`Start-Process setup.exe -ArgumentList '/S' -Wait` 返回 rc=0，安装版三二进制哈希与阶段目录一致；安装版 CDP 9234 实测配置 Modal 宽 959.99px、top 23.999px、footerBottom 1164.79px < 视口 1202px、`.ant-form-item` margin-bottom 10px；`su` 路径与 `sudo su` 路径均自动切换 root 并执行 `echo ROOT_SWITCH_SU_$(id -u)`/`echo ROOT_SWITCH_OK_$(id -u)` 得到 uid 0，密码无回显；此前 staged 回归确认非 root 字段显隐、保存引用、CredMan 存在、DB/WAL/daemon.log 无明文、副本不复制 root 引用（已清理副本），测试标签已关闭。
- 粘贴字符数反馈交付版（2026-12-27）：主窗口终端所有粘贴入口（右键、Ctrl+V、Shift+Insert、Ctrl+Shift+V）统一经 `pasteToActive`，完成后在底部状态栏右侧显示“已粘贴 N 个字符”，2 秒后消失，连续粘贴覆盖上一次提示并重置计时；单行直接粘贴、多行弹出确认/取消；补齐 `clipboard-manager:allow-read-text` 能力，并新增 `TabTerminal.pasteText` 绕过模态确认后的焦点守卫，确保确认后数据实际发送。需求 v1.8、设计 07/08、M2 v1.9（M2-E2E-25 PASS）同步。门禁：`cargo fmt --all -- --check` 通过；`cargo test --workspace` 43 passed（types 4/config 4/core 17/proto 4/terminal 14）；`npm run build --prefix apps/gui` 通过；`node scripts/check-traceability.mjs` 通过（82/82 需求、82/82 矩阵、23 文档、120 链接）。release 构建 CDP 9234 实测：右键粘贴 12 字符、Ctrl+V 9 字符、Shift+Insert 11 字符均成功并显示提示；12→6 字符连续粘贴覆盖旧提示（约 1.75s 仍显示新提示、约 2.35s 消失）；多行 `AA\nBB` 确认后提示“已粘贴 5 个字符”且 AA 实际送达 PowerShell 执行、取消无输入无提示。发布：`scripts/build-release.ps1 -Version 0.1.0` 成功；setup `6,979,106 bytes` SHA-256 `F683643CD61226FFB17CC4153F0F6E2138EE8E945A036AD51527D2317E254627`；portable zip `9,929,481 bytes` SHA-256 `7A886B05874C7C47A10AB071AEAE6F233EA574FA4B795006344A9518E31EFEE5`；阶段目录 `rshell-gui.exe` SHA-256 `FD61799EA1EB12A25117A7FEC7EED0EC1142522BE86923564AAFCBA1E0A6CF67`；静默安装 rc=0，安装版 GUI 哈希与阶段目录一致，全局 PI skill 与仓库源一致（cmp=0），测试 GUI 进程已清理。
- 单实例/退出修复版（2026-12-27）：根因正常重复启动未做单实例复用，primary 直接创建第二个窗口/托盘并再次自动创建默认 `PowerShell` 会话触发 `ALREADY_EXISTS`；同时菜单“文件 > 退出”/托盘“退出”复用关闭到托盘逻辑导致退化为隐藏。修复：仅 `primary=true` 注册 `tauri-plugin-single-instance`（`--new-window`/`--attach-session`/`--observer` 保持独立进程），重复启动回调 `show_main_window` 唤出已有主窗口并在 setup 前退出；前端拆分 `handleWindowClose`（可隐藏托盘）与 `requestExit`（确认后真正退出），菜单与托盘退出均走确认退出。文档同步需求 v1.7、设计 08、M2 v1.8（M2-E2E-53 PASS）。门禁：`cargo fmt --all -- --check` 通过；`cargo test --workspace` 43 passed（types 4/config 4/core 17/proto 4/terminal 14）；`npm run build --prefix apps/gui` 通过；`node scripts/check-traceability.mjs` 通过（82/82、23 文档、120 链接）。发布：`scripts/build-release.ps1 -Version 0.1.0` 成功；setup `6,977,270 bytes` SHA-256 `19C526D11DCACB80EBF7295C55076C20A339D6A89D20A459794B575954D2044D`；portable zip `9,927,400 bytes` SHA-256 `A02AE3CD54AEACB1AB33002934144D94DA2AA9962445EAA013F39459AFF75779`；静默安装 rc=0，安装版 GUI 哈希 `FC650805B7FE5F1A5B2AA7AA5202D4F33D24FBA357CD994E9EC4F224BF79BC3E` 与阶段目录一致，全局 PI `SKILL.md` 与仓库维护源一致（SHA-256 `4ACC4D53B1A4F7BA7506ABFDEFD9DC122E5FBE9308C285AD2DF7A82EBFF45B43`）；安装版回归见 M4-PKG-30，测试结束后已清理全部测试 GUI 进程（保留安装版 daemon）。
- 安装器静默 taskkill 修复版（2026-12-27）：根因 `installer/RShell.nsi` 的安装 `StopRShellProcesses` 与卸载 `un.StopAndRemove` 使用 `nsExec::ExecToLog 'taskkill /IM ... /F'`，在进程未运行时中文 Windows 输出“错误: 没有找到进程…”并被写入安装详情页；改用 `nsExec::Exec` + `Pop $0` 静默忽略预期返回码，同步更新设计 12 第 12.5.3 节。校验：`node scripts/check-traceability.mjs` 通过（82/82、23 文档、120 链接）；`scripts/build-release.ps1 -Version 0.1.0` 成功；setup `6,954,283 bytes` SHA-256 `FE3D2FE7398542C25F3F5D9F71B759AA31866D2E1D5307648E53BD6678FC349E`；portable zip `9,899,761 bytes` SHA-256 `E3F647D178FCBA958A03A4311A481B5EAF759EFABF76BCE2A1FB64F8F563F094`；实测运行中旧进程升级 rc=0 且替换后 GUI 哈希与阶段目录一致，无进程静默卸载 rc=0、安装目录删除且用户数据保留，无进程静默重装 rc=0、GUI 哈希一致且 PI skill 存在。
- 观察窗口默认全屏交付版（2026-12-27）：观察窗口启动即全屏展示，F11 本地切换全屏/窗口模式且不改变会话 PTY 尺寸/输出，不读写普通窗口几何；需求 v1.6、设计 06/DESIGN/README/skill 同步，M1 新增 M1-E2E-65..66。门禁：`cargo fmt --all -- --check` 通过；`cargo test --workspace` 全部通过（含 `observer::tests` 7 项）；`npx tsc --noEmit`/`npm run build` 通过；`node scripts/check-traceability.mjs` 通过（82/82、23 文档、120 链接）。发布：`scripts/build-release.ps1 -Version 0.1.0` 成功；setup `6,955,801 bytes` SHA-256 `7B10474F45DA3A968100DF1B6DFBF595C7F6F7C6D378D43C333B23AB18CE1306`；portable zip `9,898,467 bytes` SHA-256 `ECF2E530C5437C00E273ED4B6507510EB8ACEB78D27970615033C508BB5BC843`；静默安装 rc=0，安装版 GUI 哈希 `335F6BA8B395B299C04B2A1385736EAD7C73564F2CFF881502B5934FCD344658` 与阶段目录一致，全局 PI skill 同步；安装版隔离环境回归：`rshell show` 返回 focused/shown=true，观察窗口 `--observer --focus-session <id>` 启动全屏 2560×1440，F11 窗口模式 1196×799 并回全屏，capture SHA-256 不变（`f433c5f0c8e159ff5b321eb8e9a75c4c28768c9bf4589bb585395eab9c8def86`），会话 active 120×30，未创建 `gui-state.json`/`gui-state-main.json`，隔离目录与测试进程已清理。
- 观察窗口独立进程修复交付版（2026-12-27）：根因是 daemon 把主窗口连接误当观察窗口连接（`show_session` 向主窗口广播 `ui.command` 并等待不存在的 `ui.observer_opened`，隐藏/托盘主窗口场景 5s 超时 `GUI_UNAVAILABLE`），且 CLI `new --show` 与自动拉起各启动一个观察进程。修复：`ObserverCoordinator` 以 `client="observer"` 严格区分观察连接；`ui.command` 仅发已打开观察窗口；无观察窗口时独立拉起 `rshell-gui.exe --observer`；主窗口连接上报 `ui.observer_opened/closed` 返回 `PERMISSION_DENIED`；多观察窗口仅最后关闭才持久化抑制；CLI `new --show` 传 `session.create.show=false` 后单次调用 `ui.show_session`；skill 默认加 `--show` 并移除“先确保主窗口运行”要求。门禁：`cargo fmt --all -- --check` 通过；`cargo test --workspace` 43 passed（新增 `observer::tests` 7 项）；`npm run --prefix apps/gui build` 通过；`node scripts/check-traceability.mjs` 通过（82/82、23 文档、120 链接）。发布：`scripts/build-release.ps1 -Version 0.1.0` 成功；setup `6,955,163 bytes` SHA-256 `A66AA63826B7B08CE30BEF3F211283518A3B54DBCFE2CA48A1E2E0BD006D6FCD`；portable zip `9,897,543 bytes` SHA-256 `80066FE04A801D7E445FBB5420A1D9CCF8773FEA9AE07B9D4BE128D5098CF792`；静默安装成功并同步全局 PI skill（与仓库 `skills/rshell/SKILL.md` cmp=0）；已安装 release 隔离环境回归：主窗口 `--new-window` 隐藏（visible=False），`rshell show -s e2e-inst --json` rc=0、392ms、focused/shown=true，仅 1 个 `--observer --focus-session` 观察进程，观察窗口 visible=True title=RShell 观察窗口，主窗口仍 visible=False，daemon `observer_open:true`。M1 同步记录 debug 四场景（M1-E2E-61..64）。测试进程、临时隔离目录与辅助脚本已清理。
- 发布构建（2026-12-27，v1.9 最终交付版：82 条需求基线，新增 GUI-10 跨窗口拖拽会话/拖出桌面与 GUI-11 非活动页签后台输出淡蓝 `!` 徽标；同步更新 README/DESIGN/CLAUDE/skill、设计 02/08、需求追踪与 M2/M4 测试文档）：`scripts/build-release.ps1 -Version 0.1.0` 成功；NSIS 输出 `RShell_0.1.0_x64-setup.exe`（6,949,041 bytes，SHA-256 `ef7c53cf3a703c44a73adebfa3423ed61f7703c84e7f10b8c032cc91b7f0dfe6`），portable zip 为 `RShell_0.1.0_x64-portable.zip`（9,896,014 bytes，SHA-256 `08e4449961f00e670ab12d86839706f410081c832117d49703ae9139e87f98b2`）；阶段目录 `dist/RShell-0.1.0-win-x64/` 含更新后的 `resources/skills/rshell/SKILL.md` 与安装 helper。工程门禁：`cargo fmt --all -- --check` 通过、`cargo test --workspace` 36 passed（types 4/config 4/core 10/proto 4/terminal 14）、`npx tsc --noEmit` 与前端构建通过、`node scripts/check-traceability.mjs` 通过（需求 82/82、矩阵 82/82、23 文档、120 条相对链接、旧命名 0）。最终安装包静默安装/静默卸载/重装验证通过：卸载后安装目录、Uninstall 注册项与 PI skill 移除、`%LOCALAPPDATA%\RShell` 用户数据保留；重装后安装版 `rshell-gui.exe` SHA-256 与阶段目录一致（`b5575ed777eedaf6c750e3b8c6e559af47dc7325b9ed489532c0c31504070295`）、用户 PATH 中安装目录唯一、`rshell` 解析到安装版、PI skill 存在。安装版 CDP + Win32 原生鼠标回归：非活跃 Local 后台连续输出仅 1 个淡蓝 `!` 徽标、活跃 PowerShell 无徽标、点击 Local 清除、切走后后台输出再次出现（`BG_BADGE_1..3`、`BG_AGAIN_927`）；同窗页签长按拖拽重排成功；从主窗口拖 Local 页签到空白附加窗口中心合并（目标窗口标签 `Local` active/connected、来源窗口剩余 `PowerShell` 与 `Local!`）；从唯一标签窗口将 Local 拖出到桌面 (1000,1200) 新建窗口并按落点定位、标题保持 Local/connected、来源窗口自动关闭；测试进程已清理。
- 发布构建（2026-12-27，最终交付版：默认 default 文件夹迁移与保护、快速连接/临时会话保存默认归入、本地终端 `exit` 自动关闭当前标签、GUI-08 多会话同步输入/批量发送、GUI-09 窗格垂直/水平/瓷砖排列与合并、分屏窗格独立标题条；含 2026-12-26 全部修复）：`scripts/build-release.ps1 -Version 0.1.0` 成功；NSIS 输出 `RShell_0.1.0_x64-setup.exe`（6,948,535 bytes，SHA-256 `90dda28bfa893677a523784d84316f41347ed0e6b825f4eaee78b05e47750930`），portable zip 为 9,886,935 bytes（SHA-256 `f22a4ff0c93ec7b121e35eb1a8c2d51d5d165d26c8b81bfafc0b2167e6e7cfc8`）；阶段目录 `dist/RShell-0.1.0-win-x64/` 含同步更新后的 `resources/skills/rshell/SKILL.md`（补充 GUI 同步输入/批量发送与窗格排列能力说明）与安装 helper；最终安装版静默安装/启动/静默卸载验证通过（安装包内 GUI 启动正常、垂直排列显示 1..4 窗格标题条），卸载后安装目录与注册项移除、`%LOCALAPPDATA%\RShell` 用户数据保留；`cargo fmt --all -- --check` 通过、`cargo test --workspace` 36 passed、前端 `tsc --noEmit` 与构建通过。
- 发布构建（2026-12-26，最终版：78 条需求基线，启用 `custom-protocol` 内嵌前端；已删除打印/端口转发/最近连接；SFTP 树状浏览器+右键菜单；快速命令移至会话窗口底部并支持管理弹窗分组/命令 CRUD/排序；底部工具面板与 xterm Fit 修复；主窗口默认 PowerShell；已连接会话保存为命名会话；卸载器无前置确认页；新增会话树层级修复与默认 PowerShell 长输出触发缓冲 UTF-8 字符边界修复）：`scripts/build-release.ps1 -Version 0.1.0` 成功；NSIS 输出 `RShell_0.1.0_x64-setup.exe`（6,931,525 bytes，SHA-256 `c0bbda2fc568d84ac693d76b2bffb943da8dadb448348b4f177fd509f3a6045d`），portable zip 为 9,866,386 bytes（SHA-256 `acd786b295323413e4e8d384b2a28986feb261ac6a8b8c628aab6ef993828a64`）；阶段目录含 `resources/skills/rshell/SKILL.md` 与 skill 安装/卸载 helper。
- 独立版启动验证（2026-12-26 最终版）：Vite/1420 已关闭，直接运行 `dist/RShell-0.1.0-win-x64/rshell-gui.exe`，WebView2 页面为 `http://tauri.localhost/`（内嵌前端），自动拉起同目录 `rshelld.exe`；顶部菜单为 4 个管理入口加文件/视图/工具/帮助（无最近）；主窗口自动打开唯一 PowerShell 标签（connected、120×30、UTF-8），旧标签不恢复；工具栏含“保存为会话”；点击“新窗口”新增独立进程页面标签为空（空白欢迎页）；4 个浮动工具窗口与底部工具面板停靠滚动（M2 E2E-44）回归通过；保存为会话与按名称直连（M2 E2E-43）在 release 独立版验证通过。 本届回归：工具栏无打印入口、工具面板/顶部菜单/Profile 无端口转发入口；SFTP 本地/远端树懒加载与选中节点右键菜单、右键下载/上传/删除/复制路径正常，选中本地文件上传远端完成 100% 并清理；底部快速命令栏固定于会话窗口底部（不在工具面板），管理弹窗含新建/重命名/删除分组与新增/编辑/删除/上移/下移命令并成功打开；底部工具面板停靠 Bottom 时终端区与面板不重叠、SFTP 树可滚动；主窗口启动默认打开一个 PowerShell 标签；修复 GUI 本地会话首个输入字符丢失：xterm 在快照/未聚焦阶段自动产生的终端响应（如 DSR `ESC[1;1R`、焦点事件 `ESC[O`）此前被误转发 PTY 并吞掉首个用户字符；`terminal.ts` 增加快照重放保护和 xterm 输入框聚焦判定后，CDP 聚焦终端单次输入 `echo FINAL_RELEASE_OK` 与快速命令栏首次点击 `echo QUICK_OK_1` 均完整执行并回显（不再丢首字符）；`node scripts/check-traceability.mjs` 通过（78/78 需求、78/78 矩阵、23 文档、120 条相对链接、旧命名 0）。
- 静默安装验证结果：`{"Installed":true,"Files":"resources,rshell-gui.exe,rshell.exe,rshelld.exe,uninstall.exe,VERSION.txt","Reg":"0.1.0","PathHas":true,"DesktopLnk":true,"DataExists":true}`。
- 静默卸载验证结果：`{"Installed":false,"Reg":null,"PathHas":false,"DesktopLnk":false,"StartMenu":false,"Run":null,"DataExists":true,"UninstallReg":false}`（`IfSilent keep_user_data` 保留用户数据）。
- `cleanup-credentials.ps1` 单独执行退出码 0（删除 CredMan `RShell/*`）；`install-path.ps1`/`uninstall-path.ps1` 经安装/卸载实测 PATH 增删正确。
- 轻量性能抽样：`rshell list` 10 次进程端到端 min 30ms / median 34ms / p95 82ms / max 104ms；空闲 daemon RSS 12.1MB。
- Agent skill 安装实测：多选安装 `{"PiSkill":true,"PiMarker":true,"ClaudeSkill":true,"CustomSkill":true,"CustomMarker":true,"Record":true}`；目标变更升级旧 skill 清理/新 skill 哈希一致/记录单条；默认静默安装 PI 成功且卸载移除；含空格自定义目录安装与卸载成功（自定义根目录保留）；卸载后 PI/Claude/custom skill 均无残留。最终包复测：`{"PiSkill":true,"Marker":true,"HashMatches":true,"RecordLines":"C:\\Users\\<user>\\.pi\\agent\\skills\\rshell"}` → 卸载 `{"Uninstalled":true,"PiSkillRemoved":true,"PiParentKept":true,"DataKept":true}`。
- 自定义安装目录/PATH/自动拉起复测（2026-12-26，最终包 6,602,050 bytes；脚本 `%TEMP%\rshell-install-test2.ps1`）：自定义含空格目录 A 静默安装通过（文件/注册表/快捷方式/Run/PATH=1/PI skill=true）；新环境从 `%TEMP%` 执行 `where rshell` 与 `rshell list --json` 解析并启动 A 的二进制；停止 daemon 后直接启动 A 的 `rshell-gui.exe`，15s 内自动拉起同目录 `rshelld.exe`；升级到 B 后 A 目录和旧 PATH 清理、B 的 PATH=1、CLI/daemon/快捷方式/Run 全部指向 B、PI skill 存在；静默卸载 B 后目录/注册表/快捷方式/Run/PATH/skill 全部移除、用户 PATH 精确恢复原值、用户数据保留。
- 工程门禁：`cargo fmt --check` 通过；`cargo test --workspace` 33 passed；`cargo clippy --workspace --all-targets` 完成（20 warnings，无 error）；`npm run build --prefix apps/gui` 通过；`node scripts/check-traceability.mjs` 通过。

---

## 9. 残余项与发布前清单

1. 性能基准正式报表：M4-PERF-01..03、05（专用基准环境按设计 12 脚本输出 p95/吞吐/快照/RSS 数值）与 M4-STAB-06（24h SOAK）需在发布前执行并归档结果。
2. WebView2 缺失自动安装、Windows 10 1909 实机、多显示器不同 DPI/高对比度：需在干净虚拟机/物理设备执行兼容矩阵。
3. 真实 Xshell `.xsh` 样本、1GB+ 文件传输：属于外部环境手工验收项，方法与期望结果见 M3 测试文档；对应后端/接口分支已实现并测试。
4. 已在 `cargo fmt` 后重新执行发布构建并再次通过静默安装/卸载验证（`{"InstallOk":true,"PathOk":true,"Uninstalled":true,"DataKept":true}`）。
5. `cargo clippy` 仍有 20 条历史 warning，属于可维护性优化而非功能缺陷；后续迭代清零。
6. 安装向导的 Skill 目标选择页（PI Agent/Claude Code/自定义目录多选、Browse 选择文件夹、未选目标/空自定义目录的校验提示）已完成 NSIS 编译与静默参数矩阵实测；页面点选的交互路径列为安装手工验收项。
7. root 切换失败分支（root 密码错误、密码提示/root 提示超时、未保存 root 密码时手动输入、切换中 `SESSION_BUSY` 拒绝、不同远端 PAM/本地化提示）已由单元测试与代码路径覆盖，未在真实远端逐一构造；`su` 与 `sudo su` 两条正常路径已在最终安装版实测。
