//! Milestone M3 backend: SFTP, quick commands, highlight/trigger
//! rules, session logging control, workspace lock and Xshell import.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use argon2::password_hash::{
    rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString,
};
use argon2::Argon2;
use rshell_types::{codes, RpcError, RpcResult, SessionOwnerKind};
use russh_sftp::client::SftpSession;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{ConnHandle, Core};

pub(crate) const SETTING_QUICKCMD: &str = "m3.quickcmd.v1";
pub(crate) const SETTING_HIGHLIGHT: &str = "m3.highlight.v1";
pub(crate) const SETTING_TRIGGER: &str = "m3.trigger.v1";
pub(crate) const SETTING_LOCK_HASH: &str = "security.master_password_hash";
pub(crate) const SETTING_AUTO_LOCK: &str = "security.auto_lock_minutes";
pub(crate) const SETTING_LOGGING: &str = "logging.config";
const MAX_EDITOR_FILE: u64 = 5 * 1024 * 1024;
const TRANSFER_CHUNK: usize = 256 * 1024;

#[derive(Default)]
pub(crate) struct M3Manager {
    pub sftp: Mutex<HashMap<String, Arc<SftpConn>>>,
    pub transfers: Mutex<HashMap<String, Arc<TransferState>>>,
    pub lock: Mutex<LockState>,
}

#[derive(Default)]
pub(crate) struct LockState {
    pub locked: bool,
    pub last_activity: Option<Instant>,
    pub recent_failures: Vec<Instant>,
}

pub(crate) struct SftpConn {
    pub sftp: Arc<SftpSession>,
    pub home: String,
    pub cwd: Mutex<String>,
}

pub(crate) struct TransferState {
    pub id: String,
    pub session_id: String,
    pub direction: String,
    pub local_path: String,
    pub remote_path: String,
    pub total: AtomicU64,
    pub transferred: AtomicU64,
    pub state: Mutex<String>,
    pub error: Mutex<Option<String>>,
    pub cancel: AtomicBool,
    pub started_at: u64,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn err(code: &str, msg: impl Into<String>) -> RpcError {
    RpcError::new(code, msg)
}

fn sftp_err(e: impl std::fmt::Display) -> RpcError {
    RpcError::new(codes::SFTP_IO_ERROR, format!("SFTP 操作失败：{e}"))
}

fn str_param<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(|x| x.as_str())
}

fn bool_param(v: &Value, k: &str, default: bool) -> bool {
    v.get(k).and_then(|x| x.as_bool()).unwrap_or(default)
}

fn session_id_param(params: &Value) -> Option<&str> {
    str_param(params, "sessionId").or_else(|| str_param(params, "session_id"))
}

fn authorize_m3_session(core: &Core, conn: &ConnHandle, sid: &str) -> RpcResult<()> {
    let handle = core.lookup_session(sid).ok_or_else(|| {
        if conn.is_cli() {
            err(codes::SESSION_NOT_FOUND, "会话不存在")
        } else {
            err(codes::PERMISSION_DENIED, "会话不存在或无权访问")
        }
    })?;
    let meta = handle
        .meta
        .lock()
        .map_err(|_| err(codes::INTERNAL_ERROR, "会话元数据锁失效"))?;
    if conn.is_cli() {
        if meta.owner.kind != SessionOwnerKind::Cli {
            return Err(err(codes::SESSION_NOT_FOUND, "会话不存在"));
        }
    } else if meta.owner.kind != SessionOwnerKind::Gui
        || meta.owner.owner_conn_id != conn.conn_num()
    {
        return Err(err(codes::PERMISSION_DENIED, "会话不存在或无权访问"));
    }
    Ok(())
}

fn core_config_get(core: &Core, key: &str) -> Option<String> {
    core.inner
        .config
        .lock()
        .ok()
        .and_then(|c| c.get_setting(key).ok().flatten())
}

fn core_config_set(core: &Core, key: &str, value: &str) -> RpcResult<()> {
    let cfg = core
        .inner
        .config
        .lock()
        .map_err(|_| err(codes::CONFIG_ERROR, "配置锁失效"))?;
    cfg.set_setting(key, value)
}

fn read_json<T: serde::de::DeserializeOwned + Default + Clone>(core: &Core, key: &str) -> T {
    core_config_get(core, key)
        .and_then(|raw| serde_json::from_str::<T>(&raw).ok())
        .unwrap_or_default()
}

fn write_json<T: serde::Serialize>(core: &Core, key: &str, value: &T) -> RpcResult<()> {
    let raw = serde_json::to_string(value)
        .map_err(|e| err(codes::INTERNAL_ERROR, format!("序列化失败：{e}")))?;
    core_config_set(core, key, &raw)
}

fn lock_payload(core: &Core) -> Value {
    let has = core_config_get(core, SETTING_LOCK_HASH)
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let auto = core_config_get(core, SETTING_AUTO_LOCK)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let locked = core.inner.m3.lock.lock().map(|s| s.locked).unwrap_or(false);
    json!({"locked": locked, "has_master_password": has, "auto_lock_minutes": auto})
}

impl Core {
    pub(crate) fn broadcast_lock_state(&self) {
        let payload = lock_payload(self);
        self.broadcast_gui("lock.state", payload);
    }

    /// Route M3 operation families. Returns None when the op does not belong to M3.
    pub(crate) async fn op_m3_family(
        self: &Core,
        conn: &ConnHandle,
        op: &str,
        params: Value,
    ) -> Option<RpcResult<Value>> {
        let family = op.starts_with("sftp.")
            || op.starts_with("quickcmd.")
            || op.starts_with("highlight.")
            || op.starts_with("trigger.")
            || op.starts_with("logs.")
            || op.starts_with("lock.")
            || op == "import.xshell";
        if !family {
            return None;
        }
        if !conn.is_gui_main() && !conn.is_cli() {
            return Some(Err(err(
                codes::PERMISSION_DENIED,
                "只有 CLI 或 GUI 主窗口连接可以访问工具与传输操作",
            )));
        }
        // 会话级工具/SFTP/日志必须按 owner 授权：CLI 只能访问自己的 Agent 会话，
        // GUI 主窗口只能访问自己的用户会话；其余情况（观察者）已在上方拒绝。
        if op.starts_with("logs.") {
            let Some(sid) = session_id_param(&params) else {
                return Some(Err(RpcError::invalid("缺少 session_id")));
            };
            if let Err(e) = authorize_m3_session(self, conn, sid) {
                return Some(Err(e));
            }
        } else if op.starts_with("sftp.") && op != "sftp.list_local" {
            let Some(sid) = session_id_param(&params) else {
                return Some(Err(RpcError::invalid("缺少 sessionId")));
            };
            if let Err(e) = authorize_m3_session(self, conn, sid) {
                return Some(Err(e));
            }
        }
        let res = match op {
            // ---- quick commands ----
            "quickcmd.list" => self.quickcmd_list(),
            "quickcmd.group.create"
            | "quickcmd.group.update"
            | "quickcmd.group.delete"
            | "quickcmd.group.reorder" => self.quickcmd_group(op, params),
            "quickcmd.command.create"
            | "quickcmd.command.update"
            | "quickcmd.command.delete"
            | "quickcmd.command.reorder"
            | "quickcmd.create"
            | "quickcmd.update"
            | "quickcmd.delete"
            | "quickcmd.reorder" => self.quickcmd_command(op, params),
            // ---- highlight ----
            "highlight.list" => self.list_rules(SETTING_HIGHLIGHT),
            "highlight.create" | "highlight.update" | "highlight.delete" | "highlight.reorder" => {
                self.rule_mutate(SETTING_HIGHLIGHT, op, params)
            }
            "highlight.match" => self.highlight_match(params),
            // ---- triggers ----
            "trigger.list" => self.list_rules(SETTING_TRIGGER),
            "trigger.create" | "trigger.update" | "trigger.delete" | "trigger.reorder" => {
                self.rule_mutate(SETTING_TRIGGER, op, params)
            }
            // ---- lock ----
            "lock.status" => Ok(lock_payload(self)),
            "lock.verify" => self.lock_verify(params),
            "lock.set_password" => self.lock_set_password(params),
            "lock.remove_password" => self.lock_remove_password(params),
            "lock.reset" => self.lock_reset(),
            "lock.lock" => self.lock_lock(),
            "lock.unlock" => self.lock_unlock(params),
            "lock.activity" => self.lock_activity(),
            "lock.configure" => self.lock_configure(params),
            // ---- logs ----
            "logs.session_toggle" => self.logs_session_toggle(params).await,
            "logs.session_status" => self.logs_session_status(params).await,
            // ---- import ----
            "import.xshell" => self.import_xshell(conn, params).await,
            // ---- sftp ----
            "sftp.open" => self.sftp_open(params).await,
            "sftp.close" => self.sftp_close(params).await,
            "sftp.list_remote" => self.sftp_list_remote(params).await,
            "sftp.list_local" => self.sftp_list_local(params).await,
            "sftp.mkdir" => self.sftp_mkdir(params).await,
            "sftp.rename" => self.sftp_rename(params).await,
            "sftp.delete" => self.sftp_delete(params).await,
            "sftp.chmod" => self.sftp_chmod(params).await,
            "sftp.transfer.start" => self.sftp_transfer_start(params).await,
            "sftp.transfer.list" => self.sftp_transfer_list(params),
            "sftp.transfer.cancel" => self.sftp_transfer_cancel(params),
            "sftp.transfer.cancel_all" => self.sftp_transfer_cancel_all(params),
            "sftp.transfer.clear_finished" => self.sftp_transfer_clear_finished(params),
            "sftp.transfer.resolve_conflict" => Ok(json!({"ok": true})),
            "sftp.file.read" => self.sftp_file_read(params).await,
            "sftp.file.save" => self.sftp_file_save(params).await,
            _ => return None,
        };
        Some(res)
    }

    // ------------------------------------------------------------------
    // Quick commands / highlight / trigger rules (settings JSON)
    // ------------------------------------------------------------------

    fn quickcmd_list(&self) -> RpcResult<Value> {
        let mut val: Value = read_json(self, SETTING_QUICKCMD);
        if !val.is_object() {
            val = json!({"groups": [], "commands": []});
        }
        Ok(val)
    }

