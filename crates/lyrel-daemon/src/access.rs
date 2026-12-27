//! Access store, Ed25519 device challenge, 5-step admission state machine,
//! password-change eviction & self-lockout guard, and `hello.rejected` downgrade formatting.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, SecondsFormat, Utc};
use lyrel_crypto::device_auth::{ed25519_public_key_b64, verify_device_auth};
use lyrel_crypto::error::CryptoError;
use lyrel_protocol::capabilities::HelloRejectionMode;
use lyrel_protocol::envelope::{
    DaemonPermission, HelloRejectedAction, WsHelloAuth, WsHelloChallengeMessage, WsHelloDevice,
    WsHelloMessage, WsHelloRejectedMessage,
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::atomic_fs::{AtomicFsError, read_file_with_retry, write_file_atomic};
use crate::authorization::ALL_DAEMON_PERMISSIONS;
use crate::database::{DaemonDatabase, DatabaseError};
use crate::password_limiter::{
    PasswordAttemptLimiter, PasswordHashError, PasswordVerifyOutcome, hash_password_blocking,
    verify_password_blocking,
};

const DAEMON_KEYPAIR_FILE: &str = "daemon-keypair.json";
const HOST_PASSWORD_FILE: &str = "host-password.json";
const LEGACY_HELLO_REJECTED_REASONS: [&str; 3] = [
    "password_required",
    "incorrect_password",
    "incompatible_protocol",
];

/// Persisted daemon access mode stored in `access_policy.mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccessMode {
    /// Direct connections without credentials are admitted as `owner`.
    Open,
    /// All network connections require an invitation, plugin auth, device key, or host password.
    Protected,
}

impl AccessMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Protected => "protected",
        }
    }

    fn from_db(raw: &str) -> Self {
        if raw == "protected" {
            Self::Protected
        } else {
            Self::Open
        }
    }
}

/// Snapshot of the `access_policy` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessPolicy {
    /// `open` or `protected`.
    pub mode: AccessMode,
    /// One-way latch: once enabled, relay connections always require auth even in `open` mode.
    pub relay_requires_auth: bool,
}

/// Transport classification feeding Step ⑤ admission rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessTransport {
    /// Direct TCP/WS network connection (including `127.0.0.1`).
    Direct,
    /// Relayed connection carrying `relay_requires_auth` checks.
    Relay,
}

/// Target account specification when creating a pairing invitation.
#[derive(Debug, Clone)]
pub enum InvitationTarget {
    /// Enroll the device key onto an existing account.
    ExistingAccount {
        /// Existing account ID.
        account_id: String,
    },
    /// Create a fresh account upon redemption.
    NewAccount {
        /// Human-readable label for the new account.
        label: String,
        /// Explicit additive permissions assigned to the new account.
        permissions: Vec<DaemonPermission>,
    },
}

/// Newly created pairing invitation including its plaintext one-time token.
#[derive(Debug, Clone)]
pub struct CreatedInvitation {
    /// Invitation row ID.
    pub id: String,
    /// Plaintext one-time token (only SHA-256 hash is stored in SQLite).
    pub token: String,
    /// Expiration timestamp.
    pub expires_at: DateTime<Utc>,
}

/// How an admitted session proved its identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionSessionKind {
    /// Trusted local Owner IPC endpoint.
    LocalOwnerIpc,
    /// Enrolled Ed25519 device credential persisted in `device_credentials`.
    DeviceCredential {
        /// Credential ID in `device_credentials`.
        credential_id: String,
    },
    /// Authenticated via a Sign-in plugin extension hook.
    Plugin {
        /// Account identifier emitted by the plugin.
        account_id: String,
    },
    /// Authenticated solely with the host password (evicted on password change/removal).
    PasswordOnly,
    /// Admitted by `open` access mode without credentials.
    OpenMode,
}

/// Resolved identity and explicit permissions for an admitted session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionAdmission {
    /// Account identifier.
    pub account_id: String,
    /// Human-readable account label.
    pub account_label: String,
    /// Explicit additive permissions.
    pub permissions: Vec<DaemonPermission>,
    /// Admission mechanism (drives password-change eviction).
    pub kind: AdmissionSessionKind,
}

/// Rejection metadata before downgrade formatting via [`format_hello_rejected_frame`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelloRejectionSpec {
    /// Open reason string (see `KNOWN_HELLO_REJECTED_REASONS`).
    pub reason: String,
    /// Accepted authentication methods advertised to evolvable clients.
    pub accepts: Vec<String>,
    /// Optional human-readable error message.
    pub message: Option<String>,
    /// Optional remediation action.
    pub action: Option<HelloRejectedAction>,
}

/// Result of running the 5-step network admission state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionDecision {
    /// Connection admitted with explicit permissions and session kind.
    Admitted(SessionAdmission),
    /// Connection rejected with structured `hello.rejected` metadata.
    Rejected(HelloRejectionSpec),
    /// Global password limiter queue is full; close immediately with WS `1013`.
    Throttled,
}

