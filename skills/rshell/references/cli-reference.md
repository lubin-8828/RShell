# RShell CLI 完整参考（命令 / API 操作目录 / 权限 / 示例）

本文是 `skills/rshell/SKILL.md` 的详细附录，面向需要通过 `rshell.exe` 使用 RShell 全部能力的 Agent 与自动化脚本。

## 1. 帮助与自描述

```bash
rshell -help                 # 归一为 --help，总帮助
rshell -h
rshell help                  # 等价总帮助
rshell help new              # 查看 new 子命令帮助
rshell new --help
rshell new -help             # 子命令也支持 -help
rshell api --help            # 通用 API 入口帮助
rshell api config.profile.update -help
```

- 帮助输出到 stdout，退出码 0。
- `-help` 仅作为独立参数在解析前替换为 `--help`；`--` 之后的参数不替换（作为命令文本保留）。
- 帮助列出全部原生命令、通用 `api` 入口与常用示例；完整操作目录与参数见本文。

## 2. 全局选项与输出约定

| 选项 | 说明 |
| --- | --- |
| `--json` | stdout 仅输出一个完整 JSON 文档（结果或错误对象）；诊断/警告写 stderr。`api` 无论是否加 `--json` 都输出 JSON。 |
| `-s, --session <id\|name>` | 目标 Agent 会话；未给时回退环境变量 `RSHELL_SESSION`。 |
| `--verbose` | 连接/阶段诊断到 stderr（不含秘密）。 |
| `--quiet` | 抑制非错误的人类提示。 |
| `--timeout <dur>` | 时长：纯数字=秒，或 `ms|s|m|h|d`，如 `30s`、`2m`。 |

退出码：

- `0` 成功（`kill` 目标不存在也返回 0）。
- `1–255`：仅 `run` 的远端命令退出码（>255/负/信号按 255；精确值看 JSON `exit_code`）。
- `124`：`run` 等待超时（`status:"timeout"`，远端命令可能仍在运行）。
- `130`：CLI 被 Ctrl-C 中断。
- `255`：CLI/本地/daemon/IPC/认证/会话/参数错误（`wait` 超时也是 255 + `WAIT_TIMEOUT`）。

成功人类输出与 JSON 字段详见主 SKILL 文档；自动化优先 `--json`。

## 3. 原生命令速查

### 3.1 `rshell new`

```bash
rshell new [user@]host[:port] [options]
rshell new --local [--shell auto|powershell|cmd|wsl[:distro]] [--cwd <dir>] [options]
```

- 连接：`--host`/`--port`/`--user`（或位置参数）、`--name`、`--shell auto|bash|zsh|sh|ksh|powershell|cmd`、`--cols`/`--rows`（默认 120×30）。
- TTL：`--ttl <60s..7d>`；不传时使用 daemon 全局 `daemon.default_ttl_seconds`（默认 **600s / 10 分钟**）；CLI `--ttl 0` 报错（API 的 `ttl_seconds=0` 表示不限时）。
- 认证：`--auth <列表>`、`--key <path>`（可重复）、`--cert <path>`、`--agent`、`--agent-identity <id>`、`--password-stdin`/`RSHELL_PASSWORD_FILE`；`--key-passphrase-stdin`/`RSHELL_KEY_PASSPHRASE_FILE`；`--stdin-answers`。
- 代理/跳板：`--proxy <http|socks4|socks5>://host:port`、`--proxy-user`、`--proxy-password-env <VAR>`、`--proxy-password-stdin`、`--jump [user@]host[:port]`（最多 8 跳，可重复）。
- 主机密钥：默认 Strict；`--accept-new` 仅自动接受未知主机，密钥变化永远阻止。
- 观察窗口：`--show` 强制弹出并聚焦；`--no-show` 本次不弹；默认遵循 daemon 自动弹出/抑制规则。`--show` 与 `--no-show` 互斥。
- 本地模式：`--local` 与 SSH/代理/跳板参数互斥；`--cwd` 指定起始目录。
- 创建成功输出 JSON 含：`session_id`、`name`、`status`、`local`、`host`、`port`、`user`、`shell`、`cols`、`rows`、`ttl_seconds`、`created_at`。

### 3.2 `run` / `send` / `capture` / `wait` / `signal` / `resize`

