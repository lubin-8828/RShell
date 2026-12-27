# 12 非功能需求、打包发布与测试验收

> 父文档：[DESIGN.md](../../DESIGN.md)
> 相关文档：[01 架构与 daemon](./01-architecture-and-daemon.md)、[02 IPC 协议与安全](./02-ipc-protocol-and-security.md)、[05 Agent CLI](./05-agent-cli.md)、[08 GUI 主窗口](./08-gui-shell-and-profiles.md)、[10 凭据与安全](./10-profiles-keys-credentials-lock.md)、[11 终端工具](./11-terminal-tools.md)、[00 需求追踪矩阵](./00-requirements-traceability.md)
> 需求来源：[docs/REQUIREMENTS.md](../REQUIREMENTS.md)（NFR-01..NFR-07，并支撑 GEN-02/03/04、TOOL-06/08 等横切要求）

---

## 12.1 非功能需求总览

| ID | 主题 | 目标摘要 | 设计落点 | 验证 |
| --- | --- | --- | --- | --- |
| NFR-01 | 性能 | 按键回显 p95 ≤ 50ms、吞吐 ≥ 5MB/s、观察快照 ≤ 500ms、IPC p95 ≤ 50ms、10 会话 RSS ≤ 150MB | 01（异步 actor/有界队列）、02（JSONL/订阅）、04、06、07 | 12.2、PERF-01..05 |
| NFR-02 | 稳定性与隔离 | 单会话/慢 GUI/畸形 IPC 不拖垮 daemon；24h 稳定 | 01、02（每连接任务/队列隔离）、04、11（异步日志） | 12.3、SOAK-24H |
| NFR-03 | 安全 | 本机用户管道 + token、观察者强制只读、凭据不落明文、日志脱敏、严格主机密钥、Tauri 最小权限、无需管理员 | 02、03、10、11、08 | 12.4、SEC-01.. |
| NFR-04 | 系统兼容性 | Win10 1909+ x64 / Win11 x64；WebView2 自动安装；ConPTY；100%–200% DPI 与多显示器；高对比度 | 07、08、12.5 | 12.5、COMPAT-01.. |
| NFR-05 | 安装与卸载 | 每用户安装（默认 `%LOCALAPPDATA%\Programs\RShell`，向导可选目录）；所选目录自动写入用户 PATH 并广播环境变更、`rshell.exe` 全局可用、升级换目录清旧 PATH、自启可关、卸载干净并询问删数据 | 12.5 | 12.5、COMPAT-01.. |
| NFR-06 | 可维护性 | workspace 按 crate、前端按功能模块；单测/集成测试；fmt/clippy/tsc/lint/测试门禁；不滥用 unsafe/unwrap | 01、12.8 | 12.8、CI 门禁 |
| NFR-07 | 诊断与错误信息 | 滚动日志无敏感信息、稳定退出码与结构化错误码、可操作建议、日志目录入口 | 02、05、08、12.6/12.7/12.8 | 12.6–12.8、UT-PROTO/SEC/MANUAL |

---

## 12.2 性能指标与测量（NFR-01）

### 12.2.1 指标与预算

| 编号 | 指标 | 目标 | 测量口径 | 里程碑门禁 |
| --- | --- | --- | --- | --- |
| PERF-01 | 按键回显附加延迟 | p95 ≤ 50ms（不含链路 RTT） | GUI 输入时间戳 → daemon 写入 PTY/SSH → daemon 回推输出 → GUI xterm 渲染完成（`onRender`/rAF 回调）；本机回环 SSH 夹具（OpenSSH 服务端 + `cat`/交互 shell），1000 次采样，预热 30s 后统计 p50/p95/p99 | M1 建立基线；M4 回归不得劣化超过 20% |
| PERF-02 | 单会话持续输出吞吐 | ≥ 5MB/s 且不丢数据、GUI 不冻结 | daemon 向会话注入确定性大输出（如 200MB 伪随机可校验流）经 PTY/SSH 回读；同时校验 ShadowTerminal 滚动内容/哈希与 `capture` 关键窗口；GUI 端记录事件循环最大阻塞与帧间隔 | M2 起持续；M4 验收 |
| PERF-03 | 观察窗口重开快照 | 10000 行回滚 ≤ 500ms | 预热 10000 行会话后关闭并重新 `observer.subscribe`；从请求发出到 GUI 收到 `snapshot.end` 并完成首个可见帧渲染 ≤ 500ms（其中 daemon 构建+发送 ≤ 300ms，GUI 解析/渲染 ≤ 200ms） | M1 起；M4 验收 |
| PERF-04 | 本地 IPC 简单请求 | p95 ≤ 50ms | 并发 4 CLI 连接执行 `hello`/`session.list`/`session.status`（无输出大负载），每操作 ≥ 500 次采样，本机 Windows 11 参考机 | M0 基准；M4 验收 |
| PERF-05 | daemon 内存（空闲） | 10 个活跃会话 RSS ≤ 150MB | 10 个空闲交互会话（均含 10000 行回滚上限但空闲），无 CLI 持续操作、5 分钟稳定后取 Windows Working Set（Private Working Set 同时记录） | M2 起；M4 验收 |

补充预算（内部设计约束，非独立需求指标）：

- IPC 单帧编解码与分发（不含磁盘/网络）p95 < 2ms；10k 行快照序列化 < 150ms。
- 单个订阅者事件队列 4 MiB / 2048 帧；队列满丢弃并标记过期，不阻塞 PTY/其他订阅者。
- GUI 终端写入按 rAF 合并；单帧事件循环阻塞目标 < 100ms。
- daemon 日志写入走独立非阻塞任务，不进入 PTY 关键路径。

### 12.2.2 测量方法与基准管理

- **测试夹具**：`tests/perf/` 提供固定脚本：`bench-echo-latency`、`bench-throughput`、`bench-snapshot`、`bench-ipc`、`bench-rss`；本地回环 SSH/SFTP 服务端在测试容器或本机 Win32-OpenSSH 上运行；结果输出 JSON（机器信息、构建 commit、样本分布、p50/p95/p99、吞吐、RSS、通过/失败）。
- **参考环境**：固定一台 Windows 11 x64 参考机（8 核 CPU、16GB RAM、SSD，关闭后台干扰）；CI 仅在专用 perf runner 执行门禁，普通共享 runner 仅跑功能测试；基准基线提交在 `tests/perf/baseline/`，每次发布前对比并记录差异。
- **采样规则**：每项至少 3 轮，取中位数；预热丢弃首轮；失败时保留输出与日志作为证据；温度/后台负载异常（参考机 CPU 空闲占用 > 10%）时重测。
- **回归策略**：相对最近发布的同一参考机基线，延迟 p95 或吞吐劣化 > 20% 视为阻塞项；若为设计性取舍，必须在变更记录中说明并更新基线。

---

## 12.3 稳定性与故障隔离（NFR-02）

### 12.3.1 隔离设计落点

| 隔离边界 | 机制 | 对应文档 |
| --- | --- | --- |
| 会话之间 | 每会话独立 `SessionActor`/任务与有界通道；单会话 panic/错误通过 `catch_unwind` 边界或 actor 退出转为会话失败，不传播到 daemon 主循环 | 01、04 |
| 订阅者之间 | 每订阅独立有界队列（4 MiB / 2048 帧），`try_send` 满即标记过期并丢弃，只影响该订阅者 | 02、06 |
| GUI 与 daemon | GUI 连接独立任务；Webview 通道有界（8 MiB / 2048 条）；满时触发前端重订阅而不是阻塞 daemon | 02、08 |
| 连接之间 | 每客户端连接独立读/写任务与在途请求上限；畸形帧/非法 JSON 仅断开该连接并记录脱敏日志 | 02 |
| CLI 进程之间 | 各 CLI 独立进程；daemon 为唯一会话权威；CLI 退出不结束会话 | 05 |
| 日志/工具 | 日志写入有界异步队列，满则丢弃并标记；触发规则/高亮/Xshell 导入错误不影响终端数据路径 | 11 |

### 12.3.2 故障注入矩阵

