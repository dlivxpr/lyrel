//! Per-Host independent Ed25519 device keypair state machine and controlled host password store.
//!
//! Security invariants:
//! - NEVER falls back to a shared global keypair.
//! - The persistent backend is the single source of truth (prevents multi-tab resurrection
//!   of revoked keys).
//! - Rejected connections or cancelled pairings NEVER delete an existing admitted keypair.
//! - New credentials are persisted ONLY after admission succeeds.
//! - Removing a host attempts online remote revocation FIRST, then deletes local key material.
//! - Advertises `keeps_host_password: true` by default; saved passwords are cleared ONLY on
//!   explicit remove, clear, or replace.

use std::collections::BTreeMap;
use std::fmt;
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::{CODE_INVALID_ARGUMENT, CODE_SECURE_STORE_ERROR, coded_error};

/// Default client policy: host passwords remain stored across reconnects/rejections
/// and are cleared only on explicit host removal, clear, or replacement.
pub const DEFAULT_KEEPS_HOST_PASSWORD: bool = true;

/// Zeroizing wrapper holding a 32-byte Ed25519 seed (redacted in `Debug`).
#[derive(Clone, PartialEq, Eq)]
pub struct SecretSeed([u8; 32]);

impl SecretSeed {
    /// Wraps a raw 32-byte Ed25519 seed.
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Borrows the raw 32-byte seed for signing.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for SecretSeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretSeed([REDACTED])")
    }
}

impl Drop for SecretSeed {
    fn drop(&mut self) {
        // Volatile wipe prevents dead-store elimination on drop.
        for byte in &mut self.0 {
            // SAFETY: `byte` is a valid mutable reference to owned memory inside `self`.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

/// Persisted per-Host credential record stored in the single-source-of-truth backend.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCredentialRecord {
    /// Owning host identifier.
    pub host_id: String,
    /// Base64-encoded 32-byte Ed25519 signing seed.
    pub seed_b64: String,
    /// Base64-encoded Ed25519 public key derived from `seed_b64`.
    pub public_key_b64: String,
    /// Server-assigned device credential ID persisted only after admission succeeds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    /// Optional controlled host password (cleared only on explicit remove/clear/replace).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// Last explicit rejection reason recorded without deleting an existing keypair.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_rejection_reason: Option<String>,
}

impl fmt::Debug for HostCredentialRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostCredentialRecord")
            .field("host_id", &self.host_id)
            .field("seed_b64", &"[REDACTED]")
            .field("public_key_b64", &self.public_key_b64)
            .field("credential_id", &self.credential_id)
            .field("has_password", &self.password.is_some())
            .field("last_rejection_reason", &self.last_rejection_reason)
            .finish()
    }
}

/// Persisted per-Daemon protected security pin record keyed by Daemon `server_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonSecurityPinRecord {
    /// Authoritative Daemon `serverId`.
    pub server_id: String,
    /// Pinned base64-encoded Noise X25519 static public key of the Daemon.
    pub daemon_public_key_b64: String,
    /// Minimum required security mode (always `"protected"`).
    pub minimum_security_mode: String,
}

/// Persisted document containing all admitted host credentials and Daemon security pins.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecureStoreDocument {
    /// Admitted host credentials keyed by `host_id`.
    #[serde(default)]
    pub hosts: BTreeMap<String, HostCredentialRecord>,
    /// Per-Daemon protected security pins keyed by authoritative Daemon `server_id`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub daemon_pins: BTreeMap<String, DaemonSecurityPinRecord>,
}

/// Single-source-of-truth persistence backend for per-Host keys and passwords.
pub trait SecureStoreBackend: Send + Sync {
    /// Loads the latest persisted document directly from storage (never a stale cache).
    fn load(&self) -> Result<SecureStoreDocument, String>;

    /// Atomically persists the updated document to storage.
    fn save(&self, doc: &SecureStoreDocument) -> Result<(), String>;
}

/// Pure in-memory backend for unit tests and Web storage fallback.
#[derive(Default)]
pub struct MemorySecureStoreBackend {
    state: Arc<Mutex<SecureStoreDocument>>,
}

impl MemorySecureStoreBackend {
    /// Creates an empty isolated in-memory backend.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a second handle sharing the same underlying backing state (simulating multi-tab!).
    pub fn shared_clone(&self) -> Self {
        Self {
            state: Arc::clone(&self.state),
        }
    }
}

