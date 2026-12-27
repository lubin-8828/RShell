# CLAUDE.md — RShell 项目说明

## 项目是什么

RShell 是 Windows x64 桌面 SSH 客户端（对标 Xshell 完整功能目标，Tauri 2 + React/TS/Ant Design/xterm.js + Rust）并提供面向 Agent 的可编程 CLI：后台 daemon 持有有状态交互式会话，CLI 通过本机 Named Pipe 创建/复用/操作会话，Agent 操作时自动弹出独立只读观察窗口；同时覆盖 SFTP、密钥、known_hosts、快速命令/高亮/触发规则、Zmodem、Xshell 会话导入、会话日志与工作区锁定。

## 设计文档位置

本项目的权威设计文档为：**`DESIGN.md`（位于仓库根目录 `E:\projects\workspace\RShell\DESIGN.md`）**。

本项目已按规则 4 树状拆分，根文档保持全局约定与导航索引，模块级详细设计（按功能粒度）位于 `docs/design/`：

- 需求基线：`docs/REQUIREMENTS.md`（85 条需求，v1.15）
- 追踪矩阵：`docs/design/00-requirements-traceability.md`（85 条需求 ↔ 设计章节 ↔ 测试）
- 架构与后台服务：`docs/design/01-architecture-and-daemon.md`
- IPC 协议、角色与安全：`docs/design/02-ipc-protocol-and-security.md`
- SSH 传输、认证与主机密钥：`docs/design/03-ssh-transport-auth-hostkeys.md`
- 会话引擎、Shell 交互与 run 语义：`docs/design/04-session-engine.md`
- Agent CLI 与命令契约：`docs/design/05-agent-cli.md`
- Agent 观察窗口（只读页签）：`docs/design/06-agent-observer-window.md`
- 终端引擎、渲染与输入：`docs/design/07-terminal-and-rendering.md`
- GUI 主窗口、会话管理与桌面集成：`docs/design/08-gui-shell-and-profiles.md`
- SFTP 文件管理：`docs/design/09-sftp.md`
- 密钥、凭据、known_hosts 与工作区锁定：`docs/design/10-profiles-keys-credentials-lock.md`
- 终端工具、会话导入与日志：`docs/design/11-terminal-tools.md`
- 非功能、打包发布与测试验收：`docs/design/12-packaging-nfr-testing.md`

> 先完整阅读 `DESIGN.md`（根文档，含全局约定/核心决策/文档导航），再按任务定位并阅读相关 `docs/design/` 子文档与 `docs/REQUIREMENTS.md` 对应需求行，按需加载。`docs/REQUIREMENTS.md` 与设计文档集是唯一权威依据；当前项目 M0–M4 已实现并交付，修改代码仍必须与设计文档一致并先改设计。

## 强制规则（任何 Agent 会话必须遵守）

### 规则 1：动手前必读设计文档

在任何任务动手之前，必须先完整阅读设计文档（见上方位置说明）。
不允许在未阅读设计文档的情况下修改任何文件。

### 规则 2：先改设计，再改代码

修改项目或新开发内容时，必须先修改设计文档，并保证设计文档逻辑自洽
（命名约定、数据结构、流程、接口约定前后一致、无矛盾），然后再修改代码。
不允许先写代码后补文档。

### 规则 3：代码必须与设计文档一致

代码开发或修改完成后，必须核对代码与设计文档的一致性；
如果不一致，必须以设计文档为标准修改代码。
若发现设计文档本身有误，应先在设计文档中修正设计并说明原因，再同步代码。

### 规则 4：树状拆分设计文档

项目内容逐渐庞大后，必须按照树状结构拆分设计文档，详细程度由粗到细，
以便 Agent 按需加载知识库：

- 根文档（`DESIGN.md`）保持精简：项目概述、全局约定、模块导航索引；
- 模块细节下沉到子文档（`docs/design/<module>.md`，可按需继续细分）；
- 每级文档双向导航：子文档注明父文档位置，父文档索引全部子文档；
- 拆分后更新本文件中的设计文档位置说明，拆分过程同样遵循规则 2（先改文档再改代码）。

### 规则 5：Skill 同步检查

