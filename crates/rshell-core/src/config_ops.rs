//! GUI configuration, credential, known-hosts, theme and window-state operations.

use std::collections::BTreeMap;
use std::path::PathBuf;

use rshell_config::{ProfileRecord, ThemeRecord};
use rshell_types::{codes, RpcError, RpcResult};
use serde_json::{json, Map, Value};

use crate::{ConnHandle, Core};

const MAX_LOGIN_COMMANDS: usize = 64;
const MAX_LOGIN_COMMAND_CHARS: usize = 4096;

const DEFAULT_SETTINGS: &[(&str, Value)] = &[
    ("ui.theme_mode", Value::Null),
    ("ui.language", Value::Null),
    ("ui.close_to_tray", Value::Null),
];

fn setting_json(raw: &str) -> Value {
    match serde_json::from_str::<Value>(raw) {
        Ok(v @ Value::Bool(_))
        | Ok(v @ Value::Number(_))
        | Ok(v @ Value::Object(_))
        | Ok(v @ Value::Array(_)) => v,
        _ => Value::String(raw.to_string()),
    }
}

fn setting_raw(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(|x| x.as_str())
}

fn id_or_uuid(params: &Value) -> Option<String> {
    params
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

pub(crate) fn broadcast(core: &Core, kind: &str, action: &str, id: Option<&str>) {
    core.broadcast_gui(
        "config.changed",
        json!({"kind": kind, "action": action, "id": id}),
    );
}

impl Core {
    pub(crate) fn broadcast_gui(&self, event: &str, payload: Value) {
        self.inner.observer.broadcast_gui(event, payload);
    }

    /// Route `config.*`, `creds.*`, `knownhosts.*`, `local.shells` and window/theme ops.
    pub(crate) async fn op_config_family(
        &self,
        conn: &ConnHandle,
        op: &str,
        params: Value,
    ) -> Option<RpcResult<Value>> {
        let family = op.starts_with("config.")
            || op.starts_with("creds.")
            || op.starts_with("knownhosts.")
            || op == "local.shells";
        if !family {
            return None;
        }
        if !conn.is_gui_main() && !conn.is_cli() {
            return Some(Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有 CLI 或 GUI 主窗口连接可以访问配置操作",
            )));
        }
        let res = match op {
            "config.tree.get" => self.config_tree_get(),
            "config.folder.create" => self.config_folder_create(params),
            "config.folder.update" => self.config_folder_update(params),
            "config.folder.delete" => self.config_folder_delete(params),
            "config.folder.move" => self.config_folder_move(params),
            "config.profile.create" => self.config_profile_create(params),
            "config.profile.update" => self.config_profile_update(params),
            "config.profile.delete" => self.config_profile_delete(params),
            "config.profile.duplicate" => self.config_profile_duplicate(params),
            "config.profile.move" => self.config_profile_move(params),
            "config.settings.get" => self.config_settings_get(params),
            "config.settings.set" => self.config_settings_set(params),
            "config.themes.list" => self.config_themes_list(),
            "config.themes.save" => self.config_themes_save(params),
            "config.themes.delete" => self.config_themes_delete(params),
            "config.keymap.get" => self.config_keymap_get(),
            "config.keymap.set" => self.config_keymap_set(params),
            "config.window_states.get" => self.config_window_states_get(params),
            "config.window_states.set" => self.config_window_states_set(params),
            "local.shells" => Ok(self.local_shells()),
            "creds.list" => self.creds_list(),
            "creds.set" => self.creds_set(params),
            "creds.delete" => self.creds_delete(params),
            "knownhosts.list" => self.knownhosts_list(),
            "knownhosts.delete" => self.knownhosts_delete(params),
            "knownhosts.import" => self.knownhosts_import(params),
            "knownhosts.export" => self.knownhosts_export(params),
            _ => return None,
        };
        Some(res)
    }

    // --- tree/folders/profiles ---
    fn config_tree_get(&self) -> RpcResult<Value> {
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let folders = cfg.list_folders()?;
        let profiles: Vec<Value> = cfg
            .list_profiles()?
            .into_iter()
            .map(profile_value)
            .collect();
        Ok(json!({"folders": folders, "profiles": profiles}))
    }

    fn config_folder_create(&self, params: Value) -> RpcResult<Value> {
        let name = str_field(&params, "name").ok_or_else(|| RpcError::invalid("缺少文件夹名称"))?;
        let parent_id = params
            .get("parentId")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let rec = cfg.folder_create(name, parent_id.as_deref())?;
        drop(cfg);
        broadcast(self, "folder", "create", Some(&rec.id));
        Ok(json!(rec))
    }

    fn config_folder_update(&self, params: Value) -> RpcResult<Value> {
        let id = id_or_uuid(&params).ok_or_else(|| RpcError::invalid("缺少文件夹 id"))?;
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let current = cfg
            .folder_get(&id)?
            .ok_or_else(|| RpcError::new(codes::CONFIG_ERROR, "文件夹不存在"))?;
        let name = params
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&current.name)
            .to_string();
        let parent_id = if params.get("parentId").is_some() {
            params
                .get("parentId")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        } else {
            current.parent_id.clone()
        };
        let rec = cfg.folder_update(&id, &name, parent_id.as_deref())?;
        drop(cfg);
        broadcast(self, "folder", "update", Some(&id));
        Ok(json!(rec))
    }

    fn config_folder_delete(&self, params: Value) -> RpcResult<Value> {
        let id = id_or_uuid(&params).ok_or_else(|| RpcError::invalid("缺少文件夹 id"))?;
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let deleted_profiles = cfg.folder_delete(&id)?;
        for pid in &deleted_profiles {
            cleanup_profile_secrets(pid);
        }
        drop(cfg);
        broadcast(self, "folder", "delete", Some(&id));
        Ok(json!({"deleted": true, "deleted_profiles": deleted_profiles}))
    }

    fn config_folder_move(&self, params: Value) -> RpcResult<Value> {
        let id = id_or_uuid(&params).ok_or_else(|| RpcError::invalid("缺少文件夹 id"))?;
        let parent_id = params
            .get("parentId")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let sort_order = params
            .get("sortOrder")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let rec = cfg.folder_move(&id, parent_id.as_deref(), sort_order)?;
        drop(cfg);
        broadcast(self, "folder", "move", Some(&id));
        Ok(json!(rec))
    }

    fn config_profile_create(&self, params: Value) -> RpcResult<Value> {
        let input = params.get("profile").unwrap_or(&params);
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let id = uuid::Uuid::now_v7().to_string();
        let (name, folder_id, kind, mut data) = normalize_profile(&cfg, input, &id, None)?;
        data["id"] = json!(id);
        let rec = cfg.profile_create(Some(&id), folder_id.as_deref(), &name, &kind, data)?;
        drop(cfg);
        broadcast(self, "profile", "create", Some(&id));
        Ok(profile_value(rec))
    }

    fn config_profile_update(&self, params: Value) -> RpcResult<Value> {
        let input = params.get("profile").unwrap_or(&params);
        let id = str_field(input, "id")
            .or_else(|| str_field(&params, "id"))
            .ok_or_else(|| RpcError::invalid("缺少会话配置 id"))?
            .to_string();
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let current = cfg
            .profile_get(&id)?
            .ok_or_else(|| RpcError::new(codes::SESSION_NOT_FOUND, "会话配置不存在"))?;
        let (name, folder_id, kind, mut data) =
            normalize_profile(&cfg, input, &id, Some(&current.data))?;
        data["id"] = json!(id);
        let rec = cfg.profile_update(&id, folder_id.as_deref(), &name, &kind, data)?;
        // Remove credentials that were exclusively owned by this profile and are no longer referenced.
        let old_refs = collect_credential_refs(&current.data);
        let new_refs = collect_credential_refs(&rec.data);
        for r in old_refs {
            if !new_refs.contains(&r)
                && (r.starts_with(&format!("profile/{id}/"))
                    || r.starts_with(&format!("socks/{id}/")))
            {
                let _ = rshell_secrets::delete_secret(&r);
            }
        }
        drop(cfg);
        broadcast(self, "profile", "update", Some(&id));
        Ok(profile_value(rec))
    }

    fn config_profile_delete(&self, params: Value) -> RpcResult<Value> {
        let id = id_or_uuid(&params).ok_or_else(|| RpcError::invalid("缺少会话配置 id"))?;
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let deleted = cfg.profile_delete(&id)?;
        drop(cfg);
        cleanup_profile_secrets(&id);
        broadcast(self, "profile", "delete", Some(&id));
        Ok(json!({"deleted": deleted.is_some()}))
    }

    fn config_profile_duplicate(&self, params: Value) -> RpcResult<Value> {
        let id = id_or_uuid(&params).ok_or_else(|| RpcError::invalid("缺少会话配置 id"))?;
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let rec = cfg.profile_duplicate(&id)?;
        drop(cfg);
        broadcast(self, "profile", "create", Some(&rec.id));
        Ok(profile_value(rec))
    }

    fn config_profile_move(&self, params: Value) -> RpcResult<Value> {
        let id = id_or_uuid(&params).ok_or_else(|| RpcError::invalid("缺少会话配置 id"))?;
        let folder_id = params
            .get("folderId")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let sort_order = params
            .get("sortOrder")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let rec = cfg.profile_move(&id, folder_id.as_deref(), sort_order)?;
        drop(cfg);
        broadcast(self, "profile", "move", Some(&id));
        Ok(profile_value(rec))
    }

    // --- settings ---
    fn config_settings_get(&self, params: Value) -> RpcResult<Value> {
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let raw = cfg.list_settings()?;
        drop(cfg);
        let mut values = Map::new();
        for (k, v) in [
            ("ui.theme_mode", json!("system")),
            ("ui.language", json!("zh-CN")),
            ("ui.close_to_tray", json!(true)),
            ("terminal.default_encoding", json!("utf-8")),
            ("terminal.scrollback", json!(10000)),
            (
                "terminal.font_family",
                json!("Consolas, 'Cascadia Mono', monospace"),
            ),
            ("terminal.font_size", json!(14)),
            ("terminal.line_height", json!(1.2)),
            ("terminal.font_weight_bold", json!("bold")),
            ("terminal.cursor_style", json!("block")),
            ("terminal.cursor_blink", json!(true)),
            ("terminal.theme", json!("rshell-dark")),
            ("terminal.copy_on_select", json!(false)),
            ("terminal.paste_multiline_confirm", json!(true)),
            ("logging.enabled", json!(false)),
            (
                "daemon.default_ttl_seconds",
                json!(rshell_types::DEFAULT_TTL_SECONDS),
            ),
            ("local.shell", json!("powershell")),
            ("local.cwd", json!("")),
        ] {
            values.insert(k.to_string(), v);
        }
        for (k, v) in raw {
            values.insert(k, setting_json(&v));
        }
        if let Some(key) = params.get("key").and_then(|v| v.as_str()) {
            return Ok(
                json!({"key": key, "value": values.get(key).cloned().unwrap_or(Value::Null)}),
            );
        }
        if let Some(keys) = params.get("keys").and_then(|v| v.as_array()) {
            let mut out = Map::new();
            for k in keys.iter().filter_map(|v| v.as_str()) {
                out.insert(k.to_string(), values.get(k).cloned().unwrap_or(Value::Null));
            }
            return Ok(json!({"values": out}));
        }
        Ok(json!({"values": values}))
    }

    fn config_settings_set(&self, params: Value) -> RpcResult<Value> {
        let mut updates: Vec<(String, Value)> = Vec::new();
        if let Some(values) = params.get("values").and_then(|v| v.as_object()) {
            for (k, v) in values {
                updates.push((k.clone(), v.clone()));
            }
        } else if let Some(key) = params.get("key").and_then(|v| v.as_str()) {
            let value = params.get("value").cloned().unwrap_or(Value::Null);
            updates.push((key.to_string(), value));
        } else {
            return Err(RpcError::invalid("缺少 settings values 或 key/value"));
        }
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let mut updated = Map::new();
        for (k, v) in &updates {
            if k.is_empty() || k.len() > 128 {
                return Err(RpcError::invalid("设置键无效"));
            }
            let raw = setting_raw(v);
            if raw.len() > 4096 {
                return Err(RpcError::invalid("设置值过长"));
            }
            cfg.set_setting(k, &raw)?;
            updated.insert(k.clone(), v.clone());
        }
        drop(cfg);
        broadcast(self, "settings", "update", None);
        Ok(json!({"updated": updated}))
    }

    // --- themes ---
    fn config_themes_list(&self) -> RpcResult<Value> {
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        Ok(json!({"themes": cfg.list_themes()?}))
    }

    fn config_themes_save(&self, params: Value) -> RpcResult<Value> {
        let rec = ThemeRecord {
            id: params
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| uuid::Uuid::now_v7().to_string()),
            name: params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("自定义主题")
                .to_string(),
            data: params.get("data").cloned().unwrap_or(json!({})),
            builtin: false,
            created_at: String::new(),
            updated_at: String::new(),
        };
        if rec.name.trim().is_empty() || rec.name.chars().count() > 64 {
            return Err(RpcError::invalid("主题名称必须为 1..=64 个字符"));
        }
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let saved = cfg.theme_save(&rec.id, &rec.name, rec.data.clone())?;
        drop(cfg);
        broadcast(self, "themes", "update", Some(&saved.id));
        Ok(json!(saved))
    }

    fn config_themes_delete(&self, params: Value) -> RpcResult<Value> {
        let id = id_or_uuid(&params).ok_or_else(|| RpcError::invalid("缺少主题 id"))?;
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let deleted = cfg.theme_delete(&id)?;
        drop(cfg);
        broadcast(self, "themes", "update", Some(&id));
        Ok(json!({"deleted": deleted}))
    }

    // --- keymap ---
    fn config_keymap_get(&self) -> RpcResult<Value> {
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let raw = cfg
            .get_setting("ui.keymap")?
            .unwrap_or_else(|| "{}".to_string());
        let value: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
        Ok(json!({"keymap": value}))
    }

    fn config_keymap_set(&self, params: Value) -> RpcResult<Value> {
        let value = params.get("keymap").cloned().unwrap_or(json!({}));
        let raw = serde_json::to_string(&value)
            .map_err(|e| RpcError::invalid(format!("keymap 无效：{e}")))?;
        if raw.len() > 64 * 1024 {
            return Err(RpcError::invalid("keymap 过大"));
        }
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        cfg.set_setting("ui.keymap", &raw)?;
        drop(cfg);
        broadcast(self, "keymap", "update", None);
        Ok(json!({"keymap": value}))
    }

    // --- window states ---
    fn config_window_states_get(&self, params: Value) -> RpcResult<Value> {
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        if let Some(id) = params.get("windowId").and_then(|v| v.as_str()) {
            let state = cfg.window_state_get(id)?;
            return Ok(
                json!({"window_id": id, "state": state.map(|r| r.state).unwrap_or(Value::Null)}),
            );
        }
        Ok(json!({"states": cfg.window_states_list()?}))
    }

    fn config_window_states_set(&self, params: Value) -> RpcResult<Value> {
        let id = params
            .get("windowId")
            .or_else(|| params.get("window_id"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| RpcError::invalid("缺少 windowId"))?
            .to_string();
        let state = params.get("state").cloned().unwrap_or(json!({}));
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        cfg.window_state_set(&id, state)?;
        Ok(json!({"saved": true}))
    }

    // --- local shells ---
    fn local_shells(&self) -> Value {
        let has_pwsh = which_on_path("pwsh.exe").is_some();
        let has_powershell = which_on_path("powershell.exe").is_some();
        let has_wsl = which_on_path("wsl.exe").is_some();
        let distros: Vec<String> = if has_wsl {
            std::process::Command::new("wsl.exe")
                .args(["-l", "-q"])
                .output()
                .ok()
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .chars()
                        .filter(|c| *c == '\n' || *c == '\r' || !c.is_control())
                        .collect::<String>()
                        .lines()
                        .map(|l| l.trim().trim_start_matches('\u{feff}').to_string())
                        .filter(|l| !l.is_empty())
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        json!({
            "powerShell": has_powershell || has_pwsh,
            "cmd": true,
            "wsl": has_wsl,
            "wslDistros": distros,
            "defaultShell": "powershell",
        })
    }

    // --- credentials ---
    fn creds_list(&self) -> RpcResult<Value> {
        let items = rshell_secrets::list_secrets()?;
        Ok(json!({"items": items}))
    }

    fn creds_set(&self, params: Value) -> RpcResult<Value> {
        let reference = params
            .get("ref")
            .or_else(|| params.get("reference"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| RpcError::invalid("缺少凭据 ref"))?;
        let secret = params
            .get("secret")
            .or_else(|| params.get("value"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| RpcError::invalid("缺少凭据内容"))?;
        validate_cred_ref(reference)?;
        rshell_secrets::set_secret(reference, secret)?;
        Ok(json!({"saved": true, "ref": reference}))
    }

    fn creds_delete(&self, params: Value) -> RpcResult<Value> {
        let reference = params
            .get("ref")
            .or_else(|| params.get("reference"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| RpcError::invalid("缺少凭据 ref"))?;
        // Design 10: explicit delete is idempotent and may leave profile references
        // intact; the GUI clears its references in the same logical action.
        let existed = rshell_secrets::delete_secret(reference)?;
        Ok(json!({"deleted": existed, "ref": reference}))
    }

    // --- known_hosts management ---
    fn knownhosts_list(&self) -> RpcResult<Value> {
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        Ok(json!({"items": cfg.list_known_hosts()?}))
    }

    fn knownhosts_delete(&self, params: Value) -> RpcResult<Value> {
        let host_key = str_field(&params, "host_key")
            .or_else(|| str_field(&params, "hostKey"))
            .ok_or_else(|| RpcError::invalid("缺少 host_key"))?;
        let key_type = str_field(&params, "key_type")
            .or_else(|| str_field(&params, "keyType"))
            .ok_or_else(|| RpcError::invalid("缺少 key_type"))?;
        let public_key = str_field(&params, "public_key")
            .or_else(|| str_field(&params, "publicKey"))
            .ok_or_else(|| RpcError::invalid("缺少 public_key"))?;
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let deleted = cfg.delete_known_host(host_key, key_type, public_key)?;
        drop(cfg);
        broadcast(self, "knownhosts", "update", None);
        Ok(json!({"deleted": deleted}))
    }

    fn knownhosts_import(&self, params: Value) -> RpcResult<Value> {
        let path = params
            .get("path")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| {
                std::env::var_os("USERPROFILE").map(|h| {
                    PathBuf::from(h)
                        .join(".ssh")
                        .join("known_hosts")
                        .to_string_lossy()
                        .to_string()
                })
            })
            .ok_or_else(|| RpcError::invalid("无法确定 known_hosts 路径"))?;
        let text = std::fs::read_to_string(&path)
            .map_err(|e| RpcError::new(codes::FILE_IO_ERROR, format!("读取 {path} 失败：{e}")))?;
        if text.len() > 8 * 1024 * 1024 {
            return Err(RpcError::invalid("known_hosts 文件超过 8 MiB 上限"));
        }
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let mut imported = 0usize;
        let mut skipped = 0usize;
        let mut errors = 0usize;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('@') {
                // revoked / cert-authority entries are not silently trusted.
                skipped += 1;
                continue;
            }
            let mut parts = line.split_whitespace();
            let (Some(hosts), Some(key_type), Some(key_b64)) =
                (parts.next(), parts.next(), parts.next())
            else {
                errors += 1;
                continue;
            };
            let Ok(pk) =
                russh::keys::ssh_key::PublicKey::from_openssh(&format!("{key_type} {key_b64}"))
            else {
                errors += 1;
                continue;
            };
            let fingerprint = pk.fingerprint(russh::keys::HashAlg::Sha256).to_string();
            // known_hosts.public_key is stored as the bare base64 blob; host_key_type
            // lives in its own column. Adding the type prefix here corrupts exports and
            // breaks key comparison during connection.
            let public_key = key_b64.to_string();
            for host in hosts.split(',') {
                if host.starts_with('|') {
                    skipped += 1;
                    continue;
                }
                let (h, port) = parse_known_host_spec(host);
                if h.is_empty() {
                    continue;
                }
                let inserted =
                    cfg.add_known_host(&h, port, key_type, &public_key, &fingerprint, "import")?;
                if inserted {
                    imported += 1;
                } else {
                    skipped += 1;
                }
            }
        }
        drop(cfg);
        Ok(json!({"imported": imported, "skipped": skipped, "errors": errors}))
    }

    fn knownhosts_export(&self, params: Value) -> RpcResult<Value> {
        let path = params
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| RpcError::invalid("缺少导出路径 path"))?;
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let items = cfg.list_known_hosts()?;
        let mut text = String::new();
        for it in &items {
            text.push_str(&format!(
                "{} {} {}\n",
                it.host_key, it.key_type, it.public_key
            ));
        }
        drop(cfg);
        let target = PathBuf::from(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| RpcError::new(codes::FILE_IO_ERROR, format!("创建目录失败：{e}")))?;
        }
        let tmp = target.with_extension("tmp-export");
        std::fs::write(&tmp, text)
            .map_err(|e| RpcError::new(codes::FILE_IO_ERROR, format!("写入临时文件失败：{e}")))?;
        std::fs::rename(&tmp, &target)
            .map_err(|e| RpcError::new(codes::FILE_IO_ERROR, format!("替换目标文件失败：{e}")))?;
        Ok(json!({"exported": items.len(), "path": path}))
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn parse_known_host_spec(host: &str) -> (String, u16) {
    if let Some(rest) = host.strip_prefix('[') {
        if let Some((h, port)) = rest.split_once("]:") {
            return (h.to_string(), port.parse().unwrap_or(22));
        }
    }
    (host.to_string(), 22)
}

pub(crate) fn validate_cred_ref(r: &str) -> RpcResult<()> {
    if r.is_empty() || r.len() > 128 || r.chars().any(|c| c.is_control()) {
        return Err(RpcError::invalid("凭据引用格式无效"));
    }
    if !(r.starts_with("profile/") || r.starts_with("socks/") || r.starts_with("key/")) {
        return Err(RpcError::invalid(
            "凭据引用必须以 profile/、socks/ 或 key/ 开头",
        ));
    }
    Ok(())
}

fn cleanup_profile_secrets(profile_id: &str) {
    let prefix_profile = format!("profile/{profile_id}/");
    let prefix_socks = format!("socks/{profile_id}/");
    if let Ok(refs) = rshell_secrets::list_secrets() {
        for r in refs {
            if r.starts_with(&prefix_profile) || r.starts_with(&prefix_socks) {
                let _ = rshell_secrets::delete_secret(&r);
            }
        }
    }
}

fn collect_credential_refs(data: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |v: Option<&Value>| {
        if let Some(s) = v.and_then(|x| x.as_str()) {
            if !s.is_empty() {
                out.push(s.to_string());
            }
        }
    };
    if let Some(auth) = data.get("auth") {
        push(auth.get("passwordCredentialRef"));
        push(auth.get("passphraseCredentialRef"));
        push(auth.get("rootPasswordCredentialRef"));
    }
    if let Some(obj) = data.as_object() {
        if let Some(s) = obj.get("socksPasswordCredentialRef") {
            push(Some(s));
        }
    }
    out
}

pub(crate) fn profile_value(rec: ProfileRecord) -> Value {
    let mut data = rec.data.clone();
    if let Some(obj) = data.as_object_mut() {
        obj.insert("id".into(), json!(rec.id));
        obj.insert("name".into(), json!(rec.name));
        obj.insert("folderId".into(), json!(rec.folder_id));
        obj.insert("kind".into(), json!(rec.kind));
        obj.entry("sortOrder".to_string())
            .or_insert(json!(rec.sort_order));
    }
    data
}

fn non_empty(v: Option<&Value>, field: &str) -> RpcResult<String> {
    match v.and_then(|x| x.as_str()).map(|s| s.trim()) {
        Some(s) if !s.is_empty() => Ok(s.to_string()),
        _ => Err(RpcError::invalid(format!("{field} 不能为空"))),
    }
}

fn validate_profile_kind(kind: &str) -> RpcResult<()> {
    if matches!(kind, "ssh" | "local") {
        Ok(())
    } else {
        Err(RpcError::invalid("会话类型必须为 ssh 或 local"))
    }
}

fn normalize_login_commands(conn: &Map<String, Value>) -> RpcResult<Vec<String>> {
    let Some(raw) = conn.get("loginCommands") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let items = raw
        .as_array()
        .ok_or_else(|| RpcError::invalid("loginCommands 必须为字符串数组"))?;
    let mut commands = Vec::new();
    for item in items {
        let s = item
            .as_str()
            .ok_or_else(|| RpcError::invalid("loginCommands 元素必须为字符串"))?;
        let line = s.trim();
        if line.is_empty() {
            continue;
        }
        if line.contains('\0') || line.contains('\r') || line.contains('\n') {
            return Err(RpcError::invalid(
                "loginCommands 单条命令不能包含 NUL/换行符",
            ));
        }
        if line.chars().count() > MAX_LOGIN_COMMAND_CHARS {
            return Err(RpcError::invalid(
                "loginCommands 单条命令不能超过 4096 个字符",
            ));
        }
        commands.push(line.to_string());
        if commands.len() > MAX_LOGIN_COMMANDS {
            return Err(RpcError::invalid("loginCommands 最多保存 64 条命令"));
        }
    }
    Ok(commands)
}

fn normalize_profile(
    cfg: &rshell_config::ConfigStore,
    input: &Value,
    id: &str,
    existing: Option<&Value>,
) -> RpcResult<(String, Option<String>, String, Value)> {
    // Start from the existing data for partial updates; explicit fields replace it.
    let mut base = existing.cloned().unwrap_or_else(|| json!({}));
    let input_obj = input
        .as_object()
        .ok_or_else(|| RpcError::invalid("会话配置必须是对象"))?;
    if let Some(base_obj) = base.as_object_mut() {
        for (k, v) in input_obj {
            if k != "id" {
                base_obj.insert(k.clone(), v.clone());
            }
        }
    }
    let obj = base.as_object().cloned().unwrap_or_default();
    let name = non_empty(obj.get("name"), "name")?;
    if name.chars().count() > 128 || name.chars().any(|c| c.is_control()) {
        return Err(RpcError::invalid("name 必须为 1..=128 个非控制字符"));
    }
    let kind = obj
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("ssh")
        .to_string();
    validate_profile_kind(&kind)?;
    let folder_id = obj
        .get("folderId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    if let Some(fid) = &folder_id {
        if cfg.folder_get(fid)?.is_none() {
            return Err(RpcError::invalid("folderId 指向的文件夹不存在"));
        }
    }

    if kind == "ssh" {
        let conn = obj
            .get("connection")
            .and_then(|v| v.as_object())
            .ok_or_else(|| RpcError::invalid("SSH 会话缺少 connection"))?;
        let host = non_empty(conn.get("host"), "connection.host")?;
        let port = conn.get("port").and_then(|v| v.as_u64()).unwrap_or(22);
        if !(1..=65535).contains(&port) {
            return Err(RpcError::new(
                codes::INVALID_PORT,
                "端口必须在 1..=65535 之间",
            ));
        }
        let user = non_empty(conn.get("user"), "connection.user")?;
        let timeout = conn
            .get("connectTimeoutSecs")
            .and_then(|v| v.as_u64())
            .unwrap_or(15);
        if !(1..=120).contains(&timeout) {
            return Err(RpcError::invalid("connectTimeoutSecs 必须在 1..=120 之间"));
        }
        let keepalive = conn
            .get("serverAliveIntervalSecs")
            .and_then(|v| v.as_u64())
            .unwrap_or(60);
        if keepalive != 0 && !(5..=3600).contains(&keepalive) {
            return Err(RpcError::invalid(
                "serverAliveIntervalSecs 必须为 0 或 5..=3600",
            ));
        }
        let cols = conn
            .get("initialCols")
            .and_then(|v| v.as_u64())
            .unwrap_or(120);
        let rows = conn
            .get("initialRows")
            .and_then(|v| v.as_u64())
            .unwrap_or(30);
        if !(2..=1000).contains(&cols) || !(2..=1000).contains(&rows) {
            return Err(RpcError::invalid("初始行列必须在 2..=1000 之间"));
        }
        let shell = conn.get("shell").and_then(|v| v.as_str()).unwrap_or("auto");
        if rshell_types::ShellKind::parse(shell).is_none() {
            return Err(RpcError::invalid(format!("未知 shell：{shell}")));
        }
        let auth = obj
            .get("auth")
            .and_then(|v| v.as_object())
            .ok_or_else(|| RpcError::invalid("SSH 会话缺少 auth"))?;
        let methods: Vec<String> = auth
            .get("methods")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_else(|| {
                vec![
                    "publickey".into(),
                    "agent".into(),
                    "password".into(),
                    "keyboard-interactive".into(),
                ]
            });
        let allowed = [
            "publickey",
            "cert",
            "agent",
            "password",
            "keyboard-interactive",
        ];
        if methods.is_empty() || methods.iter().any(|m| !allowed.contains(&m.as_str())) {
            return Err(RpcError::invalid("auth.methods 包含未知方法或为空"));
        }
        let root_switch_method = if user.trim() == "root" {
            None
        } else {
            match auth.get("rootSwitchMethod") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => match s.trim() {
                    "" => None,
                    "su" | "sudo su" => Some(s.trim().to_string()),
                    _ => return Err(RpcError::invalid("rootSwitchMethod 必须为 su 或 sudo su")),
                },
                Some(_) => return Err(RpcError::invalid("rootSwitchMethod 必须为字符串")),
            }
        };
        let root_password_ref = if root_switch_method.is_some() {
            match auth.get("rootPasswordCredentialRef") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s.trim().is_empty() => None,
                Some(Value::String(s)) => {
                    let r = s.trim();
                    validate_cred_ref(r)?;
                    if !r.starts_with(&format!("profile/{id}/")) {
                        return Err(RpcError::invalid("root 密码凭据引用不属于当前会话配置"));
                    }
                    Some(r.to_string())
                }
                Some(_) => return Err(RpcError::invalid("rootPasswordCredentialRef 必须为字符串")),
            }
        } else {
            None
        };
        let login_commands = normalize_login_commands(conn)?;
        if let Some(key_id) = auth
            .get("keyId")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            if cfg.key_get(key_id)?.is_none() {
                return Err(RpcError::new(
                    codes::KEY_NOT_FOUND,
                    format!("密钥不存在：{key_id}"),
                ));
            }
        }
        // advanced: proxy / jump hops
        if let Some(adv) = obj.get("advanced").and_then(|v| v.as_object()) {
            if let Some(proxy) = adv.get("proxy").and_then(|v| v.as_object()) {
                let kind = proxy.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                if !matches!(kind, "http" | "socks4" | "socks5" | "socks") {
                    return Err(RpcError::invalid("代理类型必须为 http/socks4/socks5"));
                }
                let ph = non_empty(proxy.get("host"), "proxy.host")?;
                let _ = ph;
                let pp = proxy.get("port").and_then(|v| v.as_u64()).unwrap_or(0);
                if !(1..=65535).contains(&pp) {
                    return Err(RpcError::invalid("代理端口必须在 1..=65535 之间"));
                }
            }
            if let Some(hops) = adv.get("jumpHops").and_then(|v| v.as_array()) {
                if hops.len() > 8 {
                    return Err(RpcError::invalid("跳板机数量不能超过 8 跳"));
                }
                for hop in hops {
                    let hop_obj = hop
                        .as_object()
                        .ok_or_else(|| RpcError::invalid("jumpHops 元素必须为对象"))?;
                    non_empty(hop_obj.get("host"), "jumpHop.host")?;
                    non_empty(hop_obj.get("user"), "jumpHop.user")?;
                    let hp = hop_obj.get("port").and_then(|v| v.as_u64()).unwrap_or(22);
                    if !(1..=65535).contains(&hp) {
                        return Err(RpcError::invalid("跳板机端口必须在 1..=65535 之间"));
                    }
                }
            }
        }
        // ensure canonical defaults exist on the stored data
        let mut out = base;
        let o = out.as_object_mut().unwrap();
        o.insert("id".into(), json!(id));
        o.insert("name".into(), json!(name));
        o.insert("kind".into(), json!("ssh"));
        o.insert("folderId".into(), json!(folder_id));
        let conn_obj = o
            .entry("connection")
            .or_insert(json!({}))
            .as_object_mut()
            .unwrap();
        conn_obj.insert("host".into(), json!(host));
        conn_obj.insert("port".into(), json!(port));
        conn_obj.insert("user".into(), json!(user));
        conn_obj
            .entry("termType".to_string())
            .or_insert(json!("xterm-256color"));
        conn_obj
            .entry("connectTimeoutSecs".to_string())
            .or_insert(json!(timeout));
        conn_obj
            .entry("serverAliveIntervalSecs".to_string())
            .or_insert(json!(keepalive));
        conn_obj.entry("shell".to_string()).or_insert(json!(shell));
        conn_obj
            .entry("initialCols".to_string())
            .or_insert(json!(cols));
        conn_obj
            .entry("initialRows".to_string())
            .or_insert(json!(rows));
        if login_commands.is_empty() {
            conn_obj.remove("loginCommands");
        } else {
            conn_obj.insert("loginCommands".into(), json!(login_commands));
        }
        let auth_obj = o
            .entry("auth")
            .or_insert(json!({}))
            .as_object_mut()
            .unwrap();
        auth_obj.insert("methods".into(), json!(methods));
        if let Some(method) = &root_switch_method {
            auth_obj.insert("rootSwitchMethod".into(), json!(method));
            if let Some(r) = &root_password_ref {
                auth_obj.insert("rootPasswordCredentialRef".into(), json!(r));
            } else {
                auth_obj.remove("rootPasswordCredentialRef");
            }
        } else {
            auth_obj.remove("rootSwitchMethod");
            auth_obj.remove("rootPasswordCredentialRef");
        }
        Ok((name, folder_id, "ssh".to_string(), out))
    } else {
        let local = obj
            .get("local")
            .and_then(|v| v.as_object())
            .ok_or_else(|| RpcError::invalid("本地会话缺少 local 配置"))?;
        let shell = local
            .get("shell")
            .and_then(|v| v.as_str())
            .unwrap_or("powershell");
        if !matches!(shell, "powershell" | "cmd" | "wsl") {
            return Err(RpcError::invalid("local.shell 必须为 powershell/cmd/wsl"));
        }
        let mut out = base;
        let o = out.as_object_mut().unwrap();
        o.insert("id".into(), json!(id));
        o.insert("name".into(), json!(name));
        o.insert("kind".into(), json!("local"));
        o.insert("folderId".into(), json!(folder_id));
        let local_obj = o
            .entry("local")
            .or_insert(json!({}))
            .as_object_mut()
            .unwrap();
        local_obj.insert("shell".into(), json!(shell));
        if let Some(auth_obj) = o.get_mut("auth").and_then(Value::as_object_mut) {
            auth_obj.remove("rootSwitchMethod");
            auth_obj.remove("rootPasswordCredentialRef");
        }
        if let Some(conn_obj) = o.get_mut("connection").and_then(Value::as_object_mut) {
            conn_obj.remove("loginCommands");
        }
        Ok((name, folder_id, "local".to_string(), out))
    }
}

