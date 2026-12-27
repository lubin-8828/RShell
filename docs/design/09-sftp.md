# 09 SFTP 文件管理

> 父文档：[DESIGN.md](../../DESIGN.md)
> 需求：[docs/REQUIREMENTS.md](../REQUIREMENTS.md)（SFTP-01..05）
> 相关文档：[01 架构](./01-architecture-and-daemon.md) · [02 IPC](./02-ipc-protocol-and-security.md) · [03 SSH 传输](./03-ssh-transport-auth-hostkeys.md) · [04 会话引擎](./04-session-engine.md) · [08 GUI](./08-gui-shell-and-profiles.md) · [10 凭据与安全](./10-profiles-keys-credentials-lock.md) · [12 非功能/测试](./12-packaging-nfr-testing.md)
> 更新日期：2026-12-26

## 9.1 模块划分与公共原则

- SFTP 能力全部由 daemon 持有与执行（`crates/rshell-core/src/m3.rs`），前端只通过 IPC 调用；复用所属 SSH 会话的最终跳连接，为该会话打开独立 SFTP subsystem channel，不二次登录。
- 本地文件浏览由 daemon 本地路径操作完成，与远端目录树统一成一个双栏树状浏览器：左栏“本地”，右栏“远端”。
- 所有涉及远端路径的操作必须处理路径规范化、权限拒绝、文件不存在、断线；不把远端错误当 panic。

## 9.2 树状文件浏览器（SFTP-01）

### 9.2.1 面板结构

- 工具面板为左右两棵树：本地文件树与远端文件树；左右各带路径输入框与“前往”按钮，用于跳转到指定目录并重载该树。
- 本地根节点为 `sftp.list_local {path:""}` 返回的路径；远端根节点为 `sftp.open` 返回的 cwd/home。顶部工具栏含冲突策略选择（询问/覆盖/跳过/自动重命名）、“上传选中”“下载选中”“新建目录”按钮和“远端当前目录”显示。
- 树节点懒加载：初始只加载根目录一层；点击展开箭头时调用 `sftp.list_local` / `sftp.list_remote` 加载该目录子项并缓存到节点；刷新或路径跳转时重新拉取目录项；目录/文件显示对应图标与大小。
- 节点单击选中（选中项高亮）；双击远端文件打开内置编辑器，双击目录展开；双击本地目录展开；右键弹出节点菜单。
- 工具栏“上传选中”把本地树当前选中的文件上传到远端当前目录；“下载选中”把远端树当前选中的文件下载到本地当前目录；本地会话（无 SSH/SFTP）显示不可用提示，未连接/断线显示离线错误。
- **拖拽上传**：前端通过 Tauri `getCurrentWebview().onDragDropEvent` 监听系统文件拖放；文件拖入 SFTP 面板时显示覆盖提示（“松手上传到 <远端当前目录>”），松手后对每个本地路径调用 `sftp.transfer.start {direction:"upload", localPath, remotePath, conflict}`，目标为选中远端目录（若选中目录）否则当前远端目录；本地会话/离线状态不接受拖放。

### 9.2.2 节点选中与右键菜单（SFTP-02）

选中文件或目录节点后右键（AntD Dropdown context menu）弹出按节点类型与所在侧过滤的菜单：

| 节点/侧 | 右键菜单项 | 行为 |
| --- | --- | --- |
| 远端文件 | 下载、编辑、重命名、修改权限、删除、复制路径 | 下载到本地当前目录（`sftp.transfer.start` download）；编辑调 `sftp.file.read` 打开内置编辑器；重命名输入新名称；chmod 弹权限输入；删除确认后 `sftp.delete`；复制远端路径到剪贴板 |
| 远端目录 | 打开、新建子目录、重命名、修改权限、删除、刷新、复制路径 | 打开切换远端当前目录并展开；新建子目录 `sftp.mkdir`；重命名、修改权限、删除确认；刷新重载该目录；复制远端路径 |
| 本地文件 | 上传、复制路径 | 上传到远端当前目录（`sftp.transfer.start` upload）；复制本地路径到剪贴板 |
| 本地目录 | 打开、刷新、复制路径 | 打开展开并切换当前本地目录；刷新重载；复制本地路径 |

- **传输状态区**：面板底部固定高度（默认约 160px，可容纳多行并始终可滚动，带垂直滚动条）显示当前 `queued/running` 传输与 `failed` 记录；`completed`/`cancelled` 成功后自动从列表清除（前端轮询发现已完成后调用 `sftp.transfer.clear_finished {sessionId, keepFailed:true}`），失败记录保留并展示错误原因，可点击“清除失败记录”调用 `sftp.transfer.clear_finished {sessionId, keepFailed:false}` 手动清除；空状态显示“暂无传输任务”。
- 右键菜单操作完成后同步刷新受影响节点与传输队列；失败通过 AntD message 展示 `CODE: message`，后续操作可继续；删除/重命名/权限/新建目录有确认或输入校验。
- 选中节点在树内保持高亮；切换会话或重连后清空旧选中与展开缓存。

### 9.2.3 内置文本编辑器（SFTP-03）

