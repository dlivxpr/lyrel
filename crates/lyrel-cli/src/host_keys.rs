//! Per-Host CLI Ed25519 device key storage at `$LYREL_HOME/client-keypair.json.hosts/`.
//!
//! Security invariants:
//! - Strictly isolated from the GUI client's `SecureStore`.
//! - Written via same-directory temp file + `sync_all` + `0600` (POSIX) / owner-only DACL
//!   (Windows) + atomic rename via `lyrel_daemon::atomic_fs::write_file_atomic`.
//! - Falls back read-only to legacy `$LYREL_HOME/client-keypair.json` without ever modifying or
//!   deleting that legacy file.
//! - Stored under the `client-keypair.json*` prefix so `lyrel-daemon`'s file guard and
//!   `file-transfer` hard-refuse exposing any key file.

use std::io;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use lyrel_crypto::device_auth::{ed25519_public_key_b64, sign_device_auth};
use lyrel_daemon::atomic_fs::{AtomicFsError, read_file_with_retry, write_file_atomic};
use lyrel_daemon::paths::default_port;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::exit_code::CliError;

/// Directory under `$LYREL_HOME` storing per-host CLI Ed25519 keypairs.
pub const HOST_KEYPAIRS_DIR_NAME: &str = "client-keypair.json.hosts";

/// Legacy single-file CLI keypair name consulted read-only as fallback.
pub const LEGACY_KEYPAIR_FILE_NAME: &str = "client-keypair.json";

/// Origin of a loaded CLI device keypair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    /// Loaded from or newly persisted under `$LYREL_HOME/client-keypair.json.hosts/`.
    PerHost,
    /// Loaded read-only from legacy `$LYREL_HOME/client-keypair.json`.
    LegacyReadOnly,
}

/// CLI Ed25519 device identity bound to a normalized host target.
#[derive(Clone)]
pub struct HostKeyPair {
    /// Normalized host target (`host:port`).
    pub target: String,
    /// Standard base64-encoded Ed25519 public key derived from `seed`.
    pub public_key_b64: String,
    /// Source of this keypair.
    pub source: KeySource,
    /// Path from which the keypair was loaded or to which it was saved.
    pub path: PathBuf,
    seed: [u8; 32],
}

impl std::fmt::Debug for HostKeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostKeyPair")
            .field("target", &self.target)
            .field("public_key_b64", &self.public_key_b64)
            .field("source", &self.source)
            .field("path", &self.path)
            .field("seed", &"[redacted]")
            .finish()
    }
}

impl Drop for HostKeyPair {
    fn drop(&mut self) {
        self.seed.fill(0);
    }
}