impl SecureStoreBackend for MemorySecureStoreBackend {
    fn load(&self) -> Result<SecureStoreDocument, String> {
        Ok(self.state.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn save(&self, doc: &SecureStoreDocument) -> Result<(), String> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = doc.clone();
        Ok(())
    }
}

/// Native atomic JSON file backend (`data_dir()/secure-store.json`, `0600` on Unix).
#[cfg(not(target_arch = "wasm32"))]
pub struct FileSecureStoreBackend {
    path: PathBuf,
    io_lock: Mutex<()>,
}

#[cfg(not(target_arch = "wasm32"))]
impl FileSecureStoreBackend {
    /// Creates a file-backed store rooted at `path`.
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            io_lock: Mutex::new(()),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl SecureStoreBackend for FileSecureStoreBackend {
    fn load(&self) -> Result<SecureStoreDocument, String> {
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|err| format!("corrupt secure store file: {err}")),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Ok(SecureStoreDocument::default())
            }
            Err(err) => Err(format!("failed to read secure store file: {err}")),
        }
    }

    fn save(&self, doc: &SecureStoreDocument) -> Result<(), String> {
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        let parent: &Path = self.path.parent().unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create secure store dir: {err}"))?;
        let data = serde_json::to_vec_pretty(doc)
            .map_err(|err| format!("failed to serialize secure store: {err}"))?;
        let tmp_name = format!(
            ".{}.{}.tmp",
            self.path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("secure-store"),
            uuid::Uuid::new_v4().simple()
        );
        let tmp_path = parent.join(tmp_name);
        std::fs::write(&tmp_path, &data)
            .map_err(|err| format!("failed to write temp secure store: {err}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp_path, &self.path).map_err(|err| {
            let _ = std::fs::remove_file(&tmp_path);
            format!("failed to replace secure store file: {err}")
        })?;
        Ok(())
    }
}

/// Web `localStorage` backend (single source of truth across tabs) with safe memory fallback.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(inline_js = r#"
export function lyrel_ls_get(key) {
  try {
    if (typeof globalThis === "undefined" || !globalThis.localStorage) return null;
    return globalThis.localStorage.getItem(key);
  } catch {
    return null;
  }
}

export function lyrel_ls_set(key, value) {
  try {
    if (typeof globalThis === "undefined" || !globalThis.localStorage) return false;
    globalThis.localStorage.setItem(key, value);
    return true;
  } catch {
    return false;
  }
}

export function lyrel_crypto_random_32() {
  const out = new Uint8Array(32);
  if (typeof globalThis !== "undefined" && globalThis.crypto && globalThis.crypto.getRandomValues) {
    globalThis.crypto.getRandomValues(out);
    return out;
  }
  throw new Error("CSPRNG unavailable on this platform");
}
"#)]
unsafe extern "C" {
    fn lyrel_ls_get(key: &str) -> Option<String>;
    fn lyrel_ls_set(key: &str, value: &str) -> bool;
    #[wasm_bindgen::prelude::wasm_bindgen(catch)]
    fn lyrel_crypto_random_32() -> Result<Vec<u8>, wasm_bindgen::JsValue>;
}

#[cfg(target_arch = "wasm32")]
pub struct WebSecureStoreBackend {
    storage_key: String,
    fallback: MemorySecureStoreBackend,
}

#[cfg(target_arch = "wasm32")]
impl WebSecureStoreBackend {
    /// Creates a `localStorage`-backed store keyed by `storage_key`.
    pub fn new(storage_key: impl Into<String>) -> Self {
        Self {
            storage_key: storage_key.into(),
            fallback: MemorySecureStoreBackend::new(),
        }
    }
}

#[cfg(target_arch = "wasm32")]
impl SecureStoreBackend for WebSecureStoreBackend {
    fn load(&self) -> Result<SecureStoreDocument, String> {
        if let Some(raw) = lyrel_ls_get(&self.storage_key) {
            return serde_json::from_str(&raw)
                .map_err(|err| format!("corrupt web secure store: {err}"));
        }
        self.fallback.load()
    }

    fn save(&self, doc: &SecureStoreDocument) -> Result<(), String> {
        let json = serde_json::to_string(doc)
            .map_err(|err| format!("failed to serialize web secure store: {err}"))?;
        if lyrel_ls_set(&self.storage_key, &json) {
            return Ok(());
        }
        self.fallback.save(doc)
    }
}

struct PendingEnrollment {
    seed: SecretSeed,
    public_key_b64: String,
}

/// Core state machine enforcing per-Host Ed25519 keys, admission-gated persistence,
/// non-deletion on rejection/cancel, and revoke-before-delete semantics.
pub struct SecureStoreManager {
    backend: Arc<dyn SecureStoreBackend>,
    /// Uncommitted pairing candidates (NOT persisted until `commit_admission` succeeds!).
    pending: Mutex<BTreeMap<String, PendingEnrollment>>,
    keeps_host_password: bool,
}

impl SecureStoreManager {
    /// Creates a manager backed by the given persistent [`SecureStoreBackend`].
    pub fn new(backend: Arc<dyn SecureStoreBackend>) -> Self {
        Self {
            backend,
            pending: Mutex::new(BTreeMap::new()),
            keeps_host_password: DEFAULT_KEEPS_HOST_PASSWORD,
        }
    }