```bash
rshell run -s <target> [--timeout 120s] [--queue] [--follow] [--show|--no-show] -- "<command>"
rshell send -s <target> [--text <text>] [--enter] [--stdin] [--key <name> ...] [--show|--no-show] [-- <text...>]
rshell capture -s <target> [--scope screen|scrollback|all] [--ansi] [--show|--no-show] [--json]
rshell wait -s <target> (--pattern <regex> [--include-current] | --idle <dur> | --run <run_id> | --exit) [--timeout 30s] [--show|--no-show] [--json]
rshell signal -s <target> <interrupt|eof|suspend|quit> [--show|--no-show] [--json]
rshell resize -s <target> --cols <1..1000> --rows <1..1000> [--json]
```

- `run`：同一会话同一时刻仅一个 run；不加 `--queue` 返回 `SESSION_BUSY`，加 `--queue` FIFO（上限 16）。`--follow` 输出 NDJSON（output 事件 + 最终 result/error）。
- `run` 参数：`--command-file <path>` 或 `--command-stdin` 可替代末尾命令参数。
- `send` 的 `--key` 可用值：`ctrl-c ctrl-d ctrl-z ctrl-\ ctrl-l ctrl-u ctrl-w tab esc enter backspace up down left right home end pageup pagedown`；与文本模式互斥。
- `wait` 四种模式互斥；`--pattern` 为 daemon 端 Rust regex（RE2 语义、≤4KiB）；等待期间 TTL 暂停。
- `capture` 默认去 ANSI；`--ansi` 保留 SGR；文本上限 4MiB，超限 `truncated:true`。
- `signal` 注入控制字节；`resize` 同时更新 PTY 与影子终端。

### 3.3 `list` / `status` / `show` / `kill` / `close`

```bash
rshell list [--json]
rshell status -s <target> [--json]
rshell show -s <target> [--json]
rshell kill -s <target> [--json]
rshell close -s <target> [--json]
```

- `list`/`status` 只可见 Agent 会话，不刷新 TTL；`show` 清除观察窗口抑制并拉起独立观察进程；`kill/close` 幂等（不存在返回 `{"killed":false,"reason":"not_found"}`，退出 0）。
- `status` 含 `ttl_seconds`、`idle_remaining_seconds`、`busy`、`current_run`、`cwd`、`prompt`、`shell_ready` 等。

### 3.4 `daemon` 与通用 `api`

```bash
rshell daemon status [--json]
rshell daemon start [--json]
rshell daemon stop [--json]

rshell api <op> [--params <json-object> | --params-file <path> | --params-stdin] [--json]
```

`api` 规则：

1. 参数必须是 JSON **对象**；三种来源互斥，省略时为 `{}`；非法 JSON/非对象在连接前返回 `INVALID_ARGUMENT`。
2. stdout 始终输出一个完整 JSON 结果（等价 `--json`；错误时 stderr 仍输出 `error[CODE]: message`）。
3. 不触发观察窗口、不订阅事件、不提供 `--stdin-answers`；遇到认证交互时 TTY 交互提示，非 TTY 返回 `AUTH_INTERACTIVE_REQUIRED`。
4. 秘密（密码/口令/secret）不要放进 `--params` 命令行，改用 `--params-file` 或 `--params-stdin`，用后清理文件。
5. 会话级操作按 owner 校验：CLI 仅可操作自己的 Agent 会话；CLI 不能访问 GUI 用户会话；`ui.*` 窗口/观察窗控制仍 GUI 专属。

## 4. 权限边界（daemon 强制）

| 能力族 | CLI | GUI 主窗口 | 说明 |
| --- | --- | --- | --- |
| `config.*`、`local.shells`、`keys.*`、`knownhosts.*`、`creds.*`、`quickcmd.*`、`highlight.*`、`trigger.*`、`lock.*`、`import.xshell` | 可（经 `rshell api`） | 可 | 同用户全局配置/管理；响应不含秘密；CLI 临时/Agent 会话不会自动写凭据库（显式 `creds.*` 除外）。 |
| `sftp.*` | 仅自有 Agent SSH 会话 | 仅自有用户 SSH 会话 | 所有会话级 SFTP op 必须传 `sessionId`（`sftp.list_local` 除外）；CLI 对 GUI 会话/非自有会话拒绝。 |
| `zmodem.accept/cancel` | 仅自有 Agent SSH 会话 | 仅自有用户 SSH 会话 | 必须匹配 `transfer_id`；提示/进度由事件呈现。 |
| `logs.session_toggle/status` | 自有 Agent 会话返回 `LOGGING_NOT_SUPPORTED` | 仅自有用户会话可实际写日志 | Agent 会话永不写日志（SRV-04）；CLI 不可访问用户会话日志。 |
| 会话控制 `session.input/send/signal/resize/set_ttl/set_encoding/clear_scrollback/capture/subscribe/run.*/wait.*/kill/close` | 仅自有 Agent 会话 | 仅自有用户会话（不支持 run/wait） | GUI 对 Agent 只能 observer 只读；CLI 看不到用户会话。 |
| `ui.*`、窗口拖拽/迁移、观察窗协议、`session.attach` | 拒绝（`ui.show_session` 除外） | 仅对应 GUI 连接 | 窗口/观察窗控制是 GUI 专属。 |
| 观察窗口连接（`client="observer"`） | — | — | 只读：除订阅/观察窗口事件上报外全部拒绝。 |