| 场景 | 注入方式 | 期望行为 | 证据 |
| --- | --- | --- | --- |
| 单会话输出洪泛 | 会话 A 注入 > 20MB/s 持续输出，会话 B 正常运行 | A 的订阅按队列满重订阅/丢弃且不 OOM；B 输入/回显保持性能；CLI `run` 不阻塞；GUI 不冻结 | IT-SESSION/PERF-02 |
| 慢 GUI 观察者 | GUI 订阅者暂停读取/处理事件 | daemon PTY/CLI 不阻塞；该订阅标记过期并可恢复/重订阅；其他连接正常 | IT-OBS |
| 畸形 IPC | 随机字节、超长帧、非法 JSON、缺字段、错误 token、越界长度 | daemon 不崩溃；对应连接收到 `PROTOCOL_ERROR`/关闭；资源回收；合法客户端不受影响 | UT-PROTO、SEC |
| GUI 进程崩溃/强杀 | 观察窗口/主窗口运行中强杀 `rshell-gui.exe` | Agent 会话与 CLI 继续；用户会话按 02 规则销毁/观察者抑制状态按下一次 GUI 上报处理；daemon 不崩溃 | IT-OBS/GUI |
| daemon 崩溃/被结束 | 强杀 `rshelld.exe`，再运行 CLI/GUI | 所有会话丢失且无历史（SRV-06）；CLI 下次调用自动重新拉起 daemon 或返回可读错误（取决于失败阶段）；GUI 断线遮罩与重连；无残留 token/pipe 异常 | IT-SESSION-CLI、MANUAL |
| SSH 断线 | 关闭测试服务端/网络中断 | 对应会话结束、观察页签移除、SFTP 任务取消；其他会话正常 | IT-SSH/IT-SFTP |
| 跳板/代理中断 | 中途断开跳板或代理 | 连接失败映射明确错误码；不泄漏凭据；重试可恢复 | IT-SSH |
| 磁盘满/日志路径失效 | 日志目录只读/磁盘满/目录变文件 | 日志停止并 notify `LOG_WRITE_FAILED`，会话与终端继续；配置写失败返回 `CONFIG_ERROR`/`FILE_IO_ERROR`，不损坏数据库（事务/WAL） | IT-TOOLS、SEC |
| Credential Manager 不可用 | mock 失败/模拟错误 | 连接返回 `CREDENTIAL_ERROR` 或按未配置口令处理，不崩溃；配置不被部分写入 | UT-SEC |
| 本地 shell 启动失败 | 无效 shell 路径/WSL 未安装 | 返回 `LOCAL_SHELL_UNAVAILABLE`，其他会话不受影响 | IT-SESSION |
| 坏配置文件/导入文件 | 超大/畸形/半截 PPK、known_hosts、.xsh、编码异常 | 解析失败 `PARSE_ERROR`/专用错误，不 panic；限制内存/文件大小 | UT-AUTH/TOOLS |

### 12.3.3 24 小时稳定性（SOAK-24H）

- **负载**：10 个并发会话（5 Agent CLI 会话运行周期性 `run`/`capture`/`wait`，3 个 GUI 用户会话含终端输出与剪贴板/搜索操作，1 个 SFTP 小文件循环，1 个本地 ConPTY 会话）；观察窗口连接/关闭/重开循环；每 5 分钟一次配置读写；每 30 分钟一次断开重连/新建会话。
- **采样**：每 60s 记录进程 Working Set、私有字节、句柄数、线程数、CPU、事件队列丢弃计数、SQLite 大小；每 6h 触发一次诊断快照（不含凭据）。
- **通过标准**：24h 内无未处理 panic/崩溃、无 daemon 重启；2h 预热后 RSS 增长 ≤ 10% 且线性回归斜率无持续上升趋势；句柄/线程数量不持续增长；无数据丢失（校验每轮流内容哈希）；CLI 退出码/错误码符合约定。
- **执行节奏**：M2 起每周一次夜间运行；M4 发布前连续 2 次通过；失败必须定位根因并修复，禁止仅提高阈值放行。

---

## 12.4 安全设计与验收（NFR-03）

### 12.4.1 安全控制清单

| 控制项 | 设计要求 | 验收 |
| --- | --- | --- |
| 本地 IPC 暴露面 | Named Pipe `\\.\pipe\rshell-<userSID>-v1`；`FILE_FLAG_FIRST_PIPE_INSTANCE` 单实例；DACL 仅当前用户 SID `FILE_ALL_ACCESS`，拒绝其他用户/Everyone | SEC：非当前用户连接失败（受限账户/ACL 检查）；管道名含 SID；无 TCP 监听端口 |
| 请求认证 | daemon 每次启动生成 32 字节 CSPRNG token（64 hex）写 `%LOCALAPPDATA%\RShell\daemon.token`（ACL 当前用户）；每个请求校验 token（常量时间比较）；token 不写日志 | UT-PROTO：缺失/错误/过期 token 拒绝；token 文件权限检查；日志 canary 无 token |
| 角色与所有权 | 连接角色 `cli`/`gui`；daemon 强制权限矩阵（02 §2.6）：GUI 对 Agent 会话仅 `observer.subscribe`；用户会话仅创建连接可控制；观察者对 Agent 会话任何写/控制返回 `PERMISSION_DENIED` | IT-OBS、IT-SESSION-CLI：逐操作角色矩阵自动化测试 |
| 凭据与秘密 | 密码/私钥口令/代理密码存 Windows Credential Manager（DPAPI）；SQLite 仅存引用；私钥文件 ACL 仅当前用户；IPC 不回传私钥/已有凭据；内存 `zeroize`；日志/错误/崩溃信息脱敏 | SEC：SQLite/日志/配置文件 canary 扫描；CredMan 读写测试；私钥不出 daemon 单测 |
| 主机密钥 | 默认严格校验；未知 GUI 显式指纹确认（source `gui_confirm`）；`--accept-new` 仅 CLI；密钥变化/撤销永远阻止；仅用户主动在管理器删除旧条目后可重连 | UT-AUTH/IT-SSH：MITM 夹具、已知/未知/变化/撤销场景 |
| 传输与文件 | 全部使用 SSH2/russh（禁旧算法默认）；私钥解析支持格式并限制大小；导入/模板/路径防穿越；SQLite 参数化；`config.db` 与目录 ACL 仅当前用户 | UT-AUTH/TOOLS、SEC |
| 工作区锁定 | 主密码 Argon2id（64MiB/t=3/p=1）；锁屏 UI 屏障非加密；失败退避；锁定不阻止 Agent/CLI 会话运行 | UT-SEC、IT-GUI |
| Tauri/Webview | 禁止加载远程内容；仅本地 `tauri://localhost`/打包资源；CSP 限制脚本/连接；capability 最小权限（仅需要的 dialog/fs/shell 打开等命令白名单）；不暴露任意 shell 执行给前端 | SEC：Tauri 配置审查 + CSP 测试 + 前端 E2E 无远程请求 |
| 最小权限 | 全部进程当前用户运行；不请求管理员；不写 HKLM/系统目录（除 WebView2 由微软安装器按用户/系统策略处理）；自启仅 HKCU Run | COMPAT：标准用户账户安装/运行/卸载 |
| 输入与解析边界 | JSONL 单帧 16 MiB、连接在途 64、参数校验；解析器对 PPK/known_hosts/.xsh/日志模板有大小与字段限制，无 panic；可选 fuzz 目标 | UT-PROTO/AUTH/TOOLS、fuzz 夜间任务 |
| 依赖与构建 | `cargo audit`/依赖版本锁定（Cargo.lock）、前端 lockfile 审计；禁止在 IPC 路径滥用 `unsafe`/`unwrap`（NFR-06） | CI：lint/audit 报告、代码审查清单 |
| 无遥测/崩溃上传 | 不内置遥测与自动崩溃上传；崩溃仅本地日志/系统本地事件，日志不含秘密 | SEC：抓包/日志审查 |

**威胁模型与假设**：RShell 是每用户本地工具。同一 Windows 用户下的其他进程视为本地可信边界（可读取该用户的 token 文件与 Credential Manager，这是每用户模型的固有限制）；不同用户、远程服务端、恶意跳板/代理/文件、以及 Agent 会话产生的任意终端输出均视为不可信输入。恶意远程输出不得导致 GUI 执行命令/脚本（xterm.js 不执行 OSC 52 等危险操作；RShell 不实现剪贴板写入的 OSC 52，除非未来安全评审通过）；Xshell `.xsh` 导入只做数据映射、不执行文件内容、不解密密码。

**已保存凭据的边界**：保存的密码/口令由 Windows 当前用户凭据保护；运行时解密到 daemon/CLI 内存用于认证，后立即 `zeroize`。锁定界面只是防旁人查看/操作的 UI 屏障，不加密磁盘上的配置/日志/凭据（见 10 文档声明）。

### 12.4.2 安全验收测试（SEC）

1. **管道与 token**：错误 token、缺失 token、跨用户连接（管理员/第二标准用户尝试 `CreateFile` 管道）均被拒绝；token 文件仅当前用户可读写；daemon 日志无 token。
2. **权限矩阵**：对 Agent 会话以 GUI 连接发 `session.input`/`resize`/`signal`/`kill`/`session.clear_scrollback`/`logs.session_toggle`/SFTP/trigger/quickcmd 等全部应 `PERMISSION_DENIED`；对其他 GUI 连接的用户会话同样拒绝；CLI 对 GUI 用户会话 `SESSION_NOT_FOUND`。
3. **脱敏**：使用 canary 密码/口令/OTP/代理密码/私钥内容，扫描 `daemon.log`、`gui.log`、SQLite、错误 JSON、崩溃日志、通知内容均不出现；`logs.*` 写入的用户会话日志（默认关闭）不包含 Agent 会话内容。
4. **主机密钥**：未知主机默认 GUI 弹窗/CLI 报 `HOST_KEY_UNKNOWN`；`--accept-new` 才写入；篡改服务端密钥触发 `HOST_KEY_CHANGED`；`@revoked` 触发 `HOST_KEY_REVOKED`。
5. **Tauri**：确认无远程 URL 加载、CSP 生效、未暴露任意文件/shell 执行；窗口间不共享未授权会话数据。
6. **锁定**：错误密码退避、锁定覆盖全窗口/观察窗口、锁定期间 CLI/Agent 会话继续、重启后锁屏保持（内存锁状态重启清除，持久化仅哈希与设置）。
7. **依赖与解析**：对畸形 PPK/known_hosts/.xsh/超大文件测试不 panic、有界内存；CI 记录 `cargo audit` 与前端审计结果。