    fn quickcmd_group(&self, op: &str, params: Value) -> RpcResult<Value> {
        let mut val = self.quickcmd_list()?;
        let groups = val
            .get_mut("groups")
            .and_then(|g| g.as_array_mut())
            .ok_or_else(|| err(codes::INTERNAL_ERROR, "quickcmd 数据损坏"))?;
        match op.rsplit('.').next().unwrap_or("") {
            "create" => {
                let id = format!("qg-{}", uuid::Uuid::now_v7());
                let name = str_param(&params, "name")
                    .unwrap_or("Quick Commands")
                    .to_string();
                let scope = str_param(&params, "scope").unwrap_or("global").to_string();
                let profile_id = params.get("profileId").cloned().unwrap_or(Value::Null);
                let order = groups.len() as i64;
                let g = json!({"id": id, "name": name, "scope": scope, "profileId": profile_id, "order": order});
                groups.push(g.clone());
                write_json(self, SETTING_QUICKCMD, &val)?;
                Ok(g)
            }
            "update" => {
                let id =
                    str_param(&params, "id").ok_or_else(|| RpcError::invalid("缺少分组 id"))?;
                let g = groups
                    .iter_mut()
                    .find(|g| g.get("id").and_then(|v| v.as_str()) == Some(id))
                    .ok_or_else(|| err(codes::SESSION_NOT_FOUND, "快速命令分组不存在"))?;
                if let Some(name) = str_param(&params, "name") {
                    g["name"] = json!(name);
                }
                if let Some(scope) = str_param(&params, "scope") {
                    g["scope"] = json!(scope);
                }
                if let Some(pid) = params.get("profileId") {
                    g["profileId"] = pid.clone();
                }
                let out = g.clone();
                write_json(self, SETTING_QUICKCMD, &val)?;
                Ok(out)
            }
            "delete" => {
                let id = str_param(&params, "id")
                    .ok_or_else(|| RpcError::invalid("缺少分组 id"))?
                    .to_string();
                groups.retain(|g| g.get("id").and_then(|v| v.as_str()) != Some(&id));
                if let Some(cmds) = val.get_mut("commands").and_then(|c| c.as_array_mut()) {
                    cmds.retain(|c| c.get("groupId").and_then(|v| v.as_str()) != Some(&id));
                }
                write_json(self, SETTING_QUICKCMD, &val)?;
                Ok(json!({"deleted": true}))
            }
            "reorder" => {
                let ids: Vec<String> = params
                    .get("ids")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                for (i, id) in ids.iter().enumerate() {
                    if let Some(g) = groups
                        .iter_mut()
                        .find(|g| g.get("id").and_then(|v| v.as_str()) == Some(id))
                    {
                        g["order"] = json!(i as i64);
                    }
                }
                groups.sort_by_key(|g| g.get("order").and_then(|v| v.as_i64()).unwrap_or(0));
                write_json(self, SETTING_QUICKCMD, &val)?;
                Ok(val)
            }
            _ => Err(RpcError::invalid("不支持的 quickcmd 分组操作")),
        }
    }

    fn quickcmd_command(&self, op: &str, params: Value) -> RpcResult<Value> {
        let mut val = self.quickcmd_list()?;
        let groups = val
            .get("groups")
            .and_then(|g| g.as_array())
            .cloned()
            .unwrap_or_default();
        let group_id = str_param(&params, "groupId")
            .or_else(|| str_param(&params, "group_id"))
            .map(String::from)
            .or_else(|| {
                groups
                    .first()
                    .and_then(|g| g.get("id").and_then(|v| v.as_str()).map(String::from))
            })
            .ok_or_else(|| RpcError::invalid("请先创建快速命令分组"))?;
        let cmds = val
            .get_mut("commands")
            .and_then(|c| c.as_array_mut())
            .ok_or_else(|| err(codes::INTERNAL_ERROR, "quickcmd 数据损坏"))?;
        match op.rsplit('.').next().unwrap_or("") {
            "create" => {
                let id = format!("qc-{}", uuid::Uuid::now_v7());
                let label = str_param(&params, "label")
                    .or_else(|| str_param(&params, "name"))
                    .unwrap_or("Command")
                    .to_string();
                let text = str_param(&params, "text")
                    .or_else(|| str_param(&params, "command"))
                    .unwrap_or("")
                    .to_string();
                let send_enter = bool_param(
                    &params,
                    "sendEnter",
                    bool_param(&params, "send_enter", true),
                );
                let order = cmds
                    .iter()
                    .filter(|c| c.get("groupId").and_then(|v| v.as_str()) == Some(&group_id))
                    .count() as i64;
                let c = json!({"id": id, "groupId": group_id, "label": label, "text": text, "sendEnter": send_enter, "order": order});
                cmds.push(c.clone());
                write_json(self, SETTING_QUICKCMD, &val)?;
                Ok(c)
            }
            "update" => {
                let id =
                    str_param(&params, "id").ok_or_else(|| RpcError::invalid("缺少命令 id"))?;
                let c = cmds
                    .iter_mut()
                    .find(|c| c.get("id").and_then(|v| v.as_str()) == Some(id))
                    .ok_or_else(|| err(codes::SESSION_NOT_FOUND, "快速命令不存在"))?;
                if let Some(label) =
                    str_param(&params, "label").or_else(|| str_param(&params, "name"))
                {
                    c["label"] = json!(label);
                }
                if let Some(text) =
                    str_param(&params, "text").or_else(|| str_param(&params, "command"))
                {
                    c["text"] = json!(text);
                }
                if let Some(group) =
                    str_param(&params, "groupId").or_else(|| str_param(&params, "group_id"))
                {
                    c["groupId"] = json!(group);
                }
                if params.get("sendEnter").is_some() || params.get("send_enter").is_some() {
                    c["sendEnter"] = json!(bool_param(
                        &params,
                        "sendEnter",
                        bool_param(&params, "send_enter", true)
                    ));
                }
                let out = c.clone();
                write_json(self, SETTING_QUICKCMD, &val)?;
                Ok(out)
            }
            "delete" => {
                let id = str_param(&params, "id")
                    .ok_or_else(|| RpcError::invalid("缺少命令 id"))?
                    .to_string();
                cmds.retain(|c| c.get("id").and_then(|v| v.as_str()) != Some(&id));
                write_json(self, SETTING_QUICKCMD, &val)?;
                Ok(json!({"deleted": true}))
            }
            "reorder" => {
                let ids: Vec<String> = params
                    .get("ids")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                for (i, id) in ids.iter().enumerate() {
                    if let Some(c) = cmds
                        .iter_mut()
                        .find(|c| c.get("id").and_then(|v| v.as_str()) == Some(id))
                    {
                        c["order"] = json!(i as i64);
                    }
                }
                cmds.sort_by_key(|c| c.get("order").and_then(|v| v.as_i64()).unwrap_or(0));
                write_json(self, SETTING_QUICKCMD, &val)?;
                Ok(val)
            }
            _ => Err(RpcError::invalid("不支持的 quickcmd 命令操作")),
        }
    }

    fn list_rules(&self, key: &str) -> RpcResult<Value> {
        let mut val: Value = read_json(self, key);
        if !val.is_array() {
            val = json!([]);
        }
        Ok(json!({"items": val}))
    }