fn which_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

#[allow(dead_code)]
fn default_settings_list() -> BTreeMap<String, Value> {
    DEFAULT_SETTINGS
        .iter()
        .map(|(k, _)| (k.to_string(), Value::Null))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn_with(value: Value) -> Map<String, Value> {
        let mut conn = Map::new();
        conn.insert("loginCommands".into(), value);
        conn
    }

    #[test]
    fn login_commands_trim_and_skip_blank() {
        let conn = conn_with(json!(["  echo one ", "", "  ", "\techo two\r"]));
        assert_eq!(
            normalize_login_commands(&conn).unwrap(),
            vec!["echo one".to_string(), "echo two".to_string()]
        );
        assert!(normalize_login_commands(&Map::new()).unwrap().is_empty());
        assert!(normalize_login_commands(&conn_with(Value::Null))
            .unwrap()
            .is_empty());
        assert!(normalize_login_commands(&conn_with(json!([])))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn login_commands_reject_invalid_values() {
        assert!(normalize_login_commands(&conn_with(json!("echo hi"))).is_err());
        assert!(normalize_login_commands(&conn_with(json!([1]))).is_err());
        assert!(normalize_login_commands(&conn_with(json!(["echo a\necho b"]))).is_err());
        assert!(normalize_login_commands(&conn_with(json!(["echo a\u{0}b"]))).is_err());
        let too_long = "x".repeat(MAX_LOGIN_COMMAND_CHARS + 1);
        assert!(normalize_login_commands(&conn_with(json!([too_long]))).is_err());
        let too_many: Vec<String> = (0..=MAX_LOGIN_COMMANDS)
            .map(|i| format!("echo {i}"))
            .collect();
        assert!(normalize_login_commands(&conn_with(json!(too_many))).is_err());
    }
}