    /// Opens the platform default persistent store.
    pub fn open_default() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        {
            Self::open_for_data_dir(nsh_core::data_dir().as_deref())
        }
        #[cfg(target_arch = "wasm32")]
        {
            Self::new(Arc::new(WebSecureStoreBackend::new(
                "lyrel.secure-store.v1",
            )))
        }
    }

    /// Opens a persistent store bound to `dir`, falling back to memory when `dir` is `None`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_for_data_dir(dir: Option<&Path>) -> Self {
        let backend: Arc<dyn SecureStoreBackend> = if let Some(dir) = dir {
            Arc::new(FileSecureStoreBackend::new(dir.join("secure-store.json")))
        } else {
            Arc::new(MemorySecureStoreBackend::new())
        };
        Self::new(backend)
    }

    /// Returns whether host passwords are retained across disconnects/rejections (`true`).
    pub fn keeps_host_password(&self) -> bool {
        self.keeps_host_password
    }

    /// Generates a brand-new, independent Ed25519 keypair candidate for `host_id` ONLY.
    ///
    /// Does NOT touch or overwrite any previously admitted keypair in persistent storage,
    /// and does NOT persist the new candidate until [`Self::commit_admission`] succeeds.
    pub fn begin_pairing(&self, host_id: &str) -> Result<String, String> {
        validate_host_id(host_id)?;
        let raw_seed = generate_random_seed()?;
        let public_key_b64 = ed25519_public_key_b64(&raw_seed);
        let seed = SecretSeed::from_bytes(raw_seed);
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                host_id.to_owned(),
                PendingEnrollment {
                    seed,
                    public_key_b64: public_key_b64.clone(),
                },
            );
        Ok(public_key_b64)
    }

    /// Commits the pending keypair for `host_id` to persistent storage ONLY after admission succeeds.
    pub fn commit_admission(&self, host_id: &str, credential_id: &str) -> Result<String, String> {
        validate_host_id(host_id)?;
        if credential_id.trim().is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "credential_id must not be empty",
                false,
            ));
        }

        let candidate = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(host_id);

        let mut doc = self
            .backend
            .load()
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;

        let (seed_b64, public_key_b64) = match candidate {
            Some(cand) => (STANDARD.encode(cand.seed.as_bytes()), cand.public_key_b64),
            None => {
                // Re-admission of an already-persisted keypair updates credential_id in place.
                let existing = doc.hosts.get(host_id).ok_or_else(|| {
                    coded_error(
                        CODE_SECURE_STORE_ERROR,
                        format!("no pending or persisted keypair for host '{host_id}'"),
                        false,
                    )
                })?;
                (existing.seed_b64.clone(), existing.public_key_b64.clone())
            }
        };

        let existing_password = doc.hosts.get(host_id).and_then(|r| r.password.clone());
        doc.hosts.insert(
            host_id.to_owned(),
            HostCredentialRecord {
                host_id: host_id.to_owned(),
                seed_b64,
                public_key_b64: public_key_b64.clone(),
                credential_id: Some(credential_id.to_owned()),
                password: existing_password,
                last_rejection_reason: None,
            },
        );
        self.backend
            .save(&doc)
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        Ok(public_key_b64)
    }

    /// Cancels an in-flight pairing, discarding ONLY the uncommitted pending candidate.
    ///
    /// Existing admitted keypairs and saved host passwords are NEVER deleted.
    pub fn cancel_pairing(&self, host_id: &str) -> Result<(), String> {
        validate_host_id(host_id)?;
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(host_id);
        Ok(())
    }

    /// Records a connection rejection without deleting any existing admitted keypair
    /// or saved host password.
    pub fn mark_connection_rejected(&self, host_id: &str, reason: &str) -> Result<(), String> {
        validate_host_id(host_id)?;
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(host_id);

        let mut doc = self
            .backend
            .load()
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        if let Some(record) = doc.hosts.get_mut(host_id) {
            record.last_rejection_reason = Some(reason.to_owned());
            self.backend
                .save(&doc)
                .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        }
        Ok(())
    }

    /// Returns the public key for `host_id` (pending candidate first, else persisted store).
    ///
    /// Always reads persisted records directly from the backend so revoked keys are never
    /// resurrected by stale in-memory state.
    pub fn public_key(&self, host_id: &str) -> Result<Option<String>, String> {
        validate_host_id(host_id)?;
        if let Some(cand) = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(host_id)
        {
            return Ok(Some(cand.public_key_b64.clone()));
        }
        let doc = self
            .backend
            .load()
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        Ok(doc.hosts.get(host_id).map(|r| r.public_key_b64.clone()))
    }

    /// Returns the persisted `credential_id` for `host_id` directly from storage.
    pub fn persisted_credential_id(&self, host_id: &str) -> Result<Option<String>, String> {
        validate_host_id(host_id)?;
        let doc = self
            .backend
            .load()
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        Ok(doc.hosts.get(host_id).and_then(|r| r.credential_id.clone()))
    }

    /// Signs a daemon `hello.challenge` transcript with the host's independent Ed25519 key.
    ///
    /// Fails closed if `host_id` has no keypair — NEVER falls back to any shared global key.
    pub fn sign_challenge(
        &self,
        host_id: &str,
        server_id: &str,
        daemon_public_key_b64: &str,
        nonce: &str,
    ) -> Result<String, String> {
        validate_host_id(host_id)?;
        let seed = self.resolve_seed(host_id)?;
        Ok(sign_device_auth(
            seed.as_bytes(),
            server_id,
            daemon_public_key_b64,
            nonce,
        ))
    }

    /// Removes a host enforcing **online remote revocation FIRST, then local key deletion**.
    ///
    /// If `revoke_remote` returns `Err` and `force_offline` is `false`, local key material
    /// and saved passwords are left intact so revocation can be retried cleanly.
    pub fn remove_host<F>(
        &self,
        host_id: &str,
        force_offline: bool,
        revoke_remote: F,
    ) -> Result<bool, String>
    where
        F: FnOnce(&str) -> Result<(), String>,
    {
        validate_host_id(host_id)?;
        let doc_before = self
            .backend
            .load()
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;

        let mut revoked_online = false;
        if let Some(record) = doc_before.hosts.get(host_id)
            && let Some(cred_id) = record.credential_id.as_deref()
        {
            match revoke_remote(cred_id) {
                Ok(()) => revoked_online = true,
                Err(err) if !force_offline => {
                    return Err(coded_error(
                        CODE_SECURE_STORE_ERROR,
                        format!("remote revocation failed before local delete: {err}"),
                        true,
                    ));
                }
                Err(_) => {}
            }
        }

        // Only now clear pending candidate + delete local persisted key & saved password.
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(host_id);
        let mut doc = self
            .backend
            .load()
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        doc.hosts.remove(host_id);
        self.backend
            .save(&doc)
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        Ok(revoked_online)
    }

    /// Saves or explicitly replaces the controlled host password for `host_id`.
    pub fn save_host_password(&self, host_id: &str, password: &str) -> Result<(), String> {
        validate_host_id(host_id)?;
        let mut doc = self
            .backend
            .load()
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        let entry = doc
            .hosts
            .entry(host_id.to_owned())
            .or_insert_with(|| HostCredentialRecord {
                host_id: host_id.to_owned(),
                seed_b64: String::new(),
                public_key_b64: String::new(),
                credential_id: None,
                password: None,
                last_rejection_reason: None,
            });
        entry.password = Some(password.to_owned());
        self.backend
            .save(&doc)
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))
    }

    /// Checks whether a controlled host password is saved for `host_id`.
    pub fn has_host_password(&self, host_id: &str) -> Result<bool, String> {
        validate_host_id(host_id)?;
        let doc = self
            .backend
            .load()
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        Ok(doc
            .hosts
            .get(host_id)
            .and_then(|r| r.password.as_ref())
            .is_some())
    }

    /// Loads the saved password for `host_id` directly from persistent storage.
    pub fn load_host_password(&self, host_id: &str) -> Result<Option<String>, String> {
        validate_host_id(host_id)?;
        let doc = self
            .backend
            .load()
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        Ok(doc.hosts.get(host_id).and_then(|r| r.password.clone()))
    }

    /// Explicitly clears the saved host password for `host_id`.
    pub fn clear_host_password(&self, host_id: &str) -> Result<(), String> {
        validate_host_id(host_id)?;
        let mut doc = self
            .backend
            .load()
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        if let Some(record) = doc.hosts.get_mut(host_id) {
            record.password = None;
            self.backend
                .save(&doc)
                .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        }
        Ok(())
    }

    /// Reads the persisted per-Daemon protected security pin for `server_id`.
    ///
    /// Always reads directly from the persistent backend (single source of truth).
    pub fn daemon_security_pin(
        &self,
        server_id: &str,
    ) -> Result<Option<DaemonSecurityPinRecord>, String> {
        validate_server_id(server_id)?;
        let doc = self
            .backend
            .load()
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        Ok(doc.daemon_pins.get(server_id).cloned())
    }

    /// Verifies that `offered_security_mode` is `"protected"` and that `daemon_public_key_b64`
    /// matches any previously pinned Noise public key for `server_id`.
    ///
    /// Fails closed on missing/downgraded security mode or key mismatch without modifying
    /// persisted pins or existing admitted host credentials.
    pub fn verify_daemon_security_pin(
        &self,
        server_id: &str,
        daemon_public_key_b64: &str,
        offered_security_mode: Option<&str>,
    ) -> Result<(), String> {
        validate_server_id(server_id)?;
        validate_minimum_security_mode(offered_security_mode)?;
        decode_noise_public_key_b64(daemon_public_key_b64)?;

        let doc = self
            .backend
            .load()
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        if let Some(existing) = doc.daemon_pins.get(server_id) {
            if existing.minimum_security_mode != "protected" {
                return Err(coded_error(
                    CODE_SECURE_STORE_ERROR,
                    "persisted daemon security pin is not in protected mode",
                    false,
                ));
            }
            if existing.daemon_public_key_b64 != daemon_public_key_b64 {
                return Err(coded_error(
                    CODE_SECURE_STORE_ERROR,
                    format!("daemon public key pin mismatch for server '{server_id}'"),
                    false,
                ));
            }
        }
        Ok(())
    }

    /// Persists a per-Daemon `minimumSecurityMode: "protected"` public-key pin keyed by `server_id`.
    ///
    /// Refuses non-`"protected"` modes and refuses to overwrite an existing pin with a
    /// different Daemon public key.
    pub fn pin_daemon_security(
        &self,
        server_id: &str,
        daemon_public_key_b64: &str,
        minimum_security_mode: &str,
    ) -> Result<(), String> {
        validate_server_id(server_id)?;
        validate_minimum_security_mode(Some(minimum_security_mode))?;
        decode_noise_public_key_b64(daemon_public_key_b64)?;

        let mut doc = self
            .backend
            .load()
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        if let Some(existing) = doc.daemon_pins.get(server_id) {
            if existing.daemon_public_key_b64 != daemon_public_key_b64 {
                return Err(coded_error(
                    CODE_SECURE_STORE_ERROR,
                    format!(
                        "refusing to overwrite pinned daemon public key for server '{server_id}'"
                    ),
                    false,
                ));
            }
            if existing.minimum_security_mode == "protected" {
                return Ok(());
            }
        }

        doc.daemon_pins.insert(
            server_id.to_owned(),
            DaemonSecurityPinRecord {
                server_id: server_id.to_owned(),
                daemon_public_key_b64: daemon_public_key_b64.to_owned(),
                minimum_security_mode: "protected".to_owned(),
            },
        );
        self.backend
            .save(&doc)
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))
    }

    fn resolve_seed(&self, host_id: &str) -> Result<SecretSeed, String> {
        if let Some(cand) = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(host_id)
        {
            return Ok(cand.seed.clone());
        }
        let doc = self
            .backend
            .load()
            .map_err(|e| coded_error(CODE_SECURE_STORE_ERROR, e, false))?;
        let record = doc.hosts.get(host_id).ok_or_else(|| {
            coded_error(
                CODE_SECURE_STORE_ERROR,
                format!("no device keypair found for host '{host_id}' (global fallback forbidden)"),
                false,
            )
        })?;
        if record.seed_b64.is_empty() {
            return Err(coded_error(
                CODE_SECURE_STORE_ERROR,
                format!("host '{host_id}' has no enrolled Ed25519 keypair"),
                false,
            ));
        }
        let bytes = STANDARD.decode(&record.seed_b64).map_err(|err| {
            coded_error(
                CODE_SECURE_STORE_ERROR,
                format!("invalid seed: {err}"),
                false,
            )
        })?;
        let arr: [u8; 32] = bytes.try_into().map_err(|_| {
            coded_error(
                CODE_SECURE_STORE_ERROR,
                "Ed25519 seed must be 32 bytes",
                false,
            )
        })?;
        Ok(SecretSeed::from_bytes(arr))
    }
}