    fn rule_mutate(&self, key: &str, op: &str, params: Value) -> RpcResult<Value> {
        let mut val = self.list_rules(key)?;
        let items = val.get_mut("items").and_then(|v| v.as_array_mut()).unwrap();
        let is_trigger = key == SETTING_TRIGGER;
        match op.rsplit('.').next().unwrap_or("") {
            "create" => {
                let mut obj = params.as_object().cloned().unwrap_or_default();
                let id = format!(
                    "{}-{}",
                    if is_trigger { "tr" } else { "hl" },
                    uuid::Uuid::now_v7()
                );
                obj.insert("id".into(), json!(id));
                if is_trigger {
                    let default_name = obj
                        .get("pattern")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Trigger")
                        .to_string();
                    obj.entry("name".to_string()).or_insert(json!(default_name));
                    obj.entry("enabled".to_string()).or_insert(json!(true));
                    obj.entry("isRegex".to_string()).or_insert(json!(true));
                    obj.entry("caseSensitive".to_string())
                        .or_insert(json!(false));
                    obj.entry("oncePerSession".to_string())
                        .or_insert(json!(false));
                    obj.entry("cooldownMs".to_string()).or_insert(json!(1000));
                    obj.entry("actions".to_string())
                        .or_insert(json!({"send": "", "notify": false, "sound": false}));
                } else {
                    obj.entry("enabled".to_string()).or_insert(json!(true));
                    obj.entry("isRegex".to_string()).or_insert(json!(true));
                    obj.entry("caseSensitive".to_string())
                        .or_insert(json!(false));
                    obj.entry("foreground".to_string())
                        .or_insert(json!("#ffd666"));
                    obj.entry("background".to_string()).or_insert(json!(""));
                    obj.entry("bold".to_string()).or_insert(json!(false));
                }
                obj.entry("order".to_string())
                    .or_insert(json!(items.len() as i64));
                let item = Value::Object(obj);
                // Basic validation before persisting.
                if let Some(p) = item.get("pattern").and_then(|v| v.as_str()) {
                    if p.is_empty() || p.len() > 512 {
                        return Err(RpcError::invalid("规则 pattern 长度必须在 1..=512"));
                    }
                    if item
                        .get("isRegex")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true)
                    {
                        regex::RegexBuilder::new(p)
                            .case_insensitive(
                                !item
                                    .get("caseSensitive")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false),
                            )
                            .size_limit(1 << 20)
                            .build()
                            .map_err(|e| RpcError::invalid(format!("正则无效：{e}")))?;
                    }
                } else {
                    return Err(RpcError::invalid("缺少 pattern"));
                }
                items.push(item.clone());
                write_json(self, key, &Value::Array(items.clone()))?;
                Ok(item)
            }
            "update" => {
                let id = str_param(&params, "id")
                    .ok_or_else(|| RpcError::invalid("缺少规则 id"))?
                    .to_string();
                let item = items
                    .iter_mut()
                    .find(|i| i.get("id").and_then(|v| v.as_str()) == Some(&id))
                    .ok_or_else(|| err(codes::SESSION_NOT_FOUND, "规则不存在"))?;
                if let Some(obj) = item.as_object_mut() {
                    if let Some(p) = params.as_object() {
                        for (k, v) in p {
                            if k != "id" {
                                obj.insert(k.clone(), v.clone());
                            }
                        }
                    }
                }
                let out = item.clone();
                write_json(self, key, &Value::Array(items.clone()))?;
                Ok(out)
            }
            "delete" => {
                let id = str_param(&params, "id")
                    .ok_or_else(|| RpcError::invalid("缺少规则 id"))?
                    .to_string();
                items.retain(|i| i.get("id").and_then(|v| v.as_str()) != Some(&id));
                write_json(self, key, &Value::Array(items.clone()))?;
                Ok(json!({"deleted": true}))
            }
            "reorder" => {
                let ids: Vec<String> = params
                    .get("ids")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                for (i, id) in ids.iter().enumerate() {
                    if let Some(item) = items
                        .iter_mut()
                        .find(|c| c.get("id").and_then(|v| v.as_str()) == Some(id))
                    {
                        item["order"] = json!(i as i64);
                    }
                }
                items.sort_by_key(|c| c.get("order").and_then(|v| v.as_i64()).unwrap_or(0));
                write_json(self, key, &Value::Array(items.clone()))?;
                Ok(val)
            }
            _ => Err(RpcError::invalid("不支持的规则操作")),
        }
    }

    fn highlight_match(&self, params: Value) -> RpcResult<Value> {
        let line = str_param(&params, "line").unwrap_or("");
        let rules = self.list_rules(SETTING_HIGHLIGHT)?;
        let mut matches = Vec::new();
        for rule in rules
            .get("items")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
        {
            if !rule
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
            {
                continue;
            }
            let Some(pattern) = rule.get("pattern").and_then(|v| v.as_str()) else {
                continue;
            };
            let is_regex = rule
                .get("isRegex")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let case = rule
                .get("caseSensitive")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let pat = if is_regex {
                pattern.to_string()
            } else {
                regex::escape(pattern)
            };
            if let Ok(re) = regex::RegexBuilder::new(&pat)
                .case_insensitive(!case)
                .build()
            {
                for m in re.find_iter(line).take(200) {
                    matches.push(json!({"rule_id": rule.get("id"), "start": m.start(), "end": m.end(), "foreground": rule.get("foreground"), "background": rule.get("background"), "bold": rule.get("bold")}));
                }
            }
        }
        Ok(json!({"matches": matches}))
    }

    // ------------------------------------------------------------------
    // Workspace lock (TOOL-06)
    // ------------------------------------------------------------------

    fn lock_verify(&self, params: Value) -> RpcResult<Value> {
        let hashed = core_config_get(self, SETTING_LOCK_HASH)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| err(codes::LOCK_NO_MASTER_PASSWORD, "尚未设置主密码"))?;
        {
            let mut st = self
                .inner
                .m3
                .lock
                .lock()
                .map_err(|_| err(codes::INTERNAL_ERROR, "锁状态失效"))?;
            let now = Instant::now();
            st.recent_failures
                .retain(|t| now.duration_since(*t) < std::time::Duration::from_secs(60));
            if st.recent_failures.len() >= 5 {
                return Err(err(codes::LOCK_RATE_LIMITED, "尝试过于频繁，请稍后再试"));
            }
        }
        let password =
            str_param(&params, "password").ok_or_else(|| RpcError::invalid("缺少主密码"))?;
        let parsed =
            PasswordHash::new(&hashed).map_err(|_| err(codes::INTERNAL_ERROR, "主密码哈希损坏"))?;
        match Argon2::default().verify_password(password.as_bytes(), &parsed) {
            Ok(_) => {
                if let Ok(mut st) = self.inner.m3.lock.lock() {
                    st.recent_failures.clear();
                }
                Ok(json!({"ok": true}))
            }
            Err(_) => {
                if let Ok(mut st) = self.inner.m3.lock.lock() {
                    st.recent_failures.push(Instant::now());
                }
                Err(err(codes::AUTH_FAILED, "主密码错误"))
            }
        }
    }

    fn lock_set_password(&self, params: Value) -> RpcResult<Value> {
        let pwd = str_param(&params, "password").ok_or_else(|| RpcError::invalid("缺少主密码"))?;
        if pwd.chars().count() < 8 {
            return Err(RpcError::invalid("主密码至少 8 个字符"));
        }
        if pwd.len() > 1024 {
            return Err(RpcError::invalid("主密码过长"));
        }
        let salt = SaltString::generate(&mut OsRng);
        let hash = Argon2::default()
            .hash_password(pwd.as_bytes(), &salt)
            .map_err(|e| err(codes::INTERNAL_ERROR, format!("生成主密码哈希失败：{e}")))?;
        core_config_set(self, SETTING_LOCK_HASH, &hash.to_string())?;
        if let Ok(mut st) = self.inner.m3.lock.lock() {
            st.locked = false;
        }
        self.broadcast_lock_state();
        Ok(lock_payload(self))
    }

    fn lock_remove_password(&self, params: Value) -> RpcResult<Value> {
        let _ = self.lock_verify(params)?;
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| err(codes::CONFIG_ERROR, "配置锁失效"))?;
        let _ = cfg.delete_setting(SETTING_LOCK_HASH);
        let _ = cfg.delete_setting(SETTING_AUTO_LOCK);
        drop(cfg);
        if let Ok(mut st) = self.inner.m3.lock.lock() {
            st.locked = false;
        }
        self.broadcast_lock_state();
        Ok(lock_payload(self))
    }

    fn lock_reset(&self) -> RpcResult<Value> {
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| err(codes::CONFIG_ERROR, "配置锁失效"))?;
        let _ = cfg.delete_setting(SETTING_LOCK_HASH);
        let _ = cfg.delete_setting(SETTING_AUTO_LOCK);
        drop(cfg);
        if let Ok(mut st) = self.inner.m3.lock.lock() {
            st.locked = false;
            st.recent_failures.clear();
        }
        self.broadcast_lock_state();
        Ok(lock_payload(self))
    }

    fn lock_lock(&self) -> RpcResult<Value> {
        let has = core_config_get(self, SETTING_LOCK_HASH)
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        if !has {
            return Err(err(codes::LOCK_NO_MASTER_PASSWORD, "尚未设置主密码"));
        }
        if let Ok(mut st) = self.inner.m3.lock.lock() {
            st.locked = true;
        }
        self.broadcast_lock_state();
        Ok(lock_payload(self))
    }

    fn lock_unlock(&self, params: Value) -> RpcResult<Value> {
        let _ = self.lock_verify(params)?;
        if let Ok(mut st) = self.inner.m3.lock.lock() {
            st.locked = false;
            st.last_activity = Some(Instant::now());
        }
        self.broadcast_lock_state();
        Ok(lock_payload(self))
    }

    fn lock_activity(&self) -> RpcResult<Value> {
        if let Ok(mut st) = self.inner.m3.lock.lock() {
            st.last_activity = Some(Instant::now());
        }
        Ok(json!({"ok": true}))
    }

    fn lock_configure(&self, params: Value) -> RpcResult<Value> {
        let minutes = params
            .get("autoLockMinutes")
            .or_else(|| params.get("auto_lock_minutes"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        if minutes > 1440 {
            return Err(RpcError::invalid("自动锁定时间超过 1440 分钟"));
        }
        core_config_set(self, SETTING_AUTO_LOCK, &minutes.to_string())?;
        self.broadcast_lock_state();
        Ok(lock_payload(self))
    }

    /// Called from the daemon ticker: lock when the configured idle time elapsed.
    pub fn lock_tick(&self) {
        let minutes = core_config_get(self, SETTING_AUTO_LOCK)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        if minutes == 0 {
            return;
        }
        let has = core_config_get(self, SETTING_LOCK_HASH)
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        if !has {
            return;
        }
        let should = {
            let mut st = match self.inner.m3.lock.lock() {
                Ok(s) => s,
                Err(_) => return,
            };
            if st.locked {
                false
            } else {
                let base = st.last_activity.unwrap_or_else(|| {
                    st.last_activity = Some(Instant::now());
                    Instant::now()
                });
                if base.elapsed() >= std::time::Duration::from_secs(minutes * 60) {
                    st.locked = true;
                    true
                } else {
                    false
                }
            }
        };
        if should {
            self.broadcast_lock_state();
        }
    }

    // ------------------------------------------------------------------
    // Xshell import (TOOL-07)
    // ------------------------------------------------------------------

    async fn import_xshell(&self, conn: &ConnHandle, params: Value) -> RpcResult<Value> {
        let paths: Vec<String> = if let Some(arr) = params.get("paths").and_then(|v| v.as_array()) {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        } else if let Some(p) = str_param(&params, "path") {
            vec![p.to_string()]
        } else if let Some(p) = str_param(&params, "source_dir") {
            vec![p.to_string()]
        } else {
            return Err(RpcError::invalid("缺少 paths"));
        };
        if paths.is_empty() {
            return Err(RpcError::invalid("paths 不能为空"));
        }
        let target_folder_id = str_param(&params, "targetFolderId")
            .or_else(|| str_param(&params, "target_folder_id"))
            .map(String::from);
        let mut files: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
        for p in paths {
            let path = PathBuf::from(&p);
            if path.is_dir() {
                let mut found = Vec::new();
                collect_xsh_files(&path, &mut found)?;
                for f in found {
                    files.push((f, Some(path.clone())));
                }
            } else if path.is_file() {
                files.push((path, None));
            } else {
                return Err(err(codes::INVALID_PATH, format!("路径不存在：{p}")));
            }
            if files.len() > 5000 {
                return Err(err(codes::RESOURCE_LIMIT, "Xshell 导入文件数量超过 5000"));
            }
        }
        let mut report = json!({
            "imported": 0, "imported_with_warnings": 0, "skipped": 0, "failed": 0,
            "items": [], "reasons": {}
        });
        let mut imported = 0u64;
        let mut with_warnings = 0u64;
        let mut skipped = 0u64;
        let mut failed = 0u64;
        let mut items = Vec::new();
        // Preserve folder hierarchy below target_folder_id by creating folders on demand.
        let mut folder_cache: HashMap<String, String> = HashMap::new();
        for (file, root_dir) in files {
            if file
                .metadata()
                .map(|m| m.len() > 2 * 1024 * 1024)
                .unwrap_or(false)
            {
                failed += 1;
                items.push(json!({"file": file.display().to_string(), "status": "failed", "reason": "PARSE_ERROR", "message": "单文件超过 2 MiB"}));
                continue;
            }
            let parsed = match parse_xsh(&file) {
                Ok(p) => p,
                Err(msg) => {
                    failed += 1;
                    items.push(json!({"file": file.display().to_string(), "status": "failed", "reason": "PARSE_ERROR", "message": msg}));
                    continue;
                }
            };
            let protocol = parsed
                .get("protocol")
                .map(|s| s.to_lowercase())
                .unwrap_or_else(|| "ssh".into());
            if protocol != "ssh" {
                skipped += 1;
                items.push(json!({"file": file.display().to_string(), "status": "skipped", "reason": "UNSUPPORTED_PROTOCOL", "message": format!("不支持的协议：{protocol}")}));
                continue;
            }
            let Some(host) = parsed.get("host").filter(|s| !s.trim().is_empty()) else {
                failed += 1;
                items.push(json!({"file": file.display().to_string(), "status": "failed", "reason": "PARSE_ERROR", "message": "缺少 Host"}));
                continue;
            };
            let port: u64 = parsed
                .get("port")
                .and_then(|s| s.parse().ok())
                .unwrap_or(22);
            if !(1..=65535).contains(&port) {
                failed += 1;
                items.push(json!({"file": file.display().to_string(), "status": "failed", "reason": "INVALID_PORT", "message": "端口无效"}));
                continue;
            }
            let user = parsed
                .get("username")
                .cloned()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "root".into());
            let mut warnings: Vec<&str> = Vec::new();
            if parsed
                .keys()
                .any(|k| k.contains("password") || k.contains("passphrase") || k.contains("passwd"))
            {
                warnings.push("CREDENTIAL_REENTRY_REQUIRED");
            }
            if parsed.keys().any(|k| k.contains("key") && k != "hostkey") {
                warnings.push("KEY_SELECT_REQUIRED");
            }
            // Preserve relative folder hierarchy only for directory imports; single-file imports use target/root.
            let rel_dir = root_dir.as_ref().and_then(|root| {
                file.parent()
                    .and_then(|p| p.strip_prefix(root).ok())
                    .filter(|p| !p.as_os_str().is_empty())
            });
            let mut folder_id: Option<String> = target_folder_id.clone();
            if let Some(rel) = rel_dir {
                let mut key = String::new();
                let mut parent = target_folder_id.clone();
                for comp in rel.components() {
                    let name = comp.as_os_str().to_string_lossy().to_string();
                    if name.is_empty() {
                        continue;
                    }
                    if !key.is_empty() {
                        key.push('/');
                    }
                    key.push_str(&name);
                    if let Some(cached) = folder_cache.get(&key) {
                        parent = Some(cached.clone());
                        folder_id = parent.clone();
                        continue;
                    }
                    let r = self
                        .op_config_family(
                            conn,
                            "config.folder.create",
                            json!({"name": name, "parentId": parent}),
                        )
                        .await;
                    match r {
                        Some(Ok(v)) => {
                            let fid = v.get("id").and_then(|x| x.as_str()).map(String::from);
                            if let Some(id) = &fid {
                                folder_cache.insert(key.clone(), id.clone());
                            }
                            parent = fid.clone();
                            folder_id = fid;
                        }
                        _ => break,
                    }
                }
            }
            let name = file
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Imported Session")
                .to_string();
            let cols: u64 = parsed
                .get("cols")
                .and_then(|s| s.parse().ok())
                .unwrap_or(120)
                .clamp(2, 1000);
            let rows: u64 = parsed
                .get("rows")
                .and_then(|s| s.parse().ok())
                .unwrap_or(30)
                .clamp(2, 1000);
            let encoding = parsed.get("encoding").cloned().unwrap_or_default();
            let mut profile = json!({
                "name": name,
                "kind": "ssh",
                "folderId": folder_id,
                "connection": {
                    "host": host,
                    "port": port,
                    "user": user,
                    "termType": parsed.get("termtype").cloned().unwrap_or_else(|| "xterm-256color".into()),
                    "connectTimeoutSecs": 15,
                    "serverAliveIntervalSecs": 60,
                    "shell": "auto",
                    "initialCols": cols,
                    "initialRows": rows,
                    "initialEncoding": encoding,
                },
                "auth": {"methods": ["publickey", "agent", "password", "keyboard-interactive"], "keyId": null, "passwordRef": null},
                "appearance": {"fontFamily": "Consolas", "fontSize": parsed.get("fontsize").and_then(|s| s.parse::<f64>().ok()).unwrap_or(14.0), "theme": "default"},
                "importedFrom": { "file": file.display().to_string(), "source": "xshell" },
            });
            if parsed.get("description").is_some() {
                profile["description"] = json!(parsed["description"]);
            }
            let create = match self
                .op_config_family(conn, "config.profile.create", json!({"profile": profile}))
                .await
            {
                Some(Ok(v)) => v,
                Some(Err(e)) => {
                    failed += 1;
                    items.push(json!({"file": file.display().to_string(), "status": "failed", "reason": e.code, "message": e.message}));
                    continue;
                }
                None => {
                    failed += 1;
                    continue;
                }
            };
            let status = if warnings.is_empty() {
                "imported"
            } else {
                "imported_with_warnings"
            };
            if warnings.is_empty() {
                imported += 1;
            } else {
                with_warnings += 1;
            }
            items.push(json!({"file": file.display().to_string(), "status": status, "profile_id": create.get("id"), "warnings": warnings}));
        }
        report["imported"] = json!(imported);
        report["imported_with_warnings"] = json!(with_warnings);
        report["skipped"] = json!(skipped);
        report["failed"] = json!(failed);
        report["items"] = json!(items);
        if failed > 0 && imported == 0 && with_warnings == 0 {
            report["status"] = json!("failed");
        } else if failed > 0 || skipped > 0 || with_warnings > 0 {
            report["status"] = json!("partial");
        } else {
            report["status"] = json!("completed");
        }
        Ok(report)
    }

    // ------------------------------------------------------------------
    // SFTP (partial implementation continues below)
    // ------------------------------------------------------------------

    async fn sftp_handle(&self, session_id: &str) -> RpcResult<Arc<SftpSession>> {
        if let Some(c) = self
            .inner
            .m3
            .sftp
            .lock()
            .ok()
            .and_then(|m| m.get(session_id).cloned())
        {
            return Ok(c.sftp.clone());
        }
        let handle = {
            let sh = self
                .lookup_session(session_id)
                .ok_or_else(|| err(codes::SESSION_NOT_FOUND, "会话不存在"))?;
            let h = sh
                .ssh_handle
                .as_ref()
                .and_then(|x| x.lock().ok().and_then(|g| g.clone()));
            h.ok_or_else(|| err(codes::SFTP_NOT_AVAILABLE, "该会话不支持 SFTP"))?
        };
        let channel = handle.channel_open_session().await.map_err(|e| {
            err(
                codes::SFTP_NOT_AVAILABLE,
                format!("打开 SFTP 通道失败：{e}"),
            )
        })?;
        channel.request_subsystem(true, "sftp").await.map_err(|e| {
            err(
                codes::SFTP_NOT_AVAILABLE,
                format!("请求 SFTP 子系统失败：{e}"),
            )
        })?;
        let stream = channel.into_stream();
        let sftp =
            tokio::time::timeout(std::time::Duration::from_secs(15), SftpSession::new(stream))
                .await
                .map_err(|_| err(codes::SFTP_NOT_AVAILABLE, "SFTP 初始化超时"))?
                .map_err(|e| err(codes::SFTP_NOT_AVAILABLE, format!("SFTP 子系统不可用：{e}")))?;
        let home = sftp
            .canonicalize(".")
            .await
            .map(|s| s.to_string())
            .unwrap_or_else(|_| "/".to_string());
        let conn = Arc::new(SftpConn {
            sftp: Arc::new(sftp),
            home: home.clone(),
            cwd: Mutex::new(home.clone()),
        });
        self.inner
            .m3
            .sftp
            .lock()
            .map_err(|_| err(codes::INTERNAL_ERROR, "SFTP 状态失效"))?
            .insert(session_id.to_string(), conn);
        Ok(self
            .inner
            .m3
            .sftp
            .lock()
            .ok()
            .and_then(|m| m.get(session_id).map(|c| c.sftp.clone()))
            .unwrap())
    }

    async fn sftp_open(&self, params: Value) -> RpcResult<Value> {
        let sid = str_param(&params, "sessionId")
            .or_else(|| str_param(&params, "session_id"))
            .ok_or_else(|| RpcError::invalid("缺少 sessionId"))?;
        let _ = self.sftp_handle(sid).await?;
        let conn = self
            .inner
            .m3
            .sftp
            .lock()
            .ok()
            .and_then(|m| m.get(sid).cloned())
            .ok_or_else(|| err(codes::SFTP_NOT_AVAILABLE, "SFTP 未打开"))?;
        Ok(
            json!({"session_id": sid, "home": conn.home, "cwd": conn.cwd.lock().map(|c| c.clone()).unwrap_or_default(), "sep": "/"}),
        )
    }

    async fn sftp_close(&self, params: Value) -> RpcResult<Value> {
        let sid = str_param(&params, "sessionId")
            .or_else(|| str_param(&params, "session_id"))
            .ok_or_else(|| RpcError::invalid("缺少 sessionId"))?;
        self.inner
            .m3
            .sftp
            .lock()
            .map_err(|_| err(codes::INTERNAL_ERROR, "SFTP 状态失效"))?
            .remove(sid);
        self.broadcast_gui("sftp.closed", json!({"session_id": sid}));
        Ok(json!({"closed": true}))
    }

    async fn sftp_list_remote(&self, params: Value) -> RpcResult<Value> {
        let sid = str_param(&params, "sessionId")
            .or_else(|| str_param(&params, "session_id"))
            .ok_or_else(|| RpcError::invalid("缺少 sessionId"))?;
        let sftp = self.sftp_handle(sid).await?;
        let raw_path = str_param(&params, "path").unwrap_or("");
        let cwd = self
            .inner
            .m3
            .sftp
            .lock()
            .ok()
            .and_then(|m| {
                m.get(sid)
                    .and_then(|c| c.cwd.lock().ok().map(|g| g.clone()))
            })
            .unwrap_or_else(|| "/".into());
        let path = resolve_remote(&cwd, raw_path);
        let mut entries = Vec::new();
        let rd = sftp.read_dir(path.clone()).await.map_err(sftp_err)?;
        for entry in rd {
            let name = entry.file_name().to_string();
            let meta = entry.metadata();
            let full = entry.path().to_string();
            let is_dir = meta.is_dir();
            let is_symlink = meta.is_symlink();
            let size = meta.size.unwrap_or(0);
            let mtime = meta.mtime.unwrap_or(0);
            let mode = meta.permissions.unwrap_or(0);
            entries.push(json!({
                "name": name, "path": full, "isDir": is_dir, "isSymlink": is_symlink,
                "size": size, "modified": mtime, "mode": mode,
                "files": "", "permissions": format_mode(mode),
            }));
        }
        if let Ok(mut map) = self.inner.m3.sftp.lock() {
            if let Some(c) = map.get(sid) {
                if let Ok(mut cw) = c.cwd.lock() {
                    *cw = path.clone();
                }
            }
        }
        sort_entries(&mut entries);
        Ok(json!({"path": path, "entries": entries}))
    }

    async fn sftp_list_local(&self, params: Value) -> RpcResult<Value> {
        let raw = str_param(&params, "path").unwrap_or("");
        let path = if raw.trim().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        } else {
            PathBuf::from(raw)
        };
        let path = if path.is_relative() {
            std::env::current_dir()
                .map(|d| d.join(&path))
                .unwrap_or(path)
        } else {
            path
        };
        if !path.is_dir() {
            return Err(err(
                codes::INVALID_PATH,
                format!("本地目录不存在：{}", path.display()),
            ));
        }
        let mut entries = Vec::new();
        let rd = std::fs::read_dir(&path)
            .map_err(|e| err(codes::FILE_IO_ERROR, format!("读取本地目录失败：{e}")))?;
        for entry in rd.flatten() {
            let md = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            let name = entry.file_name().to_string_lossy().to_string();
            let is_symlink = entry.file_type().map(|t| t.is_symlink()).unwrap_or(false);
            let is_dir = md.is_dir();
            let mtime = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let mode = if is_dir { 0o755 } else { 0o644 };
            entries.push(json!({
                "name": name, "path": entry.path().to_string_lossy().to_string(),
                "isDir": is_dir, "isSymlink": is_symlink, "size": if is_dir { 0 } else { md.len() },
                "modified": mtime, "mode": mode, "permissions": format_mode(mode),
            }));
        }
        sort_entries(&mut entries);
        let parent = path.parent().map(|p| p.to_string_lossy().to_string());
        Ok(
            json!({"path": path.to_string_lossy().to_string(), "parent": parent, "entries": entries}),
        )
    }

    async fn sftp_mkdir(&self, params: Value) -> RpcResult<Value> {
        let sid = str_param(&params, "sessionId")
            .or_else(|| str_param(&params, "session_id"))
            .ok_or_else(|| RpcError::invalid("缺少 sessionId"))?;
        let sftp = self.sftp_handle(sid).await?;
        let cwd = self.remote_cwd(sid);
        let path = resolve_remote(
            &cwd,
            str_param(&params, "path").ok_or_else(|| RpcError::invalid("缺少 path"))?,
        );
        sftp.create_dir(&path).await.map_err(sftp_err)?;
        Ok(json!({"path": path}))
    }

    async fn sftp_rename(&self, params: Value) -> RpcResult<Value> {
        let sid = str_param(&params, "sessionId")
            .or_else(|| str_param(&params, "session_id"))
            .ok_or_else(|| RpcError::invalid("缺少 sessionId"))?;
        let sftp = self.sftp_handle(sid).await?;
        let cwd = self.remote_cwd(sid);
        let old = resolve_remote(
            &cwd,
            str_param(&params, "oldPath")
                .or_else(|| str_param(&params, "from"))
                .ok_or_else(|| RpcError::invalid("缺少 oldPath"))?,
        );
        let new = resolve_remote(
            &cwd,
            str_param(&params, "newPath")
                .or_else(|| str_param(&params, "to"))
                .ok_or_else(|| RpcError::invalid("缺少 newPath"))?,
        );
        if sftp.metadata(&new).await.is_ok() {
            return Err(err(codes::SFTP_CONFLICT, "目标已存在"));
        }
        sftp.rename(&old, &new).await.map_err(sftp_err)?;
        Ok(json!({"oldPath": old, "newPath": new}))
    }

    async fn sftp_delete(&self, params: Value) -> RpcResult<Value> {
        let sid = str_param(&params, "sessionId")
            .or_else(|| str_param(&params, "session_id"))
            .ok_or_else(|| RpcError::invalid("缺少 sessionId"))?;
        let sftp = self.sftp_handle(sid).await?;
        let cwd = self.remote_cwd(sid);
        let path = resolve_remote(
            &cwd,
            str_param(&params, "path").ok_or_else(|| RpcError::invalid("缺少 path"))?,
        );
        let md = match sftp.symlink_metadata(&path).await {
            Ok(m) => m,
            Err(_) => return Err(err(codes::SFTP_NOT_FOUND, "远端路径不存在")),
        };
        if md.is_dir() && !md.is_symlink() {
            self.sftp_remove_dir_recursive(&sftp, &path).await?;
        } else {
            sftp.remove_file(&path).await.map_err(sftp_err)?;
        }
        Ok(json!({"deleted": true}))
    }

    async fn sftp_remove_dir_recursive(
        &self,
        sftp: &Arc<SftpSession>,
        path: &str,
    ) -> RpcResult<()> {
        let mut stack = vec![path.to_string()];
        let mut dirs = Vec::new();
        while let Some(dir) = stack.pop() {
            dirs.push(dir.clone());
            let rd = sftp.read_dir(dir.clone()).await.map_err(sftp_err)?;
            for entry in rd {
                let meta = entry.metadata();
                let full = entry.path().to_string();
                if meta.is_dir() && !meta.is_symlink() {
                    stack.push(full);
                } else {
                    sftp.remove_file(&full).await.map_err(sftp_err)?;
                }
            }
        }
        for dir in dirs.into_iter().rev() {
            sftp.remove_dir(&dir).await.map_err(sftp_err)?;
        }
        Ok(())
    }

    async fn sftp_chmod(&self, params: Value) -> RpcResult<Value> {
        let sid = str_param(&params, "sessionId")
            .or_else(|| str_param(&params, "session_id"))
            .ok_or_else(|| RpcError::invalid("缺少 sessionId"))?;
        let sftp = self.sftp_handle(sid).await?;
        let cwd = self.remote_cwd(sid);
        let path = resolve_remote(
            &cwd,
            str_param(&params, "path").ok_or_else(|| RpcError::invalid("缺少 path"))?,
        );
        let raw = params.get("mode").or_else(|| params.get("permissions"));
        let mode = match raw {
            Some(Value::Number(n)) => n.as_u64().unwrap_or(0o644) as u32,
            Some(Value::String(s)) => {
                u32::from_str_radix(s.trim().trim_start_matches('0'), 8).unwrap_or(0o644)
            }
            _ => return Err(RpcError::invalid("缺少 mode")),
        };
        let mut meta = sftp.metadata(&path).await.map_err(sftp_err)?;
        meta.permissions = Some(mode);
        sftp.set_metadata(&path, meta).await.map_err(sftp_err)?;
        Ok(json!({"path": path, "mode": mode}))
    }

    fn remote_cwd(&self, sid: &str) -> String {
        self.inner
            .m3
            .sftp
            .lock()
            .ok()
            .and_then(|m| {
                m.get(sid)
                    .and_then(|c| c.cwd.lock().ok().map(|g| g.clone()))
            })
            .unwrap_or_else(|| "/".into())
    }

    async fn sftp_transfer_start(&self, params: Value) -> RpcResult<Value> {
        let sid = str_param(&params, "sessionId")
            .or_else(|| str_param(&params, "session_id"))
            .ok_or_else(|| RpcError::invalid("缺少 sessionId"))?;
        let sftp = self.sftp_handle(sid).await?;
        let direction = str_param(&params, "direction")
            .unwrap_or("upload")
            .to_lowercase();
        if direction != "upload" && direction != "download" {
            return Err(RpcError::invalid("direction 必须为 upload 或 download"));
        }
        let local_path = str_param(&params, "localPath")
            .or_else(|| str_param(&params, "local_path"))
            .ok_or_else(|| RpcError::invalid("缺少 localPath"))?
            .to_string();
        let cwd = self.remote_cwd(sid);
        let remote_raw = str_param(&params, "remotePath")
            .or_else(|| str_param(&params, "remote_path"))
            .ok_or_else(|| RpcError::invalid("缺少 remotePath"))?;
        let remote_path = resolve_remote(&cwd, remote_raw);
        let conflict = str_param(&params, "conflict")
            .unwrap_or("overwrite")
            .to_lowercase();
        let id = format!("tr-{}", uuid::Uuid::now_v7());
        let state = Arc::new(TransferState {
            id: id.clone(),
            session_id: sid.to_string(),
            direction: direction.clone(),
            local_path: local_path.clone(),
            remote_path: remote_path.clone(),
            total: AtomicU64::new(0),
            transferred: AtomicU64::new(0),
            state: Mutex::new("queued".into()),
            error: Mutex::new(None),
            cancel: AtomicBool::new(false),
            started_at: now_secs(),
        });
        self.inner
            .m3
            .transfers
            .lock()
            .map_err(|_| err(codes::INTERNAL_ERROR, "传输状态失效"))?
            .insert(id.clone(), state.clone());
        let core = self.clone();
        let st = state.clone();
        let sftp2 = sftp.clone();
        let sid2 = sid.to_string();
        let dir2 = direction.clone();
        let lp2 = local_path.clone();
        let rp2 = remote_path.clone();
        tokio::spawn(async move {
            *st.state.lock().unwrap() = "running".into();
            core.broadcast_gui("sftp.transfer.state", transfer_json(&st));
            let res = match dir2.as_str() {
                "upload" => run_upload(&core, &sftp2, &st, &lp2, &rp2, &conflict).await,
                _ => run_download(&core, &sftp2, &st, &lp2, &rp2, &conflict).await,
            };
            match res {
                Ok(_) => {
                    if st.cancel.load(Ordering::SeqCst) {
                        *st.state.lock().unwrap() = "cancelled".into();
                    } else {
                        *st.state.lock().unwrap() = "completed".into();
                    }
                }
                Err(e) => {
                    if st.cancel.load(Ordering::SeqCst) {
                        *st.state.lock().unwrap() = "cancelled".into();
                    } else {
                        *st.state.lock().unwrap() = "failed".into();
                        *st.error.lock().unwrap() = Some(e.message);
                    }
                }
            }
            core.broadcast_gui("sftp.transfer.state", transfer_json(&st));
            let _ = sid2;
        });
        Ok(transfer_json(&state))
    }

    fn sftp_transfer_list(&self, params: Value) -> RpcResult<Value> {
        let sid = session_id_param(&params).ok_or_else(|| RpcError::invalid("缺少 sessionId"))?;
        let items: Vec<Value> = self
            .inner
            .m3
            .transfers
            .lock()
            .map_err(|_| err(codes::INTERNAL_ERROR, "传输状态失效"))?
            .values()
            .filter(|t| t.session_id == sid)
            .map(|t| transfer_json(t))
            .collect();
        Ok(json!({"items": items}))
    }

    fn sftp_transfer_cancel(&self, params: Value) -> RpcResult<Value> {
        let sid = session_id_param(&params).ok_or_else(|| RpcError::invalid("缺少 sessionId"))?;
        let id = str_param(&params, "transferId")
            .or_else(|| str_param(&params, "transfer_id"))
            .or_else(|| str_param(&params, "id"))
            .ok_or_else(|| RpcError::invalid("缺少 transferId"))?;
        if let Some(st) = self
            .inner
            .m3
            .transfers
            .lock()
            .ok()
            .and_then(|m| m.get(id).cloned())
        {
            if st.session_id != sid {
                return Err(err(codes::SESSION_NOT_FOUND, "传输任务不存在"));
            }
            st.cancel.store(true, Ordering::SeqCst);
            Ok(json!({"ok": true}))
        } else {
            Err(err(codes::SESSION_NOT_FOUND, "传输任务不存在"))
        }
    }

    fn sftp_transfer_cancel_all(&self, params: Value) -> RpcResult<Value> {
        let sid = session_id_param(&params).ok_or_else(|| RpcError::invalid("缺少 sessionId"))?;
        if let Ok(map) = self.inner.m3.transfers.lock() {
            for t in map.values() {
                if t.session_id == sid {
                    t.cancel.store(true, Ordering::SeqCst);
                }
            }
        }
        Ok(json!({"ok": true}))
    }

    fn sftp_transfer_clear_finished(&self, params: Value) -> RpcResult<Value> {
        let sid = session_id_param(&params).ok_or_else(|| RpcError::invalid("缺少 sessionId"))?;
        let keep_failed = params
            .get("keepFailed")
            .or_else(|| params.get("keep_failed"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        if let Ok(mut map) = self.inner.m3.transfers.lock() {
            map.retain(|_, t| {
                if t.session_id != sid {
                    return true;
                }
                let s = t.state.lock().map(|s| s.clone()).unwrap_or_default();
                if s == "failed" {
                    keep_failed
                } else {
                    !matches!(s.as_str(), "completed" | "cancelled")
                }
            });
        }
        Ok(json!({"ok": true}))
    }

    async fn sftp_file_read(&self, params: Value) -> RpcResult<Value> {
        let sid = str_param(&params, "sessionId")
            .or_else(|| str_param(&params, "session_id"))
            .ok_or_else(|| RpcError::invalid("缺少 sessionId"))?;
        let sftp = self.sftp_handle(sid).await?;
        let cwd = self.remote_cwd(sid);
        let path = resolve_remote(
            &cwd,
            str_param(&params, "path").ok_or_else(|| RpcError::invalid("缺少 path"))?,
        );
        let meta = sftp.metadata(&path).await.map_err(sftp_err)?;
        let size = meta.size.unwrap_or(0);
        if size > MAX_EDITOR_FILE {
            return Err(err(
                codes::RESOURCE_LIMIT,
                "文件超过 5 MiB，无法在内置编辑器打开",
            ));
        }
        let mut file = sftp.open(&path).await.map_err(sftp_err)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).await.map_err(sftp_err)?;
        if looks_binary(&bytes) {
            return Err(err(codes::SFTP_UNSUPPORTED, "二进制文件无法编辑"));
        }
        let (encoding, text) = decode_bytes(&bytes);
        let newline = if text.contains("\r\n") {
            "crlf"
        } else if text.contains('\r') {
            "cr"
        } else {
            "lf"
        };
        let normalized = if newline == "crlf" {
            text.replace("\r\n", "\n")
        } else {
            text.replace('\r', "\n")
        };
        Ok(json!({
            "path": path, "content": normalized, "encoding": encoding, "newline": newline,
            "size": size, "mtime": meta.mtime.unwrap_or(0),
        }))
    }

    async fn sftp_file_save(&self, params: Value) -> RpcResult<Value> {
        let sid = str_param(&params, "sessionId")
            .or_else(|| str_param(&params, "session_id"))
            .ok_or_else(|| RpcError::invalid("缺少 sessionId"))?;
        let sftp = self.sftp_handle(sid).await?;
        let cwd = self.remote_cwd(sid);
        let path = resolve_remote(
            &cwd,
            str_param(&params, "path").ok_or_else(|| RpcError::invalid("缺少 path"))?,
        );
        let content =
            str_param(&params, "content").ok_or_else(|| RpcError::invalid("缺少 content"))?;
        if let (Some(em), Some(es)) = (
            params.get("expectedMtime").and_then(|v| v.as_u64()),
            params.get("expectedSize").and_then(|v| v.as_u64()),
        ) {
            if let Ok(meta) = sftp.metadata(&path).await {
                if meta.mtime.unwrap_or(0) as u64 != em || meta.size.unwrap_or(0) != es {
                    return Err(err(codes::SFTP_EXTERNAL_MODIFIED, "文件已被外部修改"));
                }
            }
        }
        let encoding = str_param(&params, "encoding").unwrap_or("utf-8");
        let newline = str_param(&params, "newline").unwrap_or("lf");
        let mut text = content.replace("\r\n", "\n");
        if newline == "crlf" {
            text = text.replace('\n', "\r\n");
        } else if newline == "cr" {
            text = text.replace('\n', "\r");
        }
        let encoded = encode_text(&text, encoding);
        let size = encoded.len() as u64;
        let tmp = format!("{}.rshell-tmp-{}", path, uuid::Uuid::now_v7());
        let mut f = sftp.create(&tmp).await.map_err(sftp_err)?;
        f.write_all(&encoded).await.map_err(sftp_err)?;
        f.flush().await.map_err(sftp_err)?;
        drop(f);
        if let Err(e) = sftp.rename(&tmp, &path).await {
            let _ = sftp.remove_file(&tmp).await;
            // Fallback to truncating the target in place when rename is not permitted.
            let mut direct = sftp.create(&path).await.map_err(|_| sftp_err(e))?;
            direct.write_all(&encoded).await.map_err(sftp_err)?;
            direct.flush().await.map_err(sftp_err)?;
        }
        let meta = sftp.metadata(&path).await.map_err(sftp_err)?;
        Ok(json!({"path": path, "size": size, "mtime": meta.mtime.unwrap_or(0)}))
    }

    // ------------------------------------------------------------------
    // Logging control (delegated to SessionActor)
    // ------------------------------------------------------------------

    async fn logs_session_toggle(&self, params: Value) -> RpcResult<Value> {
        let sid = str_param(&params, "session_id")
            .ok_or_else(|| err(codes::INVALID_ARGUMENT, "缺少 session_id"))?;
        let session = self
            .lookup_session(sid)
            .ok_or_else(|| err(codes::SESSION_NOT_FOUND, "会话不存在"))?;
        session.request("logs.session_toggle", params).await
    }

    async fn logs_session_status(&self, params: Value) -> RpcResult<Value> {
        let sid = str_param(&params, "session_id")
            .ok_or_else(|| err(codes::INVALID_ARGUMENT, "缺少 session_id"))?;
        let session = self
            .lookup_session(sid)
            .ok_or_else(|| err(codes::SESSION_NOT_FOUND, "会话不存在"))?;
        session.request("logs.session_status", params).await
    }
}

