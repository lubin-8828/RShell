---
name: rshell
description: Use RShell (rshell.exe) through its headless CLI to open and reuse persistent SSH or local shell sessions, run commands, stream long jobs, wait for patterns, send keystrokes, capture terminal output, show the user a read-only observer window (shown by default; the skill can open it itself without requiring the main GUI window), and manage RShell configuration/credentials/keys/rules/SFTP/lock via the generic `rshell api <op>` JSON-RPC entry. Trigger when the user mentions RShell, rshell.exe, keeping an SSH session alive across multiple commands, driving an interactive terminal, showing a terminal session to the user, or managing RShell profiles/keys/rules/SFTP from CLI. Not for editing RShell source code unless combined with development work; when changing RShell CLI/skill behavior, update the maintained skill in the RShell project.
---

# RShell 远程/本地会话使用指南

RShell 是 Windows 上的有状态终端工具：`rshell.exe` 是 Agent/自动化用的无头 CLI，`rshelld.exe` 是持有会话的后台 daemon。CLI 进程退出不会结束会话；同一会话可跨多次命令复用登录、Shell 状态（cwd/env）与终端屏幕。

## 1. 什么时候使用

- 用户要求通过 RShell 连接 SSH 或创建本地终端会话，并在其中执行命令；
- 需要多次复用同一登录会话（例如先部署再重启服务，或长驻交互环境）；
- 需要等待输出模式、抓取屏幕/回滚、向交互式程序发送按键；
- 用户想看会话实时画面（只读观察窗口）；
- 需要保持会话直到后续步骤，而不是一次性的 `ssh host cmd`。

不需要时：如果只是一次性、无状态命令且用户没提 RShell，用普通 shell/SSH 工具即可。

CLI 能力覆盖（CLI-15）：CLI 能力必须大于等于 GUI 的非界面能力。除原生命令外，配置/主题/快捷键/窗口状态、凭据库、known_hosts、密钥管理、快速命令/高亮/触发规则、工作区锁定、Xshell 导入、自有 Agent SSH 会话的 SFTP、Zmodem 控制等均可通过通用入口 `rshell api <op>` 调用（同用户权限、遵守 owner 隔离；Agent/CLI 会话永远不写日志）。仅 GUI 窗口呈现/窗口控制、观察窗协议、多会话同步输入/窗格排列/跨窗口拖拽/观察页签徽标等界面交互仍由 GUI 提供；需要这些能力时说明它们不是 CLI 命令。完整 API 操作目录/参数/权限/示例见 `references/cli-reference.md`（与本文件同目录）。

## 2. 找到可执行文件并确认 daemon

`rshell.exe` 与 `rshelld.exe` 需在同一目录。依次尝试：

1. `rshell`（在 PATH 中；安装器会把用户选择的安装目录自动加入用户 PATH，若用户选择了自定义目录，以 `where rshell` 结果为准）；
2. `%LOCALAPPDATA%\Programs\RShell\rshell.exe`（安装器默认安装目录；未在 PATH 中找到时尝试）；
3. 便携包解压目录，或开发仓库的 `target\debug\rshell.exe` / `target\release\rshell.exe`。

CLI 会自动拉起 daemon；不要手动后台启动 `rshelld.exe`，除非在排查 daemon 故障。需要确认状态时：

```bash
rshell -help                         # 总帮助（等价 rshell -h / rshell --help / rshell help）
rshell help new                      # 子命令帮助；也支持 rshell new --help / rshell new -help
rshell api --help                    # 通用 API 入口帮助
rshell daemon status --json
# 未运行时输出 {"running":false}，退出码仍为 0；下次实际命令会自动拉起 daemon
```

> 完整 CLI 命令参数、`rshell api` 全量操作目录、权限边界与示例维护在 `references/cli-reference.md`；不确定用法时先查帮助或该参考文件，不要猜测参数。

> Windows 下在 Git Bash 里路径用 `/c/...` 可用，但传给 RShell 的本地路径最好写 Windows 形式（如 `C:\work\project`）；脚本里优先使用环境变量或双引号路径。

## 3. Agent 必守规则

