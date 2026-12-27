# 10 密钥管理、凭据存储、known_hosts 管理与工作区锁定

> 父文档：[DESIGN.md](../../DESIGN.md)
> 覆盖需求：KEY-01、KEY-02、KEY-03、TOOL-06；支撑 AUTH-03（密钥导入/口令）、AUTH-08（主机密钥管理）、AUTH-09（凭据与安全）、AUTH-10（root 密码凭据绑定/清理）、SRV-05、NFR-03、CLI-15（密钥/凭据/known_hosts 管理能力对等）。
> 相关文档：[02 IPC 协议与安全](./02-ipc-protocol-and-security.md)、[03 SSH 传输与认证](./03-ssh-transport-auth-hostkeys.md)、[08 GUI 主窗口](./08-gui-shell-and-profiles.md)、[12 非功能/打包/测试](./12-packaging-nfr-testing.md)

---

## 10.1 存储分层与密钥材料边界

| 数据 | 存放位置 | 是否含秘密 | 说明 |
| --- | --- | --- | --- |
| SQLite 配置库 `%LOCALAPPDATA%\RShell\config.db` | 会话配置、密钥元数据、known_hosts、主题、设置、**主密码 Argon2id 哈希** | 否（仅哈希/引用） | 不存密码、私钥内容、私钥口令；WAL 模式 |
| Windows 凭据管理器（Credential Manager，`CRED_TYPE_GENERIC`） | 会话绑定的登录密码/私钥口令 | 是（OS 加密，按 Windows 用户隔离） | daemon 通过 `windows` crate `CredWriteW/CredReadW/CredDeleteW` 读写；Webview 永不读回明文 |
| 密钥库 `%LOCALAPPDATA%\RShell\keys\<key_id>.key` | 生成的/导入的私钥（OpenSSH 私钥格式；有口令则加密） | 是（可能被口令加密） | 文件权限仅当前用户；**永不经 IPC/UI 返回私钥内容** |
| 日志/错误信息 | `%LOCALAPPDATA%\RShell\logs\` / IPC 响应 | 否 | 密码、口令、密钥、答案、cookie、token 一律脱敏（02 第 2.8 节） |

- 全部数据位于当前 Windows 用户目录且不要求管理员权限；`%LOCALAPPDATA%\RShell` 目录 ACL 仅当前用户（继承自用户配置目录，daemon 初始化时校验/收紧，禁止其他用户/Everyone 访问）；`config.db` 不保存任何可直接使用的秘密。
- `Secret` 在 Rust 侧使用 `zeroize::Zeroizing<String>`/`Zeroizing<Vec<u8>>` 包裹，使用后清零；Webview 内存中的输入框值在提交后立即清空，不在 Redux/持久化状态中保存。
- 凭据引用 `CredentialRef` 为 daemon 内部命名空间的固定格式（不是任意字符串）：
  - `profile/<profile_id>/password` — 会话登录密码（仅 password 认证与用户显式勾选的“记住口令”会保存；keyboard-interactive 每轮提示现场输入，不持久化，见 10.3）。
  - `profile/<profile_id>/key-passphrase` — 会话绑定私钥的口令。
  - `profile/<profile_id>/root-password` — 非 root 会话自动切换 root 时的 root 密码（仅当配置了 `rootSwitchMethod` 且用户输入时保存；可选手动输入，缺失时回退为终端手动输入）。
  - 凭据目标名（Credential Manager `TargetName`）：`RShell/<ref>`（如 `RShell/profile/<uuid>/password`），`UserName` 存会话/规则名（非秘密）。

---

## 10.2 密钥管理（KEY-01）

### 10.2.1 密钥元数据与文件

```sql
CREATE TABLE ssh_keys (
  id TEXT PRIMARY KEY,              -- UUID
  name TEXT NOT NULL,               -- 用户可改的显示名；默认 "<算法> <创建日期>"
  algorithm TEXT NOT NULL,          -- "ssh-ed25519" | "ecdsa-sha2-nistp256" | "ecdsa-sha2-nistp384" | "ecdsa-sha2-nistp521" | "ssh-rsa"
  bits INTEGER NOT NULL,            -- 0(ed25519) / 256/384/521 / 2048/3072/4096
  public_key TEXT NOT NULL,         -- OpenSSH 公钥行（type base64 comment）
  fingerprint_sha256 TEXT NOT NULL, -- "SHA256:<base64 无 padding>"
  private_key_path TEXT NOT NULL,   -- keys/<id>.key
  has_passphrase INTEGER NOT NULL,  -- 私钥文件是否加密
  created_at INTEGER NOT NULL
);
```

- 密钥库目录 `keys/` 权限仅当前用户；文件写入使用创建时限制 ACL 的方式（先在同目录创建临时文件写完后原子改名，临时文件权限同样受限）；`private_key_path` 不接受 GUI 提供，只由 daemon 生成。
- GUI 密钥管理器（工具 > 密钥管理器）：列表显示名称、算法/位数、指纹 SHA256（可复制）、是否设置口令（锁图标）、创建时间；右键/工具栏操作：生成、导入、查看/复制/导出公钥、修改口令、重命名、删除；空态说明与生成按钮。所有私钥操作都在 daemon 内完成，UI 只看到公钥与元数据。
- 任何操作返回的错误不包含私钥内容/口令；私钥解析失败只返回错误码（`KEY_UNSUPPORTED_FORMAT`、`KEY_PASSPHRASE_INVALID`、`KEY_PARSE_ERROR` 等）。

### 10.2.2 生成（`keys.generate`）

- 支持算法与规格（KEY-01 全量）：
  - Ed25519：`ssh-ed25519`（密钥长度 256 bit 显示）。
  - ECDSA：`nistp256` / `nistp384` / `nistp521` 三种曲线，OpenSSH 算法名对应 `ecdsa-sha2-nistp256/384/521`。
  - RSA：2048 / 3072 / 4096（默认 3072；UI 下拉选择）。
- 交互：生成对话框：名称（可选）、算法（Ed25519 默认 / ECDSA 曲线 / RSA 位数）、口令 + 确认口令（可留空=不加密，UI 明确警示“未设置口令的私钥以明文形式保存在本机密钥库中”；留空需再次确认）。提交调用 `keys.generate { name?, algorithm, bits?, passphrase? }`。
- 实现：在 `spawn_blocking` 中生成密钥（RSA 4096 可达秒级，UI 显示进度禁用按钮，不阻塞 daemon 事件循环）；用 `ssh-key` 编码为 OpenSSH 私钥格式（`BEGIN OPENSSH PRIVATE KEY`），有口令时使用 bcrypt KDF 加密（`ssh-key` 的加密编码能力；口令不足 1 字符即视为无口令；口令长度上限 1024 字节防止滥用）；公钥编码为 OpenSSH 公钥字符串；计算 SHA256 指纹；原子写私钥文件（仅当前用户可读）→ 插入 `ssh_keys` → 返回元数据（含公钥）。失败时清理临时文件/不插入半成品。
- 生成完成后可复制/导出公钥（10.2.4）。

### 10.2.3 导入（`keys.import`）

- 入口：文件选择对话框（Tauri dialog 返回路径）选择私钥文件；支持格式（与 AUTH-03 一致）：
  - OpenSSH 新格式私钥（`BEGIN OPENSSH PRIVATE KEY`，含 bcrypt 加密或未加密）；
  - OpenSSH 旧 PEM（RSA PKCS#1、DSA 不支持、EC SEC1、PKCS#8）；
  - PuTTY PPK v2（HMAC-SHA1）与 v3（Argon2id/HMAC-SHA256/SHA-1，AES-256-CBC），解析实现见 03 文档。
- 流程：daemon 读取文件（上限 256 KiB，防滥用）→ 检测格式 → 若加密则返回/要求口令（`keys.import` 首次不带口令失败返回 `KEY_PASSPHRASE_REQUIRED`；GUI 弹口令框后带 `passphrase` 重试）→ 解密并校验完整性与公钥推导 → 可选新口令：导入对话框提供“为新密钥库副本设置口令”（留空=沿用原口令/原未加密状态，设新口令=重新加密）→ 标准化为 OpenSSH 格式写入 `keys/<uuid>.key` → 插入元数据 → 返回元数据；原文件不改动、不复制到日志。
- 同名密钥可重复导入生成新记录；格式不支持/损坏/口令错误给出明确错误；PPK v1 不支持（明确报错）。
- 导入不自动绑定任何会话；用户可在会话属性中选中该密钥。

### 10.2.4 公钥查看/导出、修改口令、删除

- **查看/导出**：`keys.export_public { key_id, save_path? }` 返回 OpenSSH 公钥单行（`<type> <base64> <comment>`，comment 用密钥名或空）；GUI 显示只读文本，支持复制，以及通过保存对话框选择路径（默认文件名 `<name>.pub`）并传给 daemon 写出文件，前端不获得任意文件写权限。输出可直接粘贴到 `authorized_keys`。
- **修改口令**：`keys.change_passphrase { key_id, old_passphrase, new_passphrase? }`：验证旧口令→解密→按新口令重加密（`new_passphrase` 为空=去除口令，需 UI 确认并警示）→ 原子替换私钥文件（写临时文件+Replace/rename，保留权限）→ 更新 `has_passphrase`；失败保持原文件不变。修改口令不自动更新已绑定该密钥的会话口令凭据（用户需在会话属性更新保存的私钥口令，或下次连接提示输入）。
- **重命名**：`keys.rename { key_id, name }` 更新元数据。
- **删除**：`keys.delete { key_id }`：确认对话框展示“被 N 个会话配置引用”；确认后删除元数据与私钥文件，并对所有 `key_id == 被删密钥` 的 profile 删除其 `profile/<id>/key-passphrase` 凭据、保留 `key_id` 引用；删除后引用该密钥的会话配置连接返回 `KEY_NOT_FOUND`，编辑时提示选择新密钥。

### 10.2.5 密钥在认证中的使用

- 连接时 daemon 通过 `KeyRef` 读取 `ssh_keys` 记录与私钥文件；未加密直接加载；已加密先从已绑定凭据 ref 取口令（`CredentialRef`，若有），否则按场景提示（GUI 弹口令框，CLI 见 05 文档）；口令错误最多重试 1 次后返回 `KEY_PASSPHRASE_INVALID`，不反复尝试。
- 口令在认证完成后清零；私钥不缓存长期明文，每次连接从文件解密加载；ssh-agent 认证按 AUTH-04 与 03 实现（RShell 不内置签名代理）。`parse_private_key` 在阻塞线程执行（RSA/加密解析可能耗时）。

---

## 10.3 凭据管理器与凭据绑定（KEY-03 / AUTH-09）

### 10.3.1 Windows Credential Manager 封装

- `CredStore` trait：`set(ref, username, secret)` / `get(ref) -> Option<Zeroizing<String>>` / `delete(ref)` / `exists(ref)`；生产实现 `WindowsCredStore`（`CredWriteW/CredReadW/CredDeleteW`，`CRED_TYPE_GENERIC`，`CRED_PERSIST_LOCAL_MACHINE`，目标名 `RShell/<ref>`）。测试用内存实现。
- 限制：secret 以 UTF-8 字节存入 CredentialBlob；长度上限 2560 字节（Windows 限制 `CRED_MAX_CREDENTIAL_BLOB_SIZE = 5*512`），超限返回 `CREDENTIAL_TOO_LARGE`（密码通常不会接近）；CredRead 失败（不存在）映射 `None`，其他 OS 错误映射 `CREDENTIAL_ERROR`（消息不含秘密，仅可读简述）。
- 删除：`CredDeleteW` 不存在视为幂等成功；不删除其他应用/其他用户的凭据；目标名带 RShell 前缀避免冲突。

### 10.3.2 会话配置绑定（KEY-03）

- `SessionProfile` 字段（08 文档）：`auth`（03 文档 `AuthConfig`）中引用 `password_credential_ref: Option<CredentialRef>`、`key_passphrase_credential_ref: Option<CredentialRef>`、`rootSwitchMethod: Option<"su" | "sudo su">`、`rootPasswordCredentialRef: Option<CredentialRef>`；**SQLite 中只保存引用字符串与切换方式，不保存密文/明文**（凭据密文由操作系统 CredMan 管理）。`rootSwitchMethod` 仅对非 root 用户名有效；`rootPasswordCredentialRef` 仅允许指向当前 profile 的 `profile/<id>/root-password`。
- 会话属性“认证”页签 UI：
  - 密码认证：密码输入框 + 复选框“保存密码（Windows 凭据管理器）”；已保存时显示“已保存密码（不显示）+ 更新密码 + 清除已保存密码”；更新密码弹输入框（不预填旧密码），提交 `creds.set { ref, secret, username? }` 并更新 profile 的 `passwordCredentialRef`；清除确认后 `creds.delete { ref }` 并清除 profile 引用。保存密码行为仅在用户勾选时发生；未勾选/快速连接默认不保存密码。
  - 公钥认证：从密钥库选择密钥（`ssh_keys`，下拉显示名称+指纹）；GUI 密钥选择以密钥库为主，导入按钮快捷跳转；外部私钥需先导入（KEY-01），profile 不保存外部私钥路径。口令选项：不保存/保存私钥口令（`creds.set` ref=`profile/<id>/key-passphrase`，设 `keyPassphraseCredentialRef`）；清除同理。
  - keyboard-interactive：答案不持久化，始终当次输入；仅 password 认证与私钥口令支持保存（满足 KEY-03 要求）。
  - root 切换：仅 SSH 且用户名非 `root` 时显示“切换 root 方式”（可选 `su`/`sudo su`，可清空）与“root 密码”输入框（可选，留空保持；仅在选择切换方式时可填）。输入 root 密码时先写 `creds.set { ref: "profile/<id>/root-password", secret }` 再将 `auth.rootPasswordCredentialRef` 写回 profile；输入框只写不读，不显示已存密文。清空切换方式或将用户名改为 root 时，profile 不再引用该凭据，`config.profile.update` 通过旧/新引用差集清理对应 CredMan 条目；删除 profile 时清理全部 `profile/<id>/` 凭据；复制 profile 不复制 root 密码引用。
- 认证时解析：若 profile 绑定 ref → daemon 从 `CredStore.get(ref)` 取秘密；若返回 `None`（凭据被删除/被系统清理）→ 不静默失败：GUI 连接流程发 `auth.prompt`（kind 密码/口令）让用户输入并提示“已保存的凭据不存在，请重新输入”（`details.credential_missing: true`）；用户可选择重新保存（写回同一 ref）或仅本次使用。root 密码引用在建立连接解析 profile 时读取；若未配置或凭据缺失则解析为 `None`，会话进入 root 切换等待后由用户在终端手动输入，不阻断连接。CLI 会话使用命令行密码来源（05 文档），CLI 创建的临时/Agent 会话（`kind: "agent"`）**永不写入** Credential Manager，即使会话配置来自模板/复用 profile 也不保存新凭据（CLI 无凭据持久化要求；仅读取 profile 已绑定的 ref 可用于连接，但不新增/修改）。
- 快速连接（GUI 未保存会话）：输入密码默认不保存；勾选“保存密码”需先保存为会话配置（提示保存为会话），否则只用于本次连接；不创建孤立凭据条目。
- 凭据操作（GUI 主窗口与 CLI 均可经自身角色调用；目标 profile/rule 须存在；CLI 经 `rshell api` 显式调用 `creds.*`，同用户权限，CLI 临时/Agent 会话仍不自动写凭据库；响应脱敏、secret 不入日志）：

| op | 请求 | 返回 | 说明 |
| --- | --- | --- | --- |
| `creds.set` | `ref`, `secret`, `username?` | `{ ref, exists: true }` | 写入/覆盖 Credential Manager；daemon 校验 ref 前缀与关联实体；处理器标记 `#[redact]`（secret 入日志禁止）；回包不含 secret |
| `creds.delete` | `ref` | `{ ref, exists: false }` | 删除；幂等；删除后 profile 引用保留，下次连接提示重新输入；UI 清除按钮同时发 `creds.delete` + profile 更新清引用 |
| `creds.list` | `refs?` | `[{ ref, exists, username? }]` | 只返回存在性与用户名，绝不返回秘密；用于密钥管理器/请求绑定状态展示 |
| `creds.test` | 不需要 | — | 不提供测试接口（防止在线猜测/滥用）；连接时自然验证 |

