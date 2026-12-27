# 05 Agent CLI 与命令契约

> 父文档：[DESIGN.md](../../DESIGN.md)
> 覆盖需求：CLI-01、CLI-02、CLI-03、CLI-04、CLI-05、CLI-06、CLI-07、CLI-08、CLI-09、CLI-10、CLI-11、CLI-12、CLI-13、CLI-14、CLI-15；支撑 AUTH-02/06/07/08、OBS-06、SRV-05。
> 相关文档：[02 IPC 协议](./02-ipc-protocol-and-security.md)、[03 SSH 传输与认证](./03-ssh-transport-auth-hostkeys.md)、[04 会话引擎](./04-session-engine.md)、[06 观察窗口](./06-agent-observer-window.md)、[07 终端与渲染](./07-terminal-and-rendering.md)

---

## 5.1 职责与边界

`rshell.exe` 是 Agent/自动化使用的命令行客户端，只做五件事：

1. **按需确保 daemon 运行**（CLI-01）并建立带 token 的 Named Pipe 连接；
2. **解析参数与密钥/密码来源**，把连接参数组装成 `session.create` 请求（CLI-02）；
3. **发送控制/交互 op**，把 daemon 的结构化结果渲染为人类文本、单次 JSON 或 NDJSON 流（CLI-09）；
4. **处理认证交互事件**（keyboard-interactive / 主机密钥）与 `ui.*` 协调（CLI-10/11）；
5. **提供自描述帮助与通用 `api` 入口**（CLI-15）：`rshell -help`/`help [command]`/子命令帮助，以及 `rshell api <op>` 调用 daemon 的管理/工具/SFTP 等 JSON-RPC 操作（能力对等与权限矩阵见 02/05.6.9）。

**不在 CLI 进程内做任何 SSH、PTY、终端解析或会话状态管理**：全部由 daemon 持有（SRV-02）。CLI 进程可以随时退出/崩溃，Agent 会话继续存在直到 TTL/被 kill（SRV-05、CLI-13）。

二进制：`rshell.exe`（CLI）与 `rshelld.exe`（daemon）同目录分发，CLI 启动 daemon 时优先使用自身同目录的 `rshelld.exe`，其次 `PATH`。CLI 自身不要求管理员权限（与 daemon 同用户）。

---

## 5.2 命令总览

```
rshell new      创建 Agent 会话（SSH 或 --local）           CLI-02/03
rshell run      在会话中执行命令并等待完成                  CLI-05
rshell send     发送文本或按键                              CLI-06/07
rshell capture  读取当前屏幕/回滚文本（纯文本或 ANSI）       CLI-06/09
rshell wait     等待输出模式/空闲/run 完成/会话退出          CLI-06
rshell signal   发送中断/EOF 等控制信号                      CLI-06
rshell resize   调整 PTY 行列                                CLI-06
rshell list     列出当前活跃的 Agent 会话                    CLI-04
rshell status   查看单个 Agent 会话详情                      CLI-04
rshell show     强制打开观察窗口并聚焦到指定会话              CLI-11
rshell kill     立即销毁 Agent 会话（别名 close）             CLI-12
rshell close    kill 的别名
rshell api      调用任意 daemon JSON-RPC 操作（参数 JSON；管理/工具/规则/SFTP 等） CLI-15
rshell daemon   管理 daemon：start | stop | status（辅助命令，SRV-01）
rshell help     显示总帮助或 `<command>` 帮助（等价 `--help`；亦支持 `-help`） CLI-15
```

全局约定：

- 所有面向会话的命令用 `-s/--session <id|name>` 指定目标；未提供时回退环境变量 `RSHELL_SESSION`；仍无则 `INVALID_ARGUMENT`。
- 帮助：`rshell -help`、`rshell -h`、`rshell --help`、`rshell help [command]`、`rshell <command> --help`、`rshell <command> -help` 均输出帮助并以 0 退出（`-help` 作为独立参数在解析前归一为 `--help`，`--` 之后不处理）；帮助文本列出全部命令、通用 `api` 入口与示例。
- `--json`：stdout 仅输出**一个**完整 JSON 文档（成功结果或错误对象）；诊断/警告/日志一律写 stderr（CLI-09）。
- `--follow`（`run` 支持）：stdout 输出 NDJSON 流（见 5.7），日志写 stderr。
- `--ansi`（`capture`）：保留 ANSI SGR；默认返回去 ANSI 纯文本（CLI-09）。
- `--verbose` 输出连接/阶段诊断到 stderr；`--quiet` 抑制非错误的人类提示（不影响 `--json` 的 stdout/stderr 约定）。
- `--timeout <dur>`：时长格式为纯数字（秒）或带单位 `ms|s|m|h`，例如 `30s`、`2m`；各命令的范围/默认值见对应小节。
- 未知选项、缺失必填参数、互斥选项在**连接 daemon 之前**报 `INVALID_ARGUMENT`（退出码 255，见 5.8）。

---

## 5.3 daemon 自动拉起与连接（CLI-01）

CLI 每次执行（除 `daemon start/stop/status` 的离线语义外）按以下流程确保与 daemon 通信：