1. **默认加 `--json`**：stdout 只有一个 JSON 文档；错误也是 JSON（`{"error":{"code":...,"message":...,"details":{...}}}`）。不要解析人类表格文本。`--follow` 例外：输出 NDJSON 行。
2. **绝不把密码/口令/私钥写进命令行参数或聊天**。推荐用环境变量 `RSHELL_PASSWORD_FILE`（文件首行）或 `--password-stdin`（从 stdin 读一行）；私钥口令用 `--key-passphrase-stdin` 或 `RSHELL_KEY_PASSPHRASE_FILE`；`--password`/`--key-passphrase` 会留在进程命令行并在 stderr 告警，禁止使用（用户明确要求且无其他来源时也不要在日志里回显）。
3. **默认显示观察窗口**：创建/执行会话时默认加 `--show`，让用户直接看到实时只读画面；skill 自己会拉起独立的 `rshell-gui.exe --observer` 观察进程，**不需要先启动或确认主窗口运行**，主窗口最小化/隐藏到托盘也不影响。只有用户明确要求不弹窗、或无人值守/无图形环境的批量自动化，才加 `--no-show`。已关闭/需重新聚焦时用 `rshell show -s <target>` 或 `--show`。
4. **主机密钥**：首次连接默认严格模式，未知主机返回 `HOST_KEY_UNKNOWN`（`details` 含 `host/port/fingerprint_sha256`）。只有在用户确认信任该主机（或用户已明确授权接受新主机）时才用 `--accept-new` 重试；**`HOST_KEY_CHANGED` 永远不要绕过**，立即停止并向用户报告。
5. **复用会话**：创建时给 `--name` 一个简单唯一名称（只含字母数字和 `-_`），后续统一用 `-s <name>`（或 `RSHELL_SESSION`）。同一会话内 shell 状态（当前目录、环境变量、导出变量）跨 `run` 保留。
6. **收尾清理**：任务完成后对由你创建的 Agent 会话调用 `rshell kill -s <name> --json`。只销毁你自己创建的会话；不要 `kill` 用户会话或关闭整个 daemon（`daemon stop` 会影响所有连接）。
7. **`run` 超时不等于杀死命令**：`status:"timeout"`（退出码 124）表示等待超时，远端命令可能仍在运行；用 `status`/`capture`/`wait --run <run_id>` 继续观察，必要时 `signal -s <name> interrupt`，确认无用后 `kill`。
8. **`run` 远端非零退出仍会输出结果 JSON**：退出码 1–255 对应远端退出码；先读 stdout JSON 的 `status`/`exit_code`/`output`，再决定是否把退出码当作错误。
9. **`wait` 超时是操作错误**：返回退出码 255 + `WAIT_TIMEOUT`（不是 124）；与 `run` 超时区分。
10. **管理与工具操作走 `rshell api`**：配置/凭据/known_hosts/密钥/主题/快捷键/窗口状态、quickcmd/highlight/trigger 规则、lock、import.xshell 与自有 Agent SSH 会话 SFTP 等通过 `rshell api <op>` 调用；参数必须是 JSON 对象，优先 `--params-file`/`--params-stdin` 传递含秘密参数。会话级操作仍按 owner 隔离；CLI 不能访问 GUI 用户会话，Agent/CLI 会话调用 `logs.*` 会返回 `LOGGING_NOT_SUPPORTED`（符合 SRV-04）。
11. **帮助可用性**：`rshell -help`、`rshell help [command]`、`rshell <command> -help/--help` 均应可用；帮助和 `references/cli-reference.md` 是本 skill 的权威 CLI 依据。

## 4. 标准工作流

### 4.1 创建 SSH 会话

```bash
# 推荐：密码来自文件（文件内容一层，不要 cat/打印）
export RSHELL_PASSWORD_FILE="/c/path/to/remote-pass.txt"
rshell new root@example.com --port 22 --name deploy-1 --show --json
```

成功输出（实际字段以此为准）：

```json
{"session_id":"01a2...","name":"deploy-1","status":"active","local":false,"host":"example.com","port":22,"user":"root","shell":"bash","cols":120,"rows":30,"ttl_seconds":600,"created_at":"..."}
```

后续命令用 `--name` 的值即可（`-s deploy-1`）。`--name` 在 daemon 内必须唯一，重名返回 `ALREADY_EXISTS`。

公钥/agent 认证示例：

```bash
rshell new deploy@example.com --name prod --auth publickey,agent --key "C:\Users\<you>\.ssh\id_ed25519" --agent --show --json
```