/// Outcome returned by a [`SignInPluginHook`] during Step ② admission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInPluginOutcome {
    /// Hook did not claim this connection; proceed to Step ③.
    None,
    /// Hook admitted the caller.
    Allow {
        /// Account identifier.
        account_id: String,
        /// Display label.
        label: String,
        /// Explicit additive permissions.
        permissions: Vec<DaemonPermission>,
    },
    /// Hook explicitly denied the caller.
    Deny(HelloRejectionSpec),
}

/// Extension slot for Sign-in plugin authentication hooks (Step ②).
pub trait SignInPluginHook: Send + Sync {
    /// Inspects a network `hello` after Ed25519 challenge verification (and after limiter fast-fail).
    fn authenticate(
        &self,
        hello: &WsHelloMessage,
        transport: AccessTransport,
    ) -> Pin<Box<dyn Future<Output = SignInPluginOutcome> + Send + '_>>;
}

/// Default no-op plugin hook that abstains from every connection.
#[derive(Debug, Default)]
pub struct NoopSignInPluginHook;

impl SignInPluginHook for NoopSignInPluginHook {
    fn authenticate(
        &self,
        _hello: &WsHelloMessage,
        _transport: AccessTransport,
    ) -> Pin<Box<dyn Future<Output = SignInPluginOutcome> + Send + '_>> {
        Box::pin(async { SignInPluginOutcome::None })
    }
}

/// Errors produced by [`AccessService`] operations.
#[derive(Debug, Error)]
pub enum AccessError {
    /// SQLite storage error.
    #[error(transparent)]
    Database(#[from] DatabaseError),
    /// Underlying `rusqlite` error.
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// Atomic filesystem error.
    #[error(transparent)]
    Atomic(#[from] AtomicFsError),
    /// JSON serialization error.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// Password hashing error.
    #[error(transparent)]
    PasswordHash(#[from] PasswordHashError),
    /// CSPRNG error.
    #[error("entropy generation failed: {0}")]
    Entropy(String),
    /// Remote password mutation rejected to prevent self-lockout.
    #[error("remote password change rejected: {0}")]
    SelfLockoutPrevented(String),
    /// Target account or invitation was not found.
    #[error("not found: {0}")]
    NotFound(String),
}

/// Daemon Ed25519 identity keypair persisted at `$LYREL_HOME/daemon-keypair.json`.
#[derive(Clone)]
pub struct DaemonKeyPair {
    seed: [u8; 32],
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

    /// Returns the raw seed bytes (kept crate-private).
    #[allow(dead_code)]
    pub(crate) fn seed(&self) -> &[u8; 32] {
        &self.seed
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedPasswordFile {
    hash: Option<String>,
    version: u64,
}

struct PasswordState {
    hash: Option<Arc<str>>,
    version: u64,
}

/// Active session handle registered so password changes can immediately evict `PasswordOnly` sessions.
#[derive(Debug, Clone)]
pub struct ActiveSessionToken {
    /// Numeric session identifier.
    pub session_id: u64,
    /// Admission mechanism used by this session.
    pub kind: AdmissionSessionKind,
    /// Cancelled immediately when evicted (e.g. host password changed or removed).
    pub cancel: CancellationToken,
}

/// Registry tracking live sessions for immediate revocation/eviction.
#[derive(Default)]
pub struct ActiveSessionRegistry {
    next_id: AtomicU64,
    sessions: Mutex<HashMap<u64, ActiveSessionToken>>,
}

impl ActiveSessionRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a newly admitted session and returns its eviction handle.
    pub fn register(&self, kind: AdmissionSessionKind) -> ActiveSessionToken {
        let session_id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let token = ActiveSessionToken {
            session_id,
            kind,
            cancel: CancellationToken::new(),
        };
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(session_id, token.clone());
        token
    }

    /// Removes a closed session from the registry.
    pub fn unregister(&self, session_id: u64) {
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(&session_id);
    }

    /// Immediately cancels and removes every `PasswordOnly` session.
    pub fn evict_password_only(&self) -> usize {
        let evicted: Vec<ActiveSessionToken> = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let ids: Vec<u64> = guard
                .iter()
                .filter(|(_, s)| matches!(s.kind, AdmissionSessionKind::PasswordOnly))
                .map(|(id, _)| *id)
                .collect();
            ids.into_iter().filter_map(|id| guard.remove(&id)).collect()
        };
        let count = evicted.len();
        for s in evicted {
            s.cancel.cancel();
        }
        count
    }

    /// Cancels and removes every registered session (used during graceful daemon shutdown).
    pub fn evict_all(&self) -> usize {
        let evicted: Vec<ActiveSessionToken> = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, s)| s).collect()
        };
        let count = evicted.len();
        for s in evicted {
            s.cancel.cancel();
        }
        count
    }

    /// Current active session count.
    pub fn len(&self) -> usize {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.len()
    }