fn transfer_json(st: &TransferState) -> Value {
    json!({
        "transfer_id": st.id, "id": st.id, "session_id": st.session_id,
        "direction": st.direction, "local_path": st.local_path, "remote_path": st.remote_path,
        "total": st.total.load(Ordering::Relaxed), "transferred": st.transferred.load(Ordering::Relaxed),
        "state": st.state.lock().map(|s| s.clone()).unwrap_or_default(),
        "error": st.error.lock().ok().and_then(|e| e.clone()),
        "started_at": st.started_at,
    })
}

async fn run_upload(
    core: &Core,
    sftp: &Arc<SftpSession>,
    st: &Arc<TransferState>,
    local: &str,
    remote: &str,
    conflict: &str,
) -> RpcResult<()> {
    let local_path = PathBuf::from(local);
    let md = tokio::fs::metadata(&local_path)
        .await
        .map_err(|e| err(codes::FILE_IO_ERROR, format!("读取本地文件失败：{e}")))?;
    if md.is_dir() {
        return Err(err(
            codes::SFTP_UNSUPPORTED,
            "目录递归上传尚未支持，请选择文件",
        ));
    }
    let target = resolve_conflict_remote(sftp, remote, conflict).await?;
    let Some(target) = target else {
        st.transferred.store(md.len(), Ordering::Relaxed);
        st.total.store(md.len(), Ordering::Relaxed);
        return Ok(());
    };
    st.total.store(md.len(), Ordering::Relaxed);
    let tmp = format!("{}.rshell-part-{}", target, uuid::Uuid::now_v7());
    let mut src = tokio::fs::File::open(&local_path)
        .await
        .map_err(|e| err(codes::FILE_IO_ERROR, format!("打开本地文件失败：{e}")))?;
    let mut dst = sftp.create(&tmp).await.map_err(sftp_err)?;
    let mut buf = vec![0u8; TRANSFER_CHUNK];
    let mut last_emit = Instant::now();
    loop {
        if st.cancel.load(Ordering::SeqCst) {
            drop(dst);
            let _ = sftp.remove_file(&tmp).await;
            return Ok(());
        }
        let n = src
            .read(&mut buf)
            .await
            .map_err(|e| err(codes::FILE_IO_ERROR, format!("读取本地文件失败：{e}")))?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n]).await.map_err(sftp_err)?;
        let done = st.transferred.fetch_add(n as u64, Ordering::Relaxed) + n as u64;
        if last_emit.elapsed() >= std::time::Duration::from_millis(100) || done >= md.len() {
            core.broadcast_gui("sftp.transfer.progress", transfer_json(st));
            last_emit = Instant::now();
        }
    }
    dst.flush().await.map_err(sftp_err)?;
    drop(dst);
    if sftp.rename(&tmp, &target).await.is_err() {
        let _ = sftp.remove_file(&target).await;
        sftp.rename(&tmp, &target).await.map_err(sftp_err)?;
    }
    Ok(())
}

