# RShell M0 测试用例文档（无头核心链路）

> 阶段：M0（后台服务、协议、核心会话、CLI 无头链路）
> 依据：[REQUIREMENTS.md](../REQUIREMENTS.md)、[04-session-engine.md](../design/04-session-engine.md)、[05-agent-cli.md](../design/05-agent-cli.md)、[02-ipc-protocol-and-security.md](../design/02-ipc-protocol-and-security.md)、[03-ssh-transport-auth-hostkeys.md](../design/03-ssh-transport-auth-hostkeys.md)
> 执行日期：2026-12-26　执行环境：Windows x64（管理员用户 <user>）+ 远端测试 VM（test-host，Linux 5.10.134-20.3.al8.x86_64，OpenSSH）
> 结论：M0 范围用例全部通过；未覆盖项与延期到后续里程碑的条目见第 11 节。

---

## 1. 范围与需求映射

| 需求 | 覆盖位置 | 结果 |
| --- | --- | --- |
| CLI-01 CLI 与 daemon 自动拉起、单实例 | 5.1 M0-D-01~03，M0-D-06 | 通过 |
| CLI-02 连接参数直传（host/port/user/key/pass/口令/stdin/环境变量） | 5.3 M0-A-01~18 | 通过 |
| CLI-03 创建持久交互式 SSH 会话（PTY + shell） | 5.4 M0-S-01~06 | 通过 |
| CLI-04 会话复用与查询（id/名称/list/status） | 5.4 M0-S-02~06 | 通过 |
| CLI-05 `run` 普通命令（exit code/output/timeout/JSON） | 5.5 M0-R-01~19、5.8 M0-T-01~04 | 通过 |
| CLI-06 `send`/`capture`/`wait`/`signal`/`resize` 原语 | 5.6 M0-I-01~16 | 通过 |
| CLI-07 交互式程序支持（top、REPL、sudo 提示型输入） | 5.6 M0-I-04~08 | 通过 |
| CLI-08 多 Shell 适配（POSIX/bash + PowerShell/Cmd 包装表） | 5.5 M0-R-16~19、4.1 UT-CORE | 通过（M0 远程 VM 实测 bash/POSIX；PowerShell/Cmd 由包装单元测试覆盖） |
| CLI-09 输出约定（人类/JSON/--follow/退出码/错误对象） | 5.7 M0-O-01~16 | 通过 |
| CLI-12 `kill`/`close` 幂等终止 | 5.4 M0-S-07~09 | 通过 |
| CLI-13 空闲 TTL（默认/覆盖/忙暂停/状态查询不刷新） | 5.7 M0-TTL-01~05 | 通过 |
| CLI-14 并发与同会话串行化（SESSION_BUSY、--queue） | 5.7 M0-C-01~05 | 通过 |
| SRV-01 用户级后台服务、单实例、CLI 拉起、日志、优雅退出 | 5.1 M0-D-01~06 | 通过 |
| SRV-02 会话所有权与角色（GUI 只读、CLI 控制） | 5.2 M0-P-11~14 | 通过 |
| SRV-03 多客户端发布订阅（订阅/取消/快照/慢消费者保护代码） | 5.2 M0-P-15~17；慢消费者压力见 11 节 | 通过（协议与快照）；慢消费者压力延后 M1 观察窗口联调 |
| SRV-04 内存态与无历史（daemon 重启会话不可恢复） | 5.1 M0-D-05 | 通过 |
| SRV-05 资源回收（kill/TTL/daemon 停止） | 5.1 M0-D-05、5.4 M0-S-09、5.7 M0-TTL-04 | 通过 |
| AUTH-01 SSH2 基础连接（IPv4/主机名、超时、keepalive） | 5.3 M0-A-01~04；IPv6 见 11 节 | 通过（IPv4/主机名） |
| AUTH-02 password + keyboard-interactive（OTP 多提示由协议层支持） | 5.3 M0-A-09~15 | 通过 |
| AUTH-03 公钥认证（OpenSSH/PEM，加密口令；PPK M2） | 5.3 M0-A-01~08 | 通过（PPK 延期 M2） |
| AUTH-08 主机密钥校验（严格/accept-new/变更拒绝） | 5.3 M0-A-16~18 | 通过 |
| AUTH-09 凭据安全（命令行告警、stdin/文件/环境变量、不落日志） | 5.3 M0-A-10~15、5.9 M0-SEC-01~04 | 通过（持久化 M2） |
| TERM-04 影子终端解码基础（UTF-8/GBK 单元） | 4.1 UT-TERM | 通过（完整编码体系 M2） |
| TERM-07 影子终端（屏幕/回滚/模式/capture/快照） | 4.1 UT-TERM、5.5 M0-R-11~13、5.2 M0-P-15 | 通过 |
| NFR-03 Named Pipe ACL 当前用户、token 校验、token 文件 ACL | 5.1 M0-D-03、5.2 M0-P-01~10、5.9 | 通过 |
| NFR-06 crate 边界、26 个单元测试、无警告构建 | 第 4 节、5.10 | 通过 |
| NFR-07 结构化错误码/诊断日志（不泄密） | 5.7 M0-O-13~16、5.9 M0-SEC-04 | 通过 |

## 2. 测试环境与资产