fn validate_host_id(host_id: &str) -> Result<(), String> {
    if host_id.trim().is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "host_id must not be empty",
            false,
        ));
    }
    Ok(())
}

fn validate_server_id(server_id: &str) -> Result<(), String> {
    if server_id.trim().is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "server_id must not be empty",
            false,
        ));
    }
    Ok(())
}

fn validate_minimum_security_mode(mode: Option<&str>) -> Result<(), String> {
    if mode != Some("protected") {
        return Err(coded_error(
            CODE_SECURE_STORE_ERROR,
            "minimumSecurityMode must be \"protected\" (downgrade rejected)",
            false,
        ));
    }
    Ok(())
}

/// Decodes and strictly validates a 32-byte base64-encoded Noise X25519 static public key.
pub fn decode_noise_public_key_b64(key_b64: &str) -> Result<[u8; 32], String> {
    let bytes = STANDARD.decode(key_b64).map_err(|_| {
        coded_error(
            CODE_INVALID_ARGUMENT,
            "invalid base64 daemon public key",
            false,
        )
    })?;
    bytes.try_into().map_err(|_| {
        coded_error(
            CODE_INVALID_ARGUMENT,
            "daemon public key must decode to 32 bytes",
            false,
        )
    })
}

fn generate_random_seed() -> Result<[u8; 32], String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|err| {
            coded_error(
                CODE_SECURE_STORE_ERROR,
                format!("CSPRNG failed: {err}"),
                false,
            )
        })?;
        Ok(seed)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let vec = lyrel_crypto_random_32().map_err(|err| {
            coded_error(
                CODE_SECURE_STORE_ERROR,
                format!("Web CSPRNG failed: {err:?}"),
                false,
            )
        })?;
        vec.try_into().map_err(|_| {
            coded_error(
                CODE_SECURE_STORE_ERROR,
                "Web CSPRNG did not return 32 bytes",
                false,
            )
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct SecureStoreSlot {
    cached: Mutex<Option<(Option<PathBuf>, Arc<SecureStoreManager>)>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl SecureStoreSlot {
    const fn new() -> Self {
        Self {
            cached: Mutex::new(None),
        }
    }

    fn get_for_dir(&self, dir: Option<&Path>) -> Arc<SecureStoreManager> {
        let mut guard = self.cached.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached_dir, store)) = guard.as_ref()
            && cached_dir.as_deref() == dir
        {
            return Arc::clone(store);
        }
        let opened = Arc::new(SecureStoreManager::open_for_data_dir(dir));
        *guard = Some((dir.map(Path::to_path_buf), Arc::clone(&opened)));
        opened
    }
}

fn global_secure_store() -> Arc<SecureStoreManager> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        static STORE: SecureStoreSlot = SecureStoreSlot::new();
        STORE.get_for_dir(nsh_core::data_dir().as_deref())
    }
    #[cfg(target_arch = "wasm32")]
    {
        use std::sync::OnceLock;
        static STORE: OnceLock<Arc<SecureStoreManager>> = OnceLock::new();
        Arc::clone(STORE.get_or_init(|| Arc::new(SecureStoreManager::open_default())))
    }
}