补充：`auth.answer`/`auth.cancel`/`hostkey.reply` 由发起认证的连接（GUI 或 CLI）调用；`hostkey.reply` 仅接受同一连接的回执。

## 5. API 操作目录

### 5.1 配置、凭据、known_hosts、密钥

| op | 参数（JSON 对象） | 说明/返回要点 |
| --- | --- | --- |
| `config.tree.get` | `{}` | `{folders, profiles}`（profile 已归一化，含 id/name/kind/folderId/...；不含任何秘密）。 |
| `config.folder.create` | `{name, parentId?}` | 创建文件夹，返回记录。 |
| `config.folder.update` | `{id, name?, parentId?}` | 更新名称/父级。 |
| `config.folder.delete` | `{id}` | 删除文件夹及其中 profile 并清理凭据（default 文件夹受保护）。 |
| `config.folder.move` | `{id, parentId?, sortOrder?}` | 移动/排序。 |
| `config.profile.create` | `{profile: {...}}` 或直接 profile 对象 | 返回含 `id` 的 profile；schema 见 §5.2 示例。 |
| `config.profile.update` | `{profile: {...}}`（必须含 `id`）或 `{id, ...}` | 先读取旧 profile 再发送完整对象最安全（嵌套对象为顶层替换）；返回更新后 profile；清理由旧/新引用差集产生的独占凭据。 |
| `config.profile.delete` | `{id}` | 删除并清理 `profile/<id>/` 与 `socks/<id>/` 凭据。 |
| `config.profile.duplicate` | `{id}` | 复制配置（保留 rootSwitchMethod/loginCommands 等非秘密字段；不复制密码/口令/root 密码引用）。 |
| `config.profile.move` | `{id, folderId?, sortOrder?}` | 移动/排序。 |
| `config.settings.get` | `{}` / `{key}` / `{keys:[...]}` | 返回 `{values:{...}}` 或 `{key,value}`；默认包含 `daemon.default_ttl_seconds`（600）、`local.shell`、`terminal.*`、`logging.*` 等。 |
| `config.settings.set` | `{key, value}` 或 `{values:{key:value,...}}` | 写入设置并广播 `config.changed`；值可为字符串/数字/布尔/对象/数组。要修改 Agent/CLI 默认 TTL：`{"key":"daemon.default_ttl_seconds","value":900}`（合法 60–604800）。 |
| `config.themes.list` | `{}` | `{themes:[...]}` |
| `config.themes.save` | `{id?, name, data}` | 保存自定义主题。 |
| `config.themes.delete` | `{id}` | 删除自定义主题。 |
| `config.keymap.get` / `config.keymap.set` | `{}` / `{keymap:{...}}` | 读取/写入按键映射（JSON 对象，≤64KiB）。 |
| `config.window_states.get` | `{}` 或 `{windowId}` | 列出全部/查询单窗口状态。 |
| `config.window_states.set` | `{windowId, state}` | 持久化窗口几何/布局状态。 |
| `local.shells` | `{}` | 本机可用 PowerShell/cmd/WSL 及发行版。 |
| `creds.list` | `{}` | 列出 RShell 管理凭据元数据（`{items:[...]}`；仅 ref/存在性/用户名，绝不含 secret）。 |
| `creds.set` | `{ref, secret, username?}` | 写入 Windows Credential Manager；secret 只出现在本次请求，响应/日志不回显。CLI/Agent 会话不会自动调用；显式管理时使用。 |
| `creds.delete` | `{ref}` | 幂等删除 CredMan 条目（不自动清 profile 引用；更新/删除 profile 时清理）。 |
| `knownhosts.list` | `{}` | 列出已知主机条目（含 host_display/指纹/公钥/来源）。 |
| `knownhosts.delete` | `{host_key, key_type, public_key}` | 按完整键删除一条 known_hosts 记录；立即生效于新连接。 |
| `knownhosts.import` | `{path?}` | 导入 OpenSSH known_hosts 文件（缺省 `%USERPROFILE%\.ssh\known_hosts`）。 |
| `knownhosts.export` | `{path}` | 导出为 OpenSSH known_hosts 格式。 |
| `keys.list` | `{}` | 返回密钥元数据列表（`{keys:[...]}`；永不含私钥/口令）。 |
| `keys.get` | `{key_id\|keyId\|id}` | 返回单个密钥元数据。 |
| `keys.generate` | `{name, algorithm:"ed25519"\|"rsa"\|"ecdsa"\|"rsa-2048"... , bits?, curve?, passphrase?}` | 生成并保存私钥到 `%LOCALAPPDATA%\RShell\keys\<id>.key`（ACL 仅当前用户）；返回 `{key:...}`。 |
| `keys.import` | `{path, passphrase?, new_passphrase?}` | 导入 OpenSSH/PEM/PPK v2/v3 私钥。 |
| `keys.export_public` | `{key_id, save_path?}` | 返回/可选写出 OpenSSH 公钥行。 |
| `keys.change_passphrase` | `{key_id, old_passphrase, new_passphrase?}` | 修改/移除私钥口令。 |
| `keys.rename` | `{key_id, name}` | 重命名密钥元数据。 |
| `keys.delete` | `{key_id}` | 删除密钥元数据/文件并清理 profile 独占口令凭据引用。 |