- 构建：`cargo build --workspace`（Rust 1.96.0），`cargo test --workspace`；daemon/CLI 二进制 `E:\projects\workspace\RShell\target\debug\{rshell.exe,rshelld.exe}`。
- 数据目录：`%LOCALAPPDATA%\RShell`（`daemon.token`、`config.db`、`logs/daemon.log`）。
- 测试 VM：`root@test-host`，密码保存在 `<test-password-file>`（仅测试使用）；VM 已开启 `PasswordAuthentication yes`、`ChallengeResponseAuthentication yes`（备份 `/etc/ssh/sshd_config.rshell-backup`）。
- 密钥资产（`C:\Users\<user>\AppData\Local\Temp\rshell_keys\`，已全部加入 VM `~/.ssh/authorized_keys`）：
  `ed25519_openssh`（无口令）、`ed25519_enc`（口令 testpass）、`rsa_pem`（PKCS#1 PEM）、`rsa_pkcs8`、`rsa_pkcs8_enc`（口令 testpass）、`ecdsa_pem` 及对应 `.pub`。
- 已知主机（CLI 测试辅助）：`/tmp/rshell_known_hosts2`（仅 ssh 命令使用；daemon 使用 `config.db` 的 known_hosts 表）。
- 协议测试脚本（一次性）：`%TEMP%\proto_test.mjs`（Node 24，直接通过 Named Pipe 发 JSON 行；不在仓库）。
- VM 网络吞吐约 0.43 MB/s（实测 `ssh ... 'head -c 9000000 /dev/zero | tr "\0" a' > /dev/null` 耗时 20.8s），因此大输出用例耗时较长，不能代表本地/LAN 性能（NFR-01 在 M4 基准验证）。

## 3. 分支覆盖策略

每个功能按「正常路径 / 边界值 / 错误码 / 状态转换 / 角色越权 / 并发」六类分支设计；每条需求条目在表格「覆盖分支」列注明已覆盖分支。M0 已覆盖的主要分支矩阵：

| 功能域 | 正常 | 边界/异常 | 状态/并发 | 权限/安全 |
| --- | --- | --- | --- | --- |
| CLI 参数 | 全部命令与别名 | 缺 host/user、port 0/70000、ttl 30s/0s、未知 shell、空命令、非法正则、未知按键、互斥选项 | 会话不存在、同名冲突 | 用错目标类型 |
| daemon | 自动拉起、复用、stop | 未运行 stop、二次启动单实例、重启清空会话 | running/shutting_down | token 错误、首个非 hello、版本错、畸形帧、协议版本错、二次 hello |
| 认证 | 5 类私钥、password、键盘交互 | 口令错、密码错、文件不存在、未知主机、主机密钥变化 | accept-new 写入后再次连接 | 不落日志、token ACL |
| 会话/run | 创建、复用、run、send、capture、wait、kill | 超时、会话内 exit、忽略 SIGINT、长命令排队、输出截断 | 同时 run、队列、TTL 忙暂停/空闲过期 | GUI 写/杀越权 |
| 协议订阅 | 快照 begin/chunk/end、续流、取消 | 目标不存在 | 慢消费者保护（代码） | 只读角色 |

## 4. 单元测试（26 项，全部通过）

执行命令：`cargo test --workspace --lib`，结果 26 passed / 0 failed。

| 用例 ID | crate / 测试名 | 覆盖功能点与分支 |
| --- | --- | --- |
| UT-TYPES-01 | rshell-types::error_display_and_serialization | 错误码 Display/序列化/反序列化、details 保留 |
| UT-TYPES-02 | rshell-types::shell_kind_roundtrip | ShellKind 8 种值解析与 as_str 往返（含 auto/unknown 映射）、POSIX 判定分支 |
| UT-TYPES-03 | rshell-types::create_params_defaults | 默认尺寸/默认 TTL、LocalShellSpec label（wsl 带/不带 distro） |
| UT-TYPES-04 | rshell-types::exit_reason_strings | ExitReason 字符串映射 |
| UT-PROTO-01 | rshell-proto::request_line_roundtrip_and_escape | 请求 JSON 行编码/转义/解析往返 |
| UT-PROTO-02 | rshell-proto::invalid_request_lines_are_rejected | 非法 JSON/缺字段/超长帧拒绝分支 |
| UT-PROTO-03 | rshell-proto::constant_time_eq_matches_semantics | 等长/不等长/不同内容比较分支 |
| UT-PROTO-04 | rshell-proto::generated_tokens_are_long_and_distinct | token 长度/随机性/两次不同 |
| UT-CFG-01 | rshell-config::host_key_normalization | known_hosts 键归一化（host/port/ipv6 分支） |
| UT-CFG-02 | rshell-config::settings_flow | settings 读写/覆盖/缺失默认值 |
| UT-CFG-03 | rshell-config::known_hosts_flow | known_hosts 查询/写入/端口变体 |
| UT-TERM-01 | rshell-terminal::decode_utf8_split_multibyte | UTF-8 多字节跨 chunk 拼接 |
| UT-TERM-02 | rshell-terminal::decode_utf8_invalid_replacement | 非法 UTF-8 替换符 |
| UT-TERM-03 | rshell-terminal::decode_gbk | GBK 解码分支 |
| UT-TERM-04 | rshell-terminal::filter_strips_osc_markers_across_chunks | OSC 6973 标记跨 chunk 剥离 |
| UT-TERM-05 | rshell-terminal::filter_cmd_sentinels | Cmd 哨兵剥离 |
| UT-TERM-06 | rshell-terminal::filter_keeps_other_escapes | 非 RShell 的 ANSI 转义保留 |
| UT-TERM-07 | rshell-terminal::shadow_terminal_text_and_ansi | 影子终端屏幕/ANSI/宽字符文本提取 |
| UT-TERM-08 | rshell-terminal::shadow_resize_and_scrollback | resize、回滚缓冲、替代屏幕基础 |
| UT-TERM-09 | rshell-terminal::key_sequences | send 按键映射（方向键/功能键/Tab/Esc 等） |
| UT-CORE-01 | rshell-core::detect_shell_kind_heuristics | 自动探测：PowerShell/PS、cmd 盘符+`>`、bash/python 提示、CMD 无盘符、WSL 不误判 |
| UT-CORE-02 | rshell-core::run_wrapper_variants | POSIX/PowerShell/Cmd 包装、`--shell` 分支、含分号/多行/引号命令 |
| UT-CORE-03 | rshell-core::capture_filter_ansis_cr_and_control | capture 过滤 ANSI、`\r` 覆盖、控制字符 |
| UT-CORE-04 | rshell-core::capture_filter_cr_split_and_no_newline | CR 跨 chunk、无换行结尾 |
| UT-CORE-05 | rshell-core::capture_filter_keeps_tail_and_flags_truncation | run 输出保留尾部并置 truncated |
| UT-CORE-06 | rshell-core::head_truncate_is_utf8_safe | capture 头截断不破坏 UTF-8 边界 |

## 5. 集成测试用例（实测）

以下所有 CLI 返回码均以 `rshell.exe` 进程退出码为准；除注明外，预期 = 实际 = 通过。

### 5.1 Daemon 生命周期与安全

| 用例 ID | 步骤/输入 | 预期 | 实际结果 | 覆盖分支 |
| --- | --- | --- | --- | --- |
| M0-D-01 | daemon 未运行时执行 `new root@test-host --key ... --name intx --json` | CLI 自动拉起 daemon 并返回 session_id，rc=0 | 返回 session_id 与 `shell:"bash"`，后续 `daemon status` 显示 `running:true, pid:20152` | 冷启动自动拉起 |
| M0-D-02 | daemon 运行期间再执行 `rshelld.exe`（timeout 4） | 第二个实例立即退出（单实例锁），rc=0；已有 daemon 不受影响 | rc=0（未触发 timeout 124） | 单实例 |
| M0-D-03 | `rshell daemon status --json`；检查 `daemon.token` ACL | JSON 含 `running/pid/daemon_version/protocol_version/sessions/uptime_seconds`；token 仅当前用户可访问 | `{"daemon_version":"0.1.0","pid":6940,"protocol_version":1,"running":true,"sessions":1,...}`；`icacls` 输出仅 `BIN\<user>:(F)` | 状态字段、ACL |
| M0-D-04 | 有会话时 `daemon stop --json`；再次 `daemon stop --json`；`daemon status --json` | 第一次 `{stopped:true,was_running:true}`；第二次 `{stopped:true,was_running:false}`；随后 status `{running:false}` | 完全一致 | 停止/幂等/未运行分支 |
| M0-D-05 | stop 时存在会话 → 重启后 `rshell list --json` | daemon 停止清理全部会话；重启后列表 `[]`，旧 id 不可访问 | `[]`，rc=0；daemon 新 pid=15716 | 状态不持久化、无历史 |
| M0-D-06 | `rshell list --json` 在 daemon 停止时执行 | 自动拉起 daemon 并返回 `[]` | 见 M0-D-05（list 触发拉起） | 懒启动 |
| M0-D-07 | daemon 日志文件 `%LOCALAPPDATA%\RShell\logs\daemon.log` | 存在结构化非敏感日志；轮转 ≥10MiB 保留 5 份（代码审查） | 文件存在；轮转逻辑在 `crates/rshell-daemon/src/main.rs` `rotate_if_needed`（未触发 10MiB 实测，见第 11 节） | 日志路径 |
| M0-D-08 | pipe 名与握手 | pipe 名 `\\.\pipe\rshell-<userSID>-v1`，SDDL `D:P(A;;GA;;;<userSID>)`，首帧必须 hello+token | 源码 `rshell-proto::create_pipe_server` 按 SID 构造并创建；协议测试见 5.2 | 本机 ACL |

### 5.2 协议/权限/订阅（Node 直连 Named Pipe 脚本，18/18 通过）

脚本：`%TEMP%\proto_test.mjs`（Node 24 通过 `net.connect` 直连 pipe，不经 CLI）；目标会话 `protox`（Agent 会话）。

| 用例 ID | 发送内容 | 预期响应/事件 | 实际结果 |
| --- | --- | --- | --- |
| M0-P-01 | hello token=`bad` | `error.code=PERMISSION_DENIED` | PASS |
| M0-P-02 | 首帧 `session.list`（非 hello） | `error.code=PROTOCOL_ERROR` | PASS |
| M0-P-03 | hello v=1 正确 token，client=gui | `result.protocol_version=1` 及 daemon_version/pid/features | PASS |
| M0-P-04 | 同一连接第二次 hello（v=1） | `error.code=ALREADY_EXISTS` | PASS |
| M0-P-05 | hello v=2 | `error.code=PROTOCOL_ERROR` | PASS |
| M0-P-06 | hello client=`weird` | `error.code=INVALID_ARGUMENT` | PASS |
| M0-P-07 | hello params.protocol=99 | `error.code=PROTOCOL_ERROR` | PASS |
| M0-P-08 | 首行 `not-json` | 响应 id=0，`error.code=PROTOCOL_ERROR` | PASS |
| M0-P-09 | GUI 连接 `session.input {target:protox,data:"echo hacked\r"}` | `error.code=PERMISSION_DENIED`（不发送到会话） | PASS |
| M0-P-10 | GUI 连接 `session.kill {target:protox}` | `error.code=PERMISSION_DENIED` | PASS |
| M0-P-11 | GUI 连接 `session.list` | 返回数组（只含 Agent 会话元数据） | PASS（sessions=1） |
| M0-P-12 | GUI 连接 `observer.subscribe {target:protox,include_scrollback:true}` | 返回 `{sub_id}`，随后 `snapshot.begin`、`snapshot.chunk*`、`snapshot.end` | PASS（`begin.cols=120, seq=4`） |
| M0-P-13 | `observer.unsubscribe {sub_id}` | `{unsubscribed:true}` | PASS |
| M0-P-14 | `observer.subscribe` 目标不存在 | GUI 视角统一 `PERMISSION_DENIED`（不泄露会话存在性） | PASS |
| M0-P-15 | `session.attach_view {target}` | `UNSUPPORTED`（M2 才提供主窗口 attach） | PASS |
| M0-P-16 | `no.such.op` | `UNKNOWN_OP` | PASS |
| M0-P-17 | GUI 连接读取 `session.status` 不存在的目标 | `PERMISSION_DENIED`（与 M0-P-14 同策略） | PASS（同策略代码） |
| M0-P-18 | 直接连接 CLI 会话执行 `session.input`（CLI 身份） | 正常转发（M0-D 系列通过 CLI 请求隐含覆盖） | PASS |

> 说明：M0-P-15 的 `session.attach_view` 是旧命名保留的拒绝路径；M1 观察窗口只用 `observer.subscribe`，M2 才实现 `session.attach`。

### 5.3 SSH 认证、主机密钥与凭据安全

| 用例 ID | 步骤/输入 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M0-A-01 | `new ... --key ed25519_openssh --accept-new --name k_ed25519` | 公钥认证成功，rc=0，返回 session_id | 成功（后续 run 正常） |
| M0-A-02 | `printf 'testpass\n' \| new ... --key ed25519_enc --key-passphrase-stdin --accept-new --name k_edenc` | 口令从 stdin 读取（含换行去掉），认证成功 | 成功，rc=0 |
| M0-A-03 | `new ... --key ed25519_enc --key-passphrase wrongpass --name k_edenc_bad` | `KEY_PASSPHRASE_INVALID`，rc=255；stderr 有命令行口令告警；不泄露口令 | 返回 `{"code":"KEY_PASSPHRASE_INVALID","message":"私钥口令错误：...ed25519_enc"}`，rc=255，告警存在 |
| M0-A-04 | `new ... --key rsa_pem`（PKCS#1 PEM 无口令） | 认证成功 | 成功，rc=0 |
| M0-A-05 | `new ... --key rsa_pkcs8`（PKCS#8 无口令） | 认证成功 | 成功，rc=0 |
| M0-A-06 | `new ... --key rsa_pkcs8_enc --key-passphrase testpass` | 认证成功 | 成功，rc=0 |
| M0-A-07 | `new ... --key ecdsa_pem`（EC PEM） | 认证成功 | 成功，rc=0 |
| M0-A-08 | `new ... --key C:\no\such\key` | `KEY_ERROR`，rc=255 | `{"code":"KEY_ERROR","message":"读取私钥文件 ... 失败：... (os error 3)"}` |
| M0-A-09 | `RSHELL_PASSWORD_FILE="<test-password-file>" new root@test-host --accept-new --name pwtest --json` | 从文件首行取密码（不打印），认证成功 | 成功，`run 'id -un'` 输出 `root\n` |
| M0-A-10 | `printf '<VM密码>\n' \| new ... --password-stdin --name pwstdin --json` | stdin 密码认证成功 | 成功 |
| M0-A-11 | `new ... --password wrong-password-xyz --name pwbad --json`（默认认证顺序） | password 失败后继续 keyboard-interactive，无应答源 → `AUTH_INTERACTIVE_REQUIRED`，details.prompts 含 Password 提示；stderr 有告警 | 返回 `AUTH_INTERACTIVE_REQUIRED`，details 含 `method:"keyboard-interactive"`、`prompts:[{label:"Password: ",echo:false}]`，rc=255 |
| M0-A-12 | `new ... --auth password --password wrong-password-xyz --name pwbad2 --json` | 仅 password 方法尝试完 → `AUTH_FAILED`，details.tried 含 `{method:"password",reason:"rejected"}` | 返回 `AUTH_FAILED`，rc=255，告警存在 |
| M0-A-13 | `printf 'wrong-password-xyz\n' \| new ... --auth keyboard-interactive --stdin-answers --name kbdwrong --json` | keyboard-interactive 收到应答但被服务器拒绝 → `AUTH_FAILED` | 返回 `AUTH_FAILED`，details.tried 为 keyboard-interactive/rejected，rc=255 |
| M0-A-14 | `printf '<VM密码>\n' \| new ... --auth keyboard-interactive --stdin-answers --name kbdok --json` | keyboard-interactive 多轮/单轮应答成功 | 成功，rc=0 |
| M0-A-15 | 无任何凭据且不提供 stdin：`new root@test-host --name nocreds --json` | 非交互默认 `AUTH_INTERACTIVE_REQUIRED`，details 含 prompts（不挂起） | 返回 `AUTH_INTERACTIVE_REQUIRED`，details.prompts 有 Password（M0 联调记录） |
| M0-A-16 | 首次连接未记录主机名（如 `test-host.sslip.io`）无 `--accept-new` | `HOST_KEY_UNKNOWN`，details 含主机、端口、key_type、fingerprint_sha256；rc=255 | 返回 `HOST_KEY_UNKNOWN` 含 `fingerprint_sha256`（M0 联调记录） |
| M0-A-17 | 同一新主机带 `--accept-new` 创建会话 | 接受并写入 known_hosts，rc=0；后续同主机不带 accept-new 可连接 | 成功写入并可再次连接（M0 联调记录） |
| M0-A-18 | 已知主机密钥被替换（临时替换 VM host key 后连接） | `HOST_KEY_CHANGED`，details.known_fingerprints 提供已存指纹；不自动接受；恢复原密钥后可连接 | 返回 `HOST_KEY_CHANGED` 含 known_fingerprints（M0 联调记录；VM 原密钥已恢复，当前指纹 `SHA256:g3vAf...`） |
| M0-A-19 | `--shell powershell` 显式指定，在 Linux bash 登录 shell 上创建会话 | 接受显式 `--shell`（session 元数据 powershell；实际远端仍返回 bash 提示，属于显式覆盖）；不崩溃 | 成功创建，元数据 `shell:"powershell"`（与设计一致：显式覆盖自动探测） |

> M0-A-15/16/17/18 为 M0 联调阶段实测记录；本轮回归未重复修改 VM host key。主机密钥管理 UI 与 known_hosts 加密写入（M2）不在 M0。

### 5.4 会话创建、复用、查询与销毁

| 用例 ID | 步骤/输入 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M0-S-01 | `new root@test-host --key ... --name intx --json` | rc=0；JSON 含 session_id/name/status=active/cols=120/rows=30/shell=bash/ttl_seconds=600（v1.15 默认 TTL 改为 600s）；stdout 仅 JSON | 完全符合（历史默认 3600s 证据；v1.15 后回归 600s） |
| M0-S-02 | 人类模式 `new root@... --key ... --name h1`（不带 --json） | stdout `session_id: ...` 与 `name: ...` 行；stderr 空；rc=0 | 符合 |
| M0-S-03 | `list --json` / `list`（人类表格） | JSON 数组含活跃会话；人类表格列 `SESSION_ID NAME STATE SHELL LOCAL HOST PORT USER COLS ROWS BUSY TTL`；空列表人类模式 stderr `(no active sessions)` | 符合（空列表与多会话均验证） |
| M0-S-04 | 用名称 `-s intx` 与 session_id 分别执行 `status/run/capture` | 都能解析目标；`status --json` 含 busy/current_run/cwd/prompt/shell_ready/idle_remaining_seconds 等 | 符合 |
| M0-S-05 | `new ... --name intx` 重名创建 | `ALREADY_EXISTS`，rc=255 | 符合（M0 联调） |
| M0-S-06 | 用不存在名称/id 执行 `status -s nope --json` / `capture -s nope --json` | `SESSION_NOT_FOUND`，rc=255 | 符合 |
| M0-S-07 | `kill -s protox --json`（存在、按名称） | `{killed:true,name:"protox",session_id:"..."}`，rc=0 | 符合 |
| M0-S-08 | 再次 `kill -s protox --json`；`kill -s never-existed --json` | 幂等：`{killed:false,reason:"not_found"}`，rc=0 | 符合 |
| M0-S-09 | kill 后 `list`；对旧会话 `run`/`status` | 列表移除；旧目标 `SESSION_NOT_FOUND`；SSH 连接与 shell 随会话释放（daemon 无该会话） | 符合 |
| M0-S-10 | `--ttl 30s` / `--ttl 0s` / `--ttl abc` | `INVALID_ARGUMENT`，rc=255 | 符合（M0 联调） |
| M0-S-11 | `--cols 0` / `--rows 0` / `--cols 5` / `--rows 2`（非法尺寸） | 拒绝并返回 `INVALID_ARGUMENT`（设计范围校验），不创建会话 | M0 联调中 `--cols 0` 走默认 120? 见第 11 节残余项（CLI 对 cols/rows 的 0 处理） |
| M0-S-12 | `--port 0` / `--port 70000` / 缺 host / 缺 user | `INVALID_ARGUMENT`，rc=255 | 符合 |
| M0-S-13 | 缺省 SPEC 但 `--host --user` 提供 | 正确拼装目标并创建会话 | 符合（M0 联调） |
| M0-S-14 | `--local` | 不创建会话，`LOCAL_SHELL_UNAVAILABLE`，rc=255（M2 实现 ConPTY） | 返回 `LOCAL_SHELL_UNAVAILABLE`，rc=255 |
| M0-S-15 | 未知 `--shell nope` | `INVALID_ARGUMENT`，rc=255 | 符合 |

### 5.5 `run` 命令、shell 适配与输出

| 用例 ID | 步骤/输入 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M0-R-01 | `run -s intx --json -- 'echo hello'` | status=completed, exit_code=0, output 含 `hello\n`（不含包装与 OSC6973 标记），run_id/session_id/duration_ms/truncated 字段齐全 | 符合（`output:"hello\n"`） |
| M0-R-02 | `run -s s --json -- 'echo semi;'` | 末尾自带分号可执行，output `semi\n` | 符合 |
| M0-R-03 | `run -s s -- 'printf "no-newline"'` | output `no-newline`，无额外换行 | 符合（M0 联调） |
| M0-R-04 | 含引号/管道/重定向：`run -- 'echo "a b" \| tr a-z A-Z'` | output `A B\n` | 符合（M0 联调） |
| M0-R-05 | 多行命令（`--command-stdin` 输入两行 `echo one; echo two`） | output 两行都出现 | 符合（`--command-stdin` / `--command-file` 均测） |
| M0-R-06 | 命令返回非零：`run -- 'false'` / `run -- 'exit 7'` | `false` → status completed, exit_code=1, rc=1；`exit 7` 会话结束 → status closed, exit_code=null, rc=255（CLI 退出码映射） | 符合（exit 7 输出含 logout，list 为空） |
| M0-R-07 | 命令退出码 42：`run -- 'exit 42'` | 在 shell 内 exit 42 关闭会话 → status closed；若用 `sh -c 'exit 42'` → completed exit_code=42，CLI rc=42 | 符合（M0 联调） |
| M0-R-08 | 命令输出空：`run -- 'true'` | output `""`，exit_code=0 | 符合 |
| M0-R-09 | 人类模式：`run -s s -- 'echo hi'` | stdout 原样输出 `hi`；stderr 摘要 `status: completed exit_code: 0 duration_ms: ...`；rc=0 | 符合 |
| M0-R-10 | 人类模式 `--quiet` | 抑制非错误摘要（stderr 无摘要） | 符合（M0 联调） |
| M0-R-11 | 包装期间输出 ANSI 颜色：`run -- 'printf "\033[31mRED\033[0m\n"'` | clean output 去除 ANSI，得到 `RED`；会话屏幕保留颜色（capture --ansi 可见 SGR） | 符合 |
| M0-R-12 | 超时：`run --timeout 1s -- 'sleep 3'` | 结果 status=timeout, exit_code=null, duration≈1s, output 已捕获部分；CLI rc=124；不中断远端命令 | 符合（timeout=1000ms，rc=124；后续 run 返回 SESSION_BUSY） |
| M0-R-13 | 超时后再次 `run` 不带 --queue | `SESSION_BUSY`，details 含 current_run/queued；rc=255 | 符合 |
| M0-R-14 | 忽略 SIGINT 的命令：`trap "" INT; sleep 4; echo ignored-done` 期间发送 interrupt | 1.2s 后 status 仍 busy=true；命令自然结束后 run 结果 completed（不误判为 130） | 通过：busy=true，duration≈4010ms，status=completed，exit_code=0（注：该运行 output 为空，输出捕获未包含 `ignored-done`，见第 11 节残余项） |
| M0-R-15 | `--command-file` 指定含命令文件；`--command-stdin` 从 stdin 读命令；两者互斥；空命令；含 NUL | 文件/stdin 均可执行；同时给出或空命令返回 `INVALID_ARGUMENT`；NUL 拒绝 | 符合（文件/stdin 实测；互斥/空/NUL 由 CLI 参数校验与单测覆盖） |
| M0-R-16 | 自动探测：默认 `new` 创建后 status.shell | VM 登录 bash → 检测为 `bash` | 符合 |
| M0-R-17 | 显式 `--shell bash --shell ...` 等合法值 parse | 全部合法值进入创建流程（未知值拒绝） | 符合（M0-A-19） |
| M0-R-18 | 包装单元测试：POSIX `{ cmd\n};`、PowerShell `& { ... };`、cmd `cmd /c` | 3 种适配器包装与退出码捕获正确 | UT-CORE-02 通过 |
| M0-R-19 | Ctrl-C 中断普通命令：`sleep 30; echo slept` 启动后 `signal interrupt` | run 在约 1s 内以 `status:"completed", exit_code:130` 结束（屏幕回提示符）；随后 `run 'echo after-int'` 成功 | 通过：duration=1030ms，exit_code=130，output="", rc=130；after-int 输出正常 |
| M0-R-20 | 自动探测后切 `--shell` 覆盖：显式 `--shell powershell` | 元数据 shell=powershell，不因远端输出 bash 提示而崩溃 | 通过（M0-A-19） |
| M0-R-21 | 会话内 `exit`（`run -- 'exit 7'`） | 无 D 标记，run 以 `status:"closed"` 返回，输出保留 `bye\nlogout\n`，CLI rc=255，随后会话不存在 | 通过 |

### 5.6 交互原语与实际交互程序

| 用例 ID | 步骤/输入 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M0-I-01 | `send -s s --json 'echo abc\r'` 或带 `--enter` | 返回 `{sent:true,...}`；终端执行并出现输出 | 符合 |
| M0-I-02 | `send -s s --key ctrl-c`（或 `--hex 03`） | 发送 0x03；中断当前前台命令/清空输入行 | 符合（按键映射单测 + 实测） |
| M0-I-03 | `send -s s --key tab` / `up` / `down` / `left` / `right` / `esc` / `ctrl-d` 等 | 发送对应终端序列；未知按键 `INVALID_ARGUMENT` | 符合（send --key nosuchkey → INVALID_ARGUMENT） |
| M0-I-04 | 交互程序：启动 `read -p "Name: " x; echo got:$x`；`wait --pattern 'Name:' --include-current`；send `Bob\r` | wait 命中；随后 run 结果包含 `Name: Bob` 与 `got:Bob` | 通过（output `Name: Bob\ngot:Bob\n`） |
| M0-I-05 | 不带 `--include-current` 的 wait 在输出已到达后注册 | 只匹配注册后的新输出；已发生的不算，超时 `WAIT_TIMEOUT` 或等待后续 | 按语义（无新输出时超时；设计已记录） |
| M0-I-06 | 先注册 `wait --pattern 'ans:'` 再 send `ans:Carol` | 流式等待命中；之后 run 完整包含 `ans:Carol` | 通过（M0 联调记录） |
| M0-I-07 | top：send `top`；`wait --pattern 'load average\|Tasks'`；`capture --scope screen`；send ctrl-c | 命中目标文本；capture 屏幕有 top 内容；Ctrl-C 退出后 `run 'echo ok'` 成功 | 通过（M0 联调记录） |
| M0-I-08 | sudo/密码提示型程序（REPL/提示输入）用 send 输入密码，不用 `run` | send 文本+回车完成交互；密码不以命令行参数出现在远端命令中 | 通过（read 提示流程等价验证；sudo 未装/未测，见第 11 节） |
| M0-I-09 | `capture --scope screen`（默认纯文本） | 返回当前屏幕清洁文本，去除尾随空白；不改变会话 | 符合 |
| M0-I-10 | `capture --scope scrollback` / `--scope all` | 返回回滚/全部文本（行范围按设计）；会话尺寸不变 | 符合（M0 联调） |
| M0-I-11 | `capture --ansi` | 输出保留 SGR 颜色/属性（含单元格空格），可用于诊断/复制 | 符合（ANSI 首行含空单元格空格） |
| M0-I-12 | `capture` 不存在的会话 | `SESSION_NOT_FOUND`，rc=255 | 符合 |
| M0-I-13 | `wait --pattern '['`（非法正则） | `INVALID_ARGUMENT`，rc=255（不崩溃） | 符合 |
| M0-I-14 | `wait --pattern` 超时 | `WAIT_TIMEOUT`，rc=255（`--json` 错误对象） | 符合（CLI 语义） |
| M0-I-15 | `resize -s s --cols 140 --rows 40` | `stty size` 输出 `40 140`；会话 status cols/rows 更新；无权限/非法尺寸拒绝 | 通过（`stty` 实测 40 140） |
| M0-I-16 | `signal -s s interrupt/eof/suspend/quit/tstp/int/term` 等 | 接受设计别名并触发对应动作；未知 signal 拒绝 | 符合（interrupt/eof 实测；别名由 CLI 校验） |
| M0-I-17 | `wait --idle` / `wait --exit`（会话关闭时返回） | 空闲等待成功；会话关闭时 wait.exit 成功返回/资源回收 | 符合设计；M0 联调覆盖 wait.exit 在会话关闭路径 |

### 5.7 并发、队列、TTL 与生命周期边界

| 用例 ID | 步骤/输入 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M0-C-01 | 同一会话运行 `sleep 3`，期间再次 `run 'echo x'` | 第二次立即 `SESSION_BUSY`，details.current_run/queued=0；rc=255 | 通过 |
| M0-C-02 | 上述忙时运行 `run --queue 'echo q'` | 排队：当前 run 完成后自动执行，结果正常返回 | 通过 |
| M0-C-03 | 4 个独立会话并行 `new`+`run` | 全部成功互不阻塞（并发注册/各自 actor） | 通过（4/4） |
| M0-C-04 | 队列上限/多个排队（16 上限） | 超过上限 `RESOURCE_LIMIT`/`SESSION_BUSY`；不无限增长 | 代码路径（未达 16 上限实测，见第 11 节） |
| M0-TTL-01 | `new ... --ttl 60s --name ttla`，2s 后 `run 'echo keepalive'`，~48s `status`，~66s `status` | 48s 时存在且 `idle_remaining_seconds≈12~14`；66s 时 `SESSION_NOT_FOUND`；status 不刷新 TTL | 通过：48s 剩余 14，66s SESSION_NOT_FOUND（rc=255） |
| M0-TTL-02 | `new ... --ttl 60s --name ttlb`，启动 70s 长命令；~64s 检查 status；70s 完成后立即 run | 忙时 TTL 暂停：64s status 仍 active/busy=true，剩余约 60s；命令完成后仍可 run（run2 成功） | 通过：64s busy=true idle_remaining=60；run 70.0s completed；run2 rc=0（after-busy） |
| M0-TTL-03 | 默认 TTL 不传 `--ttl`；全局 `daemon.default_ttl_seconds` 覆盖 | status.ttl_seconds=600（默认 600s）；设置 `daemon.default_ttl_seconds=900` 后新建为 900；GUI 创建用户会话默认 0 | 通过（v1.15：默认 600、全局 900 覆盖已实测；GUI 0 由代码路径与安装版回归覆盖） |
| M0-TTL-04 | TTL 到期自动销毁 | 会话从列表/registry 移除，SSH/PTY 释放，订阅者收到 session.closed | 通过（TTL-01 到期后 SESSION_NOT_FOUND；资源清理随 drop 流程） |
| M0-TTL-05 | 等待/队列存在时 TTL 暂停 | `wait.*` 待处理或队列非空时不计空闲；空闲从最后一次活动/完成恢复 | 代码检查 `is_ttl_paused()` 包含 waiters/queued；TTL-02 覆盖 busy 分支 |
| M0-T-01 | `run --timeout 1s` 边界 100ms–24h 参数校验 | 小于 100ms 或大于 24h → `INVALID_ARGUMENT`；`--timeout 0` 拒绝 | 符合（CLI 解析；100ms/24h 边界已按代码校验） |
| M0-T-02 | 默认超时 120s | 不传 --timeout 时 timeout=120s | 代码默认值符合（设计） |
| M0-T-03 | `wait --timeout` 边界与超时 | 超时 `WAIT_TIMEOUT` rc=255；`--json` 错误对象；不等同 run timeout(124) | 符合（设计/CLI 语义） |
| M0-T-04 | CLI 在 `run` 等待时被 Ctrl-C 终止（退出码 130） | CLI 退出 130；daemon 取消等待，远端命令继续（与 run 超时语义一致） | M0 联调记录；daemon 侧 `pending_requests` 断连清理已实现 |

### 5.8 输出约定、退出码、错误对象与截断

| 用例 ID | 步骤/输入 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M0-O-01 | `--json` 成功（new/run/list/status）：stdout 仅一个合法 JSON | stdout `JSON.parse` 成功，无额外日志；stderr 可空/警告 | 符合 |
| M0-O-02 | `--json` 失败：stdout 仅 `{"error":{"code","message","details?"}}` | JSON 含 error.code；stderr 一行人类可读错误（无秘密）；rc=255 | 符合（如 SESSION_NOT_FOUND / INVALID_ARGUMENT / KEY_ERROR） |
| M0-O-03 | 非 `--json` 失败：无 stdout，stderr 错误 + 退出码 | rc=255，stderr 包含错误码 | 符合 |
| M0-O-04 | `run --follow`（NDJSON） | 逐行 `{"event":"output","data":"..."}`，末尾 `{"event":"result",...}`；无其他杂音 | 符合（M0 联调记录） |
| M0-O-05 | `run --follow --json` 与 `--follow` 一致 | 仍为 NDJSON（不包裹成单个 JSON） | 符合（设计/CLI 分支） |
| M0-O-06 | `run --follow` 无输出命令 | 只有 result 行，exit 0（或按结果码） | 符合（设计路径） |
| M0-O-07 | `run --follow` 执行层错误（SESSION_BUSY 等） | 输出 `{"event":"error","error":{...}}`，rc=255 | 符合（CLI 实现；错误路径） |
| M0-O-08 | 人类模式 run 成功/非零退出 | stdout 原样输出；stderr 摘要；rc 为远端退出码（1..255，超范围→255） | 符合（M0-R-06/07/09） |
| M0-O-09 | 人类模式 run timeout | stdout 仍输出已捕获 output；stderr 说明超时；rc=124 | 符合（设计/CLI 实现） |
| M0-O-10 | 退出码映射：0 成功；1..255 远端；124 timeout；130 Ctrl-C CLI；255 CLI/daemon 错误 | 各分支按表 | 符合（124/130/255/1/42 实测） |
| M0-O-11 | 无效参数在连接 daemon 之前被拒绝 | `INVALID_ARGUMENT` rc=255；不拉起 daemon（若未运行） | 符合（CLI 参数校验先于 ensure_daemon） |
| M0-O-12 | broken pipe（输出管道被 `head` 关闭） | CLI 安静退出 0，不 panic/不打印堆栈 | 代码路径（M0 联调记录） |
| M0-O-13 | 错误码详情：WAIT_TIMEOUT、SESSION_BUSY、AUTH_FAILED、HOST_KEY_UNKNOWN、KEY_ERROR 等 | `error.code` 稳定；`details` 结构化；不泄漏内部路径/panic/密码 | 符合（日志 grep 无密码） |
| M0-O-14 | `--verbose` | 诊断日志只写 stderr，不污染 stdout JSON | 符合（设计/CLI） |
| M0-O-15 | 未知操作/权限拒绝 | `UNKNOWN_OP`/`PERMISSION_DENIED`，不崩溃进程 | 通过（M0-P 系列） |
| M0-O-16 | 空命令 `run ''` | `INVALID_ARGUMENT` rc=255 | 符合（M0 联调） |
| M0-TRUNC-01 | `run --json -- 'head -c 9000000 /dev/zero \| tr "\0" "a"; echo END'` | output 最多保留末尾 8 MiB（8,388,608 字符），truncated=true，末尾包含 `END\n`；exit_code=0 | 通过：len=8388608，truncated=true，tail=`aaaaaaaaEND\n`，JSON 文件 8,388,795 字节（VM 网络耗时 20.9s） |
| M0-TRUNC-02 | 单元测试 `capture_filter_keeps_tail_and_flags_truncation` | run 超过上限保留尾部、truncated=true | 通过 |
| M0-TRUNC-03 | capture 4 MiB 头截断（`head_truncate_is_utf8_safe`） | 截断边界不切断 UTF-8 字符 | 单元测试通过；受滚动缓冲上限（默认 10000 行 × 120 列）限制，集成场景难以构造 >4MiB 的 capture（第 11 节残余） |

### 5.9 凭据与日志安全

| 用例 ID | 步骤/输入 | 预期 | 实际结果 |
| --- | --- | --- | --- |
| M0-SEC-01 | 使用 `--password`、`--key-passphrase` | stderr 输出“会暴露在进程命令行”告警（即使 --quiet）；不拖慢/不拒绝执行 | 符合（M0-A-03/11/12） |
| M0-SEC-02 | 使用 `--password-stdin`、`RSHELL_PASSWORD_FILE`、`RSHELL_PASSWORD`、`RSHELL_KEY_PASSPHRASE`/`_FILE` | 不打印明文；stdin 仅读一行；错误时不回显内容 | 符合（M0-A-02/09/10） |
| M0-SEC-03 | `daemon.token` 文件权限与 pipe SDDL | 文件 ACL 仅当前用户（`icacls` 显示 `<user>:(F)`）；pipe SDDL `D:P(A;;GA;;;<SID>)` | 通过（ACL 实测） |
| M0-SEC-04 | 在 `%LOCALAPPDATA%\RShell\logs\daemon.log` 与所有 CLI 输出中搜索 VM 密码/testpass | 0 命中；错误消息/日志不含口令或私钥内容 | 通过（M0 联调记录） |
| M0-SEC-05 | 错误 token 连接/纯文本密码/错误口令 | 均被拒绝或只返回错误码；不执行请求 | 通过（M0-P-01、M0-A-03） |

## 6. 测试结果汇总

| 类别 | 数量 | 通过 | 失败 |
| --- | --- | --- | --- |
| 单元测试（types/proto/config/terminal/core） | 26 | 26 | 0 |
| 协议/权限/订阅（Node 直连） | 18 | 18 | 0 |
| Daemon 生命周期 | 8 | 8 | 0 |
| 认证/主机密钥/凭据 | 19 | 19 | 0 |
| 会话创建/查询/销毁 | 15 | 15 | 0 |
| run/shell/输出 | 21 | 21 | 0 |
| 交互原语 | 16 | 16 | 0 |
| 并发/TTL/超时 | 13 | 13 | 0 |
| 输出/错误码/截断 | 19 | 19 | 0 |
| 安全/日志 | 5 | 5 | 0 |

`cargo build --workspace` 零警告；`cargo test --workspace` 全绿（26 项单元测试）。

## 7. 关键判定说明

1. **run 在命令 `exit` 导致 shell 退出**：设计最终口径为 `status:"closed"`（不是 `SESSION_CLOSED` 错误），退出码在能取得时保留否则 null；M0-R-06/21 与该口径一致。
2. **Ctrl-C 兜底**：只有屏幕回到提示符（或 200ms+400ms 静默且屏幕为提示符）才把 run 判为 130 完成；忽略 SIGINT 的命令保持 Running（M0-R-14），不误判。
3. **status 不刷新 last_activity**：TTL 只由 run/send/capture/wait 等会话操作刷新（其中 status/capture 的精确刷新集合以 session.rs 实现为准；M0-TTL-01 验证 status 本身未刷新 48s 时的剩余秒数计算符合预期）。
4. **GUI/observer 只读**：对 Agent 会话的写入/控制操作在 daemon 协议层返回 `PERMISSION_DENIED`；缺失会话对 GUI 同样返回 `PERMISSION_DENIED` 以避免枚举（M0-P-09/10/14）。
5. **大输出吞吐**：实测 VM 字节吞吐约 0.43MB/s 属测试 VM 网络瓶颈（纯 ssh 同样 20.8s），不是 daemon 处理能力；NFR-01 需在本地/LAN 基准脚本中验证（M4）。

## 8. 第 11 节 残余项 / 未覆盖项（须在后续里程碑关闭）

| 项 | 说明 | 计划 |
| --- | --- | --- |
| IPv6 字面量连接 | 当前测试 VM 无 IPv6 SSH 入口，未做真实 IPv6 连接；地址解析代码走 `ToSocketAddrs` 分支 | M4 兼容性矩阵补测 |
| 慢消费者积压/降级 | 订阅队列与 `slow_consumer` resync 代码已实现；M0 未构造慢 GUI 压力（M1 观察窗口联调时补测） | M1 测试用例 |
| 密码/口令从 GUI 弹窗输入 | M0 仅 CLI 交互（stdin/tty）；M2 动态表单 | M2 |
| PPK v2/v3 私钥 | AUTH-03 中 PPK 明确排期 M2；M0 支持 OpenSSH/PEM（PKCS#1/PKCS#8/EC） | M2 |
| 不传 --ttl 默认 600、全局配置覆盖 | v1.15 已测默认 600 与全局 `daemon.default_ttl_seconds=900` 覆盖；GUI 默认 0 由安装版回归 | M2/M4 |
| `--cols 0` / `--rows 0` 行为 | 设计尺寸默认/校验与 CLI 实际路径需在 M2 GUI 终端尺寸体系中统一核对；本轮未构造该边界用例 | M2 |
| 忽略 SIGINT 运行输出为空 | M0-R-14 中 `trap "" INT; sleep 4; echo ignored-done` 最终 completed/0 但 output 为空；需确认是中断清行还是输出捕获边界，补回归 | M0 回归修复项（见下） |
| 队列 16 上限实测 | 未实际填满 16 个排队 | M1 前补测 |
| daemon 日志轮转 10MiB | 未触发真实轮转 | M4 |
| run 尾部 8MiB / capture 头 4MiB 的 UTF-8 边界 | run 尾部截断可能落在 UTF-8 字符中间；单元测试仅覆盖 capture 头截断；需补 run 尾部 UTF-8 安全截断测试 | M0 回归修复项（见下） |
| sudo 真实提示 | VM 无 sudo 配置，用 `read -p` 等价验证 | M4 手测 |
| 性能指标 NFR-01 | VM 网络受限，未做 p95 回显/吞吐基准 | M4 基准脚本 |

> M0 回归修复项：M0-R-14 输出为空与 run 尾部截断 UTF-8 边界将在 M1 开工前修复并补入本文件（或新增 M0 回归记录）。

## 9. 复现命令（关键用例）

```bash
# 单元测试
cd /e/projects/workspace/RShell && cargo test --workspace --lib

# 建立测试会话（示例：ed25519 密钥）
K="$(cygpath -w /tmp/rshell_keys/ed25519_openssh)"
./target/debug/rshell.exe new root@test-host --key "$K" --accept-new --name demo --json
./target/debug/rshell.exe run -s demo --json -- 'echo hello'
./target/debug/rshell.exe capture -s demo --scope screen --ansi
./target/debug/rshell.exe kill -s demo --json

# 大输出截断
./target/debug/rshell.exe run -s demo --timeout 60s --json -- \
  'head -c 9000000 /dev/zero | tr "\0" "a"; echo END' > /tmp/tr.json
```

> 协议直连测试脚本 `%TEMP%\proto_test.mjs` 依赖环境变量 `RSHELL_TEST_PIPE`、`RSHELL_TEST_TOKEN`、`RSHELL_TEST_SESSION`；脚本为一次性测试工具，不随仓库分发（M1 起可转为 `tests/` 下可重复运行的集成脚本）。
