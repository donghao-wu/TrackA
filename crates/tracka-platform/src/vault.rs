use crate::PlatformError;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tracka_protocol::is_valid_identifier;

pub const LLM_API_KEY_SLOT: &str = "llm_api_key";
pub const MOBILE_FEISHU_SECRET_SLOT: &str = "mobile_feishu_app_secret";
pub const MOBILE_WEBHOOK_SECRET_SLOT: &str = "mobile_webhook_secret";
pub const CURSOR_SESSION_COOKIE_SLOT: &str = "cursor_session_cookie";
const MAX_API_KEY_BYTES: usize = 4096;

/// OS-native encrypted credential storage abstraction (PRD v0.2 M1 / Phase 10).
/// API keys are NEVER written into `settings.json`, SQLite, or frontend localStorage.
pub trait CredentialVault: Send + Sync {
    fn backend_name(&self) -> &'static str;
    fn set_api_key(&self, slot: &str, secret: &str) -> Result<(), PlatformError>;
    fn get_api_key(&self, slot: &str) -> Result<Option<String>, PlatformError>;
    fn delete_api_key(&self, slot: &str) -> Result<(), PlatformError>;
}

/// Produces a safe display mask (e.g. `sk-••••9a2f`) without ever exposing the raw secret.
pub fn mask_api_key(secret: &str) -> String {
    let trimmed = secret.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "••••".to_string();
    }
    let tail: String = chars[chars.len() - 4..].iter().collect();
    let prefix_len = if trimmed.starts_with("AIza") || trimmed.starts_with("ghp_") {
        4
    } else if trimmed.starts_with("sk-")
        || trimmed.starts_with("gsk_")
        || trimmed.starts_with("xai-")
    {
        3
    } else {
        2
    };
    let head: String = chars[..prefix_len.min(chars.len() - 4)].iter().collect();
    format!("{head}••••{tail}")
}

fn validate_slot_and_secret(slot: &str, secret: Option<&str>) -> Result<(), PlatformError> {
    if !is_valid_identifier(slot) {
        return Err(PlatformError::WindowOp(format!(
            "Invalid credential slot name: {slot}"
        )));
    }
    if let Some(s) = secret {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(PlatformError::WindowOp(
                "API Key 不能为空".to_string(),
            ));
        }
        if trimmed.len() > MAX_API_KEY_BYTES {
            return Err(PlatformError::WindowOp(
                "API Key 长度超出安全上限 (4 KB)".to_string(),
            ));
        }
        if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
            return Err(PlatformError::WindowOp(
                "API Key 包含非法控制字符".to_string(),
            ));
        }
    }
    Ok(())
}

/// Pure in-memory vault used for isolated integration tests and Linux fallback.
#[derive(Debug, Default)]
pub struct MemoryVault {
    entries: Mutex<HashMap<String, String>>,
}

impl MemoryVault {
    pub fn new() -> Self {
        Self::default()
    }
}

impl CredentialVault for MemoryVault {
    fn backend_name(&self) -> &'static str {
        "memory_vault"
    }

    fn set_api_key(&self, slot: &str, secret: &str) -> Result<(), PlatformError> {
        validate_slot_and_secret(slot, Some(secret))?;
        let mut map = self
            .entries
            .lock()
            .map_err(|_| PlatformError::WindowOp("vault mutex poisoned".to_string()))?;
        map.insert(slot.to_string(), secret.trim().to_string());
        Ok(())
    }

    fn get_api_key(&self, slot: &str) -> Result<Option<String>, PlatformError> {
        validate_slot_and_secret(slot, None)?;
        let map = self
            .entries
            .lock()
            .map_err(|_| PlatformError::WindowOp("vault mutex poisoned".to_string()))?;
        Ok(map.get(slot).cloned())
    }

    fn delete_api_key(&self, slot: &str) -> Result<(), PlatformError> {
        validate_slot_and_secret(slot, None)?;
        let mut map = self
            .entries
            .lock()
            .map_err(|_| PlatformError::WindowOp("vault mutex poisoned".to_string()))?;
        map.remove(slot);
        Ok(())
    }
}