    /// Returns `true` when no sessions are registered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Centralized access store and 5-step admission engine.
pub struct AccessService {
    database: Arc<DaemonDatabase>,
    home: PathBuf,
    server_id: String,
    keypair: DaemonKeyPair,
    password_state: Mutex<PasswordState>,
    password_limiter: Arc<PasswordAttemptLimiter>,
    sign_in_plugin: Arc<dyn SignInPluginHook>,
}

impl AccessService {
    /// Constructs an [`AccessService`], loading any persisted host password hash from disk.
    pub fn new(
        database: Arc<DaemonDatabase>,
        home: PathBuf,
        server_id: String,
        keypair: DaemonKeyPair,
        password_limiter: Arc<PasswordAttemptLimiter>,
        sign_in_plugin: Arc<dyn SignInPluginHook>,
    ) -> Self {
        let initial_pw = load_host_password_file(&home);
        Self {
            database,
            home,
            server_id,
            keypair,
            password_state: Mutex::new(initial_pw),
            password_limiter,
            sign_in_plugin,
        }
    }

    /// Returns the daemon's server ID bound into Ed25519 challenge transcripts.
    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    /// Returns the daemon's base64-encoded Ed25519 public key.
    pub fn daemon_public_key_b64(&self) -> &str {
        self.keypair.public_key_b64()
    }

    /// Returns the shared global password attempt limiter.
    pub fn password_limiter(&self) -> &Arc<PasswordAttemptLimiter> {
        &self.password_limiter
    }

    /// Returns `true` when a host password hash is currently configured.
    pub fn has_host_password(&self) -> bool {
        let guard = self
            .password_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.hash.is_some()
    }

    /// Local Owner IPC immediately receives full `owner` permissions with no challenge.
    pub fn admit_local_owner_ipc(&self) -> SessionAdmission {
        SessionAdmission {
            account_id: "owner".to_owned(),
            account_label: "Owner".to_owned(),
            permissions: ALL_DAEMON_PERMISSIONS.to_vec(),
            kind: AdmissionSessionKind::LocalOwnerIpc,
        }
    }

    /// Creates a fresh `hello.challenge` with a CSPRNG nonce.
    ///
    /// Fails closed with [`AccessError::Entropy`] if the OS CSPRNG fails rather than emitting a
    /// predictable nonce.
    pub fn create_challenge(&self) -> Result<WsHelloChallengeMessage, AccessError> {
        let mut nonce_bytes = [0u8; 32];
        getrandom::fill(&mut nonce_bytes).map_err(|e| AccessError::Entropy(e.to_string()))?;
        let nonce = STANDARD.encode(nonce_bytes);
        Ok(WsHelloChallengeMessage {
            nonce,
            daemon_public_key_b64: self.keypair.public_key_b64().to_owned(),
            server_id: Some(self.server_id.clone()),
        })
    }

    /// Strictly verifies a client's Ed25519 signature over
    /// `paseo-device-auth/1\0{serverId}\0{daemonPublicKeyB64}\0{nonce}`.
    pub fn verify_challenge_proof(
        &self,
        nonce: &str,
        public_key_b64: &str,
        signature_b64: &str,
    ) -> Result<(), CryptoError> {
        verify_device_auth(
            public_key_b64,
            &self.server_id,
            self.keypair.public_key_b64(),
            nonce,
            signature_b64,
        )
    }

