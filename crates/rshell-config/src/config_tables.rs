//! Folders, profiles, themes and window states.

use crate::ConfigStore;
use rshell_types::{codes, RpcError, RpcResult};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

fn config_err(context: &str, e: impl std::fmt::Display) -> RpcError {
    RpcError::new(codes::CONFIG_ERROR, format!("{context}: {e}"))
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}

pub const DEFAULT_FOLDER_ID: &str = "default";
pub const DEFAULT_FOLDER_NAME: &str = "default";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderRecord {
    pub id: String,
    pub name: String,
    pub parent_id: Option<String>,
    pub sort_order: i64,
    pub is_default: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileRecord {
    pub id: String,
    pub folder_id: Option<String>,
    pub name: String,
    pub kind: String,
    pub sort_order: i64,
    pub created_at: String,
    pub updated_at: String,
    pub data: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeRecord {
    pub id: String,
    pub name: String,
    pub data: Value,
    pub builtin: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowStateRecord {
    pub window_id: String,
    pub state: Value,
    pub updated_at: String,
}

pub fn init_config_schema(conn: &Connection) -> RpcResult<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS folders (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            parent_id TEXT,
            sort_order INTEGER NOT NULL DEFAULT 0,
            is_default INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS profiles (
            id TEXT PRIMARY KEY,
            folder_id TEXT,
            name TEXT NOT NULL,
            kind TEXT NOT NULL,
            sort_order INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            data TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS themes (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            data TEXT NOT NULL,
            builtin INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS window_states (
            window_id TEXT PRIMARY KEY,
            state TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS ssh_keys (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            algorithm TEXT NOT NULL,
            public_key TEXT NOT NULL,
            fingerprint_sha256 TEXT NOT NULL,
            comment TEXT NOT NULL DEFAULT '',
            has_passphrase INTEGER NOT NULL DEFAULT 0,
            file_name TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        "#,
    )
    .map_err(|e| config_err("初始化配置表失败", e))?;

    // 兼容旧库：folders 表增加 is_default 列。
    let has_is_default = {
        let mut stmt = conn
            .prepare("PRAGMA table_info(folders)")
            .map_err(|e| config_err("检查文件夹表结构失败", e))?;
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| config_err("检查文件夹表结构失败", e))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| config_err("读取文件夹表结构失败", e))?;
        cols.iter().any(|c| c == "is_default")
    };
    if !has_is_default {
        conn.execute(
            "ALTER TABLE folders ADD COLUMN is_default INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(|e| config_err("升级文件夹表结构失败", e))?;
    }

    // 确保存在唯一、位于根级的默认文件夹，并把无归属会话归入该文件夹。
    let mut default_id: Option<String> = conn
        .query_row(
            "SELECT id FROM folders WHERE is_default = 1 LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| config_err("查询默认文件夹失败", e))?;
    if default_id.is_none() {
        let existing_named: Option<String> = conn
            .query_row(
                "SELECT id FROM folders WHERE parent_id IS NULL AND lower(name) = lower(?1) LIMIT 1",
                params![DEFAULT_FOLDER_NAME],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| config_err("查询默认文件夹失败", e))?;
        if let Some(id) = existing_named {
            conn.execute(
                "UPDATE folders SET is_default = 1 WHERE id = ?1",
                params![id],
            )
            .map_err(|e| config_err("标记默认文件夹失败", e))?;
            default_id = Some(id);
        } else {
            let id_taken: Option<String> = conn
                .query_row(
                    "SELECT id FROM folders WHERE id = ?1",
                    params![DEFAULT_FOLDER_ID],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| config_err("查询默认文件夹失败", e))?;
            let id = if id_taken.is_some() {
                uuid::Uuid::now_v7().to_string()
            } else {
                DEFAULT_FOLDER_ID.to_string()
            };
            let sort: i64 = conn
                .query_row(
                    "SELECT COALESCE(MIN(sort_order), 0) - 1 FROM folders WHERE parent_id IS NULL",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(-1);
            let now = now_iso();
            conn.execute(
                "INSERT INTO folders(id, name, parent_id, sort_order, is_default, created_at, updated_at) VALUES (?1, ?2, NULL, ?3, 1, ?4, ?4)",
                params![id, DEFAULT_FOLDER_NAME, sort, now],
            )
            .map_err(|e| config_err("创建默认文件夹失败", e))?;
            default_id = Some(id);
        }
    }
    let default_id = default_id.expect("default folder ensured");
    conn.execute(
        "UPDATE profiles SET folder_id = ?1 WHERE folder_id IS NULL OR folder_id = '' OR folder_id NOT IN (SELECT id FROM folders)",
        params![default_id],
    )
    .map_err(|e| config_err("迁移无归属会话失败", e))?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyRecord {
    pub id: String,
    pub name: String,
    pub algorithm: String,
    pub public_key: String,
    pub fingerprint_sha256: String,
    pub comment: String,
    pub has_passphrase: bool,
    pub file_name: String,
    pub created_at: String,
    pub updated_at: String,
}

impl ConfigStore {
    fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> RpcResult<T>) -> RpcResult<T> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置数据库锁失效"))?;
        f(&conn)
    }

    // ----- folders -----
    pub fn list_folders(&self) -> RpcResult<Vec<FolderRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT id, name, parent_id, sort_order, is_default, created_at, updated_at FROM folders ORDER BY is_default DESC, sort_order, name COLLATE NOCASE, id")
                .map_err(|e| config_err("查询文件夹失败", e))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(FolderRecord {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        parent_id: r.get(2)?,
                        sort_order: r.get(3)?,
                        is_default: r.get::<_, i64>(4)? != 0,
                        created_at: r.get(5)?,
                        updated_at: r.get(6)?,
                    })
                })
                .map_err(|e| config_err("查询文件夹失败", e))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| config_err("读取文件夹失败", e))?);
            }
            Ok(out)
        })
    }

    pub fn folder_get(&self, id: &str) -> RpcResult<Option<FolderRecord>> {
        self.list_folders()
            .map(|v| v.into_iter().find(|f| f.id == id))
    }

    fn folder_sibling_name_taken(
        &self,
        conn: &Connection,
        parent: Option<&str>,
        name: &str,
        exclude_id: Option<&str>,
    ) -> RpcResult<bool> {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM folders WHERE COALESCE(parent_id,'') = COALESCE(?1,'') AND lower(name) = lower(?2) AND (?3 IS NULL OR id <> ?3)",
                params![parent, name, exclude_id],
                |r| r.get(0),
            )
            .map_err(|e| config_err("校验文件夹重名失败", e))?;
        Ok(count > 0)
    }

    pub fn folder_create(&self, name: &str, parent_id: Option<&str>) -> RpcResult<FolderRecord> {
        let name = validate_folder_name(name)?;
        let now = now_iso();
        let id = uuid::Uuid::now_v7().to_string();
        self.with_conn(|conn| {
            if let Some(p) = parent_id {
                let exists: Option<String> = conn
                    .query_row("SELECT id FROM folders WHERE id = ?1", params![p], |r| r.get(0))
                    .optional()
                    .map_err(|e| config_err("查询父文件夹失败", e))?;
                if exists.is_none() {
                    return Err(RpcError::new(codes::INVALID_ARGUMENT, "父文件夹不存在"));
                }
            }
            if self.folder_sibling_name_taken(conn, parent_id, &name, None)? {
                return Err(RpcError::new(codes::ALREADY_EXISTS, "同一层级下已存在同名文件夹"));
            }
            let sort: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM folders WHERE COALESCE(parent_id,'') = COALESCE(?1,'')",
                    params![parent_id],
                    |r| r.get(0),
                )
                .map_err(|e| config_err("计算排序失败", e))?;
            conn.execute(
                "INSERT INTO folders(id, name, parent_id, sort_order, is_default, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, 0, ?5, ?5)",
                params![id, name, parent_id, sort, now],
            )
            .map_err(|e| config_err("创建文件夹失败", e))?;
            Ok(FolderRecord {
                id: id.clone(),
                name,
                parent_id: parent_id.map(|s| s.to_string()),
                sort_order: sort,
                is_default: false,
                created_at: now.clone(),
                updated_at: now,
            })
        })
    }

    pub fn folder_update(
        &self,
        id: &str,
        name: &str,
        parent_id: Option<&str>,
    ) -> RpcResult<FolderRecord> {
        let name = validate_folder_name(name)?;
        let now = now_iso();
        self.with_conn(|conn| {
            let current: Option<FolderRecord> = conn
                .query_row(
                    "SELECT id, name, parent_id, sort_order, is_default, created_at, updated_at FROM folders WHERE id = ?1",
                    params![id],
                    |r| {
                        Ok(FolderRecord {
                            id: r.get(0)?,
                            name: r.get(1)?,
                            parent_id: r.get(2)?,
                            sort_order: r.get(3)?,
                            is_default: r.get::<_, i64>(4)? != 0,
                            created_at: r.get(5)?,
                            updated_at: r.get(6)?,
                        })
                    },
                )
                .optional()
                .map_err(|e| config_err("查询文件夹失败", e))?;
            let current = current.ok_or_else(|| RpcError::new(codes::CONFIG_ERROR, "文件夹不存在"))?;
            if current.is_default {
                return Err(RpcError::new(codes::PERMISSION_DENIED, "默认文件夹不可重命名或修改"));
            }
            if let Some(p) = parent_id {
                if p == id {
                    return Err(RpcError::invalid("文件夹不能成为自己的子文件夹"));
                }
                let exists: Option<String> = conn
                    .query_row("SELECT id FROM folders WHERE id = ?1", params![p], |r| r.get(0))
                    .optional()
                    .map_err(|e| config_err("查询父文件夹失败", e))?;
                if exists.is_none() {
                    return Err(RpcError::invalid("父文件夹不存在"));
                }
                // cycle check
                let mut cursor = Some(p.to_string());
                while let Some(cur) = cursor {
                    if cur == id {
                        return Err(RpcError::invalid("不能将文件夹移动到自己的子文件夹中"));
                    }
                    cursor = conn
                        .query_row("SELECT parent_id FROM folders WHERE id = ?1", params![cur], |r| r.get::<_, Option<String>>(0))
                        .optional()
                        .map_err(|e| config_err("校验文件夹循环失败", e))?
                        .flatten();
                }
            }
            if self.folder_sibling_name_taken(conn, parent_id, &name, Some(id))? {
                return Err(RpcError::new(codes::ALREADY_EXISTS, "同一层级下已存在同名文件夹"));
            }
            let sort = if current.parent_id == parent_id.map(|s| s.to_string()) {
                current.sort_order
            } else {
                conn.query_row(
                    "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM folders WHERE COALESCE(parent_id,'') = COALESCE(?1,'')",
                    params![parent_id],
                    |r| r.get(0),
                )
                .map_err(|e| config_err("计算排序失败", e))?
            };
            conn.execute(
                "UPDATE folders SET name = ?1, parent_id = ?2, sort_order = ?3, updated_at = ?4 WHERE id = ?5",
                params![name, parent_id, sort, now, id],
            )
            .map_err(|e| config_err("更新文件夹失败", e))?;
            Ok(FolderRecord {
                id: id.to_string(),
                name,
                parent_id: parent_id.map(|s| s.to_string()),
                sort_order: sort,
                is_default: false,
                created_at: current.created_at,
                updated_at: now,
            })
        })
    }

    pub fn folder_move(
        &self,
        id: &str,
        parent_id: Option<&str>,
        sort_order: i64,
    ) -> RpcResult<FolderRecord> {
        let now = now_iso();
        self.with_conn(|conn| {
            let current = self.list_folder_in(conn, id)?;
            if current.is_default {
                return Err(RpcError::new(
                    codes::PERMISSION_DENIED,
                    "默认文件夹不可移动",
                ));
            }
            if let Some(p) = parent_id {
                if p == id {
                    return Err(RpcError::invalid("文件夹不能成为自己的子文件夹"));
                }
                let mut cursor = Some(p.to_string());
                while let Some(cur) = cursor {
                    if cur == id {
                        return Err(RpcError::invalid("不能将文件夹移动到自己的子文件夹中"));
                    }
                    cursor = conn
                        .query_row(
                            "SELECT parent_id FROM folders WHERE id = ?1",
                            params![cur],
                            |r| r.get::<_, Option<String>>(0),
                        )
                        .optional()
                        .map_err(|e| config_err("校验文件夹循环失败", e))?
                        .flatten();
                }
            }
            if self.folder_sibling_name_taken(conn, parent_id, &current.name, Some(id))? {
                return Err(RpcError::new(
                    codes::ALREADY_EXISTS,
                    "目标层级下已存在同名文件夹",
                ));
            }
            conn.execute(
                "UPDATE folders SET parent_id = ?1, sort_order = ?2, updated_at = ?3 WHERE id = ?4",
                params![parent_id, sort_order, now, id],
            )
            .map_err(|e| config_err("移动文件夹失败", e))?;
            Ok(FolderRecord {
                parent_id: parent_id.map(|s| s.to_string()),
                sort_order,
                updated_at: now,
                ..current
            })
        })
    }

    fn list_folder_in(&self, conn: &Connection, id: &str) -> RpcResult<FolderRecord> {
        conn.query_row(
            "SELECT id, name, parent_id, sort_order, is_default, created_at, updated_at FROM folders WHERE id = ?1",
            params![id],
            |r| {
                Ok(FolderRecord {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    parent_id: r.get(2)?,
                    sort_order: r.get(3)?,
                    is_default: r.get::<_, i64>(4)? != 0,
                    created_at: r.get(5)?,
                    updated_at: r.get(6)?,
                })
            },
        )
        .optional()
        .map_err(|e| config_err("查询文件夹失败", e))?
        .ok_or_else(|| RpcError::new(codes::CONFIG_ERROR, "文件夹不存在"))
    }

    /// Deletes a folder and all its descendant folders and profiles.
    /// Returns the deleted profile ids so the caller can clean up their credentials.
    pub fn folder_delete(&self, id: &str) -> RpcResult<Vec<String>> {
        self.with_conn(|conn| {
            let tx = conn
                .unchecked_transaction()
                .map_err(|e| config_err("开启事务失败", e))?;
            let _ = self.list_folder_in(&tx, id)?;
            let mut folders = vec![id.to_string()];
            let mut idx = 0;
            while idx < folders.len() {
                let fid = folders[idx].clone();
                let mut stmt = tx
                    .prepare("SELECT id FROM folders WHERE parent_id = ?1")
                    .map_err(|e| config_err("查询子文件夹失败", e))?;
                let children: Vec<String> = stmt
                    .query_map(params![fid], |r| r.get(0))
                    .map_err(|e| config_err("查询子文件夹失败", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| config_err("读取子文件夹失败", e))?;
                folders.extend(children);
                idx += 1;
            }
            for fid in &folders {
                let is_default: i64 = tx
                    .query_row(
                        "SELECT is_default FROM folders WHERE id = ?1",
                        params![fid],
                        |r| r.get(0),
                    )
                    .map_err(|e| config_err("查询文件夹失败", e))?;
                if is_default != 0 {
                    return Err(RpcError::new(
                        codes::PERMISSION_DENIED,
                        "默认文件夹不可删除",
                    ));
                }
            }
            let mut deleted_profiles = Vec::new();
            for fid in &folders {
                let mut stmt = tx
                    .prepare("SELECT id FROM profiles WHERE folder_id = ?1")
                    .map_err(|e| config_err("查询文件夹会话失败", e))?;
                let ids: Vec<String> = stmt
                    .query_map(params![fid], |r| r.get(0))
                    .map_err(|e| config_err("查询文件夹会话失败", e))?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| config_err("读取文件夹会话失败", e))?;
                deleted_profiles.extend(ids);
            }
            for pid in &deleted_profiles {
                tx.execute("DELETE FROM profiles WHERE id = ?1", params![pid])
                    .map_err(|e| config_err("删除会话失败", e))?;
            }
            for fid in folders.iter().rev() {
                tx.execute("DELETE FROM folders WHERE id = ?1", params![fid])
                    .map_err(|e| config_err("删除文件夹失败", e))?;
            }
            tx.commit().map_err(|e| config_err("提交事务失败", e))?;
            Ok(deleted_profiles)
        })
    }

    // ----- profiles -----
    fn default_folder_id_in(conn: &Connection) -> RpcResult<String> {
        conn.query_row(
            "SELECT id FROM folders WHERE is_default = 1 LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| config_err("查询默认文件夹失败", e))?
        .ok_or_else(|| RpcError::new(codes::CONFIG_ERROR, "默认文件夹不存在"))
    }

    pub fn list_profiles(&self) -> RpcResult<Vec<ProfileRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT id, folder_id, name, kind, sort_order, created_at, updated_at, data FROM profiles ORDER BY sort_order, name COLLATE NOCASE, id")
                .map_err(|e| config_err("查询会话配置失败", e))?;
            let rows = stmt
                .query_map([], |r| {
                    let data: String = r.get(7)?;
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        data,
                    ))
                })
                .map_err(|e| config_err("查询会话配置失败", e))?;
            let mut out = Vec::new();
            for row in rows {
                let (id, folder_id, name, kind, sort_order, created_at, updated_at, raw) =
                    row.map_err(|e| config_err("读取会话配置失败", e))?;
                let data: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
                out.push(ProfileRecord { id, folder_id, name, kind, sort_order, created_at, updated_at, data });
            }
            Ok(out)
        })
    }

    pub fn profile_get(&self, id: &str) -> RpcResult<Option<ProfileRecord>> {
        Ok(self.list_profiles()?.into_iter().find(|p| p.id == id))
    }

    pub fn profile_create(
        &self,
        id: Option<&str>,
        folder_id: Option<&str>,
        name: &str,
        kind: &str,
        data: Value,
    ) -> RpcResult<ProfileRecord> {
        let name = validate_profile_name(name)?;
        if kind != "ssh" && kind != "local" {
            return Err(RpcError::invalid("会话类型必须是 ssh 或 local"));
        }
        let now = now_iso();
        let id = id
            .map(|s| s.to_string())
            .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
        self.with_conn(|conn| {
            let folder_id = match folder_id.map(str::trim).filter(|s| !s.is_empty()) {
                Some(f) => {
                    let exists: Option<String> = conn
                        .query_row("SELECT id FROM folders WHERE id = ?1", params![f], |r| r.get(0))
                        .optional()
                        .map_err(|e| config_err("查询文件夹失败", e))?;
                    if exists.is_none() {
                        return Err(RpcError::invalid("所属文件夹不存在"));
                    }
                    f.to_string()
                }
                None => Self::default_folder_id_in(conn)?,
            };
            let sort: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM profiles WHERE folder_id = ?1",
                    params![folder_id],
                    |r| r.get(0),
                )
                .map_err(|e| config_err("计算排序失败", e))?;
            let raw = serde_json::to_string(&data).map_err(|e| config_err("序列化会话配置失败", e))?;
            conn.execute(
                "INSERT INTO profiles(id, folder_id, name, kind, sort_order, created_at, updated_at, data) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7)",
                params![id, folder_id, name, kind, sort, now, raw],
            )
            .map_err(|e| config_err("创建会话配置失败", e))?;
            Ok(ProfileRecord {
                id: id.clone(),
                folder_id: Some(folder_id),
                name: name.clone(),
                kind: kind.to_string(),
                sort_order: sort,
                created_at: now.clone(),
                updated_at: now,
                data,
            })
        })
    }

    pub fn profile_update(
        &self,
        id: &str,
        folder_id: Option<&str>,
        name: &str,
        kind: &str,
        data: Value,
    ) -> RpcResult<ProfileRecord> {
        let name = validate_profile_name(name)?;
        if kind != "ssh" && kind != "local" {
            return Err(RpcError::invalid("会话类型必须是 ssh 或 local"));
        }
        let now = now_iso();
        self.with_conn(|conn| {
            let current = self.profile_get_in(conn, id)?;
            let folder_id = match folder_id.map(str::trim).filter(|s| !s.is_empty()) {
                Some(f) => {
                    let exists: Option<String> = conn
                        .query_row("SELECT id FROM folders WHERE id = ?1", params![f], |r| r.get(0))
                        .optional()
                        .map_err(|e| config_err("查询文件夹失败", e))?;
                    if exists.is_none() {
                        return Err(RpcError::invalid("所属文件夹不存在"));
                    }
                    f.to_string()
                }
                None => match current.folder_id.clone().filter(|s| !s.is_empty()) {
                    Some(f) => f,
                    None => Self::default_folder_id_in(conn)?,
                },
            };
            let raw = serde_json::to_string(&data).map_err(|e| config_err("序列化会话配置失败", e))?;
            conn.execute(
                "UPDATE profiles SET folder_id = ?1, name = ?2, kind = ?3, data = ?4, updated_at = ?5 WHERE id = ?6",
                params![folder_id, name, kind, raw, now, id],
            )
            .map_err(|e| config_err("更新会话配置失败", e))?;
            Ok(ProfileRecord {
                id: id.to_string(),
                folder_id: Some(folder_id),
                name: name.clone(),
                kind: kind.to_string(),
                sort_order: current.sort_order,
                created_at: current.created_at,
                updated_at: now,
                data,
            })
        })
    }

    fn profile_get_in(&self, conn: &Connection, id: &str) -> RpcResult<ProfileRecord> {
        conn.query_row(
            "SELECT id, folder_id, name, kind, sort_order, created_at, updated_at, data FROM profiles WHERE id = ?1",
            params![id],
            |r| {
                let raw: String = r.get(7)?;
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    raw,
                ))
            },
        )
        .optional()
        .map_err(|e| config_err("查询会话配置失败", e))?
        .map(|(id, folder_id, name, kind, sort_order, created_at, updated_at, raw)| ProfileRecord {
            id,
            folder_id,
            name,
            kind,
            sort_order,
            created_at,
            updated_at,
            data: serde_json::from_str(&raw).unwrap_or(Value::Null),
        })
        .ok_or_else(|| RpcError::new(codes::SESSION_NOT_FOUND, "会话配置不存在"))
    }

    pub fn profile_delete(&self, id: &str) -> RpcResult<Option<ProfileRecord>> {
        self.with_conn(|conn| {
            let current = match self.profile_get_in(conn, id) {
                Ok(p) => p,
                Err(_) => return Ok(None),
            };
            conn.execute("DELETE FROM profiles WHERE id = ?1", params![id])
                .map_err(|e| config_err("删除会话配置失败", e))?;
            Ok(Some(current))
        })
    }

    pub fn profile_move(
        &self,
        id: &str,
        folder_id: Option<&str>,
        sort_order: i64,
    ) -> RpcResult<ProfileRecord> {
        let now = now_iso();
        self.with_conn(|conn| {
            let current = self.profile_get_in(conn, id)?;
            let folder_id = match folder_id.map(str::trim).filter(|s| !s.is_empty()) {
                Some(f) => {
                    let exists: Option<String> = conn
                        .query_row("SELECT id FROM folders WHERE id = ?1", params![f], |r| r.get(0))
                        .optional()
                        .map_err(|e| config_err("查询文件夹失败", e))?;
                    if exists.is_none() {
                        return Err(RpcError::invalid("所属文件夹不存在"));
                    }
                    f.to_string()
                }
                None => Self::default_folder_id_in(conn)?,
            };
            conn.execute(
                "UPDATE profiles SET folder_id = ?1, sort_order = ?2, updated_at = ?3 WHERE id = ?4",
                params![folder_id, sort_order, now, id],
            )
            .map_err(|e| config_err("移动会话配置失败", e))?;
            Ok(ProfileRecord {
                folder_id: Some(folder_id),
                sort_order,
                updated_at: now,
                ..current
            })
        })
    }

    pub fn profile_duplicate(&self, id: &str) -> RpcResult<ProfileRecord> {
        // Do not hold the connection mutex across nested config methods; each call
        // acquires it itself (std::sync::Mutex is not re-entrant).
        let current = self
            .profile_get(id)?
            .ok_or_else(|| RpcError::new(codes::CONFIG_ERROR, format!("会话配置不存在：{id}")))?;
        let mut data = current.data.clone();
        // Credentials are bound to the original profile id and must not be copied.
        if let Some(obj) = data.as_object_mut() {
            if let Some(auth) = obj.get_mut("auth").and_then(|v| v.as_object_mut()) {
                auth.remove("passwordCredentialRef");
                auth.remove("passphraseCredentialRef");
                auth.remove("rootPasswordCredentialRef");
            }
        }
        let base_name = format!("{} 副本", current.name);
        let profiles = self.list_profiles()?;
        let mut name = base_name.clone();
        let mut n = 2;
        while profiles
            .iter()
            .any(|p| p.folder_id == current.folder_id && p.name.eq_ignore_ascii_case(&name))
        {
            name = format!("{base_name} {n}");
            n += 1;
        }
        let created = self.profile_create(
            None,
            current.folder_id.as_deref(),
            &name,
            &current.kind,
            data,
        )?;
        // place right after original
        let _ = self.profile_move(
            &created.id,
            current.folder_id.as_deref(),
            current.sort_order + 1,
        );
        self.profile_get(&created.id)?
            .ok_or_else(|| RpcError::new(codes::CONFIG_ERROR, "复制会话失败"))
    }

    // ----- themes -----
    pub fn list_themes(&self) -> RpcResult<Vec<ThemeRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT id, name, data, builtin, created_at, updated_at FROM themes ORDER BY builtin DESC, name COLLATE NOCASE")
                .map_err(|e| config_err("查询主题失败", e))?;
            let rows = stmt
                .query_map([], |r| {
                    let raw: String = r.get(2)?;
                    Ok(ThemeRecord {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        data: serde_json::from_str(&raw).unwrap_or(Value::Null),
                        builtin: r.get::<_, i64>(3)? != 0,
                        created_at: r.get(4)?,
                        updated_at: r.get(5)?,
                    })
                })
                .map_err(|e| config_err("查询主题失败", e))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| config_err("读取主题失败", e))?);
            }
            Ok(out)
        })
    }

    pub fn theme_save(&self, id: &str, name: &str, data: Value) -> RpcResult<ThemeRecord> {
        let now = now_iso();
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(RpcError::invalid("主题名称必须为 1..=64 个字符"));
        }
        let id = if id.trim().is_empty() {
            uuid::Uuid::now_v7().to_string()
        } else {
            id.trim().to_string()
        };
        let raw = serde_json::to_string(&data).map_err(|e| config_err("序列化主题失败", e))?;
        self.with_conn(|conn| {
            let builtin: Option<i64> = conn
                .query_row("SELECT builtin FROM themes WHERE id = ?1", params![id], |r| r.get(0))
                .optional()
                .map_err(|e| config_err("查询主题失败", e))?;
            if builtin == Some(1) {
                return Err(RpcError::invalid("内置主题不可修改"));
            }
            conn.execute(
                "INSERT INTO themes(id, name, data, builtin, created_at, updated_at) VALUES (?1, ?2, ?3, 0, ?4, ?4) ON CONFLICT(id) DO UPDATE SET name = excluded.name, data = excluded.data, updated_at = excluded.updated_at",
                params![id, name, raw, now],
            )
            .map_err(|e| config_err("保存主题失败", e))?;
            Ok(ThemeRecord {
                id: id.clone(),
                name: name.to_string(),
                data: data.clone(),
                builtin: false,
                created_at: now.clone(),
                updated_at: now,
            })
        })
    }

    pub fn theme_delete(&self, id: &str) -> RpcResult<bool> {
        self.with_conn(|conn| {
            let builtin: Option<i64> = conn
                .query_row(
                    "SELECT builtin FROM themes WHERE id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| config_err("查询主题失败", e))?;
            if builtin == Some(1) {
                return Err(RpcError::invalid("内置主题不可删除"));
            }
            let n = conn
                .execute("DELETE FROM themes WHERE id = ?1", params![id])
                .map_err(|e| config_err("删除主题失败", e))?;
            Ok(n > 0)
        })
    }

    // ----- window states -----
    pub fn window_state_get(&self, window_id: &str) -> RpcResult<Option<WindowStateRecord>> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT window_id, state, updated_at FROM window_states WHERE window_id = ?1",
                params![window_id],
                |r| {
                    let raw: String = r.get(1)?;
                    Ok(WindowStateRecord {
                        window_id: r.get(0)?,
                        state: serde_json::from_str(&raw).unwrap_or(Value::Null),
                        updated_at: r.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(|e| config_err("读取窗口状态失败", e))
        })
    }

    pub fn window_state_set(&self, window_id: &str, state: Value) -> RpcResult<()> {
        let now = now_iso();
        let raw = serde_json::to_string(&state).map_err(|e| config_err("序列化窗口状态失败", e))?;
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO window_states(window_id, state, updated_at) VALUES (?1, ?2, ?3) ON CONFLICT(window_id) DO UPDATE SET state = excluded.state, updated_at = excluded.updated_at",
                params![window_id, raw, now],
            )
            .map_err(|e| config_err("保存窗口状态失败", e))?;
            Ok(())
        })
    }

    pub fn window_states_list(&self) -> RpcResult<Vec<WindowStateRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT window_id, state, updated_at FROM window_states ORDER BY updated_at DESC")
                .map_err(|e| config_err("查询窗口状态失败", e))?;
            let rows = stmt
                .query_map([], |r| {
                    let raw: String = r.get(1)?;
                    Ok(WindowStateRecord {
                        window_id: r.get(0)?,
                        state: serde_json::from_str(&raw).unwrap_or(Value::Null),
                        updated_at: r.get(2)?,
                    })
                })
                .map_err(|e| config_err("查询窗口状态失败", e))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| config_err("读取窗口状态失败", e))?);
            }
            Ok(out)
        })
    }

    // ----- ssh_keys -----
    pub fn keys_list(&self) -> RpcResult<Vec<KeyRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT id, name, algorithm, public_key, fingerprint_sha256, comment, has_passphrase, file_name, created_at, updated_at FROM ssh_keys ORDER BY created_at DESC")
                .map_err(|e| config_err("查询密钥失败", e))?;
            let rows = stmt
                .query_map([], |r| {
                    Ok(KeyRecord {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        algorithm: r.get(2)?,
                        public_key: r.get(3)?,
                        fingerprint_sha256: r.get(4)?,
                        comment: r.get(5)?,
                        has_passphrase: r.get::<_, i64>(6)? != 0,
                        file_name: r.get(7)?,
                        created_at: r.get(8)?,
                        updated_at: r.get(9)?,
                    })
                })
                .map_err(|e| config_err("查询密钥失败", e))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| config_err("读取密钥失败", e))?);
            }
            Ok(out)
        })
    }

    pub fn key_get(&self, id: &str) -> RpcResult<Option<KeyRecord>> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT id, name, algorithm, public_key, fingerprint_sha256, comment, has_passphrase, file_name, created_at, updated_at FROM ssh_keys WHERE id = ?1",
                params![id],
                |r| {
                    Ok(KeyRecord {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        algorithm: r.get(2)?,
                        public_key: r.get(3)?,
                        fingerprint_sha256: r.get(4)?,
                        comment: r.get(5)?,
                        has_passphrase: r.get::<_, i64>(6)? != 0,
                        file_name: r.get(7)?,
                        created_at: r.get(8)?,
                        updated_at: r.get(9)?,
                    })
                },
            )
            .optional()
            .map_err(|e| config_err("读取密钥失败", e))
        })
    }

    pub fn key_add(&self, rec: &KeyRecord) -> RpcResult<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO ssh_keys(id, name, algorithm, public_key, fingerprint_sha256, comment, has_passphrase, file_name, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![rec.id, rec.name, rec.algorithm, rec.public_key, rec.fingerprint_sha256, rec.comment, if rec.has_passphrase {1i64} else {0i64}, rec.file_name, rec.created_at, rec.updated_at],
            )
            .map_err(|e| config_err("保存密钥失败", e))?;
            Ok(())
        })
    }

    pub fn key_update(
        &self,
        id: &str,
        name: Option<&str>,
        has_passphrase: Option<bool>,
    ) -> RpcResult<()> {
        let now = now_iso();
        self.with_conn(|conn| {
            let cur = conn
                .query_row(
                    "SELECT name, has_passphrase FROM ssh_keys WHERE id = ?1",
                    params![id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0)),
                )
                .optional()
                .map_err(|e| config_err("读取密钥失败", e))?
                .ok_or_else(|| RpcError::new(codes::KEY_NOT_FOUND, "密钥不存在"))?;
            let new_name = name.map(|s| s.to_string()).unwrap_or(cur.0);
            let new_has = has_passphrase.unwrap_or(cur.1);
            conn.execute(
                "UPDATE ssh_keys SET name = ?1, has_passphrase = ?2, updated_at = ?3 WHERE id = ?4",
                params![new_name, if new_has { 1i64 } else { 0i64 }, now, id],
            )
            .map_err(|e| config_err("更新密钥失败", e))?;
            Ok(())
        })
    }

    pub fn key_delete(&self, id: &str) -> RpcResult<Option<KeyRecord>> {
        self.with_conn(|conn| {
            let rec = conn
                .query_row(
                    "SELECT id, name, algorithm, public_key, fingerprint_sha256, comment, has_passphrase, file_name, created_at, updated_at FROM ssh_keys WHERE id = ?1",
                    params![id],
                    |r| Ok(KeyRecord {
                        id: r.get(0)?, name: r.get(1)?, algorithm: r.get(2)?, public_key: r.get(3)?,
                        fingerprint_sha256: r.get(4)?, comment: r.get(5)?, has_passphrase: r.get::<_, i64>(6)? != 0,
                        file_name: r.get(7)?, created_at: r.get(8)?, updated_at: r.get(9)?,
                    }),
                )
                .optional()
                .map_err(|e| config_err("读取密钥失败", e))?;
            if rec.is_some() {
                conn.execute("DELETE FROM ssh_keys WHERE id = ?1", params![id])
                    .map_err(|e| config_err("删除密钥失败", e))?;
            }
            Ok(rec)
        })
    }
}