/// Exposed `SecureStore` module managing per-Host independent Ed25519 keys & host passwords.
#[module]
pub struct SecureStore;

#[module]
impl SecureStore {
    /// Returns whether host passwords are kept across disconnects/rejections (`true`).
    pub fn keeps_host_password() -> bool {
        global_secure_store().keeps_host_password()
    }

    /// Generates an independent Ed25519 candidate keypair for `host_id` (not persisted until admitted).
    pub fn begin_pairing(host_id: String) -> Result<String, String> {
        global_secure_store().begin_pairing(&host_id)
    }

    /// Persists the pending keypair for `host_id` ONLY after admission succeeds.
    pub fn commit_admission(host_id: String, credential_id: String) -> Result<String, String> {
        global_secure_store().commit_admission(&host_id, &credential_id)
    }

    /// Cancels an uncommitted pairing without deleting any existing admitted keypair.
    pub fn cancel_pairing(host_id: String) -> Result<(), String> {
        global_secure_store().cancel_pairing(&host_id)
    }

    /// Records a connection rejection without deleting any existing admitted keypair or password.
    pub fn mark_connection_rejected(host_id: String, reason: String) -> Result<(), String> {
        global_secure_store().mark_connection_rejected(&host_id, &reason)
    }

    /// Returns the base64 Ed25519 public key for `host_id`, or `null` if none exists.
    pub fn public_key(host_id: String) -> Result<Option<String>, String> {
        global_secure_store().public_key(&host_id)
    }