async fn resolve_conflict_remote(
    sftp: &Arc<SftpSession>,
    path: &str,
    conflict: &str,
) -> RpcResult<Option<String>> {
    if sftp.metadata(path).await.is_err() {
        return Ok(Some(path.to_string()));
    }
    match conflict {
        "skip" => Ok(None),
        "rename" => {
            let target = unique_remote_name(sftp, path).await;
            Ok(Some(target))
        }
        _ => Ok(Some(path.to_string())),
    }
}

async fn unique_remote_name(sftp: &Arc<SftpSession>, path: &str) -> String {
    let (dir, name) = match path.rfind('/') {
        Some(i) => (&path[..=i], &path[i + 1..]),
        None => ("", path),
    };
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 1..1000 {
        let cand = format!("{}{} ({}){}", dir, stem, n, ext);
        if sftp.metadata(&cand).await.is_err() {
            return cand;
        }
    }
    format!("{}{}-{}", dir, stem, uuid::Uuid::now_v7())
}

async fn run_download(
    core: &Core,
    sftp: &Arc<SftpSession>,
    st: &Arc<TransferState>,
    local: &str,
    remote: &str,
    conflict: &str,
) -> RpcResult<()> {
    let (target, skip) = resolve_conflict_local(Path::new(local), conflict);
    let meta = sftp.metadata(remote).await.map_err(sftp_err)?;
    if meta.is_dir() {
        return Err(err(
            codes::SFTP_UNSUPPORTED,
            "目录递归下载尚未支持，请选择文件",
        ));
    }
    let total = meta.size.unwrap_or(0);
    if skip {
        st.total.store(total, Ordering::Relaxed);
        st.transferred.store(total, Ordering::Relaxed);
        return Ok(());
    }
    st.total.store(total, Ordering::Relaxed);
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent).await.ok();
    }
    let part = target.with_extension(format!(
        "{}.rshell-part",
        target.extension().and_then(|e| e.to_str()).unwrap_or("tmp")
    ));
    let mut src = sftp.open(remote).await.map_err(sftp_err)?;
    let mut dst = tokio::fs::File::create(&part)
        .await
        .map_err(|e| err(codes::FILE_IO_ERROR, format!("创建本地文件失败：{e}")))?;
    let mut buf = vec![0u8; TRANSFER_CHUNK];
    let mut last_emit = Instant::now();
    loop {
        if st.cancel.load(Ordering::SeqCst) {
            drop(dst);
            let _ = tokio::fs::remove_file(&part).await;
            return Ok(());
        }
        let n = src.read(&mut buf).await.map_err(sftp_err)?;
        if n == 0 {
            break;
        }
        dst.write_all(&buf[..n])
            .await
            .map_err(|e| err(codes::FILE_IO_ERROR, format!("写入本地文件失败：{e}")))?;
        let done = st.transferred.fetch_add(n as u64, Ordering::Relaxed) + n as u64;
        if last_emit.elapsed() >= std::time::Duration::from_millis(100) || done >= total {
            core.broadcast_gui("sftp.transfer.progress", transfer_json(st));
            last_emit = Instant::now();
        }
    }
    dst.flush()
        .await
        .map_err(|e| err(codes::FILE_IO_ERROR, format!("写入本地文件失败：{e}")))?;
    drop(dst);
    if tokio::fs::rename(&part, &target).await.is_err() {
        tokio::fs::copy(&part, &target)
            .await
            .map_err(|e| err(codes::FILE_IO_ERROR, format!("写入目标失败：{e}")))?;
        let _ = tokio::fs::remove_file(&part).await;
    }
    Ok(())
}