所有改动都需要检查是否涉及 Skill 变化。若改动影响 Agent 的使用方式（包括但不限于 CLI 命令/参数/输出格式/错误码/退出码、认证与凭据约定、观察窗口、会话限制、安装路径与安装流程），必须及时同步修改项目内 `skills/rshell/SKILL.md`（及相关脚本/资源，如 `references/` 下的详细 CLI 参考）与安装器对 skill 的打包/安装逻辑，并验证 skill 随安装包正确安装。

## 开发速览

- **当前阶段**：M0–M4 已实现并交付（Rust workspace `crates/rshell-*`、`apps/gui`、安装器与测试文档 `docs/tests/M0`–`M4`）；维护的 Agent skill 位于 `skills/rshell/SKILL.md`，随安装器安装到用户选择的 Agent skills 目录（PI Agent、Claude Code 或自定义目录）。动手前先读 `DESIGN.md` + `02-ipc-protocol-and-security.md` + 对应功能文档。
- **Skill 维护**：`skills/rshell/SKILL.md` 是面向 Agent 的权威使用说明；任何影响 CLI/安装/能力边界的改动都必须按规则 5 同步更新该文件，并更新 `docs/tests/M4-test-cases.md` 的安装验证记录。
- **文档校验（当前即可运行）**：`node scripts/check-traceability.mjs`（校验 85 个需求 ID 在 REQUIREMENTS 与 00 矩阵一一对应、矩阵每行有设计与验证列、全部 Markdown 相对链接存在、旧命名/旧路径扫描）；任何文档改动后必须运行并通过。
- **目标平台与工具链**：仅 Windows x64（Win10 1909+/Win11）；Rust stable（建议 1.96+）、Node.js 24+、npm、WebView2 Evergreen；Tauri 2 + React/TS/Ant Design 6/xterm.js；核心 Rust（tokio/russh/russh-sftp/ssh-key/portable-pty/alacritty_terminal/encoding_rs/rusqlite 等，以锁定版本为准）。无需管理员权限，默认安装到 `%LOCALAPPDATA%\Programs\RShell`（安装向导可选择其他目录，并将所选目录自动加入用户 PATH）。
- **验证命令**：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets`、`cargo test --workspace`、`npm run --prefix apps/gui build`、`node scripts/check-traceability.mjs`；发布构建使用 `scripts/build-release.ps1 -Version <ver>`；完整套件/性能基准/CI 门禁见 `docs/design/12-packaging-nfr-testing.md` §12.9。
- **关键注意**：
  - 所有操作/事件/权限/认证字段以 `docs/design/02-ipc-protocol-and-security.md` 为准（认证 canonical：`auth.prompt {request_id, kind, ...}`、`auth.answer {request_id, answers[]}`、`auth.cancel {request_id}`、`hostkey.confirm {request_id, host, port, key_type, fingerprint_sha256, known:false, hop_index?}`、`hostkey.reply {request_id, accept}`）；不得复活旧名（`flow_id`、`credentials.set`、`observer.window_*`、`forward.*` 等）。
  - 错误码/退出码/常量/路径以 `12-packaging-nfr-testing.md` 和根文档 `DESIGN.md` §3 为准；改动需同步 00 追踪矩阵与校验脚本。
  - 观察窗口对 Agent 会话只读是协议 + 界面双重强制：GUI 仅允许只读操作，新增写操作前必须同步 02 权限矩阵与测试；观察/列表不刷新 TTL，`run`/`wait` 等待暂停 TTL。
  - Agent 会话仅内存、无历史、不写日志；用户会话日志默认关闭、仅显式开启的用户会话可写；凭据只存 Windows Credential Manager，绝不落 SQLite/日志/错误/IPC 明文。
  - 配置与凭据仅 daemon 访问；`rshell-cli`/`rshell-gui` 只做协议客户端，不直连 SQLite/CredMan/SSH。
  - 当前会话/开发目录仅限 `E:\projects\workspace\RShell`。新增/修改功能必须先改需求/设计（规则 2），再改代码与测试，并回写 00 追踪矩阵；如涉及 Agent 用法变化，同时更新 `skills/rshell/SKILL.md`（规则 5）。