impl HostKeyPair {
    /// Signs a Paseo-compatible Ed25519 device authentication challenge transcript.
    pub fn sign_challenge(
        &self,
        server_id: &str,
        daemon_public_key_b64: &str,
        nonce: &str,
    ) -> String {
        sign_device_auth(&self.seed, server_id, daemon_public_key_b64, nonce)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedHostKeyPair {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    seed_b64: String,
    public_key_b64: String,
}

/// Returns the per-host keypairs directory (`$LYREL_HOME/client-keypair.json.hosts`).
pub fn host_key_dir(home: &Path) -> PathBuf {
    home.join(HOST_KEYPAIRS_DIR_NAME)
}

/// Returns the legacy single-file fallback path (`$LYREL_HOME/client-keypair.json`).
pub fn legacy_key_path(home: &Path) -> PathBuf {
    home.join(LEGACY_KEYPAIR_FILE_NAME)
}

/// Returns the deterministic file path for a normalized host target under `client-keypair.json.hosts/`.
pub fn host_key_path(home: &Path, normalized_target: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(normalized_target.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    host_key_dir(home).join(format!("{hex}.json"))
}

/// Normalizes a host target (`http://127.0.0.1:6789/`, `ws://127.0.0.1:6789/ws`, `127.0.0.1:6789`)
/// into a canonical lowercase `host:port` identifier.
pub fn normalize_host_target(raw: &str) -> Result<String, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(CliError::usage(
            "INVALID_HOST_TARGET",
            "host target must be non-empty and must not contain control characters",
        ));
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = url::Url::parse(&with_scheme).map_err(|err| {
        CliError::usage(
            "INVALID_HOST_TARGET",
            format!("invalid host target '{trimmed}': {err}"),
        )
    })?;
    match parsed.scheme() {
        "http" | "https" | "ws" | "wss" => {}
        other => {
            return Err(CliError::usage(
                "INVALID_HOST_TARGET",
                format!("unsupported host scheme '{other}' in '{trimmed}'"),
            ));
        }
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| {
            CliError::usage(
                "INVALID_HOST_TARGET",
                format!("host target '{trimmed}' is missing a hostname"),
            )
        })?
        .to_ascii_lowercase();
    let port = parsed.port().unwrap_or_else(|| match parsed.scheme() {
        "https" | "wss" => 443,
        _ if !trimmed.contains("://") => default_port(),
        _ => 80,
    });
    if host.contains(':') && !host.starts_with('[') {
        Ok(format!("[{host}]:{port}"))
    } else {
        Ok(format!("{host}:{port}"))
    }
}

/// Loads an existing per-host keypair, falls back read-only to legacy `client-keypair.json`,
/// or atomically creates a new per-host keypair under `$LYREL_HOME/client-keypair.json.hosts/`.
pub fn load_or_create_host_keypair(home: &Path, raw_host: &str) -> Result<HostKeyPair, CliError> {
    let target = normalize_host_target(raw_host)?;
    let path = host_key_path(home, &target);

    if path.exists()
        && let Some(pair) = try_read_keypair_file(&path, &target, KeySource::PerHost)?
    {
        return Ok(pair);
    }

    let legacy = legacy_key_path(home);
    if legacy.exists()
        && let Some(pair) = try_read_keypair_file(&legacy, &target, KeySource::LegacyReadOnly)?
    {
        return Ok(pair);
    }

    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed)
        .map_err(|err| CliError::runtime("KEY_ENTROPY_ERROR", format!("RNG failed: {err}")))?;
    let public_key_b64 = ed25519_public_key_b64(&seed);
    let persisted = PersistedHostKeyPair {
        target: Some(target.clone()),
        seed_b64: STANDARD.encode(seed),
        public_key_b64: public_key_b64.clone(),
    };
    let encoded = serde_json::to_vec_pretty(&persisted).map_err(|err| {
        CliError::runtime(
            "KEY_ENCODE_ERROR",
            format!("failed encoding keypair: {err}"),
        )
    })?;
    write_file_atomic(&path, &encoded).map_err(|err| {
        CliError::runtime(
            "KEY_WRITE_ERROR",
            format!("failed persisting host keypair '{}': {err}", path.display()),
        )
    })?;

    Ok(HostKeyPair {
        target,
        public_key_b64,
        source: KeySource::PerHost,
        path,
        seed,
    })
}

fn try_read_keypair_file(
    path: &Path,
    target: &str,
    source: KeySource,
) -> Result<Option<HostKeyPair>, CliError> {
    let bytes = match read_file_with_retry(path) {
        Ok(b) => b,
        Err(AtomicFsError::Io(err)) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(CliError::runtime(
                "KEY_READ_ERROR",
                format!("failed reading keypair '{}': {err}", path.display()),
            ));
        }
    };
    let Ok(parsed) = serde_json::from_slice::<PersistedHostKeyPair>(&bytes) else {
        return Ok(None);
    };
    let Ok(seed_vec) = STANDARD.decode(&parsed.seed_b64) else {
        return Ok(None);
    };
    let Ok(seed) = <[u8; 32]>::try_from(seed_vec) else {
        return Ok(None);
    };
    // Always re-derive public key from seed so mismatched metadata cannot spoof identity.
    let public_key_b64 = ed25519_public_key_b64(&seed);
    Ok(Some(HostKeyPair {
        target: target.to_owned(),
        public_key_b64,
        source,
        path: path.to_path_buf(),
        seed,
    }))
}