- **绝不**把凭据写入 SQLite、会话临时文件、日志、错误详情、崩溃报告；`secret` 只在 daemon 内存认证期间存活（`Zeroizing`），IPC 帧读取缓冲在解析后清零尽力而为。root 密码从 CredMan 读出后以 `Zeroizing<String>` 持有，自动发送一次后立即释放清零；自动发送不进入终端回显、广播、日志或 `run` 捕获；切换失败提示与错误详情不含密码。

- 测试：CredStore 内存实现单元测试（set/get/delete/长度上限/ref 校验）；Windows 集成手工/自动测试验证 Credential Manager 条目出现、值正确、删除；profile JSON/SQLite 检查不含明文密码/密文；绑定连接可自动登录（GUI）；删除凭据后连接触发密码提示与 `credential_missing` 标记；CLI 临时会话不产生凭据条目。

---

## 10.4 known_hosts 管理（KEY-02）

### 10.4.1 数据表

```sql
CREATE TABLE known_hosts (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  host_key TEXT NOT NULL,            -- 归一化身份：'host' 或 '[host]:port'；hashed 条目保存原 '|1|...' 模式串
  host_display TEXT NOT NULL,        -- GUI 展示：明文 host/[host]:port 或 "(hashed)"（原模式也可放 known_hosts_line）
  key_type TEXT NOT NULL,            -- ssh-ed25519 / ecdsa-sha2-* / rsa-sha2-* / ssh-rsa
  public_key TEXT NOT NULL,          -- base64 密钥 blob
  fingerprint_sha256 TEXT NOT NULL,  -- SHA256:<base64 无 padding>
  known_hosts_line TEXT NOT NULL,    -- 归一化 OpenSSH 行（含 hashed 模式/@revoked 标记；用于导出）
  marker TEXT CHECK(marker IN ('revoked') OR marker IS NULL),
  source TEXT NOT NULL CHECK(source IN ('gui_confirm','cli_accept_new','import')),
  added_at INTEGER NOT NULL,         -- Unix 秒
  UNIQUE(host_key, key_type, public_key)
);
CREATE INDEX idx_known_hosts_host_key ON known_hosts(host_key);
```