- `--key` 可重复指定多把私钥；加密私钥优先用 `RSHELL_KEY_PASSPHRASE_FILE` 或 `--key-passphrase-stdin`。
- `--agent` 使用 Windows OpenSSH agent；`--cert <cert-pub>` 配合 `--key`。
- 代理：`--proxy http://host:port` 或 `socks5://host:port`（可加 `--proxy-user`、`--proxy-password-env <VAR>`、`--proxy-password-stdin`）。
- 跳板机：`--jump [user@]host[:port]` 可重复（最多 8 跳）。
- 未知主机：首次失败后向用户确认指纹，再用 `--accept-new` 重试。
- keyboard-interactive：首次可能返回 `AUTH_INTERACTIVE_REQUIRED`，`details.prompts` 是提示列表；把应答按行准备到文件后重跑 `new`，额外加 `--stdin-answers` 并把文件重定向到 stdin（每提示一行，空行是有效空答案）。不要把密码明文放到命令行。
- 不传 `--ttl` 时 Agent/CLI 默认 **600s（10 分钟）**，取 daemon 全局配置 `daemon.default_ttl_seconds`（默认 600，合法 60–604800，可通过 `rshell api config.settings.set` 调整）；可传 `--ttl`（60s–7d，如 `--ttl 6h`）显式覆盖，CLI 不能传 0（API `session.create` 的 `ttl_seconds:0` 表示不限时，GUI 创建的会话默认 0 不限时）。会话闲置到期自动销毁且不保留历史。
- 需要保存的 profile 能力（root 自动切换/root 密码 CredMan 引用、`connection.loginCommands` 登录后预设命令等）可先用 `rshell api config.profile.*` + `creds.*` 配置，再用 `rshell api session.create --params '{"profile_id":"<id>","name":"...","show":false}'` 创建 Agent 会话（详细 schema 见 `references/cli-reference.md`）。

### 4.2 执行命令（最常用）

```bash
rshell run -s deploy-1 --json -- "uname -a && pwd"
```

- `--` 之后的所有参数会以空格连接成**一个字符串**发送给远端 shell（不做本地引号解析），所以把整条命令作为单个参数并自行加引号最稳妥。
- 结果对象字段：`session_id/run_id/status/exit_code/output/truncated/duration_ms`；`status` 为 `completed|timeout|closed`。
- `output` 已去 ANSI、清洗 `\r`、CRLF→LF，最多保留末尾 8 MiB；`truncated` 为真时注意截断。
- 长任务：`--timeout 10m`（默认 120s，范围 1s–24h）；超时后不要以为命令被中断，见规则 7。
- 同一会话同时只能有一个活跃 run：不加 `--queue` 会立即返回 `SESSION_BUSY`；加 `--queue` 进入 FIFO 队列（上限 16，排队期间断开取消）。
- 大量输出/想看实时流：`rshell run -s deploy-1 --follow -- "make -j4"`（stdout 为 NDJSON：`{"event":"output","data":"..."}` 若干行，最后 `{"event":"result",...}`；即使同时给 `--json` 仍是 NDJSON）。

### 4.3 交互式程序（等待/发送/截图）

适合 `sudo` 提示、编辑器/REPL、需要输入密码/确认的 CLI 等。

```bash
# 创建/发送
rshell send -s deploy-1 --text "yes" --enter --json
rshell send -s deploy-1 --key ctrl-c --json   # 可用 ctrl-c ctrl-d ctrl-z ctrl-\ ctrl-l ctrl-u ctrl-w tab esc enter backspace up down left right home end pageup pagedown
rshell signal -s deploy-1 interrupt --json    # interrupt|eof|suspend|quit
rshell resize -s deploy-1 --cols 160 --rows 50 --json

# 等待与抓取
rshell wait -s deploy-1 --pattern "password:|login:" --timeout 15s --json
rshell wait -s deploy-1 --idle 2s --timeout 30s --json
rshell wait -s deploy-1 --run <run_id> --timeout 5m --json
rshell capture -s deploy-1 --scope screen --json          # screen（默认）|scrollback|all
rshell capture -s deploy-1 --scope all --ansi --json      # 保留 SGR 颜色
```

- `wait --pattern` 匹配**等待开始后**新到达的输出；若要连当前屏幕一起匹配加 `--include-current`。正则由 daemon 编译（RE2 语义，无反向引用/环视，≤4KiB）。
- `wait` 四种模式（`--pattern`、`--idle`、`--run`、`--exit`）必须且只能选一种；默认超时 30s。
- `capture` 文本上限 4 MiB，超限保留开头并 `truncated:true`；`capture` 不产生输入、不改变终端。
- `send --stdin` 从 stdin 读全部 UTF-8 文本；`--key` 与文本互斥。输出通过 `capture`/`wait`/终端流获取，`send` 本身不返回屏幕内容。

### 4.4 观察窗口（给用户看）

