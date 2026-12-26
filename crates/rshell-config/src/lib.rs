//! Local persistent configuration: SQLite metadata, settings and known_hosts.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rshell_proto::data_dir;
use rshell_types::{codes, RpcError, RpcResult};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

mod config_tables;
pub use config_tables::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnownHostEntry {
    pub host_key: String,
    pub key_type: String,
    pub public_key: String,
    pub fingerprint_sha256: String,
    pub known_hosts_line: String,
    pub source: String,
    pub added_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyStatus {
    Known {
        key_type: String,
        public_key: String,
        fingerprint_sha256: String,
    },
    Changed {
        known_fingerprints: Vec<String>,
    },
    Unknown,
}

pub struct ConfigStore {
    conn: Mutex<Connection>,
    path: PathBuf,
}

impl ConfigStore {
    pub fn open_default() -> RpcResult<Self> {
        let dir = data_dir();
        std::fs::create_dir_all(&dir)
            .map_err(|e| RpcError::new(codes::CONFIG_ERROR, format!("创建配置目录失败: {e}")))?;
        Self::open(dir.join("config.db"))
    }

    pub fn open(path: impl AsRef<Path>) -> RpcResult<Self> {
        let path = path.as_ref().to_path_buf();
        let conn = Connection::open(&path)
            .map_err(|e| RpcError::new(codes::CONFIG_ERROR, format!("打开配置数据库失败: {e}")))?;
        let store = Self {
            conn: Mutex::new(conn),
            path,
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> RpcResult<Self> {
        let conn = Connection::open_in_memory()
            .map_err(|e| RpcError::new(codes::CONFIG_ERROR, format!("打开内存数据库失败: {e}")))?;
        let store = Self {
            conn: Mutex::new(conn),
            path: PathBuf::from(":memory:"),
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn init_schema(&self) -> RpcResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            r#"
            PRAGMA journal_mode=WAL;
            CREATE TABLE IF NOT EXISTS known_hosts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                host_key TEXT NOT NULL,
                key_type TEXT NOT NULL,
                public_key TEXT NOT NULL,
                host_display TEXT NOT NULL,
                fingerprint_sha256 TEXT NOT NULL,
                known_hosts_line TEXT NOT NULL,
                marker TEXT,
                source TEXT NOT NULL,
                added_at TEXT NOT NULL,
                UNIQUE(host_key, key_type, public_key)
            );
            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            "#,
        )
        .map_err(|e| RpcError::new(codes::CONFIG_ERROR, format!("初始化配置数据库失败: {e}")))?;
        config_tables::init_config_schema(&conn)?;
        Ok(())
    }

    pub fn get_setting(&self, key: &str) -> RpcResult<Option<String>> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| RpcError::new(codes::CONFIG_ERROR, format!("读取设置失败: {e}")))
    }

    pub fn set_setting(&self, key: &str, value: &str) -> RpcResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )
        .map_err(|e| RpcError::new(codes::CONFIG_ERROR, format!("写入设置失败: {e}")))?;
        Ok(())
    }

    pub fn list_settings(&self) -> RpcResult<std::collections::BTreeMap<String, String>> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置数据库锁失效"))?;
        let mut stmt = conn
            .prepare("SELECT key, value FROM settings")
            .map_err(|e| RpcError::new(codes::CONFIG_ERROR, format!("查询设置失败：{e}")))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| RpcError::new(codes::CONFIG_ERROR, format!("查询设置失败：{e}")))?;
        let mut out = std::collections::BTreeMap::new();
        for row in rows {
            let (k, v) =
                row.map_err(|e| RpcError::new(codes::CONFIG_ERROR, format!("读取设置失败：{e}")))?;
            out.insert(k, v);
        }
        Ok(out)
    }

    pub fn delete_setting(&self, key: &str) -> RpcResult<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM settings WHERE key = ?1", params![key])
            .map_err(|e| RpcError::new(codes::CONFIG_ERROR, format!("删除设置失败: {e}")))?;
        Ok(())
    }

    pub fn default_ttl_seconds(&self) -> u64 {
        self.get_setting("daemon.default_ttl_seconds")
            .ok()
            .flatten()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| *v >= rshell_types::MIN_TTL_SECONDS && *v <= rshell_types::MAX_TTL_SECONDS)
            .unwrap_or(rshell_types::DEFAULT_TTL_SECONDS)
    }

    pub fn check_host_key(
        &self,
        host: &str,
        port: u16,
        key_type: &str,
        public_key: &str,
    ) -> RpcResult<HostKeyStatus> {
        let host_key = normalize_host_key(host, port);
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT key_type, public_key, fingerprint_sha256 FROM known_hosts WHERE host_key = ?1")
            .map_err(|e| RpcError::new(codes::CONFIG_ERROR, format!("查询 known_hosts 失败: {e}")))?;
        let rows = stmt
            .query_map(params![host_key], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| {
                RpcError::new(codes::CONFIG_ERROR, format!("查询 known_hosts 失败: {e}"))
            })?;
        let mut known_any = false;
        let mut fingerprints = Vec::new();
        for row in rows {
            let (kt, pk, fp) = row.map_err(|e| {
                RpcError::new(codes::CONFIG_ERROR, format!("读取 known_hosts 失败: {e}"))
            })?;
            known_any = true;
            fingerprints.push(fp.clone());
            if pk == public_key
                && (kt == key_type || pk_matches_ignoring_comment(&kt, &pk, key_type, public_key))
            {
                return Ok(HostKeyStatus::Known {
                    key_type: kt,
                    public_key: pk,
                    fingerprint_sha256: fp,
                });
            }
        }
        if known_any {
            Ok(HostKeyStatus::Changed {
                known_fingerprints: fingerprints,
            })
        } else {
            Ok(HostKeyStatus::Unknown)
        }
    }

    pub fn add_known_host(
        &self,
        host: &str,
        port: u16,
        key_type: &str,
        public_key: &str,
        fingerprint_sha256: &str,
        source: &str,
    ) -> RpcResult<bool> {
        let host_key = normalize_host_key(host, port);
        let host_display = host_key.clone();
        let known_hosts_line = format!("{host_key} {key_type} {public_key}");
        let added_at = chrono::Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let inserted = conn
            .execute(
                "INSERT OR IGNORE INTO known_hosts(host_key, key_type, public_key, host_display, fingerprint_sha256, known_hosts_line, marker, source, added_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8)",
                params![host_key, key_type, public_key, host_display, fingerprint_sha256, known_hosts_line, source, added_at],
            )
            .map_err(|e| RpcError::new(codes::CONFIG_ERROR, format!("写入 known_hosts 失败: {e}")))?;
        Ok(inserted > 0)
    }

    pub fn list_known_hosts(&self) -> RpcResult<Vec<KnownHostEntry>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT host_key, key_type, public_key, fingerprint_sha256, known_hosts_line, source, added_at FROM known_hosts ORDER BY id")
            .map_err(|e| RpcError::new(codes::CONFIG_ERROR, format!("查询 known_hosts 失败: {e}")))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(KnownHostEntry {
                    host_key: row.get(0)?,
                    key_type: row.get(1)?,
                    public_key: row.get(2)?,
                    fingerprint_sha256: row.get(3)?,
                    known_hosts_line: row.get(4)?,
                    source: row.get(5)?,
                    added_at: row.get(6)?,
                })
            })
            .map_err(|e| {
                RpcError::new(codes::CONFIG_ERROR, format!("查询 known_hosts 失败: {e}"))
            })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| {
                RpcError::new(codes::CONFIG_ERROR, format!("读取 known_hosts 失败: {e}"))
            })?);
        }
        Ok(out)
    }

    pub fn delete_known_host(
        &self,
        host_key: &str,
        key_type: &str,
        public_key: &str,
    ) -> RpcResult<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn
            .execute(
                "DELETE FROM known_hosts WHERE host_key = ?1 AND key_type = ?2 AND public_key = ?3",
                params![host_key, key_type, public_key],
            )
            .map_err(|e| {
                RpcError::new(codes::CONFIG_ERROR, format!("删除 known_hosts 失败: {e}"))
            })?;
        Ok(n > 0)
    }
}

