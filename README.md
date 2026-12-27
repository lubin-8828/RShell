# RShell

Windows 桌面 SSH 客户端与 Agent 友好的有状态终端工具：Rust 守护进程（tokio / russh / portable-pty / alacritty_terminal）+ CLI + Tauri 2 / React GUI（主窗口与独立只读观察窗口，观察窗口默认全屏）。

## 文档

- 需求：`docs/REQUIREMENTS.md`（85 条，M0–M4）
- 设计：`DESIGN.md` 与 `docs/design/00`–`12`（所有设计均已覆盖需求并附追踪矩阵）
- 测试用例：`docs/tests/M0-test-cases.md`、`M1-test-cases.md`、`M2-test-cases.md`、`M3-test-cases.md`、`M4-test-cases.md`
- 开发规范：`CLAUDE.md`（动手前读设计、先改设计再改代码、代码与设计一致、Skill 同步检查）
- Agent skill：`skills/rshell/SKILL.md` 与 `skills/rshell/references/cli-reference.md`（RShell CLI / 通用 `rshell api` 操作目录 / 观察窗口 / 认证 / 错误码使用指南；安装器会安装到所选 Agent 的 skills 目录）

## 构建

前置：Rust 1.96+、Node 24+、NSIS 3（生成安装包时需要）。

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build-release.ps1 -Version 0.1.0
```

产物位于 `dist/`：`RShell_0.1.0_x64-setup.exe`（每用户 NSIS 安装包）与 `RShell_0.1.0_x64-portable.zip`；解压后可直接运行 `rshell-gui.exe`、`rshell.exe`、`rshelld.exe`。

安装向导允许选择主程序安装目录（默认 `%LOCALAPPDATA%\Programs\RShell`，无需管理员权限）。安装器会自动把所选目录写入当前用户 PATH 并广播环境变更，全新打开的终端可在任意目录直接运行 `rshell`；升级时若更换安装目录会自动清理旧目录的 PATH 条目，卸载时精确移除对应 PATH 条目。静默安装可用 `/D=<安装目录>`（NSIS 要求放在参数最后；路径含空格时直接写完整路径，不要给 `/D=` 加引号，例如 `RShell_0.1.0_x64-setup.exe /S /SKILL_PI=0 /D=C:\Program Files\RShell`）。

安装时向导会询问将 `skills/rshell` 安装到哪些 Agent skills 目录（可多选）：

- PI Agent：`%USERPROFILE%\.pi\agent\skills\rshell`
- Claude Code：`%USERPROFILE%\.claude\skills\rshell`
- 自定义 skills 根目录：`<自定义目录>\rshell`

静默安装默认安装到 PI Agent，可用 `/SKILL_PI=0|1`、`/SKILL_CLAUDE=0|1`、`/SKILL_CUSTOM=<skills 根目录>` 覆盖（例如只要自定义目录：`/SKILL_PI=0 /SKILL_CUSTOM=C:\my-skills`）。卸载时仅删除带 `.rshell-skill` 标记的已记录 skill 目录。

开发构建：

```powershell
cargo build --workspace
npm --prefix apps/gui install
npm run --prefix apps/gui build
cargo build --release --manifest-path apps/gui/src-tauri/Cargo.toml --features custom-protocol
# 调试模式 GUI 需要 Vite dev server (npm run --prefix apps/gui dev) 运行在 1420
```

## 快速使用

- 启动 GUI：`rshell-gui.exe`（daemon 由 CLI/GUI 自动拉起）。
- CLI 示例：`rshell -help`、`rshell new user@example.com --name test --show --json`、`rshell run -s test --json -- "uname -a"`、`rshell list --json`、`rshell show -s test --json`、`rshell api config.tree.get --json`。
- Agent 使用指南：见 `skills/rshell/SKILL.md` 与 `skills/rshell/references/cli-reference.md`（安装后位于所选 Agent skills 目录下的 `rshell/`）。
- 观察窗口：独立只读窗口随 Agent 会话自动弹出，**启动即全屏展示**；按 `F11` 在全屏/窗口模式间本地切换（不改变会话 PTY 尺寸与输出，也不读写普通窗口几何）；关闭观察窗口不结束会话，再次 `rshell show -s <name>` 或 `new --show` 重新打开仍默认全屏。详见 `docs/design/06-agent-observer-window.md`。
- 无头运行与观察窗口见 `docs/design/05-agent-cli.md`、`06-agent-observer-window.md`。
- 配置文件、密钥与日志位于 `%LOCALAPPDATA%\RShell`；凭据保存在 Windows Credential Manager（`RShell/<ref>`）。
- 会话管理启动时自动创建唯一根级默认文件夹 `default`（不可删除/重命名/移动）；新建会话与快速连接“保存为会话”默认归入 `default`，未指定文件夹的复制/导入/旧无归属配置也会自动归入，需要时可拖入自定义文件夹。
- 同步输入：工具栏“同步输入”开关 + “同步目标”多选，开启后当前活跃会话的每次键盘输入与粘贴都会持续广播到勾选且已连接的会话（来源自动跳过、断线自动剔除）；“批量发送”可向所选会话一次性发送文本并可选末尾自动回车，不改变同步状态。
- 会话标签窗格排列与合并：工具栏“会话排列”或菜单“窗口”支持将当前主窗口的多个会话标签以窗格同时展示——垂直排列（等宽并排成列）、水平排列（等高堆叠成行）、瓷砖排列（按行铺满会话舞台，5 个标签为上排 2 个、下排 3 个）以及“合并所有排列”（取消分屏、恢复共享标签栏，仅当前标签占满舞台，会话不中断）。分屏时顶部共享标签栏隐藏，每个窗格顶部显示随窗格排列的独立标题条（序号、状态点、会话标题、关闭按钮；右键打开标签菜单），同名会话也能按序号区分；点击窗格或标题条切换当前会话。
- 跨窗口拖拽会话：长按标签或分屏窗格标题条约 400ms 开始拖拽（页签与标题条保持默认箭头光标，显示跟随指针的页签幽灵与落点提示）；同窗口可拖到标签栏重排或拖到窗格舞台左/右/上/下边缘分屏；拖到其他 RShell 主窗口可按落点合并或四边分屏并迁移会话；拖出到桌面任意位置会在光标处新建窗口承载该会话（来源窗口仅此一个标签时自动关闭）。迁移不中断 PTY/SSH、保持会话标题，仅已连接会话可拖拽。
- 非活动页签后台输出徽标：当前不是活跃页签的标签收到后台终端输出时，标题旁显示小的淡蓝色感叹号徽标；点击切换为该页签后立即清除；分屏窗格的独立标题条同样显示。
- 本地 PowerShell/cmd/WSL 标签中执行 `exit` 会自动关闭当前标签；关闭最后一个标签后回到欢迎页，不退出应用。

## 文档校验

```powershell
node scripts/check-traceability.mjs
```

## 已知限制

- 仅支持 Windows x64（设计范围 GEN-01）。
- 终端搜索、字体/CJK 宽度、SFTP 树状文件浏览器等细节见设计 07/09/12 与测试文档中的兼容性/手工测试说明。