---

## 12.5 打包、安装、升级与卸载（NFR-04、NFR-05）

### 12.5.1 交付物与安装布局

| 产物 | 说明 |
| --- | --- |
| `RShell_<ver>_x64-setup.exe` | NSIS 安装包（默认每用户，无需管理员） |
| `RShell_<ver>_x64.msi` | WiX MSI（每用户，供企业/静默部署；不提供默认每机器安装） |
| `rshell-gui.exe` | Tauri 2 GUI 主程序（主窗口/观察窗口/Tray） |
| `rshelld.exe` | 用户级后台 daemon |
| `rshell.exe` | Agent CLI（加入用户 PATH） |
| WebView2 Evergreen Bootstrapper | 安装包内嵌；缺失 WebView2 时静默安装（NFR-04） |
| 卸载程序 | 随安装写入 `$INSTDIR\uninstall.exe`（默认 `%LOCALAPPDATA%\Programs\RShell\uninstall.exe`；NSIS/MSI 标准卸载入口） |

安装布局（全部用户级，不写 Program Files/HKLM；安装向导可选择安装目录，默认 `%LOCALAPPDATA%\Programs\RShell`）：

```text
<安装目录>\（默认 %LOCALAPPDATA%\Programs\RShell\）
├── rshell-gui.exe
├── rshelld.exe
├── rshell.exe
├── uninstall.exe
├── installed-skills.txt   # 已安装 skill 的绝对路径清单（卸载/升级清理用）
├── resources\            # 图标、许可证、WebView2 bootstrapper（安装时临时使用）
│   ├── skills\rshell\    # 随包分发的权威 skill 源（含 SKILL.md）
│   └── scripts\          # PATH/凭据/skill 安装与卸载辅助脚本
└── ...

%LOCALAPPDATA%\RShell\    # 用户数据（卸载默认保留，除非用户勾选删除）
├── config.db
├── daemon.token
├── keys\
└── logs\
    ├── daemon.log*
    ├── gui.log*
    └── sessions\          # TOOL-08 会话日志（默认关闭）
```