    /// Executes the strict 5-step network admission state machine after Ed25519 proof verification:
    /// ① Pairing invitation (when plugin credential is NOT also supplied; ignores accompanying password)
    /// ② Sign-in plugin extension hook
    /// ③ Unrevoked device credential (`device_credentials`)
    /// ④ Host password (verified via global `PasswordAttemptLimiter` on `spawn_blocking`)
    /// ⑤ Open mode grants `owner`, protected mode (or relay with latch) rejects.
    pub async fn admit_network_hello(
        &self,
        hello: &WsHelloMessage,
        transport: AccessTransport,
        proven_device: Option<&WsHelloDevice>,
    ) -> AdmissionDecision {
        let has_plugin_auth = matches!(hello.auth, Some(WsHelloAuth::Plugin { .. }));
        let use_invite_step = hello.invite.is_some() && !has_plugin_auth;
        let sent_password = match (&hello.auth, use_invite_step) {
            (Some(WsHelloAuth::Password { password }), false) => Some(password.clone()),
            _ => None,
        };

        // Fast-fail with 1013 BEFORE invoking Sign-in plugin hooks when the limiter queue is full.
        if self.has_host_password()
            && sent_password.is_some()
            && self.password_limiter.is_queue_full()
        {
            return AdmissionDecision::Throttled;
        }

        // Step ①: Pairing invitation (only when plugin credential is NOT supplied).
        // Any accompanying password is ignored.
        if use_invite_step && let Some(invite_token) = hello.invite.as_deref() {
            return self.redeem_invitation(invite_token, proven_device, &hello.client_type);
        }

        // Step ②: Sign-in plugin extension hook.
        match self.sign_in_plugin.authenticate(hello, transport).await {
            SignInPluginOutcome::Allow {
                account_id,
                label,
                permissions,
            } => {
                return AdmissionDecision::Admitted(SessionAdmission {
                    account_id: account_id.clone(),
                    account_label: label,
                    permissions,
                    kind: AdmissionSessionKind::Plugin { account_id },
                });
            }
            SignInPluginOutcome::Deny(spec) => {
                return AdmissionDecision::Rejected(spec);
            }
            SignInPluginOutcome::None => {}
        }

        // Step ③: Unrevoked device credential persisted in `device_credentials`.
        if let Some(device) = proven_device {
            match self.lookup_device_credential(&device.public_key_b64) {
                Ok(DeviceLookup::FoundActive(admission)) => {
                    return AdmissionDecision::Admitted(admission);
                }
                Ok(DeviceLookup::RevokedCredential) => {
                    return AdmissionDecision::Rejected(HelloRejectionSpec {
                        reason: "credential_revoked".to_owned(),
                        accepts: self.accepted_methods(),
                        message: Some("Device access revoked".to_owned()),
                        action: None,
                    });
                }
                Ok(DeviceLookup::RevokedAccount) => {
                    return AdmissionDecision::Rejected(HelloRejectionSpec {
                        reason: "account_revoked".to_owned(),
                        accepts: self.accepted_methods(),
                        message: Some("Account revoked".to_owned()),
                        action: None,
                    });
                }
                Ok(DeviceLookup::NotFound) | Err(_) => {}
            }
        }

        // Step ④: Host password (verified on spawn_blocking behind global PasswordAttemptLimiter).
        let current_hash = {
            let guard = self
                .password_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.hash.clone()
        };
        if let Some(hash) = current_hash {
            let Some(candidate) = sent_password else {
                return AdmissionDecision::Rejected(HelloRejectionSpec {
                    reason: "password_required".to_owned(),
                    accepts: vec!["password".to_owned()],
                    message: Some("Password required".to_owned()),
                    action: None,
                });
            };
            let hash_string = hash.to_string();
            let outcome = self
                .password_limiter
                .run(|| async move {
                    verify_password_blocking(candidate, hash_string)
                        .await
                        .unwrap_or(false)
                })
                .await;
            return match outcome {
                PasswordVerifyOutcome::Ok => AdmissionDecision::Admitted(SessionAdmission {
                    account_id: "owner".to_owned(),
                    account_label: "Owner".to_owned(),
                    permissions: ALL_DAEMON_PERMISSIONS.to_vec(),
                    kind: AdmissionSessionKind::PasswordOnly,
                }),
                PasswordVerifyOutcome::Invalid => AdmissionDecision::Rejected(HelloRejectionSpec {
                    reason: "incorrect_password".to_owned(),
                    accepts: vec!["password".to_owned()],
                    message: Some("Incorrect password".to_owned()),
                    action: None,
                }),
                PasswordVerifyOutcome::Throttled => AdmissionDecision::Throttled,
            };
        }

        // Step ⑤: Open mode grants owner; protected mode (or relay with latch) rejects.
        let policy = self.get_policy().unwrap_or(AccessPolicy {
            mode: AccessMode::Protected,
            relay_requires_auth: true,
        });
        let requires_auth = policy.mode == AccessMode::Protected
            || (transport == AccessTransport::Relay && policy.relay_requires_auth);
        if requires_auth {
            return AdmissionDecision::Rejected(HelloRejectionSpec {
                reason: "auth_required".to_owned(),
                accepts: self.accepted_methods(),
                message: Some("Authentication required".to_owned()),
                action: None,
            });
        }

        AdmissionDecision::Admitted(SessionAdmission {
            account_id: "owner".to_owned(),
            account_label: "Owner".to_owned(),
            permissions: ALL_DAEMON_PERMISSIONS.to_vec(),
            kind: AdmissionSessionKind::OpenMode,
        })
    }

    fn accepted_methods(&self) -> Vec<String> {
        let mut accepts = Vec::new();
        if self.has_host_password() {
            accepts.push("password".to_owned());
        }
        accepts.push("device_key".to_owned());
        accepts
    }

    /// Reads the current `access_policy` row.
    pub fn get_policy(&self) -> Result<AccessPolicy, AccessError> {
        let row = self.database.read(|conn| {
            conn.query_row(
                "SELECT mode, relay_requires_auth FROM access_policy WHERE id = 1",
                [],
                |r| {
                    let mode: String = r.get(0)?;
                    let relay: i64 = r.get(1)?;
                    Ok(AccessPolicy {
                        mode: AccessMode::from_db(&mode),
                        relay_requires_auth: relay != 0,
                    })
                },
            )
            .map_err(DatabaseError::Sqlite)
        })?;
        Ok(row)
    }