1. 计算当前用户 SID，得到管道名 `\\.\pipe\rshell-<SID>-v1` 与 token 文件 `%LOCALAPPDATA%\RShell\daemon.token`（02 第 2.1 节）。
2. 尝试连接管道；连接成功则读取 token 文件并发送 `hello {client:"cli", protocol:1, token}`，失败按协议错误处理。若管道不存在/连接被拒（daemon 未运行），进入 3。
3. **自动拉起**：以 `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW` 启动同目录 `rshelld.exe`（参数无，daemon 自己判断单实例）；随后以 **50ms 起步、指数退避到 500ms、总超时 10s** 重试连接管道，直到 daemon 完成初始化可服务（管道可连、token 可读、`hello` 成功）。
4. 多个 CLI 并发触发拉起时：daemon 用命名互斥量/单实例锁保证只有一个成功；其余实例检测到已有实例后直接退出；各 CLI 的等待循环最终都连接到唯一 daemon，不报错、不启动第二个 daemon（SRV-01）。
5. 10s 内仍无法连接：返回 `DAEMON_UNAVAILABLE`（details 含最后 OS 错误码与 daemon 路径）；若 daemon 进程启动后立刻退出（如二进制缺失、端口/配置损坏），返回 `DAEMON_START_FAILED`，stderr 附带 daemon 日志文件最后几行路径提示（不打印敏感内容）。
6. CLI 连接建立后立即 `hello`；若 token 文件缺失/不匹配（例如 daemon 重启覆盖写中竞态）则短暂重试读取 token（最多 1s），仍失败返回 `AUTH_FAILED`（IPC 认证），不盲目启动第二个 daemon。

**daemon 子命令语义**：

- `rshell daemon start`：显式启动并等待就绪；若已运行打印已有实例信息并退出 0（幂等）。
- `rshell daemon stop`：向 daemon 发 `daemon.stop` 并等待管道消失（最多 5s）；若 daemon 未运行视为成功（幂等，退出 0）。
- `rshell daemon status`：连接并 `daemon.ping`；未运行时输出 `running: false` 并以 0 退出（JSON：`{"running":false}`）；成功则返回版本、pid、启动时间、活跃会话数（CLI 可见的 Agent 会话）。

**连接生命周期**：每个 CLI 进程一个 IPC 连接。命令结束后关闭连接并立即退出；daemon 检测到 CLI 断开后保留 Agent 会话、取消该连接未完成的等待（不向远端发送中断/不终止已启动的命令）。若 CLI 在 `run` 等待期间被用户 Ctrl-C 终止：CLI 退出码 130，连接断开 → daemon 取消等待，远端命令继续运行（与超时语义一致，Agent 需要中断时显式 `signal`）；stderr 提示远端可能仍在运行（若来得及输出）。

---

## 5.4 创建会话：`rshell new`

```
rshell new [user@]host[:port] [options]
rshell new --local [--shell auto|powershell|cmd|wsl[:distro]] [--cwd <dir>] [options]
```

两种模式互斥：`--local` 时提供 host/SSH 认证参数报 `INVALID_ARGUMENT`；SSH 模式缺少 host 或 user 报 `INVALID_ARGUMENT`（user 也可由 `--user` 提供，优先 `--user`）。

### 5.4.1 连接与 Shell 选项（CLI-02 覆盖 AUTH 参数）

| 选项 | 说明 | 对应需求 |
| --- | --- | --- |
| `--host <host>` / `--port <1..65535>` / `--user <name>` | 位置参数 `[user@]host[:port]` 的等价显式形式；地址支持主机名/IPv4/IPv6（IPv6 用 `[addr]:port`） | CLI-02、AUTH-01 |
| `--name <name>` | 会话名（唯一）；字符集/长度见 04 第 4.1 节 | CLI-03/04 |
| `--shell <auto\|bash\|zsh\|sh\|ksh\|powershell\|cmd>` | SSH 会话 shell 适配器；`auto` 默认（04 第 4.4.1 节探测） | CLI-08 |
| `--local`、`--cwd <dir>`、`--shell auto\|powershell\|cmd\|wsl[:distro]` | 本地会话（04 第 4.9 节） | CLI-08 |
| `--cols <1..1000>`、`--rows <1..1000>` | 初始 PTY 尺寸，默认 120×30 | CLI-03/06 |
| `--ttl <dur>` | 空闲 TTL（60s–7d，显式值覆盖）；不传时 Agent/CLI 默认取 daemon 全局配置 `daemon.default_ttl_seconds`（默认 600s/10 分钟）；传 0 报错（CLI 不可禁用；API `session.create` 的 `ttl_seconds:0` 表示不限时，GUI 默认 0） | CLI-13 |
| `--accept-new` | 未知主机密钥自动接受并写入 known_hosts；**主机密钥变化仍拒绝** | CLI-02、AUTH-08 |
| `--stdin-answers` | 从 stdin 逐行读取 keyboard-interactive 应答（见 5.5） | AUTH-02 |
| `--show` / `--no-show` | 显式强制弹出观察窗口 / 强制本次不弹（默认遵循 daemon 的自动弹出与抑制规则，文档 06） | CLI-10/11 |

**认证选项**（SSH 模式）：

| 选项 | 说明 |
| --- | --- |
| `--auth <list>` | 逗号分隔的认证链顺序，取值 `publickey,agent,cert,password,keyboard-interactive`；默认顺序：`publickey,cert,agent,password,keyboard-interactive`（未提供的凭据方法自动跳过） |
| `--key <path>` | 私钥文件（OpenSSH/PEM/PPK v2/v3）；可重复，按顺序尝试多把密钥 |
| `--cert <path>` | 用户证书公钥文件（`*-cert.pub`）；需配合 `--key`（或证书内对应的私钥由 `--key` 提供）；与 `cert` 认证方式配对 |
| `--key-passphrase-stdin`、`--key-passphrase <p>`（告警） | 私钥口令来源；非交互场景优先环境变量 `RSHELL_KEY_PASSPHRASE` / `RSHELL_KEY_PASSPHRASE_FILE <文件>`；均缺省时在交互终端隐藏提示，否则 `KEY_PASSPHRASE_REQUIRED` |
| `--agent`、`--agent-identity <id>` | 使用 Windows OpenSSH agent（自动回退 Pageant，若启用）；`--agent-identity` 可重复指定公钥指纹/注释过滤，缺省尝试全部身份 |
| `--password-stdin`、`--password <p>`（告警）、环境 `RSHELL_PASSWORD` / `RSHELL_PASSWORD_FILE <文件>` | SSH 密码（password 认证）；来源优先级：`--password-stdin` > `--password` > `RSHELL_PASSWORD_FILE` > `RSHELL_PASSWORD`；`--password` 在 stderr 打印不安全告警 |
| `--proxy <http\|socks4\|socks5>://host:port`、`--proxy-user <name>`、`--proxy-password-env <VAR>`、`--proxy-password-stdin`、`--proxy-password <p>`（告警） | 代理（AUTH-07）；`socks5` 缺省远程解析 DNS；`http` 为 HTTP CONNECT |
| `--jump <[user@]host[:port]>`（可重复，按连接顺序） | 多级跳板机（AUTH-06）；每跳认证使用同一套 `--key/--cert/--agent/--password/--auth` 来源（密码类凭据在所有跳板与目标间共享同一来源；如需不同，使用各自 profile 的 GUI 配置，不属于 CLI 一次参数能力范围）；跳板机主机密钥按同一 `--accept-new`/严格策略逐跳校验；最多 8 跳，环路在本地校验即拒绝 |