fn validate_folder_name(name: &str) -> RpcResult<String> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > 64 {
        return Err(RpcError::invalid("文件夹名称必须为 1..=64 个字符"));
    }
    if n.chars().any(|c| c.is_control()) {
        return Err(RpcError::invalid("文件夹名称不能包含控制字符"));
    }
    Ok(n.to_string())
}

fn validate_profile_name(name: &str) -> RpcResult<String> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > 128 {
        return Err(RpcError::invalid("会话名称必须为 1..=128 个字符"));
    }
    if n.chars().any(|c| c.is_control()) {
        return Err(RpcError::invalid("会话名称不能包含控制字符"));
    }
    Ok(n.to_string())
}

#[cfg(test)]
mod default_folder_tests {
    use super::*;
    use crate::ConfigStore;

    #[test]
    fn legacy_db_creates_protected_default_folder_and_adopts_orphans() {
        let path = std::env::temp_dir().join(format!(
            "rshell-default-folder-test-{}.db",
            uuid::Uuid::now_v7()
        ));
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                r#"
                CREATE TABLE folders (
                    id TEXT PRIMARY KEY, name TEXT NOT NULL, parent_id TEXT,
                    sort_order INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, updated_at TEXT NOT NULL
                );
                CREATE TABLE profiles (
                    id TEXT PRIMARY KEY, folder_id TEXT, name TEXT NOT NULL, kind TEXT NOT NULL,
                    sort_order INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, data TEXT NOT NULL
                );
                INSERT INTO folders(id,name,parent_id,sort_order,created_at,updated_at)
                    VALUES ('old-folder','TEST',NULL,0,'2026-01-01','2026-01-01');
                INSERT INTO profiles(id,folder_id,name,kind,sort_order,created_at,updated_at,data)
                    VALUES ('orphan',NULL,'临时会话','ssh',0,'2026-01-01','2026-01-01','{}');
                "#,
            )
            .unwrap();
        }
        let store = ConfigStore::open(&path).unwrap();
        let folders = store.list_folders().unwrap();
        let def = folders
            .iter()
            .find(|f| f.is_default)
            .expect("default folder exists");
        assert_eq!(def.name, "default");
        assert_eq!(def.parent_id, None);
        assert_eq!(folders.iter().filter(|f| f.is_default).count(), 1);
        assert_eq!(folders[0].id, def.id);
        let profiles = store.list_profiles().unwrap();
        let orphan = profiles.iter().find(|p| p.id == "orphan").unwrap();
        assert_eq!(orphan.folder_id.as_deref(), Some(def.id.as_str()));

        let err = store.folder_delete(&def.id).unwrap_err();
        assert_eq!(err.code, codes::PERMISSION_DENIED);
        let err = store.folder_update(&def.id, "renamed", None).unwrap_err();
        assert_eq!(err.code, codes::PERMISSION_DENIED);
        let err = store.folder_move(&def.id, None, 0).unwrap_err();
        assert_eq!(err.code, codes::PERMISSION_DENIED);

        let created = store
            .profile_create(None, None, "新会话", "ssh", serde_json::json!({}))
            .unwrap();
        assert_eq!(created.folder_id.as_deref(), Some(def.id.as_str()));
        let _ = std::fs::remove_file(&path);
    }
}