fn pk_matches_ignoring_comment(
    _stored_type: &str,
    stored_key: &str,
    _key_type: &str,
    public_key: &str,
) -> bool {
    // Public keys are stored as OpenSSH "type base64" without comment.
    stored_key.trim() == public_key.trim()
}

/// OpenSSH known_hosts host field: default port 22 -> host; non-default -> [host]:port.
pub fn normalize_host_key(host: &str, port: u16) -> String {
    let h = host
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .to_ascii_lowercase();
    if port == 22 {
        h
    } else {
        format!("[{h}]:{port}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_key_normalization() {
        assert_eq!(normalize_host_key("Example.COM", 22), "example.com");
        assert_eq!(
            normalize_host_key("example.com", 2222),
            "[example.com]:2222"
        );
        assert_eq!(normalize_host_key("[::1]", 22), "::1");
    }

    #[test]
    fn known_hosts_flow() {
        let store = ConfigStore::open_in_memory().unwrap();
        assert_eq!(
            store.check_host_key("h", 22, "ssh-ed25519", "KEY").unwrap(),
            HostKeyStatus::Unknown
        );
        store
            .add_known_host(
                "h",
                22,
                "ssh-ed25519",
                "KEY",
                "SHA256:abc",
                "cli_accept_new",
            )
            .unwrap();
        assert!(matches!(
            store.check_host_key("H", 22, "ssh-ed25519", "KEY").unwrap(),
            HostKeyStatus::Known { .. }
        ));
        match store
            .check_host_key("h", 22, "ssh-ed25519", "OTHER")
            .unwrap()
        {
            HostKeyStatus::Changed { known_fingerprints } => {
                assert_eq!(known_fingerprints, vec!["SHA256:abc"])
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(store.list_known_hosts().unwrap().len(), 1);
        assert!(store.delete_known_host("h", "ssh-ed25519", "KEY").unwrap());
        assert!(!store.delete_known_host("h", "ssh-ed25519", "KEY").unwrap());
        assert_eq!(
            store.check_host_key("h", 22, "ssh-ed25519", "KEY").unwrap(),
            HostKeyStatus::Unknown
        );
    }

    #[test]
    fn settings_flow() {
        let store = ConfigStore::open_in_memory().unwrap();
        assert_eq!(store.default_ttl_seconds(), 3600);
        store
            .set_setting("daemon.default_ttl_seconds", "120")
            .unwrap();
        assert_eq!(store.default_ttl_seconds(), 120);
        store
            .set_setting("daemon.default_ttl_seconds", "5")
            .unwrap();
        assert_eq!(store.default_ttl_seconds(), 3600);
    }
}