fn resolve_conflict_local(path: &Path, conflict: &str) -> (PathBuf, bool) {
    if !path.exists() {
        return (path.to_path_buf(), false);
    }
    match conflict {
        "skip" => (path.to_path_buf(), true),
        "rename" => {
            let parent = path.parent().unwrap_or(Path::new(""));
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .map(|e| format!(".{e}"))
                .unwrap_or_default();
            for n in 1..1000 {
                let cand = parent.join(format!("{stem} ({n}){ext}"));
                if !cand.exists() {
                    return (cand, false);
                }
            }
            (path.to_path_buf(), false)
        }
        _ => (path.to_path_buf(), false),
    }
}

fn resolve_remote(cwd: &str, path: &str) -> String {
    let p = path.trim();
    if p.is_empty() {
        return normalize_remote(cwd);
    }
    if p.starts_with('/') {
        normalize_remote(p)
    } else {
        let base = if cwd.is_empty() { "/" } else { cwd };
        normalize_remote(&format!("{}/{}", base.trim_end_matches('/'), p))
    }
}

fn normalize_remote(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        "/".into()
    } else {
        format!("/{}", parts.join("/"))
    }
}

fn format_mode(mode: u32) -> String {
    let bits = mode & 0o777;
    let mut s = String::new();
    for shift in [6u32, 3, 0] {
        let p = (bits >> shift) & 7;
        s.push(if p & 4 != 0 { 'r' } else { '-' });
        s.push(if p & 2 != 0 { 'w' } else { '-' });
        s.push(if p & 1 != 0 { 'x' } else { '-' });
    }
    s
}

