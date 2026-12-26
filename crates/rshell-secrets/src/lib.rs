//! Windows Credential Manager storage for secrets (passwords and key passphrases).
//! Secrets never touch SQLite or logs.

use rshell_types::{codes, RpcError, RpcResult};
use zeroize::Zeroize;

pub const TARGET_PREFIX: &str = "RShell/";
pub const MAX_SECRET_BYTES: usize = 2560;

#[cfg(windows)]
fn target_name(reference: &str) -> RpcResult<Vec<u16>> {
    let r = reference.trim();
    if r.is_empty() || r.len() > 128 || r.chars().any(|c| c.is_control()) {
        return Err(RpcError::invalid("凭据引用无效"));
    }
    let full = format!("{TARGET_PREFIX}{r}");
    let mut wide: Vec<u16> = full.encode_utf16().collect();
    wide.push(0);
    Ok(wide)
}

#[cfg(windows)]
pub fn set_secret(reference: &str, secret: &str) -> RpcResult<()> {
    use windows_sys::Win32::Security::Credentials::{
        CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };
    if secret.len() > MAX_SECRET_BYTES {
        return Err(RpcError::new(
            codes::CREDENTIAL_TOO_LARGE,
            "凭据长度超过 2560 字节上限",
        ));
    }
    let target = target_name(reference)?;
    let mut blob = secret.as_bytes().to_vec();
    let mut username: Vec<u16> = "rshell".encode_utf16().collect();
    username.push(0);
    let mut comment: Vec<u16> = "RShell credential".encode_utf16().collect();
    comment.push(0);
    let cred = CREDENTIALW {
        Flags: 0,
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_ptr() as *mut u16,
        Comment: comment.as_ptr() as *mut u16,
        LastWritten: Default::default(),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0,
        Attributes: std::ptr::null_mut(),
        TargetAlias: std::ptr::null_mut(),
        UserName: username.as_ptr() as *mut u16,
    };
    let ok = unsafe { CredWriteW(&cred, 0) };
    blob.zeroize();
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        return Err(RpcError::new(
            codes::CREDENTIAL_ERROR,
            format!("写入 Windows 凭据失败: {err}"),
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_secret(_reference: &str, _secret: &str) -> RpcResult<()> {
    Err(RpcError::new(
        codes::CREDENTIAL_ERROR,
        "当前平台不支持 Windows 凭据管理器",
    ))
}

#[cfg(windows)]
pub fn get_secret(reference: &str) -> RpcResult<Option<String>> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Security::Credentials::{
        CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
    };
    const ERROR_NOT_FOUND: u32 = 1168;
    let target = target_name(reference)?;
    let mut ptr: *mut CREDENTIALW = std::ptr::null_mut();
    let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        if err == ERROR_NOT_FOUND {
            return Ok(None);
        }
        return Err(RpcError::new(
            codes::CREDENTIAL_ERROR,
            format!("读取 Windows 凭据失败: 错误码 {err}"),
        ));
    }
    if ptr.is_null() {
        return Ok(None);
    }
    let result = unsafe {
        let cred = &*ptr;
        let slice =
            std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize);
        let s = String::from_utf8(slice.to_vec())
            .map_err(|_| RpcError::new(codes::CREDENTIAL_ERROR, "Windows 凭据不是有效 UTF-8"));
        CredFree(ptr as *const core::ffi::c_void);
        s
    }?;
    Ok(Some(result))
}

#[cfg(not(windows))]
pub fn get_secret(_reference: &str) -> RpcResult<Option<String>> {
    Err(RpcError::new(
        codes::CREDENTIAL_ERROR,
        "当前平台不支持 Windows 凭据管理器",
    ))
}

#[cfg(windows)]
pub fn delete_secret(reference: &str) -> RpcResult<bool> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};
    const ERROR_NOT_FOUND: u32 = 1168;
    let target = target_name(reference)?;
    let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        if err == ERROR_NOT_FOUND {
            return Ok(false);
        }
        return Err(RpcError::new(
            codes::CREDENTIAL_ERROR,
            format!("删除 Windows 凭据失败: 错误码 {err}"),
        ));
    }
    Ok(true)
}

#[cfg(not(windows))]
pub fn delete_secret(_reference: &str) -> RpcResult<bool> {
    Ok(false)
}

/// List stored RShell credential reference names (without the `RShell/` prefix).
#[cfg(windows)]
pub fn list_secrets() -> RpcResult<Vec<String>> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Security::Credentials::{CredEnumerateW, CredFree, CREDENTIALW};
    const ERROR_NOT_FOUND: u32 = 1168;
    let mut filter: Vec<u16> = "RShell/*".encode_utf16().collect();
    filter.push(0);
    let mut count: u32 = 0;
    let mut ptr: *mut *mut CREDENTIALW = std::ptr::null_mut();
    let ok = unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut ptr) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        if err == ERROR_NOT_FOUND {
            return Ok(Vec::new());
        }
        return Err(RpcError::new(
            codes::CREDENTIAL_ERROR,
            format!("枚举 Windows 凭据失败: 错误码 {err}"),
        ));
    }
    let mut out = Vec::new();
    unsafe {
        for i in 0..count as usize {
            let cred = *ptr.add(i);
            if cred.is_null() {
                continue;
            }
            let c = &*cred;
            if !c.TargetName.is_null() {
                let mut len = 0usize;
                while *c.TargetName.add(len) != 0 {
                    len += 1;
                }
                let full = String::from_utf16_lossy(std::slice::from_raw_parts(c.TargetName, len));
                if let Some(r) = full.strip_prefix(TARGET_PREFIX) {
                    out.push(r.to_string());
                }
            }
        }
        CredFree(ptr as *const core::ffi::c_void);
    }
    out.sort();
    Ok(out)
}

#[cfg(not(windows))]
pub fn list_secrets() -> RpcResult<Vec<String>> {
    Ok(Vec::new())
}