### 5.2 Profile 示例（SSH / 本地）

创建 SSH profile（引用已有凭据 ref 时先 `creds.set`；也可在 `rootSwitchMethod` 下引用 `rootPasswordCredentialRef`）：

```json
{
  "profile": {
    "name": "aliyun-fsp",
    "kind": "ssh",
    "folderId": null,
    "connection": {
      "host": "192.168.1.10",
      "port": 22,
      "user": "fsp",
      "shell": "auto",
      "initialCols": 120,
      "initialRows": 30,
      "initialEncoding": "utf-8",
      "termType": "xterm-256color",
      "connectTimeoutSecs": 15,
      "serverAliveIntervalSecs": 60,
      "loginCommands": ["echo LOGIN_OK", "pwd"]
    },
    "auth": {
      "methods": ["publickey", "agent", "password", "keyboard-interactive"],
      "passwordCredentialRef": "profile/<id>/password",
      "rootSwitchMethod": "sudo su",
      "rootPasswordCredentialRef": "profile/<id>/root-password"
    }
  }
}
```

- `auth.methods` 允许值：`publickey`、`cert`、`agent`、`password`、`keyboard-interactive`；`rootSwitchMethod` 仅 SSH 且 user 非 `root` 时有效，取值 `su` 或 `sudo su`。
- `rootPasswordCredentialRef` / `passwordCredentialRef` / `passphraseCredentialRef` 只存引用字符串；secret 由 `creds.set` 写入 CredMan（先 create profile 获取 id，再 `creds.set` 并 `config.profile.update` 写回 ref）。
- 本地 profile：`{"name":"Local","kind":"local","local":{"shell":"powershell"}}`（`local.shell` 为 `powershell|cmd|wsl`；`connection`/`auth` 不用于本地，`loginCommands` 仅 SSH 保存/执行）。

### 5.3 快捷命令、高亮、触发规则