- 该表为 known_hosts 的**唯一权威存储**（03 文档 3.3.2：确认后同一 SQLite 事务写入 `(host_key, key_type, known_hosts_line, added_at, source)`；本文在其上补充公钥、指纹、标记列）；不读写用户 `~/.ssh/known_hosts`（导入/导出是显式文件操作，符合不污染用户 OpenSSH 配置；daemon 默认路径不自动同步）。
- 匹配语义完全遵循 03 文档 3.3.2：`host_key` 明文匹配/通配符模式（逗号分隔、`*`/`?`、否定 `!`、大小写不敏感）或 hashed 条目用 OpenSSH HMAC-SHA1 校验；`@revoked` 条目在匹配时优先：若服务器呈现的密钥匹配任一 revoked 条目 → 直接拒绝 `HOST_KEY_REVOKED`（不因其他条目匹配而通过）；导入的 `@cert-authority` 行不支持，跳过并在导入报告中列为 skipped（原因 unsupported）；通配符模式保存为 `host_key` 模式串（如 `*.example.com`），匹配按 OpenSSH 主机模式规则。
- 变更判定/写入事务/严格策略与 03 一致；写入失败（SQLite 只读/磁盘满）返回 `CONFIG_ERROR` 并中止连接；确认写入的 source 区分 `gui_confirm`（GUI 确认）与 `cli_accept_new`（CLI `--accept-new`）；导入的 source=`import`。