- 安装目录：安装向导目录页可选择主程序安装目录（默认 `%LOCALAPPDATA%\Programs\RShell`，默认路径无需管理员权限；向导页说明所选目录将自动加入用户 PATH）。
- 用户环境 `PATH`：追加所选安装目录 `$INSTDIR`（仅当不存在时按规范化路径去重追加；卸载仅移除该精确条目，不改动其他 PATH 项；含空格路径作为单个 PATH 条目原样写入），写入后广播 `WM_SETTINGCHANGE` 让新终端生效。升级/覆盖安装时若所选目录与上次安装目录不同，先移除旧目录 PATH 条目再加入新目录。
- 快捷方式：开始菜单 `RShell.lnk`（指向 `rshell-gui.exe`）；桌面快捷方式由安装器可选（默认不勾选）。
- 卸载注册表项：`HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\RShell`（DisplayName/Version/Publisher/InstallLocation/DisplayIcon/UninstallString，无管理员权限）。
- 登录自启：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 写入 `RShellDaemon = "$INSTDIR\rshelld.exe"`（默认安装目录下为 `%LOCALAPPDATA%\Programs\RShell\rshelld.exe`）；默认启用，可在 GUI 设置关闭（关闭时删除该值）；卸载必须移除。自启仅启动后台 daemon，不自动打开主窗口；观察窗口仍只在有 Agent 会话且未被抑制时按 06 规则自动弹出。
- Agent skill 安装位置（安装向导多选，目标均为 `<skills-root>\rshell`）：PI Agent `%USERPROFILE%\.pi\agent\skills\rshell`；Claude Code `%USERPROFILE%\.claude\skills\rshell`；自定义 skills 根目录 `<自定义目录>\rshell`。每个安装目录写入 `.rshell-skill` 标记文件，并把绝对路径记录到 `installed-skills.txt`，卸载时仅删除带标记的已记录目录；不删除用户自行放在目录中的其他 skill。
- Skill 源维护在仓库 `skills/rshell/`（`SKILL.md` 与 `references/cli-reference.md` 等），构建发布时递归复制到安装包 `resources\skills\rshell\`；任何影响 Agent 用法的改动必须同步更新该目录（`CLAUDE.md` 规则 5）。

### 12.5.2 安装流程

1. 检查系统为 Windows 10 1909+ x64 / Windows 11 x64（其余环境明确报错退出，不安装半成品）。
2. 检测当前是否已有安装：同版本/旧版本走升级流程（12.5.3）；若 GUI/daemon 正在运行，先请求优雅退出（见升级），超时再终止。
3. 检测 WebView2 Evergreen Runtime（`HKLM/HKCU\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}\pv` 或等效运行时探测）；缺失时运行内嵌 Evergreen Bootstrapper 静默安装；安装失败则回滚本次安装并提示可手动安装 WebView2 后重试（不要求管理员）。
4. 安装向导目录页允许选择主程序安装目录（默认 `%LOCALAPPDATA%\Programs\RShell`）；复制程序到 `$INSTDIR\`；写入卸载信息；把 `$INSTDIR` 追加到用户 PATH 并广播环境变更（升级换目录先清理旧目录 PATH 条目）；创建开始菜单/桌面快捷方式；按设置（首次安装默认开启）写 HKCU Run 自启项。
5. Skill 目标选择页（在安装目录页之后、安装进度页之前）：多选 PI Agent、Claude Code、自定义 skills 根目录（带 Browse 选择）；至少选择一个目标；自定义目录必填；交互安装默认勾选 PI Agent。安装时调用 `install-skill.ps1` 把 `resources\skills\rshell` 复制到每个所选 `<skills-root>\rshell`，写入 `.rshell-skill` 标记并登记到 `installed-skills.txt`；已存在的同名 `rshell` skill 目录由本次安装覆盖更新（升级先清理旧记录，再按本次选择重装）。
6. 初始化 `%LOCALAPPDATA%\RShell\`（daemon 首次启动或安装器调用 `rshelld.exe --init` 可选；安装阶段至少创建目录并设置当前用户 ACL）；不预写任何凭据。
7. 完成页提供“启动 RShell”选项；静默安装支持 `/S`（NSIS）与 MSI 标准属性；静默安装默认安装 PI Agent skill，可用 `/SKILL_PI=0|1`、`/SKILL_CLAUDE=0|1`、`/SKILL_CUSTOM=<skills 根目录>` 覆盖（未指定时与交互默认一致）。全程无需 UAC 提权，若系统策略强制要求则明确失败并提示。

### 12.5.3 升级与降级

- 升级保留 `%LOCALAPPDATA%\RShell` 与全部用户配置/密钥/日志；升级会终止全部会话（升级前界面提示确认）。安装器调用随包分发的 `rshell.exe daemon stop`（内部经命名管道发 `daemon.shutdown`）并等待最多 5s，超时后终止 GUI/daemon 进程；GUI 随 daemon 退出关闭，避免文件占用。对未运行的 GUI/daemon，`taskkill` 预期“找不到进程”属于正常情况，安装器/卸载器使用静默 `nsExec::Exec` 丢弃输出，不向安装日志写入错误提示，也不影响安装结果。
- 数据库迁移：daemon 启动时按 `PRAGMA user_version` 执行前向迁移；迁移前自动备份 `config.db` 为 `config.db.bak-<oldver>-<timestamp>`（保留最近 3 份）；迁移失败则回滚备份并拒绝启动，返回 `CONFIG_ERROR` 并提示查看日志，不带着半迁移状态运行。
- 降级不受支持：旧版 daemon 拒绝打开更高 `user_version` 的数据库并提示升级；安装器允许重装旧版但保留数据前需用户确认（建议先备份）。协议版本以管道名 `-v1` 与 `hello` 协商；不兼容时返回 `PROTOCOL_ERROR`/`UNSUPPORTED` 并提示升级两端。
- 升级完成后重启 daemon（自启或 CLI 按需拉起）；GUI 重新启动由安装器“完成”页选项或用户手动启动。
- 升级时先按旧 `installed-skills.txt` 清理由旧安装记录的 skill 目录（仅带 `.rshell-skill` 标记），随后按本次向导/静默参数重新安装所选 skill，避免目标选择变化后遗留旧目录。

### 12.5.4 卸载流程（NFR-05）

1. 启动 `uninstall.exe`（Windows“应用和功能”或开始菜单卸载快捷方式）后**直接进入卸载进度页执行**，不设置额外的卸载确认页或勾选页，避免用户点击系统卸载后停在英文确认页误以为未开始卸载；静默 `/S` 默认保留用户数据（不提供删除数据参数，保护数据不被静默删除）。
2. 停止运行中的 GUI 与 daemon：先终止 `rshell-gui.exe`，再请求 `$INSTDIR\rshell.exe daemon stop`（内部 `daemon.shutdown`：销毁会话、关闭端口/SQLite、删除 token、退出），等待最多约 2.5s；随后终止 `rshelld.exe` 并确认无残留进程与监听端口。
3. 移除已安装 skill：调用 `uninstall-skill.ps1` 按 `installed-skills.txt` 删除带 `.rshell-skill` 标记的 `<skills-root>\rshell` 目录（保留用户其他 skill 与父级 skills 目录）；随后移除 HKCU Run 自启项、开始菜单/桌面快捷方式、HKCU 卸载注册表项、安装目录；从用户 PATH 精确移除安装目录项（仅当存在且匹配）；广播环境变更。
4. 程序清理完成后，非静默模式弹出 Yes/No MessageBox：“Also remove RShell user data? This deletes profiles, keys, known hosts, logs, settings and saved credentials in %LOCALAPPDATA%\RShell and Windows Credential Manager (RShell/*). Select No to keep them.”（按钮由系统本地化显示）。若用户选择 **Yes**：删除 `%LOCALAPPDATA%\RShell`（配置、SQLite、密钥文件、日志、会话日志、token），枚举并删除当前用户 Credential Manager 中 `RShell/` 前缀的全部已保存凭据（包括 `profile/<id>/password`、`profile/<id>/key-passphrase`、`socks/<profileId>/<ruleId>/password` 等），不触碰其他应用凭据。
5. 若用户选择 **No**（或静默 `/S`）：仅删除程序、自启/快捷方式、PATH 与上述已安装 skill，保留 `%LOCALAPPDATA%\RShell` 与 CredMan 凭据供重新安装使用；卸载详情页说明已保留的固定数据位置 `%LOCALAPPDATA%\RShell`（无额外完成页）。用户点击详情页 Close 后卸载器退出。
6. 结束：无残留 daemon/GUI 进程、无自启项、PATH 无残留；重新安装后可正常启动（保留数据场景下配置可读）。

---

## 12.6 路径、配置与常量清单

### 12.6.1 运行时路径

| 项 | 路径/名称 | 说明 |
| --- | --- | --- |
| 安装目录 | 默认 `%LOCALAPPDATA%\Programs\RShell`（安装向导可选其他目录） | 用户级，无管理员；所选目录自动加入用户 PATH |
| 配置数据库 | `%LOCALAPPDATA%\RShell\config.db` | SQLite（WAL），唯一写者 daemon（08/10） |
| token | `%LOCALAPPDATA%\RShell\daemon.token` | daemon 每次启动重新生成，ACL 当前用户 |
| 私钥库 | `%LOCALAPPDATA%\RShell\keys\<key_id>.key` | 私钥文件，永不经 IPC 返回内容 |
| daemon 日志 | `%LOCALAPPDATA%\RShell\logs\daemon.log` | 10 MiB 或按天轮转，保留最近 5 份 |
| GUI 日志 | `%LOCALAPPDATA%\RShell\logs\gui.log` | 同上 |
| 会话日志默认目录 | `%LOCALAPPDATA%\RShell\logs\sessions` | TOOL-08，仅用户会话且开启时写入 |
| Named Pipe | `\\.\pipe\rshell-<userSID>-v1` | 协议不兼容变更时 `v1` 递增 |
| ssh-agent 管道（只读使用） | `\\.\pipe\openssh-ssh-agent` | AUTH-04，不由 RShell 创建 |

### 12.6.2 SQLite 表清单（`config.db`）

| 表 | 内容 | 定义文档 |
| --- | --- | --- |
| `folders` | 会话树文件夹（层级、排序；`is_default` 标记不可删除的默认 default 文件夹） | 08 |
| `profiles` | SSH/本地会话配置（不存秘密，只存凭据 ref；含终端/外观/日志/代理/跳板字段） | 08、10 |
| `themes` | 终端配色主题（内置标记 + 自定义 JSON） | 07、08 |
| `settings` | 全局设置 JSON（命名空间键值）、`security.master_password_hash`、`observer.suppressed`、窗口状态等 | 06、08、10、11 |
| `ssh_keys` | 密钥元数据（id/name/type/public_key/fingerprint/file_path/created_at 等；无口令明文/私钥内容） | 10 |
| `known_hosts` | 主机密钥记录（host_key/key_type/public_key/known_hosts_line/marker/source/added_at/fingerprint_sha256） | 03、10 |
| `quick_command_groups` / `quick_commands` | 快速命令分组与条目（global/profile scope） | 11 |
| `highlight_rules` | 高亮规则（匹配/样式/启用/顺序） | 11 |
| `trigger_rules` | 触发规则（匹配/动作/冷却/启用/顺序） | 11 |

数据库版本通过 `PRAGMA user_version` 管理（不额外建表）；所有涉及多行的配置更新在事务内完成并广播 `config.changed`。

### 12.6.3 设置键空间与默认值

| 键/前缀 | 默认值 | 说明 |
| --- | --- | --- |
| `ui.theme_mode` | `system` | `light\|dark\|system`（08） |
| `ui.language` | `zh-CN` | `zh-CN\|en-US`（08） |
| `ui.close_to_tray` | `true` | 主窗口关闭按钮最小化到托盘（08） |
| （无 `ui.window_states` 设置键） | — | 停靠面板状态存 SQLite `window_states` 表，主窗口几何存 `gui-state-main.json`（08） |
| `terminal.scrollback` | `10000` | 每会话可覆盖；`0` 关闭回滚（07/REQUIREMENTS TERM-02） |
| `terminal.encoding` | `utf-8` | 支持 utf-8/gbk/gb18030/gb2312/big5/shift_jis/utf-16le |
| `terminal.pasteProtection` | `multiline` | `always\|multiline\|off`（07） |
| `terminal.rightClick` | `menu` | `menu\|copyPaste\|paste`（07） |
| `terminal.font.*` | 见 07 | 字体族/字号/行高/粗体/光标/字重等；会话可覆盖 |
| `local.*` | 见 08 | 本地 shell/WSL 默认配置 |
| `logging.enabled` | `false` | TOOL-08 全局默认开关 |
| `logging.directory` | `%LOCALAPPDATA%\RShell\logs\sessions` | 允许自定义，规范化为用户目录内/任意本地目录（11 校验） |
| `logging.filename_template` | `${session}_${date}_${time}.log` | 允许子目录但不得越出 `directory` |
| `logging.mode` | `append` | `append\|overwrite` |
| `logging.timestamp` | `none` | `none\|time\|datetime` |
| `logging.encoding` | `utf-8` | 同 TERM-04 编码集合（日志支持子集以 11 为准） |
| `logging.flush_interval_ms` | `500` | 500–5000 范围校验 |
| `observer.suppressed` | `false` | 用户关闭观察窗口后为 `true`（06） |
| `security.auto_lock_minutes` | `0` | 0=关闭；1..=1440 且需主密码（10） |
| `security.master_password_hash` | 无 | Argon2id PHC 字符串，仅设置主密码后存在 |
| `daemon.log_level` | `info` | `error\|warn\|info\|debug`（01） |
| `daemon.auto_start`（体现于自启项） | 已注册自启 | 设置关闭时删除 HKCU Run 项（12.5.1） |

未列出的设置键以各功能文档为准；实现时默认值集中在 `rshell-types`/`rshell-config` 常量，前端与文档保持同步。

### 12.6.4 关键常量与上限

| 常量 | 值 | 来源文档 |
| --- | --- | --- |
| 协议管道版本 | `v1` | 02 |
| 单帧大小上限 | 16 MiB | 02 |
| 单连接在途请求上限 | 64 | 02 |
| 订阅队列 | 4 MiB / 2048 帧 | 02、06 |
| 会话数默认上限 | 64 | 02 |
| 跳板跳数上限 | 8（无环） | 03 |
| 认证等待超时 | 120s | 03、05 |
| `run --timeout` 默认 | 120s | 05 |
| run 队列长度 | 16（默认不排队，`--queue` 启用） | 05 |
| 会话 TTL 默认 | Agent/CLI 600s（全局 `daemon.default_ttl_seconds`/单会话覆盖）；GUI 用户会话默认 0 不限时；等待/交互期间暂停规则见 04 | 04、05 |
| 自动弹出 GUI 等待/冷却 | 5s 无图形超时 / 60s 冷却 | 06 |
| 终端回滚默认 | 10000 行；可设 0 | 07 |
| 快照序列化 | 含屏幕 + 全部回滚行，10k 行目标 < 150ms | 07、12.2 |
| 正则高亮规则 | 匹配串 ≤ 512 字符、规则 ≤ 200 条/会话 | 11 |
| 触发规则轮询/限额 | 输出窗口 64 KiB / 尾 8 KiB；send ≤ 4096 字节；100 次/分钟/会话；冷却默认 1000ms 最大 600000ms | 11 |
| 快速命令文本 | 单条 ≤ 4096 字节（校验见 11） | 11 |
| 日志异步队列 | 4 MiB / 1024 块；flush 默认 500ms 或 64 KiB | 11 |
| 日志文件上限 | 单文件按 10 MiB 或日期轮转；会话日志不强制轮转但受磁盘限制 | 01、11 |
| Zmodem | 8 KiB 块；10s 块超时重传 5 次；等待用户决策 5 分钟超时 | 11 |
| SFTP 并发 | 每会话 2（可配 1–4），全局 4；块 256 KiB | 09 |
| SFTP 内置编辑器 | ≤ 5 MiB；二进制拒绝阈值：NUL 或 >30% 控制字符 | 09 |
| SFTP 路径/列表分页 | 按 09 实现；单次列表上限与分页保护 | 09 |
| 导入文件上限 | 私钥 ≤ 256 KiB；known_hosts 导入 ≤ 8 MiB；Xshell 单个 .xsh ≤ 2 MiB、单次 ≤ 5000 文件 | 10、11 |
| 主密码 Argon2id | v19，m=65536 KiB，t=3，p=1，盐 16B，输出 32B；密码 8–1024 字节 | 10 |
| 解锁失败退避 | 250ms → 500ms → 1s → 2s → 5s 上限 | 10 |
| 凭据 blob 上限 | ≤ 2560 字节（Windows CredMan 通用凭据限制内） | 10 |
| GUI→Webview 桥队列 | 8 MiB / 2048 条；满触发重订阅 | 08 |

---

## 12.7 错误码规范与总表（NFR-07）

### 12.7.1 约定

- 错误码格式：大写下划线 `[A-Z][A-Z0-9_]*`，按领域前缀分类（`AUTH_`/`HOST_KEY_`/`KEY_`/`SESSION_`/`SFTP_`/`LOCK_`/`LOG_`/`ZMODEM_` 等）；已发布的错误码不得改变语义；新增/改名必须同步更新本节与 00 追踪矩阵。
- IPC 错误对象统一为 `{ "code": "...", "message": "...", "details": { ... }? }`（02 §2.2/§2.4.2）；`message` 默认本地化前的英文/稳定描述，最终 UI 按 `code` 映射 zh-CN/en-US 文案；**可操作建议**由 `message` 携带（面向 CLI 人类输出）并可通过 `details.advice` 提供结构化建议；不得包含 panic、内部路径、凭据或终端内容。
- CLI `--json` 错误输出到 stdout 为完整 JSON 对象 `{"error":{code,message,details?}}`（退出码仍按附表）；非 `--json` 错误打印到 stderr：`错误 [CODE]: message` + 可选建议。
- 退出码（05 §5.11）：`0` 成功；`1..255` 为远端 `run` 命令退出码（超过 255/负值/信号终止统一映射 `255`，并由结果 `status` 消歧）；`124` 为 `run --timeout`；`130` 为 CLI 收到 Ctrl-C；`255` 为 CLI/本地/daemon 错误，以及 `wait` 的 `WAIT_TIMEOUT`。`--json` 场景以返回 JSON 的 `status`/`error.code` 消歧，不单靠退出码。
- 导入报告（`PARTIAL_IMPORT`/`CREDENTIAL_REENTRY_REQUIRED`/`KEY_SELECT_REQUIRED`）与日志状态（`LOG_OVERFLOW`/`LOG_WRITE_FAILED`/`LOG_OPEN_FAILED`）是报告/通知码，不是本地 CLI 失败退出；表中退出码记为 `—`。

### 12.7.2 通用、协议与本地资源

| 错误码 | 含义 | 典型触发 | CLI 退出 | 可操作建议 |
| --- | --- | --- | --- | --- |
| `INVALID_ARGUMENT` | 参数缺失/类型/范围/组合非法 | 命令行参数、IPC 参数、配置校验失败 | 255 | 按 details 指出的字段修正后重试 |
| `MISSING_HOST` | 未提供目标主机 | `rshell new` 无 host 且非 `--local` | 255 | 使用 `-H/--host` 或指定 profile |
| `INVALID_PORT` | 端口不在 1..65535 | host/port 参数、代理端口错误 | 255 | 修正端口范围 |
| `INVALID_PATH` | 路径非法/越界/包含空字节 | 本地文件、日志目录、模板越界 | 255 | 检查路径、权限与模板变量 |
| `ALREADY_EXISTS` | 同名资源已存在 | 配置/文件夹/密钥重名或唯一键冲突 | 255 | 更换名称或更新已有资源 |
| `UNKNOWN_OP` | 未知操作/不支持的 op | 客户端与 daemon 版本不一致或拼写错误 | 255 | 升级客户端/daemon 使协议一致 |
| `UNSUPPORTED` | 功能/格式/平台不受支持 | 非 Windows 平台、非法能力组合 | 255 | 检查平台与输入类型或改用受支持路径 |
| `PROTOCOL_ERROR` | 帧/JSON/字段/版本协议错误 | 畸形 IPC、缺失字段、版本不匹配 | 255 | 确认两端版本一致；查看 daemon 日志 |
| `PERMISSION_DENIED` | 角色/所有权/ACL 拒绝 | 观察者写操作、跨连接控制会话、越权配置 | 255 | 使用拥有者连接/正确角色；观察者只读 |
| `RESOURCE_LIMIT` | 超出资源上限 | 会话数/规则数/连接数/请求队列/文件大小超限 | 255 | 释放资源或调整配置/输入大小 |
| `TIMEOUT` | 通用操作超时 | 握手/请求确认/内部等待超时 | 255 | 重试；检查网络与 daemon 状态 |
| `INTERNAL_ERROR` | 未预期内部错误（不泄漏细节） | 断言/内部任务失败 | 255 | 查看日志、保存诊断并报告问题 |
| `CONFIG_ERROR` | 配置库/迁移/主机密钥写入失败 | 磁盘只读、数据库损坏、迁移失败 | 255 | 检查 `%LOCALAPPDATA%\RShell` 权限/磁盘；从备份恢复 |
| `FILE_IO_ERROR` | 本地文件读/写失败 | 导入/导出/密钥文件/日志目录不可读写 | 255 | 检查路径、磁盘空间与权限 |
| `PARSE_ERROR` | 文件/配置/格式解析失败 | malformed .xsh/PPK/known_hosts/config | 255 | 检查文件格式与编码；修复后重试 |

### 12.7.3 daemon、连接、代理与认证

| 错误码 | 含义 | 典型触发 | CLI 退出 | 可操作建议 |
| --- | --- | --- | --- | --- |
| `DAEMON_UNAVAILABLE` | 无法连接 daemon | 管道不存在/权限错误/token 不可读 | 255 | 确认安装完整、`rshelld.exe` 可运行；重试 |
| `DAEMON_START_FAILED` | 自动拉起 daemon 失败/未就绪 | 进程启动失败或 10s 内未就绪 | 255 | 查看 `daemon.log`；手动启动 `rshelld.exe`；检查 pipe/ACL |
| `GUI_UNAVAILABLE` | GUI 无法启动或不可用 | 无桌面会话、GUI 未安装、启动超时 | 255 | 确认 GUI 已安装且可启动；`--show` 强制失败，普通操作可省略 `--show` |
| `CONNECT_FAILED` | TCP/SSH 连接建立失败 | 网络不可达、TCP 超时、握手失败 | 255 | 检查主机/端口/网络/代理/跳板，查看日志 |
| `CONNECTION_REFUSED` | 连接被对端拒绝 | sshd 未监听、端口错误、防火墙拒绝 | 255 | 检查服务端端口/防火墙/sshd 状态 |
| `DNS_FAILED` | 主机名解析失败 | 域名错误、DNS 不可用 | 255 | 检查主机名、DNS 与网络配置 |
| `PROXY_FAILED` | 代理连接/握手/认证失败 | HTTP CONNECT/SOCKS 代理不可达或拒绝 | 255 | 检查代理类型、地址、端口、认证与允许目标 |
| `AGENT_UNAVAILABLE` | ssh-agent 不可用 | OpenSSH agent 管道不存在/Pageant 无响应 | 255 | 启动 ssh-agent/Pageant 或改用其他认证方法 |
| `AUTH_FAILED` | 远端认证失败 | 用户名/密码/密钥错误，服务端拒绝 | 255 | 检查用户名、密码、密钥/证书与服务端认证配置 |
| `AUTH_CANCELLED` | 用户或调用方取消认证 | 关闭认证对话框、CLI 无法交互而取消 | 255 | 重试并完成所有提示；CLI 提供应答源或使用 GUI |
| `AUTH_TIMEOUT` | 认证等待用户输入超时（120s） | 认证对话框长时间无应答/CLI 等待应答源挂起 | 255 | 重试并及时输入；检查 `--stdin-answers` 是否有足够行 |
| `AUTH_INTERACTIVE_REQUIRED` | 需要交互应答但无可用的应答源 | 非 TTY 且未提供 `--stdin-answers` 等 | 255 | 重新调用并附带答案源，或使用 GUI 登录 |
| `UNSUPPORTED_AUTH_METHOD` | 客户端/服务端无共同认证方法 | 服务端仅允许未配置的方法 | 255 | 配置服务端支持的密钥/密码/agent 或调整认证方法链 |
| `CREDENTIAL_ERROR` | Credential Manager 读写失败 | DPAPI/凭据管理服务异常、ACL 问题 | 255 | 检查当前 Windows 账户凭据管理器与权限 |
| `CREDENTIAL_TOO_LARGE` | 凭据 blob 超过上限 | 保存过长的密码/口令 | 255 | 缩短输入或改用密钥认证（不保存超限凭据） |
| `CREDENTIAL_REENTRY_REQUIRED` | 导入项需重新输入凭据（报告码） | 导入 Xshell 配置含密码/口令字段 | — | 导入后手动重新输入密码/口令（不导入/不解密） |
| `HOST_KEY_UNKNOWN` | 目标主机密钥未知且策略不允许自动接受 | CLI 默认 Strict/无 GUI 确认 | 255 | 核对指纹后使用 GUI 确认或 CLI `--accept-new` 写入 known_hosts |
| `HOST_KEY_CHANGED` | 主机密钥与已知记录不一致 | MITM/服务端重装导致密钥变化 | 255 | 核实主机安全；在主机密钥管理器中删除旧条目后重连（绝不自动覆盖） |
| `HOST_KEY_REVOKED` | 主机密钥命中 `@revoked` | 导入/本地 known_hosts 中存在 revoked 条目 | 255 | 停止连接，检查该主机与 known_hosts 配置 |

### 12.7.4 密钥、锁定与凭据相关

| 错误码 | 含义 | 典型触发 | CLI 退出 | 可操作建议 |
| --- | --- | --- | --- | --- |
| `KEY_ERROR` | 密钥操作通用失败 | 生成/读取/删除密钥失败 | 255 | 查看 details 与日志；检查密钥目录权限/磁盘 |
| `KEY_NOT_FOUND` | 引用的密钥不存在 | profile/连接指定的 key 已被删除 | 255 | 在密钥管理器重新导入/绑定密钥 |
| `KEY_PARSE_ERROR` | 私钥格式或内容无效 | 损坏/非私钥文件、错误的 PPK 编码 | 255 | 确认文件为 OpenSSH/PEM/PPK v2/v3 且完整、未截断 |
| `KEY_PASSPHRASE_INVALID` | 私钥口令错误 | 加密私钥口令输错 | 255 | 重新输入正确口令；确认输入法/CapsLock |
| `KEY_PASSPHRASE_REQUIRED` | 加密私钥需要口令但未提供 | 无口令来源且非交互 | 255 | 提供口令来源（TTY 提示、保存凭据或 CLI 参数/环境变量） |
| `KEY_SELECT_REQUIRED` | 导入项需选择/绑定密钥（报告码） | 导入 Xshell 配置引用本地密钥 | — | 在密钥管理器导入对应密钥并绑定到会话 |
| `KEY_UNSUPPORTED_FORMAT` | 密钥格式/算法不支持 | 非支持格式或禁用算法密钥 | 255 | 转换为 OpenSSH/PEM/PPK v2/v3 或受支持算法 |
| `LOCK_NO_MASTER_PASSWORD` | 未设置主密码却尝试锁定/启用自动锁定 | 设置自动锁定或 lock 时无主密码 | 255 | 先在设置 > 安全中设置主密码 |
| `LOCK_RATE_LIMITED` | 解锁失败被节流 | 连续错误密码 | 255 | 等待退避结束后用正确密码重试 |

### 12.7.5 会话、CLI 与编码

| 错误码 | 含义 | 典型触发 | CLI 退出 | 可操作建议 |
| --- | --- | --- | --- | --- |
| `SESSION_NOT_FOUND` | 会话不存在或对当前连接不可见 | id/名称错误、TTL 过期、会话属于其他 GUI 连接 | 255 | `rshell list` 查看活跃会话；必要时重新 `new` |
| `SESSION_GONE` | 会话在操作过程中已销毁 | TTL/kill/断线竞态 | 255 | 重新创建会话；已销毁会话不可恢复 |
| `SESSION_CLOSED` | 会话已关闭/SSH 断线 | 会话终止后继续操作 | 255 | 重新连接/创建会话 |
| `SESSION_BUSY` | 同一会话已有未完成 `run` | 并发 `run` 且未加 `--queue` | 255 | 等待当前 run 完成、使用 `--queue` 或另建会话 |
| `UNSUPPORTED_ENCODING` | 不支持的终端/日志编码 | 指定编码不在支持列表 | 255 | 改用 UTF-8/GBK/GB18030/GB2312/Big5/Shift_JIS/UTF-16LE |
| `UNSUPPORTED_PROTOCOL` | 协议类型不支持 | 非 SSH2、协议识别失败 | 255 | 确认目标为 SSH2 服务端 |
| `ENCODING_UNREPRESENTABLE` | 文本无法以当前会话编码表示 | 向 GBK 等发送不可表示字符 | 255 | 切换会话编码或移除不可表示字符 |
| `WAIT_TIMEOUT` | `wait` 条件在超时内未满足 | 等待 pattern/idle/run/exit 超时（默认 30s） | 255 | 增大 `--timeout` 或检查远端状态/模式参数 |
| `LOCAL_SHELL_UNAVAILABLE` | 本地 shell/WSL 不可用 | 可执行文件缺失、WSL 未安装发行版 | 255 | 检查本地 shell 路径/WSL 安装与发行版配置 |
| `LOGGING_NOT_SUPPORTED` | 当前会话类型/角色不可记录日志 | Agent 会话/观察者尝试开启日志 | 255 | 仅 GUI 拥有的用户会话（含本地用户会话）可开启 |

### 12.7.6 SFTP

| 错误码 | 含义 | 典型触发 | CLI 退出 | 可操作建议 |
| --- | --- | --- | --- | --- |
| `SFTP_CONFLICT` | 目标已存在或冲突未决 | 传输/重命名/保存冲突 | 255 | 指定覆盖/跳过/重命名或启用“应用到全部” |
| `SFTP_EXTERNAL_MODIFIED` | 编辑期间文件被外部修改 | 外部修改 mtime/size 后保存 | 255 | 重新加载、另存或确认覆盖 |
| `SFTP_IO_ERROR` | SFTP 传输/通道 I/O 失败 | 通道断开、磁盘/网络读写错误 | 255 | 检查连接/权限/磁盘后重试；任务可取消/重试 |
| `SFTP_NOT_AVAILABLE` | SFTP subsystem 不可用/未连接 | sshd 未启用 sftp、会话断开 | 255 | 在服务端启用 SFTP subsystem；等待重连后重试 |
| `SFTP_NOT_FOUND` | 远端路径不存在 | 文件/目录已删除或路径错误 | 255 | 刷新列表并检查路径大小写/编码 |
| `SFTP_PERMISSION_DENIED` | 远端权限不足 | 无权读写/删除/chmod | 255 | 检查远端用户权限与路径所有权 |
| `SFTP_UNSUPPORTED` | 操作/文件类型不支持 | 不支持的文件类型/操作 | 255 | 使用受支持操作或手动处理 |

### 12.7.7 工具与日志

| 错误码 | 含义 | 典型触发 | CLI 退出 | 可操作建议 |
| --- | --- | --- | --- | --- |
| `IMPORT_BUSY` | 已有导入任务进行中 | 并发触发 Xshell 导入 | 255 | 等待当前导入完成后再试 |
| `PARTIAL_IMPORT` | 导入部分成功（报告状态） | 部分文件跳过/失败/不支持 | — | 查看导入报告 `skipped`/`failed` 原因并手工补齐 |
| `LOG_OPEN_FAILED` | 会话日志文件无法打开 | 目录不存在/无权限/路径冲突 | — | 检查日志目录与路径权限后重新开启日志 |
| `LOG_OVERFLOW` | 日志队列满，丢弃部分输出（通知码） | 磁盘写入过慢/输出过快 | — | 检查磁盘性能与日志路径；可关闭日志或降低输出 |
| `LOG_WRITE_FAILED` | 日志写入失败并停止该会话日志（通知码） | 磁盘满/权限变化/文件句柄失效 | — | 检查磁盘空间/权限/路径后重新开启日志；终端会话不受影响 |
| `ZMODEM_NOT_PENDING` | 没有待确认的 Zmodem 传输 | GUI 操作已结束/不存在的传输 | 255 | 刷新页签状态；若传输已结束无需操作 |

> 注：`CREDENTIAL_REENTRY_REQUIRED`、`KEY_SELECT_REQUIRED` 是 TOOL-07 导入报告中的 warning code；`PARTIAL_IMPORT` 为导入任务结果状态；`LOG_*` 为 TOOL-08 的日志健康通知码；`AGENT_UNAVAILABLE` 是 AUTH-04 认证链中 agent 方法失败的可诊断码（认证链可继续尝试后续方法；若最终无其他方法成功则整体返回 `AUTH_FAILED`/`UNSUPPORTED_AUTH_METHOD`）。

---

## 12.8 可观测性与诊断（NFR-07）

### 12.8.1 日志

- **daemon 诊断日志**：`%LOCALAPPDATA%\RShell\logs\daemon.log`，`tracing` 文本/结构化键值（时间、级别、模块、request_id/连接角色、事件）；按单文件 10 MiB 或按天轮转，保留最近 5 份（含当前），超限删除最旧；默认级别 `info`，可由 `daemon.log_level` 调整；`RShell_DAEMON_LOG=debug` 仅开发诊断（启动时读取）。
- **GUI 诊断日志**：`%LOCALAPPDATA%\RShell\logs\gui.log`，同样轮转与保留策略；仅记录窗口/导航/错误/桥重连等事件，不记录终端内容与密码。
- **会话日志（TOOL-08）**：独立目录 `logs\sessions`（默认关闭，仅用户会话）；不与诊断日志混用，不参与诊断上传；配置在 11 文档。
- **脱敏规则**（02 §2.8/10.7）：`password`、`passphrase`、`secret`、`answer`、`text`（终端输入内容）、`cookie`、`token`、私钥/文件内容一律不写入诊断日志；敏感 handler 使用 `#[redact]`；错误 details 不含秘密；`daemon.token` 不打印；日志中仅可记录 session_id（随机 ID，非名称/主机可识别信息不作为秘密但主机名按需记录）。
- **保留与清理**：诊断日志自动轮转；卸载勾选删除数据时清空日志目录；用户可在 GUI 帮助 > 打开日志目录查看（`%LOCALAPPDATA%\RShell\logs`）；无自动上传、无遥测。
- **崩溃**：Rust `panic` hook 写 daemon/gui 日志（线程、位置；不含变量值/秘密），随后按进程策略退出；不弹内部堆栈给终端用户；GUI 显示可读错误码；系统本地 WER 转储行为遵循 Windows 配置，RShell 不实现上传。