| op | 参数 | 说明 |
| --- | --- | --- |
| `quickcmd.list` | `{}` | `{groups, commands}`。 |
| `quickcmd.group.create/.update/.delete/.reorder` | `{name, scope?, profileId?}` / `{id, name?, scope?, profileId?}` / `{id}` / `{ids:[...]}` | 分组 CRUD/排序。 |
| `quickcmd.command.create/.update/.delete/.reorder` | `{groupId, label, text, sendEnter?}` / `{id, ...}` / `{id}` / `{ids:[...]}` | 命令 CRUD/排序；`quickcmd.create/update/delete/reorder` 为兼容别名。 |
| `highlight.list` | `{}` | `{items:[...]}`。 |
| `highlight.create` | `{pattern, isRegex?, caseSensitive?, foreground?, background?, bold?, enabled?, name?}` | 校验正则/长度（≤512），返回创建的规则。 |
| `highlight.update/.delete/.reorder` | `{id, ...}` / `{id}` / `{ids:[...]}` | 更新/删除/排序。 |
| `highlight.match` | `{line, items?}` | 调试匹配，返回 `{matches:[{rule_id,start,end,foreground,background,bold}]}`。 |
| `trigger.list` | `{}` | `{items:[...]}`。 |
| `trigger.create` | `{pattern, isRegex?, caseSensitive?, name?, enabled?, oncePerSession?, cooldownMs?, actions?:{send:"", notify:false, sound:false}}` | 触发规则；发送类动作仅用户交互会话执行，Agent 会话永不发送；返回规则。 |
| `trigger.update/.delete/.reorder` | `{id, ...}` / `{id}` / `{ids:[...]}` | 更新/删除/排序。 |

### 5.4 工作区锁定

| op | 参数 | 说明 |
| --- | --- | --- |
| `lock.status` | `{}` | `{locked, has_master_password, auto_lock_minutes}`。 |
| `lock.set_password` | `{password}` | 设置主密码（≥8 字符、≤1024 字节，Argon2id 哈希保存；首次/更新均用此 op）。 |
| `lock.verify` | `{password}` | 校验主密码，成功 `{ok:true}`；失败返回 `AUTH_FAILED` 并计入退避（5 次/60s 限流）。 |
| `lock.remove_password` | `{password}` | 验证后移除主密码并关闭自动锁定。 |
| `lock.reset` | `{}` | 忘记主密码时清除哈希并解锁（不删除凭据/配置）。 |
| `lock.lock` | `{}` | 锁定所有 GUI 窗口（需已设置主密码）；会话/CLI 继续运行。 |
| `lock.unlock` | `{password}` | 校验并解锁（失败退避）。 |
| `lock.activity` | `{}` | GUI 用户活动心跳（刷新空闲自动锁定计时）。 |
| `lock.configure` | `{autoLockMinutes}` 或 `{auto_lock_minutes}` | 0 关闭；范围 0..=1440。 |

### 5.5 SFTP（仅自有 SSH 会话）

前置：会话须为当前 CLI 连接拥有的 Agent SSH 会话；`sessionId` 必填（`sftp.list_local` 除外）；GUI 主窗口同理只允许自己的用户 SSH 会话。

| op | 参数 | 说明 |
| --- | --- | --- |
| `sftp.open` | `{sessionId}` | 打开/复用 SFTP subsystem，返回 `{session_id, home, cwd, sep}`。 |
| `sftp.close` | `{sessionId}` | 关闭该会话 SFTP。 |
| `sftp.list_remote` | `{sessionId, path?}` | 列出远端目录（缺省当前 cwd），返回 `{path, parent, entries}`。 |
| `sftp.list_local` | `{path?}` | 列出本机目录（无需 sessionId）。 |
| `sftp.mkdir` | `{sessionId, path}` | 新建远端目录。 |
| `sftp.rename` | `{sessionId, oldPath, newPath}` | 重命名；目标已存在返回 `SFTP_CONFLICT`。 |
| `sftp.delete` | `{sessionId, path}` | 删除文件/递归删除目录。 |
| `sftp.chmod` | `{sessionId, path, mode}` | 修改权限（数字或八进制字符串）。 |
| `sftp.file.read` | `{sessionId, path}` | 读取远程文本（≤5MiB，返回编码/换行/mtime 等）。 |
| `sftp.file.save` | `{sessionId, path, content, encoding?, newline?, expectedMtime?}` | 保存远程文本（临时文件+rename，失败回退直写）。 |
| `sftp.transfer.start` | `{sessionId, direction:"upload"\|"download", localPath, remotePath, conflict?}` | 启动异步传输，返回 transfer 状态；用 list 查询进度。 |
| `sftp.transfer.list` | `{sessionId}` | 列出该会话传输任务。 |
| `sftp.transfer.cancel` | `{sessionId, transferId}` | 取消指定传输（必须属于该会话）。 |
| `sftp.transfer.cancel_all` | `{sessionId}` | 取消该会话全部传输。 |
| `sftp.transfer.clear_finished` | `{sessionId, keepFailed?}` | 清除该会话已完成/已取消记录（默认保留失败记录）。 |