### 10.4.2 管理界面（KEY-02）

- 入口：工具 > 主机密钥管理器（设置页亦有入口）；表格列：主机（明文或 `(hashed)` 提示）、端口（hashed 无法显示时显示 “-” 或解析自 `[host]:port` 括号内容；hashed 不解析）、密钥类型、指纹 SHA256（可复制/看清）、来源（GUI 确认/CLI 自动接受/导入）、添加时间、标记（revoked）；支持按主机/指纹/类型搜索、排序（添加时间/主机）、多选删除。
- 删除：选中条目 → 确认对话框（说明“删除后下次连接该主机会重新按未知主机处理”）；`knownhosts.delete { ids }`（事务删除；删除是解决 HOST_KEY_CHANGED 的唯一 GUI 途径，03 文档）；结果返回删除条数；实时生效：daemon 每次校验读取 SQLite/缓存失效（写入/删除后刷新缓存；新连接立即读取新表，活动连接不受影响）。
- 导入：按钮“导入 known_hosts” → 文件对话框（默认目录 `%USERPROFILE%\.ssh\known_hosts`，文件名 known_hosts，可指定其他文件）→ `knownhosts.import { path? }`（path 为空用默认路径）：
  - daemon 读取文件（上限 8 MiB），逐行解析：去空行/注释（`#`）；处理 `@revoked` 前缀与 `@cert-authority`（跳过并报告）；主机字段支持逗号分隔普通/通配符/否定/`[host]:port`/hashed `|1|salt|hash`；密钥类型 + base64 公钥用 `ssh-key` 解析校验；计算 SHA256 指纹；`known_hosts_line` 重构/保留原行（保留原行可保证 hashed 导出原样；对非 hashed 行规范化空白）。
  - 去重：`UNIQUE(host_key, key_type, public_key)` 冲突则跳过（计 duplicate）；同一主机不同密钥允许并存（OpenSSH 语义）；`@revoked` 标记保存。
  - 返回 `{ imported, skipped_duplicates, skipped_unsupported, failed: [{line, reason}], total_lines }`，GUI 显示结果摘要与失败详情（行号+原因）；解析错误不中断整批，整文件不可读（不存在/无权限）返回 `FILE_IO_ERROR`。
- 导出：按钮“导出 known_hosts” → 保存对话框选路径 → `knownhosts.export { path }`：按 OpenSSH known_hosts 格式逐行写出（非 revoked 与 revoked 分别带/不带 `@revoked ` 前缀；`known_hosts_line` 原样保留主机模式/哈希与 `[host]:port`；条目按添加顺序/主机排序稳定；末尾换行）；写出前写临时文件再原子替换目标文件（失败报 `FILE_IO_ERROR`，不破坏原文件）；返回 `{ exported, path }`；导出的文件可被标准 `ssh` 读取。
- 将来自定义端口/通配符导入的显示：`host_display` 取原主机模式文本（hashed 显示 “(hashed)”，tooltip 显示原 `|1|...` 串可复制）；不解析 hashed 反推主机。
- 测试：导入示例文件（明文、`[host]:2222`、通配符、hashed、`@revoked`、`@cert-authority` 跳过、重复行跳过、坏行报告行号）；导出后用 `ssh-keygen -F`/`ssh-keyscan`? 验证格式；GUI 删除后 HOST_KEY_CHANGED 场景可重新确认；hashed 条目匹配正确主机/拒绝错误主机；revoked 拒绝；删除立即影响新连接；与 03 单元测试共享解析/匹配用例。

---

## 10.5 工具操作清单（knownhosts.* / keys.* / creds.* / lock.*）

