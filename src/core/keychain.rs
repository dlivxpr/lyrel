//! Platform OS credential vault for SSH passwords, key passphrases, and
//! `lyrel-insights` usage account secrets.
//!
//! Uses native OS credential stores directly without adding third-party
//! keyring crates:
//! - Windows: Win32 Credential Manager (`CredReadW` / `CredWriteW` / `CredDeleteW`)
//! - macOS: `/usr/bin/security` Keychain CLI (`generic-password`)
//! - Tests: [`InMemoryCredentialStore`] and [`NoCredentials`]

use std::collections::HashMap;
use std::sync::Mutex;

pub use lyrel_foundation::core::keychain::{
    CredentialKind, CredentialRef, SERVICE_KEY_PASSPHRASE, SERVICE_PASSWORD, endpoint_account,
};
use lyrel_insights::usage::accounts::{SecretVault, VaultError};

#[derive(Debug)]
pub enum CredentialError {
    Backend(String),
}

impl std::fmt::Display for CredentialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CredentialError::Backend(reason) => write!(f, "credential store error: {reason}"),
        }
    }
}

impl std::error::Error for CredentialError {}

pub type CredentialResult<T> = Result<T, CredentialError>;

pub trait CredentialStore: Send + Sync {
    fn get(&self, service: &str, account: &str) -> CredentialResult<Option<String>>;
    fn set(&self, service: &str, account: &str, secret: &str) -> CredentialResult<()>;
    fn delete(&self, service: &str, account: &str) -> CredentialResult<()>;

    fn password_for(&self, user: &str, host: &str, port: u16) -> CredentialResult<Option<String>> {
        self.get(SERVICE_PASSWORD, &endpoint_account(user, host, port))
    }

    fn set_password(
        &self,
        user: &str,
        host: &str,
        port: u16,
        secret: &str,
    ) -> CredentialResult<CredentialRef> {
        let account = endpoint_account(user, host, port);
        self.set(SERVICE_PASSWORD, &account, secret)?;
        Ok(CredentialRef {
            kind: CredentialKind::Password,
            account,
        })
    }

    fn delete_password(&self, user: &str, host: &str, port: u16) -> CredentialResult<()> {
        self.delete(SERVICE_PASSWORD, &endpoint_account(user, host, port))
    }

    fn passphrase_for_key(&self, key_sha512_hex: &str) -> CredentialResult<Option<String>> {
        self.get(SERVICE_KEY_PASSPHRASE, key_sha512_hex)
    }

    fn set_key_passphrase(
        &self,
        key_sha512_hex: &str,
        secret: &str,
    ) -> CredentialResult<CredentialRef> {
        self.set(SERVICE_KEY_PASSPHRASE, key_sha512_hex, secret)?;
        Ok(CredentialRef::key_passphrase(key_sha512_hex.to_string()))
    }

    fn delete_key_passphrase(&self, key_sha512_hex: &str) -> CredentialResult<()> {
        self.delete(SERVICE_KEY_PASSPHRASE, key_sha512_hex)
    }
}

/// Native OS credential vault (Windows Credential Manager / macOS Keychain).
#[derive(Debug, Default, Clone, Copy)]
pub struct OsCredentialStore;