### 12.8.2 错误呈现与诊断入口

- CLI：人类模式 stderr `错误 [CODE]: message`（必要时随后一行“建议：…”）；`--json` stdout 输出 `{"error":{code,message,details?}}`；`--verbose` 额外 stderr 诊断（不含秘密）；退出码严格按 12.7.1。
- GUI：错误映射表按 `code` + 当前语言生成本地化标题/说明/建议；连接错误面板提供“重试/编辑会话属性/复制错误详情（仅 code/message/details 脱敏后）/打开日志目录”；toast 错误不短于 5s 或可手动关闭。
- daemon：每个 IPC 请求分配/记录 `request_id`；错误响应带 `details.request_id`（可选）便于在 daemon.log 检索；角色矩阵拒绝记录操作码与连接角色（不记录尝试的敏感参数）。
- 诊断入口：GUI 菜单 帮助 > 关于/日志目录/错误码说明；CLI `rshell list`/`status` 可查看 daemon 状态与活跃会话（不含终端内容）；测试/发布报告以日志、指标 JSON、测试输出为证据。

---

## 12.9 测试策略、CI 门禁与验收

### 12.9.1 测试分层与套件编号

| 套件 ID | 层级 | 范围与工具 | 运行时机 |
| --- | --- | --- | --- |
| `UT-PROTO` | 单元 | JSONL 编解码/golden、帧上限、信封、token/常量时间比较、pipe 名称、角色矩阵、错误映射、参数校验 | 每次提交 |
| `UT-AUTH` | 单元 | known_hosts 解析/匹配/hashed/导入导出、PPK v2/v3、OpenSSH/PEM、指纹、主机密钥策略、代理 URL 校验、跳板链校验 | 每次提交 |
| `UT-TERM` | 单元 | 编码转换（7 种）、ShadowTerminal 快照/回滚/alt screen/宽字符/ANSI 序列化、resize、搜索、回滚上限、ClearScrollback | 每次提交 |
| `UT-CONFIG` | 单元 | SQLite schema/迁移/事务/备份、profile/folder/theme/known_hosts/ssh_keys/规则校验、ACL 设置辅助 | 每次提交 |
| `UT-TOOLS` | 单元 | 日志模板/路径越界/编码/轮转辅助、quickcmd/highlight/trigger 校验与限额、Zmodem 帧/CRC/状态机、Xshell INI 映射、lock 哈希参数 | 每次提交 |
| `UT-SEC` | 单元 | 脱敏、路径穿越、ACL/token、凭据抽象 mock、错误 details 不含秘密 | 每次提交 |
| `IT-SSH` | 集成 | 真实 OpenSSH 夹具：密码、公钥（各格式）、keyboard-interactive/OTP、证书、ssh-agent（可用时）、代理 fixture、跳板机、主机密钥未知/变化/撤销、banner、keepalive、断线重连；Win32-OpenSSH 或 Linux 容器 sshd | PR/夜间 |
| `IT-SESSION-CLI` | 集成（黑盒） | `rshell` 二进制：new/run/send/capture/wait/signal/resize/list/status/show/kill、退出码、stdout 纯净/JSON、`--follow`、`--stdin-answers`、TTL（默认 600/GUI 0/全局覆盖）、并发/队列、单会话串行、无历史；PowerShell/cmd/bash/zsh/dash 适配；`-help`/`help <cmd>`、`rshell api` 管理与 SFTP/权限边界（CLI 自有 Agent vs GUI 会话拒绝、日志拒绝） | PR/夜间 |
| `IT-OBS` | 集成 | observer.subscribe 快照+续流连续性、只读拒绝全部写操作、关闭/重开、抑制持久化、自动弹窗与冷却、无图形降级、观察页签移除；GUI 侧用 mock/真实 GUI | PR/夜间 |
| `IT-SFTP` | 集成 | SFTP 树状浏览器懒加载/刷新/路径定位、右键菜单（上传/下载/编辑/重命名/删除/权限/新建目录）、拖拽上传、传输状态区（加高/滚动条/仅进行中与失败/成功自动清除/失败手动清除）、冲突/取消/大文件(>1GB 流式)/编辑器编码/外部修改/重连 | 夜间 |
| `IT-TOOLS` | 集成 | quickcmd/highlight/trigger/日志（模板/编码/溢出/失败）/Zmodem（Linux 容器 lrzsz）/Xshell 导入（fixtures）/工作区锁定流程 | 夜间/手工 |
| `IT-GUI` | 前端 + E2E | 无独立前端单测脚本；以 `npm run --prefix apps/gui build`（`tsc --noEmit` + Vite）验证类型与构建；关键流程用 WebView2 CDP 自动化 + Rust/CLI 测试（连接、观察只读、标签/窗口、锁定、托盘退出语义）；原生对话框/托盘交互为手工清单 | PR（构建）/发布前手工 |
| `PERF-01..05` | 性能 | 12.2 指标与基准脚本 | 专用参考机，发布前 |
| `SOAK-24H` | 稳定性 | 12.3.3 24h 负载与采样 | 每周夜间 + 发布前 |
| `SEC-01..` | 安全 | 12.4.2 清单；畸形输入/fuzz（PPK/known_hosts/.xsh/JSONL） | PR 基础项 + 夜间 fuzz |
| `COMPAT-01..` | 兼容性 | 12.5 安装/升级/卸载；12.11 系统与 DPI 矩阵 | M4 发布前 + 手工验收 |