    /// Signs a `hello.challenge` transcript using `host_id`'s independent Ed25519 key.
    pub fn sign_device_auth(
        host_id: String,
        server_id: String,
        daemon_public_key_b64: String,
        nonce: String,
    ) -> Result<String, String> {
        global_secure_store().sign_challenge(&host_id, &server_id, &daemon_public_key_b64, &nonce)
    }

    /// Deletes local keypair and password only when remote revocation succeeded (or force offline).
    pub fn revoke_and_delete(
        host_id: String,
        remote_revoked: bool,
        force_offline: Option<bool>,
    ) -> Result<bool, String> {
        global_secure_store().remove_host(&host_id, force_offline.unwrap_or(false), |_| {
            if remote_revoked {
                Ok(())
            } else {
                Err("online remote revocation did not complete".to_owned())
            }
        })
    }

    /// Stores or explicitly replaces the controlled password for `host_id`.
    pub fn save_host_password(host_id: String, password: String) -> Result<(), String> {
        global_secure_store().save_host_password(&host_id, &password)
    }

    /// Returns whether a controlled password is saved for `host_id`.
    pub fn has_host_password(host_id: String) -> Result<bool, String> {
        global_secure_store().has_host_password(&host_id)
    }

    /// Explicitly clears the saved password for `host_id`.
    pub fn clear_host_password(host_id: String) -> Result<(), String> {
        global_secure_store().clear_host_password(&host_id)
    }
}