**密码/口令来源规则**：

- 凭据在 CLI 进程内立即转为 `SecretSource` 字段放入 `session.create` 参数（仅经 ACL 保护的本地 Named Pipe 传给 daemon）；daemon 用 `zeroize` 缓冲持有，仅用于本次连接/认证，不写 SQLite、不写日志（02 第 2.8 节）。`session.create` 的请求日志标记 `#[redact]`。
- `--password`/`--key-passphrase`/`--proxy-password` 直接出现在命令行会进入进程命令行（其他同用户进程可见）与 shell 历史，因此：允许但**始终在 stderr 告警**（`--quiet` 不抑制该告警）。
- `--password-stdin`：CLI 在建立 IPC 前从 stdin 读取**一行**（去掉行尾 `\r?\n`，不再读取更多）作为密码；若同时指定 `--stdin-answers`，该行之后的 stdin 继续作为 keyboard-interactive 应答流（两者按此顺序共享 stdin）。
- 文件来源（`RSHELL_PASSWORD_FILE`/`RSHELL_KEY_PASSPHRASE_FILE`）读取文件首行，文件不存在/不可读 → `INVALID_ARGUMENT`，错误不回显内容。
- 非交互场景（stdin 非 TTY）且未提供来源：不尝试读 stdin；若认证过程需要输入，走 5.5 的结构化错误。

### 5.4.2 参数校验（本地、连接前）

- 端口 1–65535；cols/rows 1–1000；TTL 60s–7d；跳板数量 ≤8 且节点不重复；`--cert` 必须搭配 `--key`；`--local` 与 SSH 参数互斥；`--name` 合法且同一 daemon 内唯一（唯一性由 daemon 判定 `ALREADY_EXISTS`）；`--auth` 值未知报错；`--proxy` 缺少协议或端口报错。
- 本地校验失败统一返回 `INVALID_ARGUMENT`（退出码 255，stderr 指明字段；`--json` 时 stdout 输出错误 JSON）。

### 5.4.3 输出

- 人类可读（默认）：成功时 stdout 打印一行 `session_id: <uuid>`；有名称时再打印 `name: <name>`；可选 `host/user/shell` 摘要到 stderr（`--verbose` 才输出）。方便 Agent 解析：**固定把 `session_id:` 行输出到 stdout，且不发往 stderr**。
- `--json`：

```json
{
  "session_id": "0193…-…", "name": "build-1",
  "status": "active", "local": false,
  "host": "10.0.0.5", "port": 22, "user": "deploy",
  "shell": "bash", "cols": 120, "rows": 30,
  "ttl_seconds": 600, "created_at": "2026-12-26T01:30:00Z"
}
```

本地会话 `local=true`、`host/port/user` 为 null，增加 `local_shell` 字段；认证失败/未知主机等错误时 stdout 输出错误对象（5.8），stderr 输出人类可读原因。

- 创建成功后 daemon 依据 `ui` 策略与抑制状态决定是否自动拉起/弹出观察窗口（06 文档）；**自动弹出失败绝不使 `new` 失败**（CLI-10：无图形环境或 GUI 启动失败静默继续）。`--show` 统一走 5.6 的 `ui.show_session` 单一路径（`session.create` 请求中 `show:false` 仅跳过自动拉起，创建成功后尽力显示并给出警告，不撤销已创建会话），不得自动拉起与显式 show 各启一个观察进程；`--no-show` 强制本次不触发自动弹出（且不改变抑制状态）。

---

## 5.5 认证交互流程（AUTH-02/08）

`session.create` 进行中，daemon 可在同一 IPC 连接上推送 `auth.prompt`（keyboard-interactive/key_passphrase）与 `hostkey.confirm` 事件（02 第 2.7.2 节）。CLI 处理规则：

1. **主机密钥**：CLI 从不交互式询问主机密钥（`hostkey.confirm` 仅 GUI 会收到）。CLI 的 `Session.create` 携带 `host_key_policy: Strict`（默认）或 `AcceptNew`（`--accept-new`）。未知主机在 Strict 下直接返回 `HOST_KEY_UNKNOWN`（details 含 host/port/key_type/fingerprint_sha256/hop_index），Agent 可重试加 `--accept-new`；变化固定 `HOST_KEY_CHANGED`，任何 CLI 参数都不能绕过。
2. **keyboard-interactive / key_passphrase**：
   - 若 CLI 运行在交互终端（stdin 是 TTY）且未指定 `--stdin-answers`：CLI 在终端提示用户输入（`echo=false` 字段用隐藏输入），把答案作为 `auth.answer` 回传；用户 Ctrl-C → `auth.cancel`，连接终止并退出 130。
   - 若指定 `--stdin-answers`：stdin 按行流读取；每收到一个 `auth.prompt` 事件，按 `prompts` 顺序为每个字段读取一行（保留除行尾 `\r?\n` 外的全部内容，空行是有效空答案；区别 EOF）并发送 `auth.answer { request_id, answers }`。EOF 提前到达 → `auth.cancel`，`new` 失败并返回 `AUTH_INTERACTIVE_REQUIRED`，details 只包含**尚未回答**的提示结构（label/echo/instruction/hop_index/name），不包含此前答案。
   - 若 stdin 非 TTY 且未指定 `--stdin-answers`（典型 Agent 调用）：CLI 收到首个 `auth.prompt` 立即 `auth.cancel` 并让 `session.create` 返回 `AUTH_INTERACTIVE_REQUIRED`，`error.details.prompts` 列出完整提示（结构同上，外加 `request_id` 仅作诊断），供 Agent 根据提示重新调用 `new ... --stdin-answers` 并在 stdin 提供全部应答（多轮提示按出现顺序逐行提供）。密码认证失败后若服务器回退到 keyboard-interactive，同样适用此流程。
   - 秘密答案不在 stderr/日志中回显；stdin 行读取使用隐藏缓冲，认证结束后清零。