#[cfg(windows)]
fn target_name_wide(service: &str, account: &str) -> Vec<u16> {
    format!("{service}:{account}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect()
}

impl CredentialStore for OsCredentialStore {
    fn get(&self, service: &str, account: &str) -> CredentialResult<Option<String>> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
            use windows_sys::Win32::Security::Credentials::{
                CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW,
            };
            let target = target_name_wide(service, account);
            let mut cred_ptr: *mut CREDENTIALW = std::ptr::null_mut();
            let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred_ptr) };
            if ok == 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
                    return Ok(None);
                }
                return Err(CredentialError::Backend(err.to_string()));
            }
            let secret = unsafe {
                let cred = &*cred_ptr;
                let slice = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
                    &[]
                } else {
                    std::slice::from_raw_parts(
                        cred.CredentialBlob,
                        cred.CredentialBlobSize as usize,
                    )
                };
                let text = String::from_utf8_lossy(slice).into_owned();
                CredFree(cred_ptr.cast());
                text
            };
            Ok(Some(secret))
        }
        #[cfg(target_os = "macos")]
        {
            let output = std::process::Command::new("/usr/bin/security")
                .args(["find-generic-password", "-s", service, "-a", account, "-w"])
                .output()
                .map_err(|e| CredentialError::Backend(e.to_string()))?;
            if output.status.success() {
                let s = String::from_utf8_lossy(&output.stdout)
                    .trim_end_matches(&['\r', '\n'][..])
                    .to_owned();
                return Ok(Some(s));
            }
            if output.status.code() == Some(44) {
                return Ok(None);
            }
            Err(CredentialError::Backend(
                String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            ))
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (service, account);
            Ok(None)
        }
    }

    fn set(&self, service: &str, account: &str, secret: &str) -> CredentialResult<()> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Security::Credentials::{
                CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredWriteW,
            };
            let mut target = target_name_wide(service, account);
            let mut user = account
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect::<Vec<u16>>();
            let mut blob = secret.as_bytes().to_vec();
            let cred = CREDENTIALW {
                Flags: 0,
                Type: CRED_TYPE_GENERIC,
                TargetName: target.as_mut_ptr(),
                Comment: std::ptr::null_mut(),
                LastWritten: windows_sys::Win32::Foundation::FILETIME {
                    dwLowDateTime: 0,
                    dwHighDateTime: 0,
                },
                CredentialBlobSize: blob.len() as u32,
                CredentialBlob: blob.as_mut_ptr(),
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                AttributeCount: 0,
                Attributes: std::ptr::null_mut(),
                TargetAlias: std::ptr::null_mut(),
                UserName: user.as_mut_ptr(),
            };
            let ok = unsafe { CredWriteW(&cred, 0) };
            if ok == 0 {
                return Err(CredentialError::Backend(
                    std::io::Error::last_os_error().to_string(),
                ));
            }
            Ok(())
        }
        #[cfg(target_os = "macos")]
        {
            let output = std::process::Command::new("/usr/bin/security")
                .args([
                    "add-generic-password",
                    "-U",
                    "-s",
                    service,
                    "-a",
                    account,
                    "-w",
                    secret,
                ])
                .output()
                .map_err(|e| CredentialError::Backend(e.to_string()))?;
            if output.status.success() {
                Ok(())
            } else {
                Err(CredentialError::Backend(
                    String::from_utf8_lossy(&output.stderr).trim().to_owned(),
                ))
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (service, account, secret);
            Err(CredentialError::Backend("unsupported platform".into()))
        }
    }

    fn delete(&self, service: &str, account: &str) -> CredentialResult<()> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
            use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredDeleteW};
            let target = target_name_wide(service, account);
            let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
            if ok == 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
                    return Ok(());
                }
                return Err(CredentialError::Backend(err.to_string()));
            }
            Ok(())
        }
        #[cfg(target_os = "macos")]
        {
            let output = std::process::Command::new("/usr/bin/security")
                .args(["delete-generic-password", "-s", service, "-a", account])
                .output()
                .map_err(|e| CredentialError::Backend(e.to_string()))?;
            if output.status.success() || output.status.code() == Some(44) {
                Ok(())
            } else {
                Err(CredentialError::Backend(
                    String::from_utf8_lossy(&output.stderr).trim().to_owned(),
                ))
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (service, account);
            Ok(())
        }
    }
}

impl SecretVault for OsCredentialStore {
    fn secret(&self, service: &str, account: &str) -> Result<Option<String>, VaultError> {
        CredentialStore::get(self, service, account).map_err(|error| VaultError(error.to_string()))
    }

    fn set_secret(&self, service: &str, account: &str, secret: &str) -> Result<(), VaultError> {
        CredentialStore::set(self, service, account, secret)
            .map_err(|error| VaultError(error.to_string()))
    }

    fn delete_secret(&self, service: &str, account: &str) -> Result<(), VaultError> {
        CredentialStore::delete(self, service, account)
            .map_err(|error| VaultError(error.to_string()))
    }
}

#[allow(dead_code)]
#[derive(Debug, Default, Clone, Copy)]
pub struct NoCredentials;

impl CredentialStore for NoCredentials {
    fn get(&self, _service: &str, _account: &str) -> CredentialResult<Option<String>> {
        Ok(None)
    }

    fn set(&self, _service: &str, _account: &str, _secret: &str) -> CredentialResult<()> {
        Ok(())
    }

    fn delete(&self, _service: &str, _account: &str) -> CredentialResult<()> {
        Ok(())
    }
}

#[allow(dead_code)]
#[derive(Default)]
pub struct InMemoryCredentialStore {
    entries: Mutex<HashMap<(String, String), String>>,
}

#[allow(dead_code)]
impl InMemoryCredentialStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl CredentialStore for InMemoryCredentialStore {
    fn get(&self, service: &str, account: &str) -> CredentialResult<Option<String>> {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        Ok(entries
            .get(&(service.to_string(), account.to_string()))
            .cloned())
    }

    fn set(&self, service: &str, account: &str, secret: &str) -> CredentialResult<()> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.insert(
            (service.to_string(), account.to_string()),
            secret.to_string(),
        );
        Ok(())
    }

    fn delete(&self, service: &str, account: &str) -> CredentialResult<()> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.remove(&(service.to_string(), account.to_string()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lyrel_foundation::core::keychain::key_account_from_contents;

    #[test]
    fn in_memory_store_get_set_delete_and_key_passphrase() {
        let store = InMemoryCredentialStore::new();
        assert!(store.is_empty());
        assert_eq!(store.password_for("deploy", "host", 22).unwrap(), None);

        let cref = store.set_password("deploy", "host", 22, "hunter2").unwrap();
        assert_eq!(cref, CredentialRef::password("deploy", "host", 22));
        assert_eq!(
            store.password_for("deploy", "host", 22).unwrap().as_deref(),
            Some("hunter2")
        );
        store.delete_password("deploy", "host", 22).unwrap();
        assert!(store.is_empty());

        let key_id = key_account_from_contents(b"encrypted-key-bytes");
        let kref = store.set_key_passphrase(&key_id, "s3cret").unwrap();
        assert_eq!(kref.kind, CredentialKind::KeyPassphrase);
        assert_eq!(
            store.passphrase_for_key(&key_id).unwrap().as_deref(),
            Some("s3cret")
        );
    }
}