/// Shared accessor for `HostRuntime` to reuse the same `SecureStoreManager`.
pub(crate) fn shared_secure_store() -> Arc<SecureStoreManager> {
    global_secure_store()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lyrel_crypto::device_auth::verify_device_auth;

    #[test]
    fn independent_per_host_keys_and_no_global_fallback() {
        let backend = Arc::new(MemorySecureStoreBackend::new());
        let store = SecureStoreManager::new(backend);

        // Missing host fails closed — never falls back to a global keypair!
        assert!(
            store
                .sign_challenge("unpaired", "srv_1", "pk", "n1")
                .is_err()
        );

        let pk_a = store.begin_pairing("host_a").unwrap();
        let pk_b = store.begin_pairing("host_b").unwrap();
        assert_ne!(pk_a, pk_b);

        // Signing produces valid Ed25519 signature for each host's own key.
        let sig_a = store
            .sign_challenge("host_a", "srv_a", "daemon_pk_a", "nonce_a")
            .unwrap();
        assert!(verify_device_auth(&pk_a, "srv_a", "daemon_pk_a", "nonce_a", &sig_a).is_ok());
        assert!(verify_device_auth(&pk_b, "srv_a", "daemon_pk_a", "nonce_a", &sig_a).is_err());
    }

    #[test]
    fn pending_keys_persisted_only_after_admission_and_rejection_never_deletes_existing_key() {
        let backend = Arc::new(MemorySecureStoreBackend::new());
        let store = SecureStoreManager::new(backend);

        // Before admission: nothing persisted.
        let pk_1 = store.begin_pairing("host_a").unwrap();
        assert_eq!(store.persisted_credential_id("host_a").unwrap(), None);

        // Cancel pairing before admission -> candidate dropped, nothing persisted.
        store.cancel_pairing("host_a").unwrap();
        assert_eq!(store.public_key("host_a").unwrap(), None);
        assert_ne!(pk_1, "");

        // Admit a real keypair and save password.
        let pk_admitted = store.begin_pairing("host_a").unwrap();
        store.commit_admission("host_a", "cred_1").unwrap();
        store.save_host_password("host_a", "hunter2").unwrap();
        assert!(store.keeps_host_password());
        assert!(store.has_host_password("host_a").unwrap());

        // Connection rejected -> MUST NOT delete admitted keypair OR saved password!
        store
            .mark_connection_rejected("host_a", "incorrect_password")
            .unwrap();
        assert_eq!(
            store.public_key("host_a").unwrap().as_deref(),
            Some(pk_admitted.as_str())
        );
        assert_eq!(
            store.persisted_credential_id("host_a").unwrap().as_deref(),
            Some("cred_1")
        );
        assert!(store.has_host_password("host_a").unwrap());

        // Starting a new pairing attempt and cancelling MUST keep the original admitted keypair!
        let _new_candidate = store.begin_pairing("host_a").unwrap();
        store.cancel_pairing("host_a").unwrap();
        assert_eq!(
            store.public_key("host_a").unwrap().as_deref(),
            Some(pk_admitted.as_str())
        );
    }

    #[test]
    fn remove_host_revokes_online_first_and_multi_tab_cannot_resurrect_revoked_key() {
        let shared = MemorySecureStoreBackend::new();
        let tab_1 = SecureStoreManager::new(Arc::new(shared.shared_clone()));
        let tab_2 = SecureStoreManager::new(Arc::new(shared.shared_clone()));

        let pk = tab_1.begin_pairing("host_a").unwrap();
        tab_1.commit_admission("host_a", "cred_42").unwrap();
        tab_1.save_host_password("host_a", "pw").unwrap();
        assert_eq!(
            tab_2.public_key("host_a").unwrap().as_deref(),
            Some(pk.as_str())
        );

        // Online revocation fails without force_offline -> local key & password MUST stay!
        let failed = tab_1.remove_host("host_a", false, |cid| {
            assert_eq!(cid, "cred_42");
            Err("network offline".to_owned())
        });
        assert!(failed.is_err());
        assert_eq!(
            tab_1.persisted_credential_id("host_a").unwrap().as_deref(),
            Some("cred_42")
        );
        assert!(tab_1.has_host_password("host_a").unwrap());

        // Online revocation succeeds -> deleted locally, and tab_2 sees it gone immediately!
        let mut order = Vec::new();
        let ok = tab_1
            .remove_host("host_a", false, |cid| {
                order.push(format!("revoke:{cid}"));
                Ok(())
            })
            .unwrap();
        assert!(ok);
        assert_eq!(order, vec!["revoke:cred_42"]);
        assert_eq!(tab_1.public_key("host_a").unwrap(), None);
        assert_eq!(tab_2.public_key("host_a").unwrap(), None);
        assert!(!tab_2.has_host_password("host_a").unwrap());
    }

    #[test]
    fn daemon_security_pin_persists_protected_and_rejects_downgrade_or_mismatch() {
        let shared = MemorySecureStoreBackend::new();
        let tab_1 = SecureStoreManager::new(Arc::new(shared.shared_clone()));
        let tab_2 = SecureStoreManager::new(Arc::new(shared.shared_clone()));

        let pk_a = STANDARD.encode([0x11u8; 32]);
        let pk_b = STANDARD.encode([0x22u8; 32]);

        // Admit a host credential first so we can prove pin rejections never delete it.
        let device_pk = tab_1.begin_pairing("host_relay").unwrap();
        tab_1.commit_admission("host_relay", "cred_r1").unwrap();
        tab_1.save_host_password("host_relay", "secret_pw").unwrap();

        // Downgraded or missing minimumSecurityMode MUST be rejected.
        for bad_mode in ["", "open", "legacy", "none"] {
            assert!(
                tab_1
                    .pin_daemon_security("srv_relay", &pk_a, bad_mode)
                    .is_err(),
                "mode '{bad_mode}' must be rejected"
            );
        }
        assert!(
            tab_1
                .verify_daemon_security_pin("srv_relay", &pk_a, Some("legacy"))
                .is_err()
        );
        assert!(
            tab_1
                .verify_daemon_security_pin("srv_relay", &pk_a, None)
                .is_err()
        );

        // Pinning with invalid key length MUST be rejected.
        assert!(
            tab_1
                .pin_daemon_security("srv_relay", &STANDARD.encode([0xAAu8; 16]), "protected")
                .is_err()
        );

        // Valid protected pin persists across tabs (single source of truth).
        tab_1
            .pin_daemon_security("srv_relay", &pk_a, "protected")
            .unwrap();
        let pin = tab_2
            .daemon_security_pin("srv_relay")
            .unwrap()
            .expect("pin persisted");
        assert_eq!(pin.server_id, "srv_relay");
        assert_eq!(pin.daemon_public_key_b64, pk_a);
        assert_eq!(pin.minimum_security_mode, "protected");

        // Matching verify succeeds.
        tab_2
            .verify_daemon_security_pin("srv_relay", &pk_a, Some("protected"))
            .unwrap();

        // Mismatched Daemon public key MUST fail closed and MUST NOT overwrite pin or delete keys.
        assert!(
            tab_2
                .verify_daemon_security_pin("srv_relay", &pk_b, Some("protected"))
                .is_err()
        );
        assert!(
            tab_2
                .pin_daemon_security("srv_relay", &pk_b, "protected")
                .is_err()
        );

        let after_pin = tab_1.daemon_security_pin("srv_relay").unwrap().unwrap();
        assert_eq!(after_pin.daemon_public_key_b64, pk_a);
        assert_eq!(
            tab_1.public_key("host_relay").unwrap().as_deref(),
            Some(device_pk.as_str())
        );
        assert_eq!(
            tab_1
                .persisted_credential_id("host_relay")
                .unwrap()
                .as_deref(),
            Some("cred_r1")
        );
        assert!(tab_1.has_host_password("host_relay").unwrap());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn data_dir_slot_isolates_dirs_rebinds_and_falls_back_to_memory() {
        let slot = SecureStoreSlot::new();

        // None uses in-memory fallback and reuses the same instance while constant.
        let mem_1 = slot.get_for_dir(None);
        let mem_2 = slot.get_for_dir(None);
        assert!(Arc::ptr_eq(&mem_1, &mem_2));
        mem_1.begin_pairing("mem_host").unwrap();
        mem_1.commit_admission("mem_host", "cred_mem").unwrap();

        let dir_a = tempfile::tempdir().expect("tempdir a");
        let dir_b = tempfile::tempdir().expect("tempdir b");

        // Rebinding to dir_a isolates from memory store and caches while path is constant.
        let store_a1 = slot.get_for_dir(Some(dir_a.path()));
        let store_a2 = slot.get_for_dir(Some(dir_a.path()));
        assert!(Arc::ptr_eq(&store_a1, &store_a2));
        assert_eq!(store_a1.public_key("mem_host").unwrap(), None);
        let pk_a = store_a1.begin_pairing("host_1").unwrap();
        store_a1.commit_admission("host_1", "cred_a").unwrap();
        assert!(dir_a.path().join("secure-store.json").exists());

        // Rebinding to dir_b isolates from dir_a and drops the slot's reference to store_a.
        let store_b = slot.get_for_dir(Some(dir_b.path()));
        assert!(!Arc::ptr_eq(&store_a1, &store_b));
        assert_eq!(store_b.public_key("host_1").unwrap(), None);
        let pk_b = store_b.begin_pairing("host_1").unwrap();
        assert_ne!(pk_a, pk_b);
        store_b.commit_admission("host_1", "cred_b").unwrap();

        // Deleting dir_a must not affect dir_b or subsequent rebinding to a fresh dir_c.
        drop(store_a1);
        drop(store_a2);
        drop(dir_a);
        assert_eq!(
            store_b.persisted_credential_id("host_1").unwrap().as_deref(),
            Some("cred_b")
        );

        let dir_c = tempfile::tempdir().expect("tempdir c");
        let store_c = slot.get_for_dir(Some(dir_c.path()));
        assert_eq!(store_c.public_key("host_1").unwrap(), None);
        store_c.begin_pairing("host_c").unwrap();
        store_c.commit_admission("host_c", "cred_c").unwrap();
        assert!(dir_c.path().join("secure-store.json").exists());
    }
}