> `knownhosts.*` / `keys.*` / `creds.*` / `lock.*` 均可由 GUI 主窗口与 CLI（经 `rshell api`）调用（同用户授权；观察者连接仍拒绝）；请求处理器对敏感参数 `#[redact]`；响应不含秘密；`knownhosts.*` 在 03 文档 3.3.3 明确引用本节。CLI 临时/Agent 会话不自动持久化凭据，但可通过显式 `creds.set/delete` 管理凭据库。

| op | 请求参数 | 返回 | 说明 |
| --- | --- | --- | --- |
| `knownhosts.list` | `{ query?, marker? }` | `{ entries: [{ id, host_key, host_display, key_type, fingerprint_sha256, public_key, source, marker, added_at }] }` | 查询全部/过滤；不含私钥；hashed 原串可提供用于复制 |
| `knownhosts.delete` | `{ ids: number[] }` | `{ deleted: number }` | 事务批量删除，立即生效；不存在 id 忽略 |
| `knownhosts.import` | `{ path? }` | `{ imported, skipped_duplicates, skipped_unsupported, failed, total_lines }` | path 为空默认 `%USERPROFILE%\.ssh\known_hosts`；只读选择文件 |
| `knownhosts.export` | `{ path }` | `{ exported, path }` | OpenSSH 格式写出，path 来自 GUI 保存对话框 |
| `keys.list` | `{}` | `{ keys: [{ id, name, algorithm, bits, public_key, fingerprint_sha256, has_passphrase, created_at }] }` | 永不含私钥/口令 |
| `keys.generate` | `{ name?, algorithm, bits?, passphrase? }` | `{ key: KeyMeta }` | 算法/位数校验见 10.2.2；阻塞生成用 spawn_blocking |
| `keys.import` | `{ path, passphrase?, new_passphrase? }` | `{ key: KeyMeta }` 或错误 `KEY_PASSPHRASE_REQUIRED`/`KEY_PASSPHRASE_INVALID` | 支持 OpenSSH/PEM/PPK v2/v3；源文件不改 |
| `keys.export_public` | `{ key_id, save_path? }` | `{ public_key }` | 返回 OpenSSH 公钥行；提供 save_path（来自对话框）时 daemon 原子写文件 |
| `keys.change_passphrase` | `{ key_id, old_passphrase, new_passphrase? }` | `{ key: KeyMeta }` | 旧口令验证；新口令空=去加密需 UI 确认；失败不改文件 |
| `keys.rename` | `{ key_id, name }` | `{ key: KeyMeta }` | 元数据更新 |
| `keys.delete` | `{ key_id }` | `{ deleted: true, affected_profiles? }` | 确认由 GUI 完成；删除元数据/私钥/绑定 profile 的已保存口令，保留引用并在连接时报 KEY_NOT_FOUND |
| `creds.list` | `{ refs?: string[] }` | `{ entries: [{ ref, exists, username? }] }` | 仅元数据，无秘密；refs 省略则列出已知 RShell 管理凭据 |
| `creds.set` | `{ ref, secret, username? }` | `{ ref, exists: true }` | 校验 ref 格式及其关联 profile/rule 存在；secret 只写 CredMan |
| `creds.delete` | `{ ref }` | `{ ref, exists: false }` | 幂等；不清 profile 引用（由 profile 更新另行清除） |
| `lock.status` | `{}` | `{ locked, has_master_password, auto_lock_minutes }` | GUI 任意连接可查询；仅本机 GUI |
| `lock.lock` | `{}` | `{ locked: true }` | 一键锁定所有 GUI 窗口；已锁定幂等 |
| `lock.verify` | `{ password }` | `{ ok: boolean, locked: boolean }` | 解锁校验；失败递增延迟；成功后所有 GUI 广播 `lock.state` |
| `lock.set_password` | `{ old_password?, new_password }` | `{ has_master_password: true }` | 首次设置无需旧密码；修改需校验旧密码；新密码规则见 10.6.1 |
| `lock.remove_password` | `{ password }` | `{ has_master_password: false }` | 校验后移除主密码（并关闭自动锁定） |
| `lock.reset` | `{}` | `{ has_master_password: false, locked: false }` | 忘记主密码时清除哈希并解锁（10.6.5），无需旧密码 |
| `lock.activity` | `{}` | `{}` | GUI 用户活动心跳（节流 ≥5s 一次），刷新空闲计时；不用于日志 |
| `lock.configure` | `{ auto_lock_minutes }` | `{ auto_lock_minutes }` | 0=关闭，范围 0..=1440；可要求已设置主密码才能 >0（无主密码自动锁定无效，返回校验错误） |

- 事件：`lock.state { locked, has_master_password, auto_lock_minutes }` 广播给所有已连接 GUI（含观察窗口）；GUI 收到 `locked: true` 时立即覆盖不透明锁屏；`false` 时关闭锁屏恢复界面。CLI 连接忽略/不发送锁事件；锁不阻止 CLI 操作（10.6.4）。
- 权限：`creds.set/delete` 的 ref 必须指向已存在 profile 或 rule；GUI 主窗口与 CLI 均可调用 `keys.*`/`knownhosts.*`/`creds.*`/`lock.*`（观察者连接拒绝；CLI 不可访问 GUI 用户会话；`lock.*` 返回状态不阻止 CLI/Agent 会话）；`lock.verify` 由 daemon 校验而不是前端缓存哈希；`lock.reset` 允许未认证调用（设计使然，见 10.6.5 安全声明）。

---

## 10.6 工作区锁定（TOOL-06）

### 10.6.1 主密码设置与存储