约定：

- Rust 单测/集成测试放对应 crate（`#[cfg(test)]` 或 crate `tests/`）；当前仓库无根 `tests/`、`tests/fixtures/` 目录，协议 golden、Xshell/终端样本等夹具按需引入 `tests/fixtures/`；未入库夹具的验收项以手工/外部环境执行并记录证据；测试用密钥/主机密钥由测试运行时生成，不入库真实凭据。
- 外部依赖夹具：Docker/Linux 容器运行 OpenSSH（含 SFTP subsystem 与 lrzsz）用于 bash/zsh/dash、SFTP、Zmodem 测试；Windows runner 本地测试 ConPTY PowerShell/cmd/WSL（WSL 不可用则标记跳过并记录原因，不作为通过依据）。代理/跳板使用仓库内测试夹具（HTTP CONNECT/SOCKS）。
- 前端无独立 Vitest/Jest 单测脚本；以 `tsc --noEmit` + Vite 构建 + WebView2 CDP/手工清单覆盖配置表单校验、错误码/i18n 映射、只读视图禁输入/无粘贴入口、认证对话框、布局持久化等关键验收场景，尽量用稳定选择器定位；原生文件对话框/托盘交互列入手工验收清单。
- 缺陷回归：每个修复的 bug 必须新增/更新对应测试；测试无法自动化的须在追踪矩阵/验收报告记录手工步骤与证据。