3. **密码/私钥口令**在前述来源中解析；口令错误返回 `KEY_PASSPHRASE_INVALID` / `KEY_ERROR`，不重试交互循环；`AUTH_FAILED` 的 details 只列尝试方法和原因类别。
4. 提示总超时 120s（daemon 侧），超时后连接清理并返回 `AUTH_TIMEOUT`；CLI 收到超时错误正常退出 255。

---

## 5.6 各命令契约

### 5.6.1 `rshell run`（CLI-05/14）

```
rshell run -s <target> [--timeout <dur>] [--queue] [--follow] [--json] [--show] -- <command...>
rshell run -s <target> --command-file <path> | --command-stdin [options]
```

- 命令来源三选一：`--` 之后的参数以**空格连接成一个字符串**原样发送（嵌入的引号不做 shell 解析，由远端 shell 解释）；`--command-file <path>` 读取 UTF-8 文件内容；`--command-stdin` 从 stdin 读取全部文本（此时不能同时 `--password-stdin`/`--stdin-answers`，否则 `INVALID_ARGUMENT`；含 NUL 字节拒绝）。空命令报 `INVALID_ARGUMENT`。
- `--timeout`：默认 **120s**，范围 1s–24h。超时语义见 04 第 4.5.2 节：返回 `status:"timeout"`、不发送中断、不关闭会话、命令继续运行；后续 `run` 得 `SESSION_BUSY` 直到命令结束或 `signal`/`kill`。
- `--queue`：会话已有活跃 run 时不立即报 `SESSION_BUSY`，而是进入该会话 FIFO 等待队列（上限 16；满则 `RESOURCE_LIMIT`）。排队等待不计入 `--timeout`（超时从真正开始执行起算）；排队期间 CLI 断开则取消该排队请求（不执行）。未给 `--queue` 时必须立即返回 `SESSION_BUSY`（details：`current_run`、`queued`）。
- 执行期间允许同一 Agent 会话上的其他 CLI 请求 `send/capture/wait/signal`（用同一 `session_id`/name，连接可不同），daemon 不阻塞它们（CLI-14、04 第 4.5.4 节）。
- `--json`（不带 `--follow`）：stdout 输出**一个**结果对象（字段固定）：

```json
{
  "session_id": "…", "run_id": "…", "status": "completed",
  "exit_code": 0, "output": "hello\n", "truncated": false, "duration_ms": 42
}
```

`status ∈ completed | timeout | closed`（`closed`：命令执行期间会话被销毁/断线）。`exit_code` 在 timeout/closed 无值时可为 null。`output` 为清洁文本（去 ANSI、`\r` 覆盖语义、CRLF→LF，已剔除包装与标记，04 第 4.5.3 节）；最多保留末尾 8 MiB，`truncated=true` 时表示截断。
- `--follow`：stdout 输出 NDJSON（无论是否同时给 `--json`）：
  1. CLI 先建订阅（`session.subscribe`）拿到快照/续流期间，`run` 的终端新输出转为 `{"event":"output","data":"<UTF-8 原始终端流（保留 ANSI，已剔除 OSC 6973/哨兵）>"}`（`data` 可能含换行，JSON 转义）；**输出事件包含 Agent 命令回显的包装文本与提示符**（即会话真实终端流，OBS-02 一致性）；不包含 `snapshot.*`（订阅快照用于同步内部状态，CLI 不打印快照以免与 `run` 输出重复）。
  2. 结束时最后一行必为 `{"event":"result", ...}`，字段与上面的结果对象相同（含 `output` 清洁文本）；或 `{"event":"error","error":{...}}`（如 `SESSION_BUSY`）。
  3. 订阅用于填充 `output` 事件；`run.exec` 结果仍由调用返回。若订阅因慢消费者被降级（`sub.resync_required`），CLI 重新订阅并继续输出实时流（可能漏掉降级期间的部分 `output` 事件，但最终 result 的 `output` 仍完整准确；CLI 在 stderr 提示一次）。
- 默认人类输出：把 `run` 结果的清洁 `output` 原样写到 stdout（不额外加换行），将一行摘要（`exit_code`/`status`/`duration_ms`）写 stderr；`status=timeout` 时 stderr 打印超时提示。
- 进程退出码：见 5.8（成功由远端退出码决定；timeout=124；执行层错误=255）。

### 5.6.2 `rshell send`（CLI-06/07）

```
rshell send -s <target> [--enter] [--stdin] -- <text...>
rshell send -s <target> --key <name> [--key <name> ...]
rshell send -s <target> --text <text> [--enter]
```