- 设置入口：设置 > 安全：显示主密码状态；“设置主密码”（新密码 + 确认）、“修改主密码”（旧密码 + 新密码 + 确认）、“移除主密码”（验证当前密码）；操作通过 `lock.set_password`/`lock.remove_password` 完成。
- 口令策略：最小 8 个字符（Unicode 字符计数），拒绝全为相同字符；上限 1024 字节；界面显示强度提示但不强制复杂度类别。空密码不允许。
- 哈希：`argon2` crate（Argon2id v19），参数：内存 64 MiB（65536 KiB）、迭代 3、并行度 1、盐 16 字节 CSPRNG、输出 32 字节；输出 PHC 字符串（`$argon2id$v=19$m=65536,t=3,p=1$<salt>$<hash>`）保存于 SQLite `settings` 表 `security.master_password_hash`。验证用 `PasswordHash::verify_password`（常数时间比较）；哈希/验证在阻塞线程池中执行避免阻塞事件循环；口令使用 `Zeroizing<String>` 不落日志。
- 仅在用户设置主密码后 `has_master_password=true`；未设置主密码时 `lock.lock` 返回 `LOCK_NO_MASTER_PASSWORD`，GUI 引导先设置主密码；自动锁定同样要求已设置主密码。
- 设置/修改/移除后广播 `lock.state`（has_master_password 更新）；设置主密码不会锁定。

### 10.6.2 锁定与解锁交互

- 入口：主菜单“锁定工作区”、工具栏锁定按钮、系统托盘菜单“锁定工作区”；以及自动锁定触发。调用 `lock.lock`（daemon 置 `locked=true`，不持久化到 SQLite——daemon 重启无会话且锁状态清零；GUI 重启但 daemon 仍运行时保持锁定，新 GUI 连接首次调用 `lock.status` 显示锁屏）。
- 锁定行为（TOOL-06 + GUI/OBS 要求）：
  - daemon 向所有 GUI 连接（主窗口、观察窗口、多窗口）广播 `lock.state { locked: true }`；各 Webview 立即显示全屏不透明锁屏界面（z-index 最高，底层 `inert` 并设置 `aria-hidden`；锁屏仅显示纯色/背景图、可选当前时间与密码输入框，不显示会话列表或终端缩略）。锁定事件到达时各终端视图卸载并销毁本地 xterm 实例（不在 DOM/内存保留终端内容），仅渲染锁屏；解锁后重新挂载界面，用户会话通过 `session.attach`、观察页签通过 `observer.subscribe` 获取快照续流重建终端，daemon 中会话数据不丢。发布版禁用 devtools；测试验证快捷键/按钮不可操作、界面不残留终端内容。
  - 禁止创建/聚焦未加锁的内容：新开窗口（托盘/快捷键）初始化时查询 `lock.status`，锁定则直接显示锁屏；观察窗口弹出请求 `ui.command` 在锁定时不弹出或只显示锁屏（GUI 桥接层延迟显示直到解锁，避免泄露快照内容）；锁定时隐藏/不更新任务栏缩略图/标题为“RShell 已锁定”；隐藏终端动态标题（不泄露当前程序/路径）。
  - 快捷键：锁定后仅锁屏输入框可用；全局快捷键/菜单仅响应“解锁”；尝试终端快捷键/复制粘贴在主窗口不生效（底层 inert/卸载）。
- 解锁：锁屏输入主密码 → `lock.verify { password }`：
  - 成功：daemon 置 `locked=false`，清空失败计数/延迟，广播 `lock.state { locked:false }`；所有 GUI 关闭锁屏恢复界面（终端内容由 daemon 保持/快照恢复，锁定期间会话继续运行，shell 输出持续累积在影子终端/scrollback）。
  - 失败：返回 `ok:false`，不广播解锁；GUI 显示“密码错误”并清空输入；**失败节流**：daemon 记录连续失败次数，验证前需等待递增延迟（第 1 次失败后 250ms、第 2 次 500ms、第 3 次 1s、第 4 次 2s、之后 5s 上限；按 daemon 全局计数，解锁成功重置）；延迟由 daemon 在 `lock.verify` 中实际等待/拒绝（返回 `LOCK_RATE_LIMITED` 含剩余毫秒或直接阻塞异步响应），防暴力尝试；日志仅记录失败事件（不含密码）。
  - 其他 GUI 连接同样能解锁（任意 RShell 窗口输入正确密码解锁全部窗口，语义“一键解锁工作区”）；不需要指定主窗口。
- 锁定期间会话状态：所有用户会话、Agent 会话、SFTP 传输继续运行（锁只影响 GUI 展示与交互，不暂停会话引擎/TTL；用户会话 TTL 取决于 GUI 连接是否断开，锁定不改变）；锁定时抑制桌面通知与声音（触发规则事件仍产生并记入通知中心未读计数，但不弹出）；解锁后仅提示“锁定期间有 N 条通知”，不显示内容；触发规则的 send 动作继续执行。

### 10.6.3 空闲自动锁定

- 设置：`auto_lock_minutes`（0=关闭，默认 0；范围 0..=1440；要求已设置主密码，否则设置>0 返回 `LOCK_NO_MASTER_PASSWORD`）。用于设置 > 安全下拉/数字框；即时生效并持久化 SQLite settings `security.auto_lock_minutes`。
- 空闲计时（daemon 权威）：
  - GUI 前端在任一主窗口/观察窗口捕获用户输入活动（鼠标移动/点击、键盘、滚轮、触摸、复制/粘贴选择操作、菜单交互；终端输入包含键盘事件）节流后 ≥5 秒发一次 `lock.activity`；窗口获得/失去焦点也可算活动；仅 RShell 窗口内交互计数（不读取系统全局空闲；Windows 全局空闲非必须，文档说明范围为本应用内空闲）。
  - daemon 记录 `last_activity_at`（解锁成功时重置为当前时间）；后台 tick 每 5 秒检查：若 `!locked && auto_lock_minutes > 0 && now - last_activity_at >= minutes*60s` → 执行锁流程（同 `lock.lock` 广播 `lock.state`），记录日志“空闲自动锁定”。
  - GUI 活动事件不得让已锁定状态刷新计时（锁定后忽略 `lock.activity`，避免锁屏输入/鼠标导致无限不锁）；解锁后计时从解锁时刻重新开始。
  - daemon 重启/无 GUI 连接：`auto_lock_minutes` 计时器始终运行；若锁定且 GUI 重启，`lock.status` 保持锁定；若未锁定且无 GUI，达到空闲时间仍置 locked，下次 GUI 连接显示锁屏。CLI 不触发 activity、不被锁阻止。