fn sort_entries(entries: &mut [Value]) {
    entries.sort_by(|a, b| {
        let da = a.get("isDir").and_then(|v| v.as_bool()).unwrap_or(false);
        let db = b.get("isDir").and_then(|v| v.as_bool()).unwrap_or(false);
        db.cmp(&da).then_with(|| {
            let na = a
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_lowercase();
            let nb = b
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_lowercase();
            na.cmp(&nb)
        })
    });
}

fn looks_binary(bytes: &[u8]) -> bool {
    if bytes.contains(&0) {
        return true;
    }
    if bytes.is_empty() {
        return false;
    }
    let ctrl = bytes
        .iter()
        .filter(|&&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r'))
        .count();
    (ctrl as f64 / bytes.len() as f64) > 0.30
}

fn decode_bytes(bytes: &[u8]) -> (&'static str, String) {
    if let Ok(_s) = std::str::from_utf8(bytes) {
        let (cow, _, _) = encoding_rs::UTF_8.decode(bytes);
        return ("utf-8", cow.into_owned());
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(bytes);
        return ("utf-16le", cow.into_owned());
    }
    let (cow, _, _) = encoding_rs::GB18030.decode(bytes);
    ("gb18030", cow.into_owned())
}

fn encode_text(text: &str, encoding: &str) -> Vec<u8> {
    let lower = encoding.to_ascii_lowercase();
    match lower.as_str() {
        "utf-8" | "utf8" => text.as_bytes().to_vec(),
        "utf-16le" | "utf16le" => {
            let mut out = vec![0xFF, 0xFE];
            for u in text.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
            out
        }
        _ => {
            let enc =
                encoding_rs::Encoding::for_label(lower.as_bytes()).unwrap_or(encoding_rs::GB18030);
            let (cow, _, _) = enc.encode(text);
            cow.into_owned()
        }
    }
}

fn collect_xsh_files(dir: &Path, out: &mut Vec<PathBuf>) -> RpcResult<()> {
    let rd = std::fs::read_dir(dir)
        .map_err(|e| err(codes::FILE_IO_ERROR, format!("读取目录失败：{e}")))?;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_xsh_files(&p, out)?;
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("xsh"))
            .unwrap_or(false)
        {
            out.push(p);
            if out.len() > 5000 {
                return Err(err(codes::RESOURCE_LIMIT, "Xshell 导入文件数量超过 5000"));
            }
        }
    }
    Ok(())
}

/// Very tolerant parser for Xshell `.xsh` INI files. Keys are matched case-insensitively
/// across sections and stored under their lowercase key name.
fn parse_xsh(path: &Path) -> Result<HashMap<String, String>, String> {
    let raw = std::fs::read(path).map_err(|e| format!("无法读取文件：{e}"))?;
    let text = if raw.starts_with(&[0xFF, 0xFE]) {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(&raw);
        cow.into_owned()
    } else if let Ok(s) = std::str::from_utf8(&raw) {
        s.to_string()
    } else {
        let (cow, _, _) = encoding_rs::GB18030.decode(&raw);
        cow.into_owned()
    };
    let mut map = HashMap::new();
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim().to_lowercase();
            let value = v.trim().trim_matches('"').to_string();
            // Prefer keys from the [Session] section for host/port/user; otherwise keep first occurrence.
            let full = format!("{}.{}", section.to_lowercase(), key);
            if !map.contains_key(&key) || section.eq_ignore_ascii_case("Session") {
                map.insert(key.clone(), value.clone());
            }
            map.entry(full).or_insert(value);
        }
    }
    // Normalize common Xshell key aliases.
    if let Some(v) = map.get("host").cloned() {
        map.insert("host".into(), v);
    }
    if !map.contains_key("host") {
        if let Some(v) = map.get("address").cloned() {
            map.insert("host".into(), v);
        }
    }
    if let Some(section) = map.get("session.protocol").cloned() {
        map.insert("protocol".into(), section);
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_path_normalization() {
        assert_eq!(resolve_remote("/home/user", "a/../b"), "/home/user/b");
        assert_eq!(resolve_remote("/", "/etc"), "/etc");
    }

    #[test]
    fn binary_detection() {
        assert!(looks_binary(&[0, 1, 2]));
        assert!(!looks_binary(b"hello\tworld\r\n"));
    }

    #[test]
    fn trigger_search_start_utf8_boundary() {
        let mut buf = "中文输出。".repeat(5000);
        let scanned = buf.len();
        for cut in scanned.saturating_sub(1024)..scanned {
            let start = trigger_search_start(&buf, cut);
            assert!(buf.is_char_boundary(start));
            let _ = &buf[start..];
        }
        buf.truncate(scanned);
        assert!(buf.is_char_boundary(trigger_search_start(&buf, scanned)));
    }

    #[test]
    fn modes() {
        assert_eq!(format_mode(0o644), "rw-r--r--");
        assert_eq!(format_mode(0o755), "rwxr-xr-x");
    }
}

// ============================================================================
// Session logging (TOOL-08)
// ============================================================================

#[derive(Debug, Clone, serde::Deserialize, Default)]
#[serde(default)]
pub(crate) struct LoggingSettings {
    pub enabled: Option<bool>,
    pub directory: Option<String>,
    #[serde(alias = "filenameTemplate")]
    pub filename_template: Option<String>,
    pub mode: Option<String>,
    pub timestamp: Option<String>,
    pub encoding: Option<String>,
    #[serde(alias = "flushIntervalMs")]
    pub flush_interval_ms: Option<u64>,
}

#[derive(Debug, Clone)]
pub(crate) struct LogMeta {
    pub session_id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub local: bool,
}

pub(crate) struct SessionLogger {
    pub path: PathBuf,
    pub encoding: &'static encoding_rs::Encoding,
    pub timestamp: String,
    pub line_start: bool,
    file: std::fs::File,
}

fn sanitize_log_segment(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        if matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || ch.is_control() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim().trim_end_matches(['.', ' ']).to_string();
    if trimmed.is_empty() {
        return "_".into();
    }
    let upper = trimmed.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if reserved.contains(&upper.as_str()) {
        format!("_{trimmed}")
    } else {
        trimmed
    }
}

fn expand_log_dir(raw: &str) -> PathBuf {
    let local = std::env::var("LOCALAPPDATA")
        .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().to_string());
    let replaced = raw
        .replace("%LOCALAPPDATA%", &local)
        .replace("${LOCALAPPDATA}", &local);
    let p = PathBuf::from(&replaced);
    if p.is_absolute() {
        p
    } else {
        PathBuf::from(local)
            .join("RShell")
            .join("logs")
            .join("sessions")
    }
}

