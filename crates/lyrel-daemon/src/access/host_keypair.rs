//! Daemon Ed25519 identity keypair and persisted host password state.

use std::path::Path;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use lyrel_crypto::device_auth::ed25519_public_key_b64;
use serde::{Deserialize, Serialize};

use crate::atomic_fs::{read_file_with_retry, write_file_atomic};

use super::AccessError;

pub(super) const DAEMON_KEYPAIR_FILE: &str = "daemon-keypair.json";
pub(super) const HOST_PASSWORD_FILE: &str = "host-password.json";

/// Daemon Ed25519 identity keypair persisted at `$LYREL_HOME/daemon-keypair.json`.
#[derive(Clone)]
pub struct DaemonKeyPair {
    pub(super) seed: [u8; 32],
    public_key_b64: String,
}

impl std::fmt::Debug for DaemonKeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DaemonKeyPair")
            .field("public_key_b64", &self.public_key_b64)
            .field("seed", &"[redacted]")
            .finish()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedKeyPair {
    seed_b64: String,
    public_key_b64: String,
}

impl DaemonKeyPair {
    /// Loads `$LYREL_HOME/daemon-keypair.json` or generates and atomically persists a new keypair.
    pub fn load_or_generate(home: &Path) -> Result<Self, AccessError> {
        let path = home.join(DAEMON_KEYPAIR_FILE);
        if path.exists() {
            let bytes = read_file_with_retry(&path)?;
            if let Ok(parsed) = serde_json::from_slice::<PersistedKeyPair>(&bytes)
                && let Ok(seed_vec) = STANDARD.decode(&parsed.seed_b64)
                && let Ok(seed) = <[u8; 32]>::try_from(seed_vec)
            {
                let derived = ed25519_public_key_b64(&seed);
                return Ok(Self {
                    seed,
                    public_key_b64: derived,
                });
            }
        }
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|e| AccessError::Entropy(e.to_string()))?;
        let public_key_b64 = ed25519_public_key_b64(&seed);
        let persisted = PersistedKeyPair {
            seed_b64: STANDARD.encode(seed),
            public_key_b64: public_key_b64.clone(),
        };
        let encoded = serde_json::to_vec(&persisted)?;
        write_file_atomic(&path, &encoded)?;
        Ok(Self {
            seed,
            public_key_b64,
        })
    }

    /// Returns the standard base64-encoded Ed25519 public key bound to device-auth transcripts.
    pub fn public_key_b64(&self) -> &str {
        &self.public_key_b64
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PersistedPasswordFile {
    pub(super) hash: Option<String>,
    pub(super) version: u64,
}

pub(super) struct PasswordState {
    pub(super) hash: Option<Arc<str>>,
    pub(super) version: u64,
}

/// Client metadata captured at admission time for `daemon.clients.list.response`.
/// Persisted host password state.
pub(super) fn load_host_password_file(home: &Path) -> PasswordState {
    let path = home.join(HOST_PASSWORD_FILE);
    if !path.exists() {
        return PasswordState {
            hash: None,
            version: 0,
        };
    }
    match read_file_with_retry(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<PersistedPasswordFile>(&bytes).ok())
    {
        Some(parsed) => PasswordState {
            hash: parsed.hash.map(Arc::<str>::from),
            version: parsed.version,
        },
        None => PasswordState {
            hash: None,
            version: 0,
        },
    }
}