### 5.6 日志与 Xshell 导入

| op | 参数 | 说明 |
| --- | --- | --- |
| `logs.session_toggle` | `{session_id, enabled?}` | GUI 仅自有用户会话可切换；CLI 对自有 Agent 会话返回 `LOGGING_NOT_SUPPORTED`；不可访问 GUI 用户会话。 |
| `logs.session_status` | `{session_id}` | 查询日志状态/路径；同上权限边界。 |
| `import.xshell` | `{paths:[...], targetFolderId?}` | 从目录/.xsh 批量导入（最多 5000 文件/单个 ≤2MiB，不导入密码）；返回导入报告。 |

### 5.7 会话级 API（供 `rshell api` 与调试）

原生 CLI 已封装常用流程；需要精细控制时也可调用：

- `session.create`：`{name?, ssh? | local? | profile_id?, cols?, rows?, ttl_seconds?, shell?, encoding?, show?}`。`profile_id` 使用已保存 profile（含 loginCommands、rootSwitchMethod 等，root 密码从 CredMan ref 解析）；未传 `ttl_seconds` 时 CLI/Agent 默认 `daemon.default_ttl_seconds`（默认 600），GUI 默认 0。`show:false` 可避免自动观察窗口。
- `session.list` / `session.status {session_id|name|target}`：仅返回/查询 CLI 可见 Agent 会话。
- `session.input` / `session.send`、`session.signal`、`session.resize`、`session.set_encoding`、`session.set_ttl {session_id, ttl_seconds}`、`session.clear_scrollback`、`session.capture`、`session.kill` / `session.close`。
- `run.exec` / `run.start` / `wait.run` / `wait.pattern` / `wait.idle` / `wait.exit`：参数与结果契约见 `docs/design/04`/`05`；日常使用原生 `rshell run/wait` 更简单。
- `zmodem.accept` / `zmodem.cancel`：见权限表；需 `transfer_id` 及对应 accept/cancel 参数。

## 6. 常用示例

```bash
# 帮助
rshell -help
rshell help new
rshell api -help

# 默认 TTL（Agent/CLI 600s）与全局调整
rshell new user@host --name dev --show --json
rshell api config.settings.get --params '{"key":"daemon.default_ttl_seconds"}' --json
rshell api config.settings.set --params '{"key":"daemon.default_ttl_seconds","value":900}' --json

# 查看配置/密钥/规则/锁状态（全部输出单 JSON）
rshell api config.tree.get --json
rshell api keys.list --json
rshell api quickcmd.list --json
rshell api lock.status --json

# 用 profile 创建 Agent 会话（推荐：凭据/root 切换/登录命令都在 profile 中）
rshell api session.create --params '{"profile_id":"<profile-id>","name":"prod","show":false}' --json
# 之后用原生命令操作：rshell run -s prod --json -- "id"

# 自有 Agent SSH 会话的 SFTP
rshell api sftp.open --params '{"sessionId":"<session-id>"}' --json
rshell api sftp.list_remote --params '{"sessionId":"<session-id>","path":"/"}' --json

# 敏感参数不要放命令行：写入临时 JSON 文件后读取并在用后删除
rshell api creds.set --params-file secret.json --json
```

## 7. 故障与边界

- `PERMISSION_DENIED`：越权调用（观察者、CLI 访问 GUI 用户会话的能力、GUI 访问 Agent 会话写操作、非自有 SFTP）、或 `ui.*` 由 CLI 调用。
- `SESSION_NOT_FOUND`：CLI 访问 GUI 用户会话或已销毁/不存在的会话（CLI 视角下统一不存在，不泄漏信息）。
- `LOGGING_NOT_SUPPORTED`：对 Agent/CLI 会话调用日志记录（SRV-04）。
- `INVALID_ARGUMENT`：参数缺失/非 JSON 对象/互斥参数/非法值；不会连接 daemon。
- `AUTH_INTERACTIVE_REQUIRED`：`api` 非 TTY 下触发认证提示；SSH 建连请优先用 `rshell new`（支持 `--stdin-answers`）或配置已保存凭据。
- `GUI_UNAVAILABLE`：`rshell show` 无法拉起图形观察窗口；会话本身仍可继续通过 CLI 操作。
- 任何 API 操作均不写敏感值到日志/响应；输出仍会完整出现在 stdout，不要在共享日志中原样保存含敏感字段的 API 结果。