- GUI 关闭所有窗口但托盘驻留：无窗口活动，超过设定时间同样自动锁定（合理：用户离开）；文档说明。
- 精度：tick 5s，实际自动锁定发生在空闲阈值后 ≤5 秒；单元/集成测试用注入时钟或可配置 tick 间隔（测试环境下缩短）验证。
- 设置变更 `lock.configure`：更新内存+SQLite；若减少分钟数使当前空闲已超阈值，下一次 tick 即锁定；广播 `lock.state`（auto_lock_minutes）；关闭时取消计时无需其他动作。

### 10.6.4 锁定与 Agent 会话的边界（TOOL-06 明确要求）

- **锁定不阻止 Agent 会话运行**：daemon 不因 `locked` 拒绝 CLI 连接或任何会话控制/执行类操作（`session.create`、`run.*`、`session.input`/`capture`/`wait`/`signal`/`resize`/`kill`、`rshell show` 等）——CLI 请求路径完全不受锁状态影响；Agent 会话继续执行、TTL 照常。
- CLI `rshell show`/`--show` 在锁定期间：daemon 正常处理 `ui.show_session` 并发送 `ui.command`，GUI 桥接层在锁定时不把观察页签内容显示到锁屏后（更新抑制状态/记录待显示目标，锁屏保持覆盖；解锁后可显示目标页签并聚焦；不自动解锁、不泄露内容）。CLI 命令本身仍成功返回表示请求已受理（或文档明确：show 请求成功但 UI 待解锁显示；不阻塞 CLI）。为避免语义差异，`rshell show` 在锁定时返回成功并在 GUI 解锁后展示（GUI 侧 `pendingObserverFocus`）。
- 观察窗口（若锁定前已打开）同样被 `lock.state` 覆盖锁屏，隐藏窗口标题/任务栏预览，并卸载本地 xterm 实例；锁定期间 Rust 后端继续从 daemon 读取事件但丢弃终端输出事件，不缓存到前端；解锁后前端重新调用 `observer.subscribe`（用户会话 `session.attach`）获取快照续流并重建终端。
- 锁定不是数据加密：不隐藏/不加密 %LOCALAPPDATA% 配置、凭据管理器中已保存凭据（Windows 账户保护）、日志（脱敏）和会话输出（daemon 内存）；其目标是防止他人在本机 RShell 界面上查看/操作。安全模型声明写入本文与帮助文档。
- 注意：锁定不阻止同一 Windows 用户通过 CLI（`rshell capture` 需要 CLI 连接与 Agent 会话 token）查看 Agent 会话内容——这是要求的（Agent 继续运行）；锁保护的是 GUI 界面内容（用户会话、观察窗口显示、配置等）。用户会话不暴露给 CLI（权限矩阵 02），所以锁定后 CLI 无法读取用户 SSH 会话；Agent 会话内容仍可被 CLI 访问（设计使然）。

### 10.6.5 忘记主密码重置

- 锁屏提供“忘记主密码？”链接 → 打开确认对话框，说明：“清除主密码将立即解锁所有窗口并关闭空闲自动锁定；**不会**删除保存的会话凭据/密钥/配置。主密码仅用于锁定界面，不加密本地数据。”；用户确认后 `lock.reset`：
  - daemon 删除 `security.master_password_hash`、置 `auto_lock_minutes = 0`、`locked=false`、重置失败计数/延迟；持久化；广播 `lock.state { locked:false, has_master_password:false, auto_lock_minutes:0 }`；所有 GUI 解锁恢复。
  - 无需提供旧密码（设计使然，满足 TOOL-06 要求；因此锁是防旁观/顺手操作而非防本机有账户权限的攻击者；与 10.6.4 安全声明一致）。提供重置操作审计日志（时间、动作，无秘密）。
- 重置后用户可重新设置主密码；已保存的凭据、密钥、known_hosts、会话配置全部保留。

---

## 10.7 凭据与安全通用约束（支撑 NFR-03 / AUTH-09）

- **IPC 与日志**：沿用 02 文档第 2.8 节：named pipe 仅当前用户可访问 + 首帧 token 认证；所有请求按角色/所有权鉴权；日志脱敏 `password`、`passphrase`、`secret`、`answer`、`text`、`cookie`、`token`、文件内容不记录；`keys.*`/`creds.*`/`lock.verify` 等敏感 handler 加 `#[redact]`；错误响应不回显秘密、不发 panic/堆栈/SQL。
- **本机文件**：`%LOCALAPPDATA%\RShell` 权限仅当前用户（目录创建后校验 DACL，禁止继承给其他用户；密钥文件额外仅当前用户读写）；SQLite 参数化查询（rusqlite），不拼接 SQL；导入文件大小限制（known_hosts 8MiB、私钥 256KiB、会话导入文件见 12）与逐行/逐字段上限，解析失败不 panic；路径由对话框选择/daemon 规范化校验，拒绝空字节。
- **内存**：秘密用 `Zeroizing`；IPC 接收缓冲、序列化中间值在消费后尽早清零/释放；不把秘密放入 `Debug` 输出（自定义 `Debug` 打 `***`）；错误结构不携带秘密；panic hook 不打印敏感变量（Rust panic 信息可能含 source line 但不含局部变量值；daemon 捕获 panic 返回 `INTERNAL_ERROR`）。
- **网络/协议**：默认严格主机密钥校验（AUTH-08）；禁用弱算法（03）；私钥/口令认证只在主机密钥校验通过后发送（03）；代理认证凭据不落配置；日志中主机/用户名可记（运维需要），密码/密钥永不记录；Tauri Webview CSP `default-src 'self'`、禁远程导航与远程资源、最小 Tauri capabilities/白名单命令、发布版禁用 devtools 与右键检查（观察窗口尤其限制）；前端不持久化秘密（localStorage/IndexedDB 均不写密码/口令/终端内容）。
- **测试与审计**：单元测试覆盖 Argon2id 哈希/验证、锁状态机/节流/自动锁（注入时钟）、凭据 ref 校验与内存 CredStore、known_hosts 解析/匹配/导入导出、密钥生成/导入/重加密（临时目录）；Windows 集成测试验证 Credential Manager 条目与 ACL；日志审计检查敏感字段不出现；锁屏手工/自动测试所有 GUI 窗口（含观察窗口、多窗口）不可交互且快捷键无效；`rshell` CLI 在锁定期间运行/创建 Agent 会话成功（TOOL-06）；重置主密码后凭据/配置保留。