### 12.9.2 CI 门禁（NFR-06）

本地/PR 必过（代码阶段起生效，命令以实际 workspace 脚本为准）：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm --prefix apps/gui run build        # tsc --noEmit + vite build；前端无独立 lint/test 脚本
node scripts/check-traceability.mjs   # 校验 REQUIREMENTS 85 IDs 与 00 矩阵一一对应、文档链接存在
```

- CI 平台：Windows runner（`windows-latest`）执行构建、单测、集成、安装包构建与安装/卸载冒烟；Linux 容器仅用于 SSH/SFTP/Zmodem 夹具；`cargo audit` 与前端审计作为定时/发布检查（失败需评估记录，不静默忽略）。
- 强制门禁：fmt、clippy（无 warning）、类型检查、lint、单测/协议/角色矩阵、核心集成（IT-SSH/IT-SESSION-CLI/IT-OBS 关键用例）、安装包构建成功；Nightly：完整集成、性能、24h 稳定性按周、fuzz。
- 发布门禁：全部 CI 绿 + 性能基准达标/无未解释劣化 + SEC 清单通过 + 兼容性矩阵 + 手工验收关键场景 + 需求追踪矩阵 85/85 有设计与测试/验收入口 + CHANGELOG 更新。
- 不滥用 `unsafe`/`unwrap`（NFR-06）：IPC 边界/解析/用户输入路径禁止 `unwrap`/`expect`（除启动期不可恢复且会记录日志的初始化）；`unsafe` 仅限受控 Windows API 封装并经安全注释与审查。

### 12.9.3 验收矩阵与里程碑

- 需求级映射见 [`00-requirements-traceability.md`](./00-requirements-traceability.md)：85/85 每条需求列出设计章节与对应测试套件/验收方式；没有测试或验收入口的需求不得标为完成。
- 里程碑验收按 `REQUIREMENTS.md` 的 M0–M4 推进；M4 必须完成全部需求回归与 `GEN-03` 全量覆盖确认（允许分期实现，但任何需求不得永久标为不支持）。
- 关键验收场景（与 REQUIREMENTS §4 一致，M4 必须逐项有自动化或手工证据）：
  1. **Agent 无头主链路**：`rshell new` 自动拉起 daemon 并登录（不弹窗/静默）→ `run` 返回正确退出码与输出 → 复用同一会话不再登录 → `send/capture/wait` 驱动 vim/sudo/top/REPL → `kill`/TTL 后资源释放且无历史、daemon 内存无会话残留。
  2. **观察窗口生命周期**：首次 CLI 调用自动弹出 GUI 观察窗口并实时显示 → 协议与界面均拒绝用户输入 → 关闭观察窗口后 CLI 继续 → 后续调用默认不自动弹 → `--show` 重新弹出并 10000 行快照无缝续流 → 会话结束页签移除且无历史可回看 → 抑制状态重启后保持。
  3. **GUI 用户会话全链路**：密码/公钥/证书/agent/OTP/跳板/代理登录 → 终端交互、中文 IME、复制粘贴、搜索、字体主题、resize → 命令/高亮/触发/日志/Zmodem → SFTP 树状浏览器与右键菜单/编辑器/大文件 → 工作区锁定/解锁与自动锁定 → 多标签/多窗口/托盘退出与恢复。
  4. **安装与卸载**：干净 Win10/Win11 标准用户安装（无管理员）→ 缺 WebView2 自动安装 → PATH 生效/自启可开关 → 使用/升级保留数据 → 卸载停止进程并移除自启/PATH/快捷方式，询问并正确处理保留/删除用户数据。
- 验收证据：测试报告/基准 JSON/日志（脱敏）/截图或录屏（手工项）/安装卸载记录随发布归档；追踪矩阵中的每个需求 ID 必须能指向至少一个上述测试套件或手工验收项。

---

## 12.10 版本、协议与发布流程

- **版本号**：SemVer `MAJOR.MINOR.PATCH`；安装包/文件名/关于页/`rshell --version` 同步。协议不兼容变更递增管道名 `-vN` 与 `hello` 协议版本；同一主版本内客户端/daemon 向后兼容；不兼容时明确返回 `PROTOCOL_ERROR`/`UNSUPPORTED` 并提示升级。
- **发布产物**：NSIS setup.exe、MSI、可选的离线 WebView2 变体（若企业环境无法联网）；每个产物附 SHA-256 校验值；发布说明包含变更、已知限制、升级/降级注意。
- **签名**：正式发布建议使用代码签名证书签名所有 exe/安装包（降低 SmartScreen 警告）；未签名内测包必须明确标注。
- **发布检查清单**：
  1. 版本号/CHANGELOG/依赖锁定更新；`cargo audit`、前端审计记录。
  2. CI 全绿、性能基准通过并归档、SEC 清单通过、SOAK 连续 2 次通过、兼容性矩阵通过。
  3. 追踪矩阵校验 85/85；Requirement → 设计 → 测试链接可追溯；无过期/旧操作名/坏链接。
  4. 干净虚拟机安装→使用→升级→卸载全流程；WebView2 缺失场景；保留/删除数据卸载两条路径均验证。
  5. 归档安装包哈希、测试/基准报告、验收签字。
- **不支持的变更**：不删除或静默改变已发布错误码语义；不默认降级安全策略（主机密钥严格、观察者只读、凭据不落明文）；不引入管理员权限要求或远程内容加载（除非修订需求与安全评审）。

---

## 12.11 系统兼容性与手工验收矩阵（NFR-04）

| 维度 | 覆盖矩阵 | 验收方式 |
| --- | --- | --- |
| 操作系统 | Windows 10 1909+ x64（最低版本）、Windows 11 x64（当前主流版本） | COMPAT：干净虚拟机安装/运行/升级/卸载；CI 在 win10 兼容模式不可完全模拟，必须至少各一台 VM 手工跑全流程 |
| WebView2 | 已安装最新 Evergreen；完全缺失；安装包内 bootstrapper 失败（无网络） | COMPAT：干净 VM 安装触发自动安装；断网失败路径提示清晰且系统无半成品 |
| 显示与 DPI | 单显示器 100%、125%、150%、175%、200% 缩放；双显示器不同 DPI 拖动窗口；最大化/还原/多窗口 | IT-GUI/手工：字体清晰、布局不裁切、xterm fit 正确、快照/搜索不错位 |
| 高对比度/辅助 | Windows 高对比度主题开启；键盘导航主要对话框；i18n zh-CN/en-US 切换 | IT-GUI/手工：对比度可读、焦点可见、无硬编码文本（CI i18n 扫描） |
| 本地 Shell | PowerShell 5/7、cmd、WSL 已安装发行版、WSL 未安装 | IT-SESSION/手工：ConPTY 启动、编码 UTF-8、调整窗口尺寸、退出行为 |
| 远端 Shell | bash/zsh/dash、PowerShell、cmd（容器/远端夹具） | IT-SESSION-CLI：run 完成判定、capture、send/capture/wait、交互程序 |
| 认证/跳板/代理 | 密码、公钥（OpenSSH/PEM/PPK v2/v3）、证书、ssh-agent、keyboard-interactive/OTP、多级跳板、HTTP CONNECT/SOCKS4/5 | IT-SSH + 手工关键组合 |
| 原生交互 | 托盘菜单、文件选择对话框、通知、声音提示 | MANUAL：按清单验证并录屏/截图 |
| 安装/卸载 | 标准用户无管理员；升级保留数据；卸载保留/删除数据；自启开关；PATH 修改/恢复 | COMPAT：干净 VM 自动化/手工脚本 + 安装器日志 |

---

## 12.12 已知限制与后续演进

- 仅支持 Windows x64（GEN-02）；不支持管理员/服务级安装、非 Windows 平台、SSH1/Telnet/串口等协议（Xshell 导入遇到不支持协议会跳过并报告）。
- 主机证书（host certificate）支持按 03 文档范围验收；Xshell 加密密码/密钥不导入（TOOL-07，符合安全约束）。
- 锁定是 UI 屏障而非磁盘加密；工作区锁定不能替代 Windows 账户/磁盘加密（10 文档已声明）。
- 里程碑测试用例（M0–M4）已落盘于 `docs/tests/`，实现阶段若实际结构变化，必须先更新对应设计、测试用例文档与本追踪矩阵再改代码。