#[cfg(windows)]
mod win_vault {
    use super::{validate_slot_and_secret, CredentialVault};
    use crate::PlatformError;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::ERROR_NOT_FOUND;
    use windows::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
        CRED_TYPE_GENERIC,
    };

    #[derive(Debug, Default)]
    pub struct WindowsCredentialVault;

    fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn target_name(slot: &str) -> String {
        format!("TrackA/{slot}")
    }

    impl CredentialVault for WindowsCredentialVault {
        fn backend_name(&self) -> &'static str {
            "windows_credential_manager"
        }

        fn set_api_key(&self, slot: &str, secret: &str) -> Result<(), PlatformError> {
            validate_slot_and_secret(slot, Some(secret))?;
            let mut target_w = to_wide_null(&target_name(slot));
            let mut user_w = to_wide_null("TrackA");
            let mut blob = secret.trim().as_bytes().to_vec();

            let cred = CREDENTIALW {
                Flags: Default::default(),
                Type: CRED_TYPE_GENERIC,
                TargetName: PWSTR(target_w.as_mut_ptr()),
                Comment: PWSTR::null(),
                LastWritten: Default::default(),
                CredentialBlobSize: blob.len() as u32,
                CredentialBlob: blob.as_mut_ptr(),
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                AttributeCount: 0,
                Attributes: ptr::null_mut(),
                TargetAlias: PWSTR::null(),
                UserName: PWSTR(user_w.as_mut_ptr()),
            };

            let res = unsafe { CredWriteW(&cred, 0) };
            // Zeroize temporary secret buffer in memory immediately after OS vault write
            for b in &mut blob {
                *b = 0;
            }
            res.map_err(|e| PlatformError::WindowOp(format!("Windows 凭据库写入失败: {e}")))
        }

        fn get_api_key(&self, slot: &str) -> Result<Option<String>, PlatformError> {
            validate_slot_and_secret(slot, None)?;
            let target_w = to_wide_null(&target_name(slot));
            let mut cred_ptr: *mut CREDENTIALW = ptr::null_mut();

            let res = unsafe {
                CredReadW(
                    PCWSTR(target_w.as_ptr()),
                    CRED_TYPE_GENERIC,
                    None,
                    &mut cred_ptr,
                )
            };
            if let Err(err) = res {
                if err.code() == ERROR_NOT_FOUND.to_hresult() {
                    return Ok(None);
                }
                return Err(PlatformError::WindowOp(format!(
                    "Windows 凭据库读取失败: {err}"
                )));
            }
            if cred_ptr.is_null() {
                return Ok(None);
            }

            let secret = unsafe {
                let cred = &*cred_ptr;
                let out = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
                    None
                } else {
                    let slice = std::slice::from_raw_parts(
                        cred.CredentialBlob,
                        cred.CredentialBlobSize as usize,
                    );
                    String::from_utf8(slice.to_vec())
                        .ok()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                };
                CredFree(cred_ptr as *const core::ffi::c_void);
                out
            };
            Ok(secret)
        }

        fn delete_api_key(&self, slot: &str) -> Result<(), PlatformError> {
            validate_slot_and_secret(slot, None)?;
            let target_w = to_wide_null(&target_name(slot));
            let res = unsafe { CredDeleteW(PCWSTR(target_w.as_ptr()), CRED_TYPE_GENERIC, None) };
            if let Err(err) = res {
                if err.code() == ERROR_NOT_FOUND.to_hresult() {
                    return Ok(());
                }
                return Err(PlatformError::WindowOp(format!(
                    "Windows 凭据库清除失败: {err}"
                )));
            }
            Ok(())
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_vault {
    use super::{validate_slot_and_secret, CredentialVault};
    use crate::PlatformError;
    use std::io::Write;
    use std::process::{Command, Stdio};

    #[derive(Debug, Default)]
    pub struct MacosKeychainVault;

    const SERVICE_NAME: &str = "TrackA";

    fn encode_hex(bytes: &[u8]) -> String {
        let mut s = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            s.push_str(&format!("{:02x}", b));
        }
        s
    }

    impl CredentialVault for MacosKeychainVault {
        fn backend_name(&self) -> &'static str {
            "macos_keychain"
        }

        fn set_api_key(&self, slot: &str, secret: &str) -> Result<(), PlatformError> {
            validate_slot_and_secret(slot, Some(secret))?;
            // Pass the hex-encoded secret over `stdin` to `/usr/bin/security -i` so it NEVER appears in `ps aux` argv!
            let mut hex = encode_hex(secret.trim().as_bytes());
            let mut child = Command::new("/usr/bin/security")
                .arg("-i")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| PlatformError::WindowOp(format!("调用 macOS Keychain 失败: {e}")))?;

            if let Some(mut stdin) = child.stdin.take() {
                let mut cmd_line = format!(
                    "add-generic-password -U -a \"{slot}\" -s \"{SERVICE_NAME}\" -X {hex}\n"
                );
                let _ = stdin.write_all(cmd_line.as_bytes());
                // Zeroize temporary secret buffers in memory immediately after piping to Keychain
                unsafe {
                    for b in cmd_line.as_bytes_mut() {
                        *b = 0;
                    }
                }
            }
            unsafe {
                for b in hex.as_bytes_mut() {
                    *b = 0;
                }
            }

            let out = child
                .wait_with_output()
                .map_err(|e| PlatformError::WindowOp(format!("macOS Keychain 写入异常: {e}")))?;
            let err_str = String::from_utf8_lossy(&out.stderr).trim().to_string();
            // `/usr/bin/security -i` can exit 0 at EOF even when an interactive command fails and
            // prints `security: SecKeychainItem...` to stderr; treat non-empty error stderr as failure.
            if !out.status.success() || !err_str.is_empty() {
                let msg = if err_str.is_empty() {
                    format!("exit={:?}", out.status.code())
                } else {
                    err_str
                };
                return Err(PlatformError::WindowOp(format!(
                    "macOS Keychain 写入失败: {msg}"
                )));
            }
            Ok(())
        }

        fn get_api_key(&self, slot: &str) -> Result<Option<String>, PlatformError> {
            validate_slot_and_secret(slot, None)?;
            let out = Command::new("/usr/bin/security")
                .args(["find-generic-password", "-a", slot, "-s", SERVICE_NAME, "-w"])
                .stdin(Stdio::null())
                .output()
                .map_err(|e| PlatformError::WindowOp(format!("读取 macOS Keychain 失败: {e}")))?;
            if !out.status.success() {
                let code = out.status.code();
                let err_str = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let err_lower = err_str.to_ascii_lowercase();
                // Exit code 44 = errSecItemNotFound -> legitimate "key not configured"
                if code == Some(44)
                    || err_lower.contains("could not be found")
                    || err_lower.contains("item could not be found")
                {
                    return Ok(None);
                }
                return Err(PlatformError::WindowOp(format!(
                    "macOS Keychain 访问被拒绝或已锁定 (exit={code:?}): {err_str}"
                )));
            }
            let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if raw.is_empty() {
                Ok(None)
            } else {
                Ok(Some(raw))
            }
        }

        fn delete_api_key(&self, slot: &str) -> Result<(), PlatformError> {
            validate_slot_and_secret(slot, None)?;
            let _ = Command::new("/usr/bin/security")
                .args(["delete-generic-password", "-a", slot, "-s", SERVICE_NAME])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            Ok(())
        }
    }
}

/// Creates the native OS credential vault (`Windows Credential Manager` / `macOS Keychain`).
pub fn create_credential_vault() -> Arc<dyn CredentialVault> {
    #[cfg(windows)]
    {
        Arc::new(win_vault::WindowsCredentialVault)
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos_vault::MacosKeychainVault)
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        Arc::new(MemoryVault::new())
    }
}