- 文本模式：位置参数/`--text` 连接后发送（UTF-8）；`--enter` 追加 `\r`；`--stdin` 从 stdin 读取全部 UTF-8 文本发送（不与 `--enter` 冲突，可追加回车）；空文本且无 `--enter` 报 `INVALID_ARGUMENT`。
- 按键模式：`--key` 可重复（按出现顺序发送），取值：`ctrl-c`、`ctrl-d`、`ctrl-z`、`ctrl-\`、`ctrl-l`、`ctrl-u`、`ctrl-w`、`tab`、`esc`、`enter`、`backspace`、`up`、`down`、`left`、`right`、`home`、`end`、`pageup`、`pagedown`（映射表见 07 文档）；与文本模式互斥。`--key` 名称未知报 `INVALID_ARGUMENT`。
- 普通文本发送后的编码/换行由 daemon 透传；不等待远端回显。成功默认 stderr 提示（`--quiet` 抑制），`--json` stdout：`{"sent":true,"bytes":<字节数>}`；不向 stdout 打印会话输出（输出通过 `capture`/`wait`/`--follow` 获取）。
- Agent 会话任意 CLI 连接可 `send`（CLI-14 允许 `run` 等待期间应答交互提示）；不要求是该会话的创建进程。

### 5.6.3 `rshell capture`（CLI-06/09）

```
rshell capture -s <target> [--scope screen|scrollback|all] [--ansi] [--json]
```

- `--scope` 默认 `screen`（当前屏幕）；`scrollback` 只取回滚历史；`all` = 回滚 + 屏幕。实现与文本格式见 04 第 4.5.4 节：默认去除 ANSI，`--ansi` 输出逐行 SGR（颜色/加粗/下划线等）文本，不输出光标移动/清屏序列。
- 上限 4 MiB，超出保留开头并 `truncated=true`（04 第 4.5.4 节）。
- 默认人类输出：将 `text` 原样写到 stdout（不追加额外换行）；`truncated=true` 时向 stderr 写一行警告。`--json`：`{"session_id":"…","scope":"screen","ansi":false,"text":"…","truncated":false}`。
- `capture` 是 CLI 针对 Agent 会话的会话操作：刷新 TTL 活动（05 第 5.9 节 / 04 第 4.7 节），但不改变 PTY、不产生输入。

### 5.6.4 `rshell wait`（CLI-06）

四种互斥模式（必须且只能选一种）：

| 模式 | 用法 | 默认超时 | 成功结果（`--json` 时为字段） |
| --- | --- | --- | --- |
| 输出模式 | `--pattern <regex> [--include-current]` | 30s | `{"matched":true,"match":"…","elapsed_ms":…}` |
| 空闲 | `--idle <dur>` | 30s | `{"idle":true,"idle_ms":…}` |
| 指定 run 结束 | `--run <run_id>` | 30s | `run` 结果对象（同 5.6.1） |
| 会话退出 | `--exit` | 30s | `{"exited":true,"reason":"…","exit_code":…}`（关闭时无 `exit_code` 为 null） |

- `--timeout <dur>` 适用所有模式（100ms–24h）；到时尚无结果返回错误 `WAIT_TIMEOUT`（退出码 255；`--json` 错误对象；人类 stderr 说明）。若等待期间会话被销毁：`wait.run` 返回 `status:"closed"` 结果；`wait.pattern`/`wait.idle`/`wait.exit` 随会话结束即时返回（`wait.exit` 成功；其余按 04 第 4.5.4 节返回 `SESSION_CLOSED` 或已有结果）。
- `--pattern`：正则由 daemon 用 `regex` 编译（RE2 语义，≤4 KiB，不支持反向引用/环视，编译失败 `INVALID_ARGUMENT`）；只匹配请求之后到达的终端输出（去 ANSI 后的文本，UTF-8 解码），跨分块保留 64 KiB 尾部窗口；`--include-current` 先把当前屏幕文本纳入匹配。匹配成功返回最后命中（`match` 为命中文本本身）及耗时。
- 人类输出：默认打印匹配到的文本/结果摘要到 stdout；`--json` 输出上述对象。等待（含 `--pattern/--idle/--exit` 以及 `run` 等待）期间 TTL 暂停，见 CLI-13、5.9 与 04 §4.7。

### 5.6.5 `rshell signal` / `rshell resize`

- `rshell signal -s <target> <interrupt|eof|suspend|quit>`：注入对应控制字节（04 第 4.5.4 节）；`--json` → `{"sent":true,"signal":"interrupt"}`；人类默认静默成功（`--verbose` 提示）。
- `rshell resize -s <target> --cols <1..1000> --rows <1..1000>`：必须同时给出且都在 1–1000；调用 `session.resize` 更新 PTY 与影子终端，`--json` → `{"cols":120,"rows":30}`；成功默认静默。Agent 会话的尺寸默认 120×30，可由任意 CLI 控制器调整。

### 5.6.6 `rshell list` / `rshell status`（CLI-04）

- `rshell list [--json]`：列出当前活跃的 **Agent 会话**（CLI 永远看不到用户会话，02 第 2.6 节）。`--json` 输出 JSON 数组，每项字段固定：`session_id, name, state, shell, local, host, port, user, cols, rows, last_activity, ttl_seconds, idle_remaining_seconds, created_at, busy`（`name/host/port/user` 可为 null；`state` 当前为 `active`）。人类输出为对齐表格，含上述列（时间用 ISO 8601 本地时区或相对秒数，表头稳定）。空列表输出空数组/无数据提示并退出 0。
- `rshell status -s <target> [--json]`：目标必需；返回 `list` 字段外加：`current_run`（run_id 或 null）、`cwd`、`prompt`、`prompt_confidence`、`last_exit_code`、`shell_ready`、`observer_tab`?（是否显示属 GUI 状态，不放入 CLI 状态，避免耦合）。`--json` 输出单个对象；人类输出键值表。目标不存在 → `SESSION_NOT_FOUND`；`list/status` 不刷新 TTL 活动、不计入有效操作（5.9）。

### 5.6.7 `rshell show`（CLI-11）

- `rshell show -s <target> [--json]`：调用 `ui.show_session {target, force:true}`。daemon 清除观察窗口“不自动弹出”抑制状态，确保显示/聚焦该会话观察页签（06 文档）；**没有已打开的观察窗口时，无论主窗口是否已运行/最小化/隐藏到托盘，都拉起独立的 `rshell-gui.exe --observer` 进程并等待该观察窗口连接确认（`ui.observer_opened`，超时 5s）；只有已有打开观察窗口时才发送 `ui.command ensure_observer{target, focus:true}` 后立即返回（聚焦异步完成），绝不把主窗口连接当作观察窗口。** 成功后退出 0；无图形环境/GUI 启动失败/确认超时返回 `GUI_UNAVAILABLE`（退出 255，`--json` 错误对象）。目标会话不存在 → `SESSION_NOT_FOUND`。不得改变会话终端内容/尺寸/PTY 状态（OBS-07）。
- `run/send/capture/wait/new` 的 `--show` 选项：操作前/后（new 在创建后）调用同一 `ui.show_session force`，但采用**尽力而为**：失败只在 stderr 打印警告（`--json` 时警告仍走 stderr），操作本身继续并按自身结果返回退出码；`--no-show` 与 `--show` 互斥。

### 5.6.8 `rshell kill` / `rshell close`（CLI-12）

```
rshell kill -s <id|name> [--json]
```

- 立即调用 `session.kill` 销毁 Agent 会话：断开 SSH/终止本地进程、释放全部资源、观察页签立即移除、daemon 不保留历史（04 第 4.2/4.8 节）。GUI 用户会话不归 CLI 管，不可见。
- **幂等**：目标不存在（已销毁/从未存在/已过期）时返回成功语义：`--json` → `{"killed":false,"reason":"not_found"}`，退出码 0；目标存在并成功销毁 → `{"killed":true,"session_id":"…"}`（若按名称命中则附 `name`），退出码 0。权限/daemon 通信失败仍退出 255。
- 重复调用同一 id 返回 `killed:false`（可识别状态：`reason:"not_found"`）；之后 `run/send/...` 复用返回 `SESSION_NOT_FOUND`（错误，退出 255）。

### 5.6.9 `rshell api`（通用 JSON-RPC 入口，CLI-15）

```
rshell api <op> [--params <json>] [--params-file <path>] [--params-stdin] [--json]
```

- 用途：CLI 原生命令未单独包装、但 GUI 可用的非界面管理/工具能力，通过通用入口调用 daemon 既有 op，保证 CLI 能力 ≥ GUI。参数三选一（互斥）且必须是 JSON **对象**：`--params <json>` 内联、`--params-file <path>` 读取 UTF-8 文件、`--params-stdin` 读取 stdin 全部内容；都不传时使用 `{}`。非法 JSON/非对象在连接 daemon 前报 `INVALID_ARGUMENT`。
- 调用流程：`ensure_daemon`（含自动拉起与 `hello`）→ 以非交互模式 `request_with_interaction` 发送唯一一次 RPC；不触发 `--show`/观察窗口；不自动订阅事件。stdout **始终输出一个完整 JSON 结果文档**（成功或错误 JSON，等价 `--json` 语义；便于 Agent 解析）；错误时 stderr 亦打印一行 `error[CODE]: message`；退出码遵循 5.8（失败 255）。
- 认证交互：`api` 不提供 `--stdin-answers`；若操作触发 `auth.prompt`/`hostkey.confirm`，TTY 场景按 5.5 交互提示，非 TTY 返回 `AUTH_INTERACTIVE_REQUIRED`（含 `details`）。创建需认证的 SSH 会话优先用 `rshell new` 或订阅观察窗口的交互；敏感参数（密码、口令、私钥口令）不要放在 `--params` 命令行，使用 `--params-file`/`--params-stdin` 并在用后清理。
- 可调用范围（daemon 强制校验，详见 02 §2.4.4/§2.6）：`config.*`、`creds.*`、`knownhosts.*`、`local.shells`、`keys.*`、`quickcmd.*`、`highlight.*`、`trigger.*`、`lock.*`、`import.xshell`（同用户配置/管理操作）；`sftp.*` 仅允许 CLI 对自己拥有的 Agent SSH 会话操作（`sftp.transfer.list/cancel/cancel_all/clear_finished` 必须带 `sessionId` 并通过 owner 校验）；`zmodem.accept/cancel` 限 CLI 自有 Agent SSH 会话；`logs.*` 对 CLI 会话会返回 `LOGGING_NOT_SUPPORTED`（Agent 永不写日志，SRV-04），且 CLI 不可访问 GUI 用户会话日志；`session.list/status/input/send/signal/resize/set_ttl/set_encoding/clear_scrollback/capture/subscribe/run.*/wait.*/kill/close` 仍仅操作 CLI 自有 Agent 会话；`ui.*`/observer/window 控制与 GUI 用户会话 `session.attach` 仍拒绝 CLI。
- 操作目录、参数键名、权限边界与示例见项目 skill `skills/rshell/references/cli-reference.md` 及 `rshell api --help`；常用示例：`rshell api config.tree.get`、`rshell api config.settings.set --params-file settings.json`、`rshell api creds.list --params "{\"refs\":[\"profile/<id>/password\"]}"`、`rshell api keys.list`、`rshell api sftp.open --params "{\"sessionId\":\"<cli-session-id>\"}"`。

---

## 5.7 输出格式与流式约定（CLI-09）

| 场景 | stdout | stderr | 退出码 |
| --- | --- | --- | --- |
| 默认人类模式成功 | 命令主结果（`new` 的 `session_id:` 行、`run` 的 output、`capture` 的 text、`wait` 的摘要等） | 仅诊断/警告/摘要（`--quiet` 可抑制非错误） | 见 5.8 |
| `--json` 成功 | 唯一完整 JSON 对象/数组（UTF-8 无 BOM，一行或多行合法 JSON） | 警告/诊断（日志） | 见 5.8 |
| `--json` 失败 | 唯一错误 JSON 对象：`{"error":{"code":"…","message":"…","details":{…}}}` | 一行人类可读错误（不含秘密） | 255 / 124（超时） |
| 默认人类模式失败 | `run` timeout 时仍将已捕获的 `output` 输出到 stdout；其余失败无 stdout | 错误描述与 `error.code` | 同上 |
| `run --follow` | NDJSON：若干 `{"event":"output","data":"…"}`，最后 `{"event":"result",...}` 或 `{"event":"error","error":{...}}`；即使没有 `--json` 也是 NDJSON；无其他杂音 | 日志/警告/摘要 | 结果码 |
| `api` 成功 | 单个完整 JSON 结果对象（无论是否给 `--json`）；无其他杂音 | 仅 `--verbose` 诊断；警告走 stderr | 0 |

- **stdout 纯净性**：`--json`/`--follow` 下任何日志、警告、进度、GUI 提示均禁止写 stdout；eprintln 统一经 `stderr_log` 模块。启动 daemon 的子进程输出重定向到 daemon 日志或 nul，不继承 CLI stdout。
- **broken pipe**：向 stdout 写失败（如 `| head`）时 CLI 安静退出 0，停止读取，不 panic、不打印堆栈；`--verbose` 记录诊断。stdin 读取中断按取消处理。
- **错误对象**：`code` 使用 02/04 定义的统一错误码（如 `INVALID_ARGUMENT`、`SESSION_NOT_FOUND`、`SESSION_BUSY`、`HOST_KEY_UNKNOWN`、`HOST_KEY_CHANGED`、`AUTH_INTERACTIVE_REQUIRED`、`AUTH_FAILED`、`CONNECT_FAILED`、`PROXY_FAILED`、`KEY_ERROR`、`WAIT_TIMEOUT`、`RESOURCE_LIMIT`、`GUI_UNAVAILABLE`、`DAEMON_UNAVAILABLE`、`DAEMON_START_FAILED`、`INTERNAL_ERROR`）；`message` 为人类可读非敏感说明；`details` 为结构化字段（如 `prompts`、`fingerprint_sha256`、`current_run`），不含密码/答案/私钥内容。
- **`--follow` 与错误**：若 `run.exec` 本身失败（如 `SESSION_BUSY`、`SESSION_NOT_FOUND`），在必要时先结束订阅，最后输出 `{"event":"error","error":{...}}`，退出码 255；若输出事件阶段遇到 `sub.resync_required`，重新订阅续流（不中断 run，不产生非 NDJSON 杂音），stderr 记警告；`status:timeout` 结束时仍先输出已收到的 output 事件，再输出 `{"event":"result", "status":"timeout", ...}`，退出码 124。

---

## 5.8 退出码定义（CLI-01）

| 退出码 | 含义 |
| --- | --- |
| `0` | 命令成功；对 `run`：远端命令完成且 `exit_code == 0`；`kill` 目标不存在（幂等）也为 0 |
| `1–255`（`run` 专属） | 远端命令完成但退出码非 0：进程退出码取 `exit_code`（仅当 `0 < exit_code ≤ 255` 时原样；`exit_code > 255`、负数或信号终止时取 `255`，精确值以 JSON 的 `exit_code` 为准）。注意远端可能恰好返回 124/255，与下面的操作码冲突，自动化应以 `--json` 的 `status`/`exit_code` 为准 |
| `124` | `run` 超时结束（`status:"timeout"`，远端命令仍可能运行）；`wait` 超时**不**使用 124（作为操作错误返回 255 + `WAIT_TIMEOUT`） |
| `130` | CLI 进程被 Ctrl-C 中断（连接断开，远端操作不保证被中断） |
| `255` | 所有 CLI/daemon/IPC/连接/认证/会话/参数错误（`--json` 错误对象或 stderr 含具体 `code`） |

- 默认人类模式失败时 stderr 末行包含 `error[<CODE>]: <message>`，便于脚本 grep；`--verbose` 前缀时间戳。
- `new` 创建成功但 GUI 自动弹出失败不影响退出码（仍 0）；`--show` 显式失败按 5.6.7（`rshell show` 为 255，附带的 `--show` 仅警告）。

---

## 5.9 并发、TTL 与操作语义（CLI-13/14）

### 5.9.1 并发与串行化

- 不同会话完全并行（每会话独立 SessionActor）；同一会话的 `run` 通过 daemon 串行化：活跃 run 存在且未 `--queue` → 立即 `SESSION_BUSY`；`--queue` 进入 FIFO 队列（≤16）。
- 同一会话在 `run` 等待期间的其他请求（`send/capture/wait/signal/resize/status`）由连接任务并行处理，不排队在 run 后面；SessionActor 按到达顺序处理消息，输出泵按 S/D nonce 精确界定 run 输出，不会把下一命令/输入回显计入上一 run 的 `output`（04 第 4.4.2 节）。
- 多个 CLI 同时针对同一会话发送 `run`：一个获得执行权，其余 `SESSION_BUSY` 或按 `--queue` 排队；排队条目在客户端断开时取消（未执行的不会运行）。`run.exec` 与 `wait.run` 的结果按 `run_id` 对应，不交叉。
- 并发创建会话互不干扰（每会话独立连接/actor）；达到会话上限返回 `RESOURCE_LIMIT`。

### 5.9.2 TTL 与 CLI 操作（与 04 第 4.7 节一致）

- 定义 `idle = now - last_activity`，Agent/CLI 默认 TTL=600s（`daemon.default_ttl_seconds` 可配置，合法 60–604800s，非法回退 600s；`--ttl` 显式覆盖）；GUI 创建的用户会话默认 TTL=0（不限时）；每次会话交互类 CLI 操作（`run` 开始/结束、`send`、`signal`、`resize`、`capture`，以及等待型 `run`/`wait` 在等待期间）刷新/保持活动；**正在等待的 `run`/`wait` 期间 TTL 不前进**（CLI-13）。
- `list`、`status`、`show`、观察窗口打开/查看/滚动/复制、订阅快照不刷新活动、不暂停 TTL（OBS-05、CLI-13）；执行中的命令（ShellTracker `Running`）同样不因无输出被 TTL 误杀（04 第 4.7 节）。
- TTL 到期的销毁流程、历史丢弃与观察页签关闭见 04 第 4.7 节与 06 文档；`new --ttl` 与全局配置实现 CLI-13 的“可全局配置及按会话覆盖”；运行中调整由 daemon op `session.set_ttl` 提供，CLI 不暴露独立子命令，`rshell status` 只读显示 TTL 与到期时间。

---

## 5.10 需求覆盖对照

| 需求 | 设计位置 |
| --- | --- |
| CLI-01 | 5.3 daemon 自动拉起/单实例/超时、5.8 退出码；5.2 命令总览 |
| CLI-02 | 5.4.1 连接/认证/代理/跳板参数、5.4.2 校验、5.5 未知主机与交互流程 |
| CLI-03 | 5.4 创建持久会话、输出格式、04 第 4.1/4.2 节 |
| CLI-04 | 5.6.6 list/status、5.2 目标解析、04 第 4.6 节 |
| CLI-05 | 5.6.1 run、--timeout/--json 字段/timeout 语义、5.7 输出、5.8 退出码 |
| CLI-06 | 5.6.2 send、5.6.3 capture、5.6.4 wait（含 wait run）、5.6.5 signal/resize、04 第 4.5.4 节 |
| CLI-07 | 5.6.2 send 按键、5.6.3 capture、5.6.4 wait.pattern/idle、5.6.5 signal、04 第 4.5.4 节组合操作 |
| CLI-08 | 5.4.1 --shell/--local/--cwd、04 第 4.4.1/4.4.2/4.9 节 |
| CLI-09 | 5.7 输出/纯净性/follow/ansi、5.6.3 capture 默认去 ANSI |
| CLI-10 | 5.4.3 自动弹出静默、`--no-show`、5.6.7 --show、06 文档策略 |
| CLI-11 | 5.6.7 `show` 与 `--show`、06 文档抑制解除与聚焦 |
| CLI-12 | 5.6.8 kill/close 幂等、5.8 退出码、04 第 4.8 节 |
| CLI-13 | 5.9.2 TTL 与等待/观看语义、5.4 --ttl、04 第 4.7 节 |
| CLI-14 | 5.6.1 --queue、5.9.1 并发串行化与 run 期间其他操作、04 第 4.5 节 |
| CLI-15 | 5.2 命令总览（api/help）、5.6.9 `rshell api`、5.1 职责、5.7 输出、02 §2.4.4/§2.6 权限矩阵、10/11 操作清单、`skills/rshell/SKILL.md` 与 `references/cli-reference.md` |
| AUTH-02/06/07/08 | 5.4.1 认证/跳板/代理/--accept-new、5.5 交互流程 |
| OBS-06 | 5.4.3/5.6.7/5.7 与 06 文档配合（自动弹出失败静默、--show 强制） |
| SRV-05 | 5.3 连接生命周期、5.6.8 kill、5.9 TTL；CLI 退出不结束会话 |

## 5.11 测试要点

- **单元**：参数解析与互斥校验、`-help` 归一化与 help 子命令/子命令帮助、`api` 参数来源（内联/文件/stdin 互斥、非 JSON 对象拒绝）、密码来源优先级、stdin 行流与 `--password-stdin`+`--stdin-answers` 组合、密钥/口令来源错误、错误 JSON 与人类 stderr 格式、退出码映射、JSON 序列化字段完整性、`--follow` NDJSON 行格式。
- **集成**（真实 `rshell.exe` + 测试 daemon/SSH 夹具）：
  - 干净环境首次 `rshell new`/`run` 自动拉起 daemon；10 个 CLI 并发启动只产生一个 daemon；daemon stop 后自动重启；token 过期/缺失重试。
  - 认证矩阵：密码（stdin/env/file/--password 告警）、keyboard-interactive 无应答结构化错误→带 `--stdin-answers` 重试成功、未知主机 strict 错误→`--accept-new` 重试成功、密钥变化阻止；跳板/代理参数到 daemon 映射正确。
  - 会话矩阵：new→list/status→run 连续复用（SSH 登录计数为 1）→send/capture/wait/signal/resize 操作各交互场景→kill 幂等→复用 `SESSION_NOT_FOUND`。
  - `run --json` stdout 为单 JSON 且不含日志；`--follow` 输出有效 NDJSON 且末行 result；timeout 返回 124 且远端命令仍在运行（随后 signal 结束）；输出截断 `truncated=true`；`--queue` FIFO 与排队取消。
  - TTL：不传 `--ttl` 的 Agent/CLI 会话默认 600s（`daemon.default_ttl_seconds` 配置值生效，非法值回退 600s）；GUI 创建用户会话默认 0 不限时；缩短 TTL 配置下等待中的 `wait`/`run` 不超时销毁、观察轮询（列表/状态/show）不续命、到期后 `status` 返回不存在。
  - 通用 API 与权限：`rshell api config.tree.get`/`keys.list`/`quickcmd.list`/`lock.status`/`import.xshell` 等 CLI 调用成功；observer 拒绝；CLI 访问 GUI 用户会话返回 `SESSION_NOT_FOUND`；CLI 对自有 Agent SSH 会话 SFTP 成功、对非自有/GUI 会话拒绝、transfer 列表/取消需 sessionId；对 Agent 会话 `logs.*` 返回 `LOGGING_NOT_SUPPORTED`；`rshell -help`/`help api`/`api -help` 可用且帮助列出全部命令与 API 入口。
  - `--show`/`rshell show` 强制清抑制并自行拉起独立观察窗口进程（即使主窗口已运行/隐藏到托盘，有 GUI 环境），无 GUI 时 `GUI_UNAVAILABLE`；`--no-show` 不创建或显示窗口。
  - broken pipe（`rshell capture | head -c 10`）不 panic、stdout 纯净。