- 创建/执行时默认给 `new`、`run`、`send`、`capture`、`wait` 加 `--show`；对已有会话用 `rshell show -s deploy-1 --json` 重新弹出并聚焦。
- `show` 会清除“不自动弹出”的抑制，并**自行拉起独立观察窗口进程**（即使主窗口已在运行/隐藏到托盘）；不需要事先启动主窗口。需要图形环境，失败返回 `GUI_UNAVAILABLE`（退出 255）。
- `--show` 是尽力而为：GUI 启动失败只警告，不使 `new`/`run` 等操作失败。
- `--no-show` 强制本次不弹窗（不改变全局抑制状态）；仅在用户明确要求不弹窗或无人值守自动化时使用。
- 观察窗口默认**启动即全屏展示**（覆盖整个显示器）；按 `F11` 在本地切换全屏/窗口模式，再次打开仍默认全屏；全屏/窗口切换不会改变会话 PTY 尺寸，也不写入普通窗口几何。
- 观察窗口只读，用户不能通过它输入；关闭观察窗口不会结束会话；需要时重新 `rshell show -s <name>`。
- CLI 只能看到并操作 **Agent 会话**；GUI 用户自己的会话不会出现在 `rshell list` 中。

### 4.5 管理会话

```bash
rshell list --json
rshell status -s deploy-1 --json
rshell kill -s deploy-1 --json        # 幂等：不存在时返回 {"killed":false,"reason":"not_found"}，退出码 0
rshell daemon status --json
```

- `list` 只列活跃 Agent 会话；空列表为 `[]`，退出 0。
- `status` 包含 `current_run/cwd/prompt/last_exit_code/shell_ready/ttl_seconds/idle_remaining_seconds/busy` 等；`list`/`status`/`show`/观察窗口不刷新 TTL；`run`/`send`/`capture`/`signal`/`resize` 会刷新活动，正在进行的 `run`/`wait` 等待期间 TTL 暂停。
- 会话到期会被销毁且不保留历史，之后操作返回 `SESSION_NOT_FOUND`；需要继续就重新 `new`。

### 4.6 本地会话（无 SSH）

```bash
rshell new --local --shell powershell --name local-1 --show --json
rshell new --local --shell cmd --cwd "C:\work" --name local-2 --show --json
rshell new --local --shell wsl:Ubuntu --name local-wsl --show --json
rshell run -s local-1 --json -- "Get-ChildItem"
```

- `--local` 与 SSH 连接参数互斥；`--shell` 可用 `auto|powershell|cmd|wsl[:distro]`；`--cwd` 指定启动目录。
- 本地 PowerShell/cmd 同样支持 `run/send/capture/wait/signal/resize` 和命令状态持久化。

### 4.7 管理与工具能力（通用 `rshell api`）

```bash
rshell api <op> [--params <json-object> | --params-file <path> | --params-stdin] [--json]
# 例：
rshell api config.tree.get --json
rshell api keys.list --json
rshell api quickcmd.list --json
rshell api lock.status --json
rshell api config.settings.get --params '{"key":"daemon.default_ttl_seconds"}' --json
```

- 参数必须是 JSON 对象；三种来源互斥，省略为 `{}`；非法 JSON/非对象在连接前报 `INVALID_ARGUMENT`。
- 成功时 stdout 始终输出**单个 JSON 结果文档**（等价 `--json`）；错误时同样输出错误 JSON，stderr 另有 `error[CODE]: message`。
- 不触发观察窗口、不订阅事件；认证交互在非 TTY 返回 `AUTH_INTERACTIVE_REQUIRED`（需认证建连请用 `rshell new`）。
- CLI 可调用：`config.*`、`creds.*`、`knownhosts.*`、`local.shells`、`keys.*`、`quickcmd.*`、`highlight.*`、`trigger.*`、`lock.*`、`import.xshell`、自有 Agent SSH 会话的 `sftp.*` / `zmodem.accept/cancel`；`logs.*` 对 Agent 会话返回 `LOGGING_NOT_SUPPORTED`，不可访问用户会话。
- 隐藏敏感参数（SSH 密码、secret、主密码等）不要放 `--params` 命令行，使用 `--params-file`/`--params-stdin`，用后删除临时文件。完整操作目录/字段/权限矩阵/示例见 `references/cli-reference.md`。

## 5. 认证与敏感信息处理

密码/口令来源（按优先级，推荐文件或 stdin）：