    /// Updates `access_policy`, enforcing the one-way `relay_requires_auth` latch.
    pub fn set_policy(
        &self,
        mode: Option<AccessMode>,
        relay_requires_auth: Option<bool>,
    ) -> Result<AccessPolicy, AccessError> {
        let now = now_iso();
        let next = self.database.write(move |tx| {
            let (prev_mode, prev_relay): (String, i64) = tx.query_row(
                "SELECT mode, relay_requires_auth FROM access_policy WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let next_mode = mode.unwrap_or_else(|| AccessMode::from_db(&prev_mode));
            // One-way latch: once relay auth is required or mode becomes protected, it stays enabled.
            let next_relay = prev_relay != 0
                || next_mode == AccessMode::Protected
                || relay_requires_auth == Some(true);
            tx.execute(
                "UPDATE access_policy SET mode = ?1, relay_requires_auth = ?2, updated_at = ?3 WHERE id = 1",
                params![next_mode.as_str(), i64::from(next_relay), now],
            )?;
            Ok(AccessPolicy {
                mode: next_mode,
                relay_requires_auth: next_relay,
            })
        })?;
        Ok(next)
    }

    /// Creates a persisted pairing invitation (stores only the SHA-256 token hash).
    pub fn create_invitation(
        &self,
        target: InvitationTarget,
        expires_at: DateTime<Utc>,
        created_by_account_id: &str,
    ) -> Result<CreatedInvitation, AccessError> {
        let id = format!("inv_{}", Uuid::new_v4().simple());
        let mut raw_token = [0u8; 24];
        getrandom::fill(&mut raw_token).map_err(|e| AccessError::Entropy(e.to_string()))?;
        let token = STANDARD.encode(raw_token);
        let token_hash = sha256_hex(&token);
        let expires_str = expires_at.to_rfc3339_opts(SecondsFormat::Millis, true);
        let now = now_iso();
        let created_by = created_by_account_id.to_owned();
        let id_db = id.clone();

        self.database.write(move |tx| {
            match target {
                InvitationTarget::ExistingAccount { account_id } => {
                    tx.execute(
                        "INSERT INTO pairing_invitations (id, token_hash, target_kind, target_account_id, target_label, target_permissions_json, expires_at, created_by_account_id, created_at, consumed_at)
                         VALUES (?1, ?2, 'existing_account', ?3, NULL, NULL, ?4, ?5, ?6, NULL)",
                        params![id_db, token_hash, account_id, expires_str, created_by, now],
                    )?;
                }
                InvitationTarget::NewAccount { label, permissions } => {
                    let perms_json = serde_json::to_string(&permissions)
                        .map_err(|e| DatabaseError::Open(e.to_string()))?;
                    tx.execute(
                        "INSERT INTO pairing_invitations (id, token_hash, target_kind, target_account_id, target_label, target_permissions_json, expires_at, created_by_account_id, created_at, consumed_at)
                         VALUES (?1, ?2, 'new_account', NULL, ?3, ?4, ?5, ?6, ?7, NULL)",
                        params![id_db, token_hash, label, perms_json, expires_str, created_by, now],
                    )?;
                }
            }
            Ok(())
        })?;

        Ok(CreatedInvitation {
            id,
            token,
            expires_at,
        })
    }

    /// Cancels an invitation by setting `consumed_at` (shared with redemption -> reports `invite_used`).
    pub fn revoke_invitation(&self, invitation_id: &str) -> Result<(), AccessError> {
        let now = now_iso();
        let id = invitation_id.to_owned();
        let updated = self.database.write(move |tx| {
            let count = tx.execute(
                "UPDATE pairing_invitations SET consumed_at = COALESCE(consumed_at, ?1) WHERE id = ?2",
                params![now, id],
            )?;
            Ok(count)
        })?;
        if updated == 0 {
            return Err(AccessError::NotFound(format!("invitation {invitation_id}")));
        }
        Ok(())
    }

    /// Revokes an enrolled device credential.
    pub fn revoke_credential(&self, credential_id: &str) -> Result<(), AccessError> {
        let now = now_iso();
        let id = credential_id.to_owned();
        let updated = self.database.write(move |tx| {
            let count = tx.execute(
                "UPDATE device_credentials SET revoked_at = COALESCE(revoked_at, ?1) WHERE id = ?2",
                params![now, id],
            )?;
            Ok(count)
        })?;
        if updated == 0 {
            return Err(AccessError::NotFound(format!("credential {credential_id}")));
        }
        Ok(())
    }

    /// Revokes an account.
    pub fn revoke_account(&self, account_id: &str) -> Result<(), AccessError> {
        let now = now_iso();
        let id = account_id.to_owned();
        let updated = self.database.write(move |tx| {
            let count = tx.execute(
                "UPDATE accounts SET revoked_at = COALESCE(revoked_at, ?1) WHERE id = ?2",
                params![now, id],
            )?;
            Ok(count)
        })?;
        if updated == 0 {
            return Err(AccessError::NotFound(format!("account {account_id}")));
        }
        Ok(())
    }

    /// Sets, changes, or removes the host password, validating `enrolledCredentialId` for remote
    /// callers to prevent self-lockout and immediately evicting all `PasswordOnly` active sessions.
    pub async fn set_host_password(
        &self,
        caller_is_local_owner: bool,
        enrolled_credential_id: Option<&str>,
        new_password: Option<&str>,
        active_sessions: &ActiveSessionRegistry,
    ) -> Result<usize, AccessError> {
        if !caller_is_local_owner {
            let cred_id = enrolled_credential_id
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(cred_id) = cred_id else {
                return Err(AccessError::SelfLockoutPrevented(
                    "enrolledCredentialId is required when changing or removing the host password remotely".to_owned(),
                ));
            };
            self.validate_admin_credential(cred_id)?;
        }

        let new_hash = match new_password {
            Some(plain) => Some(Arc::<str>::from(
                hash_password_blocking(plain.to_owned()).await?,
            )),
            None => None,
        };

        let persisted = {
            let mut guard = self
                .password_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.version += 1;
            guard.hash = new_hash.clone();
            PersistedPasswordFile {
                hash: new_hash.map(|s| s.to_string()),
                version: guard.version,
            }
        };
        let encoded = serde_json::to_vec(&persisted)?;
        write_file_atomic(&self.home.join(HOST_PASSWORD_FILE), &encoded)?;

        let evicted = active_sessions.evict_password_only();
        Ok(evicted)
    }

    fn validate_admin_credential(&self, credential_id: &str) -> Result<(), AccessError> {
        let cred_id = credential_id.to_owned();
        let row: Option<(Option<String>, Option<String>, String)> = self.database.read(|conn| {
            conn.query_row(
                "SELECT d.revoked_at, a.revoked_at, a.permissions_json
                 FROM device_credentials d
                 JOIN accounts a ON a.id = d.account_id
                 WHERE d.id = ?1",
                [&cred_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(DatabaseError::Sqlite)
        })?;
        let Some((dev_revoked, acc_revoked, perms_json)) = row else {
            return Err(AccessError::SelfLockoutPrevented(format!(
                "enrolledCredentialId '{credential_id}' does not exist"
            )));
        };
        if dev_revoked.is_some() {
            return Err(AccessError::SelfLockoutPrevented(format!(
                "enrolledCredentialId '{credential_id}' is revoked"
            )));
        }
        if acc_revoked.is_some() {
            return Err(AccessError::SelfLockoutPrevented(format!(
                "account for enrolledCredentialId '{credential_id}' is revoked"
            )));
        }
        let perms: Vec<DaemonPermission> = serde_json::from_str(&perms_json).unwrap_or_default();
        if !perms.contains(&DaemonPermission::DaemonManage)
            || !perms.contains(&DaemonPermission::AccessManage)
        {
            return Err(AccessError::SelfLockoutPrevented(
                "enrolledCredentialId account lacks daemon.manage and access.manage".to_owned(),
            ));
        }
        Ok(())
    }

    fn lookup_device_credential(&self, public_key_b64: &str) -> Result<DeviceLookup, AccessError> {
        struct DeviceRow {
            cred_id: String,
            account_id: String,
            label: String,
            perms_json: String,
            dev_revoked: Option<String>,
            acc_revoked: Option<String>,
        }

        let key = public_key_b64.to_owned();
        let now = now_iso();
        let row: Option<DeviceRow> = self.database.read(|conn| {
            conn.query_row(
                "SELECT d.id, a.id, a.label, a.permissions_json, d.revoked_at, a.revoked_at
                     FROM device_credentials d
                     JOIN accounts a ON a.id = d.account_id
                     WHERE d.public_key_b64 = ?1",
                [&key],
                |r| {
                    Ok(DeviceRow {
                        cred_id: r.get(0)?,
                        account_id: r.get(1)?,
                        label: r.get(2)?,
                        perms_json: r.get(3)?,
                        dev_revoked: r.get(4)?,
                        acc_revoked: r.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(DatabaseError::Sqlite)
        })?;

        let Some(DeviceRow {
            cred_id,
            account_id,
            label,
            perms_json,
            dev_revoked,
            acc_revoked,
        }) = row
        else {
            return Ok(DeviceLookup::NotFound);
        };
        if dev_revoked.is_some() {
            return Ok(DeviceLookup::RevokedCredential);
        }
        if acc_revoked.is_some() {
            return Ok(DeviceLookup::RevokedAccount);
        }
        let cred_id_touch = cred_id.clone();
        let _ = self.database.write(move |tx| {
            tx.execute(
                "UPDATE device_credentials SET last_used_at = ?1 WHERE id = ?2",
                params![now, cred_id_touch],
            )?;
            Ok(())
        });
        let permissions: Vec<DaemonPermission> =
            serde_json::from_str(&perms_json).unwrap_or_default();
        Ok(DeviceLookup::FoundActive(SessionAdmission {
            account_id,
            account_label: label,
            permissions,
            kind: AdmissionSessionKind::DeviceCredential {
                credential_id: cred_id,
            },
        }))
    }

    fn redeem_invitation(
        &self,
        token: &str,
        proven_device: Option<&WsHelloDevice>,
        client_type: &lyrel_protocol::envelope::WsClientType,
    ) -> AdmissionDecision {
        let token_hash = sha256_hex(token);
        let now_dt = Utc::now();
        let now_str = now_dt.to_rfc3339_opts(SecondsFormat::Millis, true);
        let client_type_str = serde_json::to_value(client_type)
            .ok()
            .and_then(|v| v.as_str().map(ToOwned::to_owned))
            .unwrap_or_else(|| "browser".to_owned());
        let device_owned = proven_device.cloned();
        let accepts = self.accepted_methods();

        let tx_res: Result<AdmissionDecision, DatabaseError> = self.database.write(move |tx| {
            struct InviteRow {
                inv_id: String,
                target_kind: String,
                target_account_id: Option<String>,
                target_label: Option<String>,
                target_perms_json: Option<String>,
                expires_at_str: String,
                consumed_at: Option<String>,
            }

            let row: Option<InviteRow> = tx
                .query_row(
                    "SELECT id, target_kind, target_account_id, target_label, target_permissions_json, expires_at, consumed_at
                     FROM pairing_invitations
                     WHERE token_hash = ?1",
                    [&token_hash],
                    |r| {
                        Ok(InviteRow {
                            inv_id: r.get(0)?,
                            target_kind: r.get(1)?,
                            target_account_id: r.get(2)?,
                            target_label: r.get(3)?,
                            target_perms_json: r.get(4)?,
                            expires_at_str: r.get(5)?,
                            consumed_at: r.get(6)?,
                        })
                    },
                )
                .optional()?;

            let Some(InviteRow {
                inv_id,
                target_kind,
                target_account_id,
                target_label,
                target_perms_json,
                expires_at_str,
                consumed_at,
            }) = row
            else {
                return Ok(AdmissionDecision::Rejected(HelloRejectionSpec {
                    reason: "invalid_invite".to_owned(),
                    accepts,
                    message: Some("Invitation is invalid".to_owned()),
                    action: None,
                }));
            };

            // Redeeming and cancelling both populate `consumed_at` and report `invite_used`.
            if consumed_at.is_some() {
                return Ok(AdmissionDecision::Rejected(HelloRejectionSpec {
                    reason: "invite_used".to_owned(),
                    accepts,
                    message: Some("Invitation was already used or cancelled".to_owned()),
                    action: None,
                }));
            }

            let expired = DateTime::parse_from_rfc3339(&expires_at_str)
                .map(|dt| dt.with_timezone(&Utc) <= now_dt)
                .unwrap_or(true);
            if expired {
                return Ok(AdmissionDecision::Rejected(HelloRejectionSpec {
                    reason: "invite_expired".to_owned(),
                    accepts,
                    message: Some("Invitation has expired".to_owned()),
                    action: None,
                }));
            }

            let (account_id, account_label, permissions) = if target_kind == "new_account" {
                let acc_id = format!("acc_{}", Uuid::new_v4().simple());
                let label = target_label.unwrap_or_else(|| "Paired Device".to_owned());
                let perms_json = target_perms_json.unwrap_or_else(|| "[]".to_owned());
                let perms: Vec<DaemonPermission> =
                    serde_json::from_str(&perms_json).unwrap_or_default();
                tx.execute(
                    "INSERT INTO accounts (id, label, permissions_json, created_at, service, metadata_json)
                     VALUES (?1, ?2, ?3, ?4, 0, '{}')",
                    params![acc_id, label, perms_json, now_str],
                )?;
                (acc_id, label, perms)
            } else {
                let Some(acc_id) = target_account_id else {
                    return Ok(AdmissionDecision::Rejected(HelloRejectionSpec {
                        reason: "invalid_invite".to_owned(),
                        accepts,
                        message: Some("Invitation target account missing".to_owned()),
                        action: None,
                    }));
                };
                let acc_row: Option<(String, String, Option<String>)> = tx
                    .query_row(
                        "SELECT label, permissions_json, revoked_at FROM accounts WHERE id = ?1",
                        [&acc_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .optional()?;
                let Some((label, perms_json, revoked_at)) = acc_row else {
                    return Ok(AdmissionDecision::Rejected(HelloRejectionSpec {
                        reason: "invalid_invite".to_owned(),
                        accepts,
                        message: Some("Invitation target account not found".to_owned()),
                        action: None,
                    }));
                };
                if revoked_at.is_some() {
                    return Ok(AdmissionDecision::Rejected(HelloRejectionSpec {
                        reason: "account_revoked".to_owned(),
                        accepts,
                        message: Some("Account revoked".to_owned()),
                        action: None,
                    }));
                }
                let perms: Vec<DaemonPermission> =
                    serde_json::from_str(&perms_json).unwrap_or_default();
                (acc_id, label, perms)
            };

            tx.execute(
                "UPDATE pairing_invitations SET consumed_at = ?1 WHERE id = ?2",
                params![now_str, inv_id],
            )?;

            let kind = if let Some(dev) = device_owned {
                let cred_id = format!("cred_{}", Uuid::new_v4().simple());
                let label = dev.label.unwrap_or_else(|| "Paired device".to_owned());
                tx.execute(
                    "INSERT INTO device_credentials (id, account_id, alg, public_key_b64, label, client_type, created_at, last_used_at, revoked_at)
                     VALUES (?1, ?2, 'ed25519', ?3, ?4, ?5, ?6, ?6, NULL)
                     ON CONFLICT(public_key_b64) DO UPDATE SET
                       account_id = excluded.account_id,
                       label = excluded.label,
                       client_type = excluded.client_type,
                       last_used_at = excluded.last_used_at,
                       revoked_at = NULL",
                    params![cred_id, account_id, dev.public_key_b64, label, client_type_str, now_str],
                )?;
                let resolved_cred_id: String = tx.query_row(
                    "SELECT id FROM device_credentials WHERE public_key_b64 = ?1",
                    [&dev.public_key_b64],
                    |r| r.get(0),
                )?;
                AdmissionSessionKind::DeviceCredential {
                    credential_id: resolved_cred_id,
                }
            } else {
                AdmissionSessionKind::OpenMode
            };

            Ok(AdmissionDecision::Admitted(SessionAdmission {
                account_id,
                account_label,
                permissions,
                kind,
            }))
        });

        match tx_res {
            Ok(decision) => decision,
            Err(err) => AdmissionDecision::Rejected(HelloRejectionSpec {
                reason: "invalid_invite".to_owned(),
                accepts: self.accepted_methods(),
                message: Some(err.to_string()),
                action: None,
            }),
        }
    }
}

enum DeviceLookup {
    NotFound,
    RevokedCredential,
    RevokedAccount,
    FoundActive(SessionAdmission),
}

/// Formats a `hello.rejected` envelope according to [`HelloRejectionMode`].
///
/// Mirrors Paseo `formatHelloRejectedFrame`:
/// - `Evolvable`: preserves `reason`, `accepts`, `message`, and `action`.
/// - `Legacy`: keeps only `{"password_required", "incorrect_password", "incompatible_protocol"}`;
///   downgrades any other reason to `"password_required"` if `accepts` includes `"password"`, else
///   `"incompatible_protocol"`. Strips `message` and `action`.
/// - `CloseOnly`: returns `None` when `!has_auth` (bare close code/reason only); otherwise emits
///   the legacy-downgraded frame.
pub fn format_hello_rejected_frame(
    mode: HelloRejectionMode,
    has_auth: bool,
    spec: &HelloRejectionSpec,
) -> Option<WsHelloRejectedMessage> {
    match mode {
        HelloRejectionMode::Evolvable => Some(WsHelloRejectedMessage {
            reason: spec.reason.clone(),
            accepts: Some(spec.accepts.clone()),
            message: spec.message.clone(),
            action: spec.action.clone(),
        }),
        HelloRejectionMode::CloseOnly if !has_auth => None,
        HelloRejectionMode::Legacy | HelloRejectionMode::CloseOnly => {
            let accepts_password = spec.accepts.iter().any(|a| a == "password");
            let legacy_reason = if LEGACY_HELLO_REJECTED_REASONS.contains(&spec.reason.as_str()) {
                spec.reason.clone()
            } else if accepts_password {
                "password_required".to_owned()
            } else {
                "incompatible_protocol".to_owned()
            };
            let legacy_accepts = if legacy_reason != "incompatible_protocol" && accepts_password {
                vec!["password".to_owned()]
            } else {
                Vec::new()
            };
            Some(WsHelloRejectedMessage {
                reason: legacy_reason,
                accepts: Some(legacy_accepts),
                message: None,
                action: None,
            })
        }
    }
}

/// Returns a concise RFC 6455 close reason string for a `hello.rejected` reason.
pub fn close_reason_for_hello_rejection(reason: &str) -> &'static str {
    match reason {
        "password_required" => "Password required",
        "incorrect_password" => "Incorrect password",
        "incompatible_protocol" => "Incompatible protocol version",
        "auth_required" => "Authentication required",
        "invalid_credential" => "Invalid credential",
        "credential_revoked" => "Device access revoked",
        "invalid_invite" => "Invalid invite",
        "invite_expired" => "Invite expired",
        "invite_used" => "Invite already used",
        "account_revoked" => "Account revoked",
        _ => "Connection refused",
    }
}

fn load_host_password_file(home: &Path) -> PasswordState {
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

fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}