/// Reads effective logging configuration and opens a log file if enabled.
/// `force` is used by `logs.session_toggle` to start logging even when global logging is off.
pub(crate) fn open_session_logger(
    core: &Core,
    meta: &LogMeta,
    force: bool,
) -> RpcResult<Option<SessionLogger>> {
    let mut cfg: LoggingSettings = core_config_get(core, SETTING_LOGGING)
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    // Flat settings take precedence when explicitly set.
    if let Some(v) = core_config_get(core, "logging.enabled").and_then(|v| v.parse::<bool>().ok()) {
        cfg.enabled = Some(v);
    }
    if let Some(v) = core_config_get(core, "logging.directory") {
        if !v.is_empty() {
            cfg.directory = Some(v);
        }
    }
    if let Some(v) = core_config_get(core, "logging.filename_template") {
        if !v.is_empty() {
            cfg.filename_template = Some(v);
        }
    }
    if let Some(v) = core_config_get(core, "logging.mode") {
        if !v.is_empty() {
            cfg.mode = Some(v);
        }
    }
    if let Some(v) = core_config_get(core, "logging.timestamp") {
        if !v.is_empty() {
            cfg.timestamp = Some(v);
        }
    }
    if let Some(v) = core_config_get(core, "logging.encoding") {
        if !v.is_empty() {
            cfg.encoding = Some(v);
        }
    }
    if let Some(v) =
        core_config_get(core, "logging.flush_interval_ms").and_then(|v| v.parse::<u64>().ok())
    {
        cfg.flush_interval_ms = Some(v);
    }
    let enabled = force || cfg.enabled.unwrap_or(false);
    if !enabled {
        return Ok(None);
    }
    let dir = expand_log_dir(
        cfg.directory
            .as_deref()
            .unwrap_or("%LOCALAPPDATA%\\RShell\\logs\\sessions"),
    );
    std::fs::create_dir_all(&dir)
        .map_err(|e| err(codes::LOG_OPEN_FAILED, format!("创建日志目录失败：{e}")))?;
    let now = chrono::Local::now();
    let session_label = if meta.name.is_empty() {
        meta.host.as_str()
    } else {
        meta.name.as_str()
    };
    let mut template = cfg
        .filename_template
        .clone()
        .unwrap_or_else(|| "${session}_${date}_${time}.log".into());
    let vars = [
        ("${session}", session_label.to_string()),
        ("${host}", meta.host.clone()),
        ("${port}", meta.port.to_string()),
        ("${user}", meta.user.clone()),
        ("${date}", now.format("%Y-%m-%d").to_string()),
        ("${time}", now.format("%H-%M-%S").to_string()),
        ("${datetime}", now.format("%Y%m%d-%H%M%S").to_string()),
        ("${session_id}", meta.session_id.clone()),
        (
            "${short_id}",
            meta.session_id.chars().take(8).collect::<String>(),
        ),
    ];
    for (k, v) in vars {
        template = template.replace(k, &v);
    }
    let raw_path = Path::new(&template);
    let mut rel = PathBuf::new();
    for comp in raw_path.components() {
        use std::path::Component;
        match comp {
            Component::Normal(c) => {
                let seg = sanitize_log_segment(&c.to_string_lossy());
                rel.push(seg);
            }
            Component::CurDir => {}
            _ => { /* strip roots and parent traversal; always stay under configured directory */ }
        }
    }
    if rel.as_os_str().is_empty() {
        rel = PathBuf::from(format!("{}.log", sanitize_log_segment(session_label)));
    }
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| err(codes::LOG_OPEN_FAILED, format!("创建日志子目录失败：{e}")))?;
    }
    // Same-path concurrency: if another session already holds this exact path, append suffix.
    let mode = cfg.mode.as_deref().unwrap_or("append");
    if mode == "overwrite" {
        // overwrite truncates only when this is the first log opened for this session.
        // We snapshot whether the session already has a logger before calling; see open_for_session.
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).write(true);
    if mode == "overwrite"
        && core_config_get(core, &format!("m3.log.first.{}", meta.session_id)).is_none()
    {
        options.truncate(true);
        let _ = core_config_set(core, &format!("m3.log.first.{}", meta.session_id), "1");
    } else {
        options.append(true);
    }
    let file = options
        .open(&path)
        .map_err(|e| err(codes::LOG_OPEN_FAILED, format!("打开日志文件失败：{e}")))?;
    let enc_label = cfg.encoding.as_deref().unwrap_or("utf-8");
    let encoding =
        encoding_rs::Encoding::for_label(enc_label.as_bytes()).unwrap_or(encoding_rs::UTF_8);
    let timestamp = cfg.timestamp.unwrap_or_else(|| "none".into());
    Ok(Some(SessionLogger {
        path,
        encoding,
        timestamp,
        line_start: true,
        file,
    }))
}

impl SessionLogger {
    pub fn write_clean(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut out = String::with_capacity(normalized.len() + 32);
        for ch in normalized.chars() {
            if self.line_start {
                match self.timestamp.as_str() {
                    "time" => {
                        let now = chrono::Local::now();
                        out.push_str(&now.format("%H:%M:%S ").to_string());
                    }
                    "datetime" => {
                        let now = chrono::Local::now();
                        out.push_str(&now.format("%Y-%m-%d %H:%M:%S ").to_string());
                    }
                    _ => {}
                }
                self.line_start = false;
            }
            out.push(ch);
            if ch == '\n' {
                self.line_start = true;
            }
        }
        let (encoded, _, _) = self.encoding.encode(&out);
        use std::io::Write;
        if let Err(_e) = self.file.write_all(&encoded) {
            // Logging must never disturb the session; caller will surface status separately if needed.
        }
        let _ = self.file.flush();
    }

    pub fn flush(&mut self) {
        use std::io::Write;
        let _ = self.file.flush();
    }
}

// ------------------------------------------------------------------
// Trigger runtime (TOOL-03): evaluated inside user interactive sessions only
// ------------------------------------------------------------------

#[derive(Default)]
pub(crate) struct TriggerRuntime {
    buffer: String,
    scanned: usize,
    last_fired: HashMap<String, Instant>,
    once_fired: HashSet<String>,
    minute_hits: VecDeque<Instant>,
}

fn trigger_action_send(text: &str, out: &mut Vec<String>) -> bool {
    let mut clean = String::new();
    for ch in text.chars() {
        if ch == '\t' || (!ch.is_control()) {
            clean.push(ch);
        } else {
            return false;
        }
    }
    if clean.len() > 4096 {
        return false;
    }
    out.push(format!("{clean}\r"));
    true
}

fn dispatch_trigger_action(
    core: &Core,
    session_id: &str,
    session_name: Option<&str>,
    rule_id: &str,
    action: &Value,
    sends: &mut Vec<String>,
) {
    let kind = action.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "send" => {
            if let Some(text) = action.get("text").and_then(|v| v.as_str()) {
                if !text.is_empty() {
                    let _ = trigger_action_send(text, sends);
                }
            }
        }
        "notify" => {
            let title = action
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("RShell Trigger");
            let message = action.get("message").and_then(|v| v.as_str()).unwrap_or("");
            core.broadcast_gui(
                "notify",
                json!({
                    "kind": "trigger", "session_id": session_id, "session_name": session_name,
                    "rule_id": rule_id, "title": title, "message": message, "sound": false,
                }),
            );
        }
        "sound" => {
            core.broadcast_gui(
                "notify",
                json!({
                    "kind": "trigger", "session_id": session_id, "session_name": session_name,
                    "rule_id": rule_id, "title": "", "message": "", "sound": true,
                }),
            );
        }
        _ => {}
    }
}

fn trigger_search_start(buffer: &str, scanned: usize) -> usize {
    let mut start = scanned.saturating_sub(1024).min(buffer.len());
    while start < buffer.len() && !buffer.is_char_boundary(start) {
        start += 1;
    }
    start
}

/// Evaluate trigger rules against cleaned output for a user interactive session.
/// Returns raw input strings (already ending in CR) to be written to the session PTY/SSH.
pub(crate) fn process_trigger_output(
    core: &Core,
    session_id: &str,
    session_name: Option<&str>,
    owner_is_gui: bool,
    clean: &str,
    rt: &mut TriggerRuntime,
) -> Vec<String> {
    let mut sends = Vec::new();
    if !owner_is_gui || clean.is_empty() {
        return sends;
    }
    let rules: Vec<Value> = core_config_get(core, SETTING_TRIGGER)
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    if rules.is_empty() {
        return sends;
    }
    let old_len = rt.buffer.len();
    rt.buffer.push_str(clean);
    if rt.buffer.len() > 64 * 1024 {
        let mut cut = rt.buffer.len() - 32 * 1024;
        while cut < rt.buffer.len() && !rt.buffer.is_char_boundary(cut) {
            cut += 1;
        }
        rt.buffer.drain(..cut);
        rt.scanned = rt.scanned.saturating_sub(cut);
    }
    let window = rt.buffer.len();
    let search_start = trigger_search_start(&rt.buffer, rt.scanned);
    let now = Instant::now();
    rt.minute_hits
        .retain(|t| now.duration_since(*t) < std::time::Duration::from_secs(60));
    let mut fired_any = false;
    for rule in rules {
        if !rule
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
        {
            continue;
        }
        let Some(pattern) = rule.get("pattern").and_then(|v| v.as_str()) else {
            continue;
        };
        if pattern.is_empty() || pattern.len() > 512 {
            continue;
        }
        let id = rule
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            continue;
        }
        if rule
            .get("oncePerSession")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            && rt.once_fired.contains(&id)
        {
            continue;
        }
        let is_regex = rule
            .get("isRegex")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let case_sensitive = rule
            .get("caseSensitive")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let cooldown_ms = rule
            .get("cooldownMs")
            .and_then(|v| v.as_u64())
            .unwrap_or(1000)
            .min(600_000);
        if let Some(last) = rt.last_fired.get(&id) {
            if now.duration_since(*last) < std::time::Duration::from_millis(cooldown_ms) {
                continue;
            }
        }
        let hay = &rt.buffer[search_start..window];
        let mut matched = false;
        if is_regex {
            let pat = if case_sensitive {
                pattern.to_string()
            } else {
                format!("(?i){pattern}")
            };
            if let Ok(re) = regex::RegexBuilder::new(&pat).size_limit(1 << 20).build() {
                matched = re
                    .find_iter(hay)
                    .any(|m| search_start + m.end() > rt.scanned);
            }
        } else {
            let (hay_cmp, pat_cmp) = if case_sensitive {
                (hay.to_string(), pattern.to_string())
            } else {
                (hay.to_lowercase(), pattern.to_lowercase())
            };
            if let Some(pos) = hay_cmp.find(&pat_cmp) {
                matched = search_start + pos + pat_cmp.len() > rt.scanned;
            }
        }
        if !matched {
            continue;
        }
        if rt.minute_hits.len() >= 100 {
            continue;
        }
        rt.minute_hits.push_back(now);
        rt.last_fired.insert(id.clone(), now);
        if rule
            .get("oncePerSession")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            rt.once_fired.insert(id.clone());
        }
        fired_any = true;
        let actions = rule.get("actions").cloned().unwrap_or(Value::Null);
        if let Some(obj) = actions.as_object() {
            // Object form used by the GUI rule editor.
            let send = obj.get("send").and_then(|v| v.as_str()).unwrap_or("");
            if !send.is_empty() && trigger_action_send(send, &mut sends) {
                // sent
            }
            let notify = obj.get("notify").and_then(|v| v.as_bool()).unwrap_or(false);
            let sound = obj.get("sound").and_then(|v| v.as_bool()).unwrap_or(false);
            if notify || sound {
                let title = obj
                    .get("title")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("RShell Trigger");
                let message = obj.get("message").and_then(|v| v.as_str()).unwrap_or("");
                core.broadcast_gui(
                    "notify",
                    json!({
                        "kind": "trigger", "session_id": session_id, "session_name": session_name,
                        "rule_id": id, "title": title, "message": message, "sound": sound,
                    }),
                );
            }
        } else if let Some(arr) = actions.as_array() {
            for action in arr {
                dispatch_trigger_action(core, session_id, session_name, &id, action, &mut sends);
            }
        }
    }
    if window >= rt.buffer.len() {
        rt.scanned = rt.buffer.len();
    }
    let _ = fired_any;
    sends
}