| 敏感项 | 推荐来源 | 说明 |
| --- | --- | --- |
| SSH 密码 | `RSHELL_PASSWORD_FILE`（文件首行） / `--password-stdin` | 也可用 `RSHELL_PASSWORD`；**不要用 `--password`** |
| 私钥口令 | `RSHELL_KEY_PASSPHRASE_FILE` / `--key-passphrase-stdin` | 也可 `RSHELL_KEY_PASSPHRASE`；不要用 `--key-passphrase` |
| 交互式应答 | `--stdin-answers` + stdin 行流 | 从 `AUTH_INTERACTIVE_REQUIRED` 的 `error.details.prompts` 得知提示顺序与 `echo` |
| 代理密码 | `--proxy-password-env <VAR>` / `--proxy-password-stdin` | 不要用 `--proxy-password` |

- 不要读取密码文件内容到 stdout/聊天/日志，只在命令内引用路径或重定向。
- 环境变量设置示例（bash）：`export RSHELL_PASSWORD_FILE="/c/path/pass.txt"`；PowerShell：`$env:RSHELL_PASSWORD_FILE = "C:\path\pass.txt"`。
- `--stdin-answers` 与 `--password-stdin` 共享 stdin 时，第一行是密码，后续行是交互应答；非 TTY 且没有 `--stdin-answers` 时，遇到交互提示会立即返回 `AUTH_INTERACTIVE_REQUIRED`，不会阻塞等待输入。
- 认证超时 120s，返回 `AUTH_TIMEOUT`。

## 6. JSON、退出码与错误处理

`--json` 成功：stdout 为一个 JSON 对象/数组；失败：`{"error":{"code":"...","message":"...","details":{...}}}`，stderr 有一行人类可读原因。不要从 stderr 或 stdout 混合解析日志。

| 退出码 | 含义 |
| --- | --- |
| 0 | 成功；`kill` 目标不存在也为 0 |
| 1–255（仅 `run`） | 远端命令完成但退出码非 0（>255/负/信号按 255；精确值看 JSON `exit_code`） |
| 124 | `run` 超时（`status:"timeout"`，远端命令可能仍在运行） |
| 130 | CLI 被 Ctrl-C 中断（连接断开，远端操作不保证中断） |
| 255 | CLI/daemon/IPC/连接/认证/会话/参数错误 |

常见错误码与处置：

| 错误码 | 含义与处置 |
| --- | --- |
| `INVALID_ARGUMENT` | 参数/互斥/格式错误；检查命令用法，不要重试相同参数 |
| `SESSION_NOT_FOUND` | 会话不存在/已过期/已 kill；确认名称或重新 `new` |
| `SESSION_BUSY` | 该会话已有活跃 run；等待它结束，或改用 `run --queue` |
| `SESSION_CLOSED` / `SESSION_GONE` | 会话/远端已关闭；用 `list` 确认，必要时重建 |
| `HOST_KEY_UNKNOWN` | 未知主机；展示 `details.fingerprint_sha256` 给用户，获授权后加 `--accept-new` 重试 |
| `HOST_KEY_CHANGED` | 主机密钥变化，**禁止绕过**；停止并报告安全风险 |
| `AUTH_INTERACTIVE_REQUIRED` | 需要交互应答；读取 `details.prompts`，用 `--stdin-answers` + stdin 文件重试 |
| `AUTH_FAILED` / `AUTH_TIMEOUT` | 认证失败/超时；检查凭据来源或重新向用户确认，不要反复暴力重试 |
| `KEY_ERROR` / `KEY_PASSPHRASE_REQUIRED` / `KEY_PASSPHRASE_INVALID` | 私钥或口令问题；改用正确的 `RSHELL_KEY_PASSPHRASE_FILE` 或密钥 |
| `CONNECT_FAILED` / `CONNECTION_REFUSED` / `DNS_FAILED` / `PROXY_FAILED` | 网络/代理/连接失败；检查地址、端口、网络与代理参数 |
| `WAIT_TIMEOUT` | `wait` 等待超时（退出码 255）；可调整 `--timeout` 或先 `capture` 查看当前屏幕 |
| `GUI_UNAVAILABLE` | `show` 无法启动/聚焦图形观察窗口（无图形会话或 GUI 启动失败）；告知用户，会话仍在运行 |
| `PERMISSION_DENIED` | 越权（观察者/CLI 尝试 GUI 用户会话能力、GUI 控制 Agent 会话、非自有 SFTP、CLI 调 `ui.*` 等）；不要绕过，检查操作对象与角色 |
| `LOGGING_NOT_SUPPORTED` | Agent/CLI 会话不写日志（SRV-04）；日志仅 GUI 用户会话支持 |
| `DAEMON_UNAVAILABLE` / `DAEMON_START_FAILED` | daemon 不可用/启动失败；检查 `rshelld.exe` 是否与 CLI 同目录，查看日志 `%LOCALAPPDATA%\RShell\logs\daemon.log` |
| `RESOURCE_LIMIT` | 会话或队列超上限；清理不用的会话后重试 |

