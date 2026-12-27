//! SSH key management operations (`keys.*`) for GUI main and CLI connections.
//! Private key material never crosses IPC.

use std::fs;
use std::path::PathBuf;

use rshell_config::KeyRecord;
use rshell_types::{codes, RpcError, RpcResult};
use serde_json::{json, Value};
use ssh_key::private::{KeypairData, RsaKeypair};
use ssh_key::{Algorithm, EcdsaCurve, HashAlg, LineEnding, PrivateKey};

use crate::{ConnHandle, Core};

const MAX_KEY_BYTES: usize = 256 * 1024;

fn keys_dir() -> PathBuf {
    rshell_proto::data_dir().join("keys")
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn pstr<'a>(params: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(v) = params.get(*k).and_then(|v| v.as_str()) {
            if !v.trim().is_empty() {
                return Some(v);
            }
        }
    }
    None
}

fn key_label(key: &PrivateKey) -> String {
    match key.algorithm() {
        Algorithm::Ed25519 => "ed25519".to_string(),
        Algorithm::Ecdsa { curve } => match curve {
            EcdsaCurve::NistP256 => "ecdsa-p256".to_string(),
            EcdsaCurve::NistP384 => "ecdsa-p384".to_string(),
            EcdsaCurve::NistP521 => "ecdsa-p521".to_string(),
        },
        Algorithm::Rsa { .. } => {
            use ssh_key::public::KeyData;
            let bits = match key.public_key().key_data() {
                KeyData::Rsa(rsa) => rsa.key_size(),
                _ => 2048,
            };
            format!("rsa-{bits}")
        }
        other => format!("{other:?}").to_lowercase(),
    }
}

fn record_json(rec: &KeyRecord) -> Value {
    json!({
        "id": rec.id,
        "key_id": rec.id,
        "name": rec.name,
        "algorithm": rec.algorithm,
        "public_key": rec.public_key,
        "fingerprint_sha256": rec.fingerprint_sha256,
        "comment": rec.comment,
        "has_passphrase": rec.has_passphrase,
        "created_at": rec.created_at,
        "updated_at": rec.updated_at,
    })
}

fn write_key_file(path: &PathBuf, pem: &str) -> RpcResult<()> {
    let parent = path
        .parent()
        .ok_or_else(|| RpcError::new(codes::KEY_ERROR, "密钥路径无效"))?;
    fs::create_dir_all(parent)
        .map_err(|e| RpcError::new(codes::KEY_ERROR, format!("无法创建密钥目录：{e}")))?;
    let tmp = parent.join(format!(".tmp-{}.key", uuid::Uuid::new_v4()));
    fs::write(&tmp, pem.as_bytes())
        .map_err(|e| RpcError::new(codes::KEY_ERROR, format!("写入密钥失败：{e}")))?;
    if let Err(e) = rshell_proto::restrict_path_acl(&tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(RpcError::new(
            codes::KEY_ERROR,
            format!("设置密钥 ACL 失败：{e}"),
        ));
    }
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(RpcError::new(
            codes::KEY_ERROR,
            format!("替换密钥文件失败：{e}"),
        ));
    }
    Ok(())
}

fn encrypt_key(key: PrivateKey, passphrase: &str) -> RpcResult<(PrivateKey, bool)> {
    if passphrase.is_empty() {
        return Ok((key, false));
    }
    let mut rng = ssh_key::rand_core::UnwrapErr(ssh_key::getrandom::SysRng);
    let enc = key
        .encrypt(&mut rng, passphrase)
        .map_err(|e| RpcError::new(codes::KEY_ERROR, format!("加密私钥失败：{e}")))?;
    Ok((enc, true))
}

fn to_pem(key: &PrivateKey) -> RpcResult<String> {
    key.to_openssh(LineEnding::LF)
        .map(|s| s.to_string())
        .map_err(|e| RpcError::new(codes::KEY_ERROR, format!("序列化私钥失败：{e}")))
}