---

## 10.8 需求覆盖对照

| 需求 | 设计位置 |
| --- | --- |
| KEY-01 | 10.2：RSA 2048/3072/4096、ECDSA P-256/384/521、Ed25519 生成；导入 OpenSSH/PEM/PPK；导出 OpenSSH 公钥；修改口令（含去口令）、删除；私钥永不经 UI/IPC 明文展示、加密存储/ACL、口令不落明文；`keys.*` 操作 10.5 |
| KEY-02 | 10.4：known_hosts 管理列表（主机/端口/算法/指纹/来源）、删除、导入默认 `~/.ssh/known_hosts` 或指定文件、导出 OpenSSH 格式、修改立即生效；匹配/变更/撤销/通配符/hashed 与 03 一致；`knownhosts.*` 操作 10.5；GUI 入口 10.4.2 |
| KEY-03 | 10.3：会话配置绑定已保存密码/私钥口令（Credential Manager）、设置/更新/清除、SQLite 仅 ref、CLI 临时会话不写凭据库、已保存凭据 GUI 登录无需输入、删除后连接提示输入、`creds.*` 操作 10.5；持久化字段见 10.3.2 |
| AUTH-10 | 10.3.2：root 切换方式/root 密码仅 CredMan 引用 `profile/<id>/root-password`、清空方式/删除清理、复制不复制、缺失回退手动输入；03 §3.4.5 自动切换流程、04 §4.4.3 会话状态 |
| TOOL-06 | 10.6：主密码 Argon2id 哈希存储；一键锁定所有 GUI 窗口（含观察/多窗口）显示锁屏；锁定期间会话继续运行（不暂停引擎/SFTP 传输）；可选空闲自动锁定（GUI 活动心跳 + daemon 计时）；忘记密码清除主密码重置（保留凭据/配置）；锁定不阻止 Agent 会话/CLI；`lock.*` 操作 10.5 |
| AUTH-03 / AUTH-08 / AUTH-09 | 密钥格式/口令/认证加载对接 03/10.2.5；主机密钥校验/变更/revoked 对接 03/10.4.1；秘密不落库、不记录、Tauri 边界 10.7；CA 主机证书明确不支持 |
| NFR-03 / SRV-05 | 10.1/10.7 存储分层、ACL、零化、日志脱敏、IPC 权限、导入防护、CSP；测试要点 10.7 末 |

## 10.9 测试要点

- **密钥**：三种算法族各规格生成（2048/3072/4096、P-256/P-384/P-521、Ed25519）→ 指纹正确、公钥可被 `ssh-keygen -l` 解析、私钥可被重新导入/加载；带口令与无口令生成；导入 OpenSSH（新/旧）、PEM（RSA/EC/PKCS8）、PPK v2/v3（加密/未加密）样本；错误口令 `KEY_PASSPHRASE_INVALID`、损坏文件报错不崩溃、超 256KiB 拒绝；改口令/去口令后旧口令失效新口令可用、原子替换失败保留原文件；删除被引用密钥后连接 `KEY_NOT_FOUND` 且凭据清理；导出公钥格式可用于 `authorized_keys`；单元测试确认私钥不出现在任何 `keys.*` 响应/日志。
- **known_hosts**：列表/搜索/删除；导入明文、`[host]:2222`、通配符/否定、hashed、`@revoked`、`@cert-authority` 跳过、重复、坏行；导出文件用 `ssh-keygen -F`/OpenSSH 行为验证（含 hashed 保留）；GUI 确认与 CLI `--accept-new` source 正确；删除旧条目后变更主机可重新确认；hashed 匹配正确主机成功、其他主机不匹配；revoked 密钥直接拒绝 `HOST_KEY_REVOKED`；修改立即影响新连接，活动连接不断；导入导出失败不破坏目标文件。
- **凭据**：Windows Credential Manager 写入/读取/删除/不存在幂等；SQLite `profiles` 行无密码/密文；绑定密码后 GUI 无提示连接；错误密码提示更新；删除凭据后连接发 `auth.prompt` 且 `credential_missing`；root 密码仅保存 ref `profile/<id>/root-password`，SQLite/日志/错误/终端回显无明文；清空 root 切换方式或删除 profile 后凭据条目被清理；复制 profile 不复制 root 密码引用；root 密码缺失时连接不报凭据错误，切换阶段等待手动输入；CLI 临时/Agent 会话不写入 CredMan；`creds.list` 不含秘密；超长 secret 拒绝；凭据 ref 指向不存在 profile/rule 被拒。
- **锁定**：未设置主密码锁定被拒并引导；设置主密码→哈希非明文/PHC 校验正确；`lock.lock` 所有主窗口+观察窗口+新开窗口显示锁屏、终端内容不可见/快捷键不可操作（含尝试复制/菜单/终端快捷键）；错误密码节流延迟按 250ms→5s 递增、正确密码解锁并重置；任意窗口解锁全部窗口；锁定期间会话输出继续累积、解锁后快照恢复/续流内容完整；SFTP 传输继续；Agent CLI `run`/`send`/`capture` 等锁定时正常、`show` 解锁后显示；空闲自动锁定在阈值后 ≤5s 触发、GUI 活动刷新、锁定后活动不刷新、解锁重置、关闭选项(0)不触发、无主密码设置>0 被拒；重置主密码无需旧密码清除哈希并解锁、自动锁定关闭、凭据/密钥/known_hosts/配置保留；daemon 重启后锁状态不保留（无会话）；日志/错误无密码。