`run` 返回非零退出码时仍要先读 stdout 的 JSON 结果，判断 `status` 是 `completed`（有远端 `exit_code`）、`timeout` 还是 `closed`，不要仅凭进程退出码丢弃 `output`。`--follow` 输出 NDJSON，最后一行必为 `{"event":"result",...}` 或 `{"event":"error",...}`。

## 7. 常见坑

- 忘记 `--` 或把命令拆成多个参数：所有参数会按空格拼接后交给远端 shell 解释；复杂命令加引号作为一个参数传。
- 超时后误以为命令已停止：`run` 超时不会发中断；用 `signal interrupt` 或 `kill` 才停止，且先确认是否应该继续等待。
- 无人值守任务误弹窗：明确要求无人值守/不弹窗时加 `--no-show`；常规任务默认 `--show`，不要因为担心主窗口未启动而省略。
- 用 `rshell` 访问 GUI 用户会话：看不到、也管不了；CLI 只有 Agent 会话。
- `wait --pattern` 想匹配已有屏幕内容却忘记 `--include-current`。
- `kill` 后继续用旧名称：会话已销毁，需重新 `new`；或检查 `SESSION_NOT_FOUND`。
- 在命令行写密码：即使功能可用也属于信息泄漏，改用环境变量文件/stdin。
- 认为观察窗口关闭会销毁会话：不会；需显式 `kill` 才会结束。
- 忘记在任务结束时清理长驻会话：会占用 daemon 资源直到 TTL（默认 10 分钟，`daemon.default_ttl_seconds` 可配）到期。
- 不知道/忘记 CLI 用法：先运行 `rshell -help`、`rshell help <command>`、`rshell api --help`，并查阅 `references/cli-reference.md`；不要猜测参数。
- 用 `rshell api` 传秘密到 `--params` 命令行：会进入进程命令行/历史；改用 `--params-file` 或 `--params-stdin`。

## 8. Agent 执行清单

1. 确定 `rshell.exe` 路径（PATH 优先，包含安装器自定义安装目录；其次默认 `%LOCALAPPDATA%\Programs\RShell`、开发目录），确认 `rshell daemon status --json`。
2. 准备凭据来源（文件路径/agent/密钥），确保不把秘密写进命令行或回复。
3. `rshell new ... --name <short-name> --show --json` 创建会话（默认显示观察窗口，skill 会自行拉起独立观察进程）；解析 JSON 的 `session_id`/`name`。仅当用户明确要求不弹窗或无人值守时改用 `--no-show`。
4. 用 `rshell run -s <name> --json -- "<command>"` 执行；长任务设 `--timeout` 或 `--follow`；交互任务用 `send`+`wait`+`capture`。
5. 遇到错误按错误码处理：主机密钥变化立即停止；未知主机先征得用户确认；`SESSION_BUSY` 用 `--queue` 或等待。
6. 观察窗口默认已随 `--show` 打开且为全屏（`F11` 切换全屏/窗口模式）；需要重新弹出或聚焦已有会话时用 `rshell show -s <name>`。
7. 任务结束 `rshell kill -s <name> --json`，不要把用户会话或 daemon 一并破坏。

---

## 9. Skill 维护（面向 RShell 开发者）

- 本 skill 是 RShell 项目维护的权威 Agent 使用说明：仓库目录 `skills/rshell/`，包含本文件与 `references/cli-reference.md`（完整 CLI 命令、全部 `rshell api` 操作目录/参数/权限/示例）。安装器会递归复制整个 `skills/rshell/` 到用户选择的 Agent skills 目录（PI Agent、Claude Code 或自定义目录）下的 `rshell\`。
- 任何影响 Agent 使用方式的改动（CLI 命令/参数/帮助/输出/错误码/退出码、`rshell api` 操作或权限、观察窗口、认证与凭据、默认 TTL、安装路径、限制）都必须同步更新本文件、`references/cli-reference.md` 以及安装包打包/安装验证（`CLAUDE.md` 规则 5 强制要求检查）。