fn profiles_referencing_key(core: &Core, key_id: &str) -> RpcResult<Vec<String>> {
    let cfg = core
        .inner
        .config
        .lock()
        .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
    let profiles = cfg.list_profiles()?;
    let mut ids = Vec::new();
    for rec in profiles {
        let id = rec.id.clone();
        let data = crate::config_ops::profile_value(rec);
        if profile_uses_key(&data, key_id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

fn profile_uses_key(data: &Value, key_id: &str) -> bool {
    if data.pointer("/auth/keyId").and_then(|v| v.as_str()) == Some(key_id) {
        return true;
    }
    if let Some(hops) = data
        .pointer("/advanced/jumpHops")
        .and_then(|v| v.as_array())
    {
        for h in hops {
            if h.get("keyId").and_then(|v| v.as_str()) == Some(key_id)
                || h.pointer("/auth/keyId").and_then(|v| v.as_str()) == Some(key_id)
            {
                return true;
            }
        }
    }
    false
}

fn cleanup_profile_passphrases(core: &Core, key_id: &str) {
    if let Ok(ids) = profiles_referencing_key(core, key_id) {
        for id in ids {
            let _ = rshell_secrets::delete_secret(&format!("profile/{id}/key-passphrase"));
        }
    }
}

fn parse_import(data: &str, passphrase: Option<&str>) -> RpcResult<(PrivateKey, bool)> {
    let trimmed = data.trim();
    if trimmed.is_empty() {
        return Err(RpcError::new(codes::KEY_PARSE_ERROR, "私钥内容不能为空"));
    }
    if trimmed.len() > MAX_KEY_BYTES {
        return Err(RpcError::new(codes::KEY_ERROR, "私钥文件超过 256 KiB 上限"));
    }
    if trimmed.contains("PuTTY-User-Key-File") {
        let key =
            PrivateKey::from_ppk(trimmed, passphrase.map(|s| s.to_string())).map_err(|_| {
                if passphrase.is_none() {
                    RpcError::new(
                        codes::KEY_PASSPHRASE_REQUIRED,
                        "PPK 私钥受口令保护，需要提供口令",
                    )
                } else {
                    RpcError::new(codes::KEY_PASSPHRASE_INVALID, "PPK 口令错误或文件已损坏")
                }
            })?;
        let was_encrypted = passphrase.is_some();
        return Ok((key, was_encrypted));
    }
    let key = PrivateKey::from_bytes(trimmed.as_bytes()).map_err(|_| {
        RpcError::new(
            codes::KEY_PARSE_ERROR,
            "无法识别的私钥格式（支持 OpenSSH/PEM/PPK）",
        )
    })?;
    if key.is_encrypted() {
        let pass = passphrase.ok_or_else(|| {
            RpcError::new(
                codes::KEY_PASSPHRASE_REQUIRED,
                "私钥受口令保护，需要提供口令",
            )
        })?;
        let decrypted = key
            .decrypt(pass)
            .map_err(|_| RpcError::new(codes::KEY_PASSPHRASE_INVALID, "私钥口令错误"))?;
        return Ok((decrypted, true));
    }
    Ok((key, false))
}

impl Core {
    pub(crate) async fn op_keys_family(
        &self,
        conn: &ConnHandle,
        op: &str,
        params: Value,
    ) -> Option<RpcResult<Value>> {
        if !op.starts_with("keys.") {
            return None;
        }
        if !conn.is_gui_main() && !conn.is_cli() {
            return Some(Err(RpcError::new(
                codes::PERMISSION_DENIED,
                "只有 CLI 或 GUI 主窗口连接可以管理 SSH 密钥",
            )));
        }
        let res = match op {
            "keys.list" => self.keys_list(),
            "keys.get" => self.keys_get(params),
            "keys.generate" => {
                let core = self.clone();
                tokio::task::spawn_blocking(move || core.keys_generate(params))
                    .await
                    .unwrap_or_else(|e| {
                        Err(RpcError::new(
                            codes::KEY_ERROR,
                            format!("密钥生成任务失败：{e}"),
                        ))
                    })
            }
            "keys.import" => {
                let core = self.clone();
                tokio::task::spawn_blocking(move || core.keys_import(params))
                    .await
                    .unwrap_or_else(|e| {
                        Err(RpcError::new(
                            codes::KEY_ERROR,
                            format!("密钥导入任务失败：{e}"),
                        ))
                    })
            }
            "keys.export_public" => self.keys_export_public(params),
            "keys.change_passphrase" => {
                let core = self.clone();
                tokio::task::spawn_blocking(move || core.keys_change_passphrase(params))
                    .await
                    .unwrap_or_else(|e| {
                        Err(RpcError::new(
                            codes::KEY_ERROR,
                            format!("口令变更任务失败：{e}"),
                        ))
                    })
            }
            "keys.rename" => self.keys_rename(params),
            "keys.delete" => self.keys_delete(params),
            _ => Err(RpcError::new(codes::UNKNOWN_OP, format!("未知操作：{op}"))),
        };
        Some(res)
    }

    fn keys_list(&self) -> RpcResult<Value> {
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let items: Vec<Value> = cfg.keys_list()?.iter().map(record_json).collect();
        Ok(json!({"items": items}))
    }

    fn keys_get(&self, params: Value) -> RpcResult<Value> {
        let id = pstr(&params, &["key_id", "keyId", "id"])
            .ok_or_else(|| RpcError::invalid("缺少 key_id"))?;
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        let rec = cfg
            .key_get(id)?
            .ok_or_else(|| RpcError::new(codes::KEY_NOT_FOUND, format!("密钥不存在：{id}")))?;
        Ok(json!({"key": record_json(&rec)}))
    }

    fn keys_generate(&self, params: Value) -> RpcResult<Value> {
        let name = pstr(&params, &["name"])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s.chars().count() <= 64)
            .ok_or_else(|| RpcError::invalid("name 不能为空且不能超过 64 字符"))?;
        let alg_raw = pstr(&params, &["algorithm", "type"])
            .unwrap_or("ed25519")
            .to_ascii_lowercase();
        let comment = pstr(&params, &["comment"]).unwrap_or(&name).to_string();
        let mut rng = ssh_key::rand_core::UnwrapErr(ssh_key::getrandom::SysRng);
        let (mut key, base_alg) = match alg_raw.as_str() {
            "ed25519" => (
                PrivateKey::random(&mut rng, Algorithm::Ed25519).map_err(|e| {
                    RpcError::new(codes::KEY_ERROR, format!("生成 Ed25519 密钥失败：{e}"))
                })?,
                "ed25519".to_string(),
            ),
            "rsa" | "rsa-2048" | "rsa-3072" | "rsa-4096" => {
                let bits: usize = params
                    .get("bits")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize)
                    .or_else(|| alg_raw.strip_prefix("rsa-").and_then(|s| s.parse().ok()))
                    .unwrap_or(2048);
                if !matches!(bits, 2048 | 3072 | 4096) {
                    return Err(RpcError::invalid("RSA 位数必须是 2048、3072 或 4096"));
                }
                let kp = RsaKeypair::random(&mut rng, bits).map_err(|e| {
                    RpcError::new(codes::KEY_ERROR, format!("生成 RSA 密钥失败：{e}"))
                })?;
                let key = PrivateKey::new(KeypairData::from(kp), comment.clone()).map_err(|e| {
                    RpcError::new(codes::KEY_ERROR, format!("构造 RSA 密钥失败：{e}"))
                })?;
                (key, format!("rsa-{bits}"))
            }
            "ecdsa" | "ecdsa-p256" | "ecdsa-p384" | "ecdsa-p521" => {
                let curve_s = pstr(&params, &["curve"])
                    .unwrap_or_else(|| alg_raw.strip_prefix("ecdsa-").unwrap_or("p256"))
                    .to_ascii_lowercase();
                let (curve, label) = match curve_s.as_str() {
                    "p256" | "p-256" | "nistp256" | "prime256v1" => {
                        (EcdsaCurve::NistP256, "ecdsa-p256")
                    }
                    "p384" | "p-384" | "nistp384" => (EcdsaCurve::NistP384, "ecdsa-p384"),
                    "p521" | "p-521" | "nistp521" => (EcdsaCurve::NistP521, "ecdsa-p521"),
                    _ => return Err(RpcError::invalid("ECDSA 曲线必须是 P-256、P-384 或 P-521")),
                };
                let key =
                    PrivateKey::random(&mut rng, Algorithm::Ecdsa { curve }).map_err(|e| {
                        RpcError::new(codes::KEY_ERROR, format!("生成 ECDSA 密钥失败：{e}"))
                    })?;
                (key, label.to_string())
            }
            other => {
                return Err(RpcError::invalid(format!(
                    "不支持的密钥算法：{other}（支持 ed25519、rsa、ecdsa）"
                )))
            }
        };
        key.set_comment(comment.clone());
        let passphrase = pstr(&params, &["passphrase"]).unwrap_or("");
        if passphrase.len() > 1024 {
            return Err(RpcError::invalid("口令过长"));
        }
        let (final_key, has_passphrase) = encrypt_key(key, passphrase)?;
        let pem = to_pem(&final_key)?;
        let pubkey = final_key.public_key();
        let public_openssh = pubkey
            .to_openssh()
            .map_err(|e| RpcError::new(codes::KEY_ERROR, format!("导出公钥失败：{e}")))?;
        let fp = pubkey.fingerprint(HashAlg::Sha256).to_string();
        let id = uuid::Uuid::new_v4().to_string();
        let file_name = format!("{id}.key");
        let path = keys_dir().join(&file_name);
        write_key_file(&path, &pem)?;
        let now = now_iso();
        let rec = KeyRecord {
            id: id.clone(),
            name,
            algorithm: base_alg,
            public_key: public_openssh,
            fingerprint_sha256: fp,
            comment,
            has_passphrase,
            file_name,
            created_at: now.clone(),
            updated_at: now,
        };
        {
            let cfg = self
                .inner
                .config
                .lock()
                .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
            if let Err(e) = cfg.key_add(&rec) {
                let _ = fs::remove_file(&path);
                return Err(e);
            }
        }
        crate::config_ops::broadcast(self, "keys", "update", Some(&id));
        Ok(json!({"key": record_json(&rec)}))
    }

    fn keys_import(&self, params: Value) -> RpcResult<Value> {
        let name = pstr(&params, &["name"])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s.chars().count() <= 64)
            .ok_or_else(|| RpcError::invalid("name 不能为空且不能超过 64 字符"))?;
        let data = pstr(&params, &["data", "private_key", "privateKey", "content"])
            .ok_or_else(|| RpcError::invalid("缺少私钥内容 data"))?;
        if data.len() > MAX_KEY_BYTES {
            return Err(RpcError::new(codes::KEY_ERROR, "私钥文件超过 256 KiB 上限"));
        }
        let passphrase = pstr(&params, &["passphrase"]);
        let new_pass = pstr(&params, &["new_passphrase", "newPassphrase"]);
        let (mut key, was_encrypted) = parse_import(data, passphrase)?;
        let comment = pstr(&params, &["comment"])
            .map(|s| s.to_string())
            .unwrap_or_else(|| key.comment().to_string());
        if !comment.is_empty() {
            key.set_comment(comment.clone());
        }
        let store_pass = new_pass
            .or(if was_encrypted { passphrase } else { None })
            .unwrap_or("");
        if store_pass.len() > 1024 {
            return Err(RpcError::invalid("口令过长"));
        }
        let (final_key, has_passphrase) = encrypt_key(key, store_pass)?;
        let pem = to_pem(&final_key)?;
        let pubkey = final_key.public_key();
        let public_openssh = pubkey
            .to_openssh()
            .map_err(|e| RpcError::new(codes::KEY_ERROR, format!("导出公钥失败：{e}")))?;
        let fp = pubkey.fingerprint(HashAlg::Sha256).to_string();
        let id = uuid::Uuid::new_v4().to_string();
        let file_name = format!("{id}.key");
        let path = keys_dir().join(&file_name);
        write_key_file(&path, &pem)?;
        let algorithm = key_label(&final_key);
        let now = now_iso();
        let rec = KeyRecord {
            id: id.clone(),
            name,
            algorithm,
            public_key: public_openssh,
            fingerprint_sha256: fp,
            comment,
            has_passphrase,
            file_name,
            created_at: now.clone(),
            updated_at: now,
        };
        {
            let cfg = self
                .inner
                .config
                .lock()
                .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
            if let Err(e) = cfg.key_add(&rec) {
                let _ = fs::remove_file(&path);
                return Err(e);
            }
        }
        crate::config_ops::broadcast(self, "keys", "update", Some(&id));
        Ok(json!({"key": record_json(&rec)}))
    }

    fn keys_export_public(&self, params: Value) -> RpcResult<Value> {
        let id = pstr(&params, &["key_id", "keyId", "id"])
            .ok_or_else(|| RpcError::invalid("缺少 key_id"))?;
        let rec = {
            let cfg = self
                .inner
                .config
                .lock()
                .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
            cfg.key_get(id)?
                .ok_or_else(|| RpcError::new(codes::KEY_NOT_FOUND, format!("密钥不存在：{id}")))?
        };
        let public_line = format!("{} {}\n", rec.public_key.trim(), rec.comment.trim())
            .trim_end()
            .to_string()
            + "\n";
        if let Some(save_path) = pstr(&params, &["save_path", "savePath"]) {
            let path = PathBuf::from(save_path);
            let parent = path
                .parent()
                .ok_or_else(|| RpcError::new(codes::INVALID_PATH, "保存路径无效"))?;
            if !parent.exists() {
                return Err(RpcError::new(codes::INVALID_PATH, "保存目录不存在"));
            }
            let tmp = parent.join(format!(".rshell-pub-{}.tmp", uuid::Uuid::new_v4()));
            fs::write(&tmp, public_line.as_bytes()).map_err(|e| {
                RpcError::new(codes::FILE_IO_ERROR, format!("写入公钥文件失败：{e}"))
            })?;
            if path.exists() {
                let _ = fs::remove_file(&path);
            }
            if let Err(e) = fs::rename(&tmp, &path) {
                let _ = fs::remove_file(&tmp);
                return Err(RpcError::new(
                    codes::FILE_IO_ERROR,
                    format!("保存公钥文件失败：{e}"),
                ));
            }
        }
        Ok(json!({
            "key_id": rec.id,
            "public_key": rec.public_key,
            "public_key_openssh": public_line.trim_end(),
            "fingerprint_sha256": rec.fingerprint_sha256,
        }))
    }

    fn keys_change_passphrase(&self, params: Value) -> RpcResult<Value> {
        let id = pstr(&params, &["key_id", "keyId", "id"])
            .ok_or_else(|| RpcError::invalid("缺少 key_id"))?;
        let old_pass = pstr(&params, &["old_passphrase", "oldPassphrase", "passphrase"]);
        let new_pass = pstr(&params, &["new_passphrase", "newPassphrase"]).unwrap_or("");
        if new_pass.len() > 1024 {
            return Err(RpcError::invalid("口令过长"));
        }
        let rec = {
            let cfg = self
                .inner
                .config
                .lock()
                .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
            cfg.key_get(id)?
                .ok_or_else(|| RpcError::new(codes::KEY_NOT_FOUND, format!("密钥不存在：{id}")))?
        };
        let path = keys_dir().join(&rec.file_name);
        let pem = fs::read_to_string(&path)
            .map_err(|_| RpcError::new(codes::KEY_NOT_FOUND, "密钥文件不存在"))?;
        let key = PrivateKey::from_openssh(&pem)
            .map_err(|_| RpcError::new(codes::KEY_PARSE_ERROR, "密钥文件损坏"))?;
        let plain = if key.is_encrypted() {
            let old = old_pass
                .ok_or_else(|| RpcError::new(codes::KEY_PASSPHRASE_REQUIRED, "需要提供当前口令"))?;
            key.decrypt(old)
                .map_err(|_| RpcError::new(codes::KEY_PASSPHRASE_INVALID, "当前口令错误"))?
        } else {
            key
        };
        let (final_key, has_passphrase) = encrypt_key(plain, new_pass)?;
        let pem_out = to_pem(&final_key)?;
        write_key_file(&path, &pem_out)?;
        {
            let cfg = self
                .inner
                .config
                .lock()
                .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
            cfg.key_update(id, None, Some(has_passphrase))?;
        }
        cleanup_profile_passphrases(self, id);
        crate::config_ops::broadcast(self, "keys", "update", Some(id));
        Ok(json!({"key_id": id, "updated": true, "has_passphrase": has_passphrase}))
    }

    fn keys_rename(&self, params: Value) -> RpcResult<Value> {
        let id = pstr(&params, &["key_id", "keyId", "id"])
            .ok_or_else(|| RpcError::invalid("缺少 key_id"))?;
        let name = pstr(&params, &["name"])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s.chars().count() <= 64)
            .ok_or_else(|| RpcError::invalid("name 不能为空且不能超过 64 字符"))?;
        let cfg = self
            .inner
            .config
            .lock()
            .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
        if cfg.key_get(id)?.is_none() {
            return Err(RpcError::new(
                codes::KEY_NOT_FOUND,
                format!("密钥不存在：{id}"),
            ));
        }
        cfg.key_update(id, Some(&name), None)?;
        drop(cfg);
        crate::config_ops::broadcast(self, "keys", "update", Some(id));
        Ok(json!({"key_id": id, "renamed": true, "name": name}))
    }

    fn keys_delete(&self, params: Value) -> RpcResult<Value> {
        let id = pstr(&params, &["key_id", "keyId", "id"])
            .ok_or_else(|| RpcError::invalid("缺少 key_id"))?;
        let deleted = {
            let cfg = self
                .inner
                .config
                .lock()
                .map_err(|_| RpcError::new(codes::CONFIG_ERROR, "配置锁失效"))?;
            cfg.key_delete(id)?
        };
        let Some(rec) = deleted else {
            return Err(RpcError::new(
                codes::KEY_NOT_FOUND,
                format!("密钥不存在：{id}"),
            ));
        };
        let _ = fs::remove_file(keys_dir().join(&rec.file_name));
        cleanup_profile_passphrases(self, id);
        crate::config_ops::broadcast(self, "keys", "update", Some(id));
        Ok(json!({"key_id": id, "deleted": true}))
    }
}