- 双击远端文件节点或右键“编辑”：`sftp.file.read` 返回 `{ path, content, encoding, newline, mtime, size }`。
- 仅允许 ≤5 MiB 文本文件；含 NUL 或控制字符占比 >30% 判定二进制，返回 `SFTP_UNSUPPORTED`，不打开编辑器。
- 编码：自动检测 UTF-8（无 BOM 严格校验失败回退 GBK）并允许下拉切换 UTF-8/GBK/GB18030/Big5/Shift_JIS/UTF-16LE；换行符保留 LF/CRLF/CR。
- 保存前检查服务器 `mtime/size` 是否被外部修改，变化时提示“覆盖/重新加载/取消”；保存失败返回 `SFTP_EXTERNAL_MODIFIED` 或 `SFTP_IO_ERROR`。
- 保存流程优先临时文件 + 原子 rename；服务器不支持覆盖 rename 时使用 `.bak` 回退；不支持 rename/truncate 时降级直接截断并提示；保存成功后更新编辑器基线与右键节点。

### 9.2.4 会话生命周期与错误（SFTP-05）

- `sftp.open` 在会话 SSH 就绪后调用，打开 SFTP subsystem 并返回 home/cwd；SSH 断开时面板显示离线错误，清空两棵树的失效条目并取消进行中传输。
- 重连后重新 `sftp.open` 并重建两棵树（不保留旧条目/展开缓存），传输队列清理；连接恢复后用户可手动刷新根节点。
- subsystem 不可用返回 `SFTP_NOT_AVAILABLE`，权限不足按 SFTP 错误码展示；面板离线不影响终端会话本身。
- 关闭工具面板保留 SFTP channel；切换会话重新打开/切换会话对应的通道；关闭会话释放 SFTP 句柄并取消传输。

## 9.3 传输队列引擎（SFTP-02/04）

### 9.3.1 任务模型与状态机

- 任务状态：`queued → running → completed | failed | cancelled`；每个任务记录 `id`、会话、方向、本地路径、远端路径、总字节、已传字节、状态、错误、开始时间。
- 每个会话并发 2（可配置 1–4）、全局最多 4；文件按 256 KiB 分块流式读写，不整文件读入内存；支持 ≥1 GiB 文件，进度 100ms 上报，GUI 内存恒定。
- 取消：设置取消标志并删除 `.part` 临时文件/远端临时文件；失败保留错误信息与可重试状态（用户再次触发即可）。
- 冲突策略：`overwrite` / `skip` / `rename`（目标存在时自动加后缀）；目录递归传输跳过符号链接目录，符号链接文件传输目标内容。

### 9.3.2 协议操作清单（SFTP）

| 操作 | 参数 | 返回 |
| --- | --- | --- |
| `sftp.open` | `{session_id}` | `{cwd, home}`；会话未就绪返回 `SFTP_NOT_AVAILABLE` |
| `sftp.close` | `{session_id}` | `{ok:true}` |
| `sftp.list_remote` | `{session_id, path}` | `{path, entries:[{name,path,isDir,isSymlink,size,permissions}]}` |
| `sftp.list_local` | `{path}` | 同上；`path=""` 返回主目录 |
| `sftp.mkdir` | `{session_id, path}` | `{ok:true}` |
| `sftp.rename` | `{session_id, oldPath, newPath}` | `{ok:true}` |
| `sftp.delete` | `{session_id, path}` | `{ok:true}` |
| `sftp.chmod` | `{session_id, path, mode}` | `{ok:true}` |
| `sftp.transfer.start` | `{session_id, direction, localPath, remotePath, conflict}` | `{transfer_id, state}` |
| `sftp.transfer.list` | `{sessionId}`（所有连接必填并校验 owner） | `{items:[...]}`（仅该会话传输） |
| `sftp.transfer.cancel` | `{sessionId, transferId}`（`transferId` 必须属于该 sessionId） | `{ok:true}` |
| `sftp.transfer.cancel_all` | `{sessionId}` | `{ok:true}`（仅取消该会话传输） |
| `sftp.transfer.resolve_conflict` | `{sessionId}`（占位兼容） | `{ok:true}` |
| `sftp.transfer.clear_finished` | `{sessionId, keepFailed?: boolean}`（默认 `true`：清除该会话 completed/cancelled，保留 failed；`false` 同时清除失败记录） | `{ok:true}` |
| `sftp.file.read` | `{session_id, path}` | `{path, content, encoding, newline, mtime, size}` |
| `sftp.file.save` | `{session_id, path, content, encoding, newline, expectedMtime, expectedSize}` | `{mtime, size}` |

## 9.4 需求覆盖对照

| 需求 | 覆盖章节 |
| --- | --- |
| SFTP-01 | 9.1、9.2.1、9.2.2（树状浏览器、懒加载、右键菜单） |
| SFTP-02 | 9.2.2、9.3.1（右键操作、拖拽上传、传输状态区与传输队列/冲突） |
| SFTP-03 | 9.2.3（内置编辑器） |
| SFTP-04 | 9.3.1（流式分块/并发/进度/取消） |
| SFTP-05 | 9.2.4（生命周期与错误处理） |

## 9.5 测试要点

- 单元：本地/远端路径拼接与父目录计算；树节点懒加载合并/刷新；冲突策略；编辑器二进制判定与编码/换行；chmod 校验；链接处理。
- 集成（IT-SFTP）：本地与远端树懒加载展开、路径输入定位、选中节点与工具栏上传/下载、拖拽上传、传输状态区（加高/滚动条/仅进行中与失败/成功后自动清除/失败保留与手动清除）、右键各菜单项（下载/编辑/重命名/删除/权限/新建目录/复制路径/刷新）、编辑器往返、断线离线与重连重建、取消清理临时文件；1 GiB 传输内存不增长。
