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
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::atomic_fs::{AtomicFsError, read_file_with_retry, write_file_atomic};
use crate::authorization::ALL_DAEMON_PERMISSIONS;
use crate::database::{DaemonDatabase, DatabaseError};
use crate::password_limiter::{
    PasswordAttemptLimiter, PasswordHashError, PasswordVerifyOutcome, hash_password_blocking,
    verify_password_blocking,
};
use crate::plugins::hooks::PluginHookDispatcher;
use crate::revocation::{RevocationBus, RevocationEvent};
use lyrel_plugin_sdk::hooks::PluginHookName;
use serde_json::json;

fn transport_label(transport: AccessTransport) -> &'static str {
    match transport {
        AccessTransport::Direct => "direct",
        AccessTransport::Relay => "relay",
    }
}

const DAEMON_KEYPAIR_FILE: &str = "daemon-keypair.json";
const HOST_PASSWORD_FILE: &str = "host-password.json";
const AVATARS_DIR: &str = "accounts/avatars";
const MAX_AVATAR_BYTES: usize = 512 * 1024;
const MAX_AVATAR_BASE64_LEN: usize = 720_000;
const MAX_AVATAR_DIMENSION: u32 = 1024;
const DEFAULT_CHANGE_BUS_CAPACITY: usize = 256;
const LEGACY_HELLO_REJECTED_REASONS: [&str; 3] = [
    "password_required",
    "incorrect_password",
    "incompatible_protocol",
];

/// Reserved principal prefix assigned exclusively to running server-side plugin subprocesses.
pub const PLUGIN_SERVICE_ACCOUNT_PREFIX: &str = "plugin:";

/// Returns `true` when `principal_id` uses the reserved `plugin:<id>` service-account namespace.
pub fn is_reserved_plugin_principal(principal_id: &str) -> bool {
    principal_id.starts_with(PLUGIN_SERVICE_ACCOUNT_PREFIX)
}

/// Formats the reserved service account identity for `plugin_id` (`plugin:<id>`).
pub fn plugin_service_account(plugin_id: &str) -> String {
    format!("{PLUGIN_SERVICE_ACCOUNT_PREFIX}{plugin_id}")
}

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
    pub fn as_str(self) -> &'static str {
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

/// Wire-ready snapshot of `access_policy` including `updatedAt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessPolicyInfo {
    /// `open` or `protected`.
    pub mode: AccessMode,
    /// One-way latch: once enabled, relay connections always require auth even in `open` mode.
    pub relay_requires_auth: bool,
    /// RFC 3339 timestamp of the last policy update.
    pub updated_at: String,
}

/// Enrolled Ed25519 device credential summary matching Paseo `AccessCredentialSummary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialSummary {
    /// Credential ID (`cred_...`).
    pub id: String,
    /// Owning account ID.
    pub account_id: String,
    /// Signing algorithm (`"ed25519"`).
    pub alg: String,
    /// Standard base64-encoded public key.
    pub public_key_b64: String,
    /// Device display label.
    pub label: String,
    /// Client type string (e.g. `"browser"`, `"mobile"`, `"cli"`).
    pub client_type: String,
    /// Creation timestamp.
    pub created_at: String,
    /// Last authentication timestamp.
    pub last_used_at: String,
    /// Optional revocation timestamp.
    pub revoked_at: Option<String>,
}

/// Account directory entry matching Paseo `AccessAccountEntry`.
///
/// Non-managers receive redacted entries without `permissions`, `metadata`, or `createdAt`,
/// and with `credentials` only for their own account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountEntry {
    /// Account identifier.
    pub id: String,
    /// Whether this represents a service account.
    pub service: bool,
    /// Display label.
    pub label: String,
    /// Optional custom avatar revision token (`custom:<sha256>`).
    pub avatar_revision: Option<String>,
    /// Explicit additive grants (only exposed to `access.manage` callers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<DaemonPermission>>,
    /// Free-form metadata map (only exposed to `access.manage` callers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Map<String, Value>>,
    /// Creation timestamp (only exposed to `access.manage` callers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// Enrolled device credentials (managers see all; callers see their own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credentials: Option<Vec<CredentialSummary>>,
}

/// Persisted pairing invitation summary matching Paseo `AccessInvitationSummary`.
///
/// Never includes the plaintext token or its SHA-256 hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvitationSummary {
    /// Invitation row ID.
    pub id: String,
    /// `"existing_account"` or `"new_account"`.
    pub target_kind: String,
    /// Target account ID when `targetKind == "existing_account"`.
    pub target_account_id: Option<String>,
    /// Display label when `targetKind == "new_account"`.
    pub target_label: Option<String>,
    /// Explicit additive permissions when `targetKind == "new_account"`.
    pub target_permissions: Option<Vec<DaemonPermission>>,
    /// Expiration timestamp.
    pub expires_at: String,
    /// Issuing account ID.
    pub created_by_account_id: String,
    /// Creation timestamp.
    pub created_at: String,
}

/// Snapshot returned by `access.accounts.list` and `access.accounts.changed`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountsListSnapshot {
    /// Active (non-revoked) accounts visible to the caller.
    pub accounts: Vec<AccountEntry>,
    /// Active invitations (only included for `access.manage` callers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invitations: Option<Vec<InvitationSummary>>,
}

/// Avatar binary payload returned by `access.account.avatar.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvatarPayload {
    /// Canonical base64-encoded image bytes.
    pub data: String,
    /// Sniffed MIME type (`image/png`, `image/jpeg`, `image/gif`, `image/webp`).
    pub mime_type: String,
}

/// Result of reading an account's avatar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvatarSnapshot {
    /// Target account ID.
    pub account_id: String,
    /// Current avatar revision token, if set.
    pub avatar_revision: Option<String>,
    /// Current avatar payload, if set.
    pub avatar: Option<AvatarPayload>,
}

/// Input for `access.account.upsert_external`.
#[derive(Debug, Clone)]
pub struct UpsertExternalAccountInput {
    /// External provider identifier.
    pub provider: String,
    /// External subject identifier.
    pub subject: String,
    /// Display label.
    pub label: String,
    /// Whether this represents a service account.
    pub service: bool,
    /// Explicit additive permissions.
    pub permissions: Vec<DaemonPermission>,
    /// Optional metadata map.
    pub metadata: Option<Map<String, Value>>,
    /// Whether a previously revoked account may be reactivated.
    pub allow_reactivate: bool,
}

/// Optional session scope applied via `access.session.set_scope`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionScope {
    /// Optional allowed project IDs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_ids: Option<Vec<String>>,
    /// Optional allowed workspace IDs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_ids: Option<Vec<String>>,
    /// Optional allowed path prefixes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_prefixes: Option<Vec<String>>,
}

/// Live access directory change notification emitted on account/credential/invitation updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessChangeEvent {
    /// Account directory or invitation snapshot changed; observers should re-query and emit.
    AccountsChanged,
}

/// Result of applying a policy update via [`AccessService::set_policy_with_info`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedPolicyUpdate {
    /// Previous policy snapshot.
    pub previous: AccessPolicyInfo,
    /// New policy snapshot.
    pub current: AccessPolicyInfo,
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

    /// Returns `true` only for the default placeholder [`NoopSignInPluginHook`].
    fn is_noop(&self) -> bool {
        false
    }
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

    fn is_noop(&self) -> bool {
        true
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
    /// Recoverable domain validation or permission error carrying a stable wire code.
    #[error("{message}")]
    Coded {
        /// Stable wire error code.
        code: &'static str,
        /// Human-readable error message.
        message: String,
    },
}

impl AccessError {
    /// Creates a coded access error.
    pub fn coded(code: &'static str, message: impl Into<String>) -> Self {
        Self::Coded {
            code,
            message: message.into(),
        }
    }

    /// Stable wire error code matching Paseo `AccessError` conventions.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Database(_) | Self::Sqlite(_) => "database_error",
            Self::Atomic(_) => "io_error",
            Self::Json(_) => "invalid_message",
            Self::PasswordHash(_) => "password_error",
            Self::Entropy(_) => "internal_error",
            Self::SelfLockoutPrevented(_) => "self_lockout_prevented",
            Self::NotFound(_) => "not_found",
            Self::Coded { code, .. } => code,
        }
    }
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

/// Client metadata captured at admission time for `daemon.clients.list.response`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionClientMetadata {
    /// Client identifier declared in `hello.clientId`.
    pub client_id: String,
    /// Client type (`"mobile"`, `"browser"`, `"cli"`, `"mcp"`, `"hub"`).
    pub client_type: String,
    /// Optional client display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional client platform (`"macos"`, `"windows"`, `"linux"`, `"ios"`, `"android"`, `"web"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// Optional application kind (`"desktop"`, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_kind: Option<String>,
    /// Optional app version string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    /// Optional OS name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_name: Option<String>,
    /// Optional device model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_model: Option<String>,
    /// Optional browser name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_name: Option<String>,
    /// Remote peer IP address, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_ip: Option<String>,
    /// Classified transport (`"local"`, `"direct"`, `"tailscale"`, `"relay"`).
    pub transport: String,
    /// Auth method label (`"open"`, `"password"`, `"device"`, `"invite"`, `"plugin"`, `"local"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<String>,
    /// ISO-8601 connection timestamp.
    pub connected_at: String,
    /// Permissions granted to this session.
    #[serde(default)]
    pub permissions: Vec<DaemonPermission>,
    /// Optional internal flag (excluded when `includeInternal` is false).
    #[serde(default)]
    pub internal: bool,
    /// Parent link session ID for routed sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_session_id: Option<String>,
}

/// Wire summary entry emitted by `daemon.clients.list.response` and `daemon.clients.changed`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonSessionSummary {
    /// Public session identifier (e.g. `"sess_1"`).
    pub session_id: String,
    /// Client identifier.
    pub client_id: String,
    /// Client type.
    pub client_type: String,
    /// Account identifier.
    pub account_id: String,
    /// Optional device credential ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    /// Display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Platform label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// App kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_kind: Option<String>,
    /// App version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    /// OS name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_name: Option<String>,
    /// Device model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_model: Option<String>,
    /// Browser name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_name: Option<String>,
    /// Transport label (`"local"`, `"direct"`, `"tailscale"`, `"relay"`).
    pub transport: String,
    /// Remote peer IP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_ip: Option<String>,
    /// Auth method label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<String>,
    /// ISO-8601 connected timestamp.
    pub connected_at: String,
    /// Permissions granted.
    pub permissions: Vec<DaemonPermission>,
    /// Parent link session ID if routed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_session_id: Option<String>,
    /// Connection state (`"online"`).
    pub state: String,
}

/// Active session handle registered so evictions and revocations can immediately close live sessions.
#[derive(Debug, Clone)]
pub struct ActiveSessionToken {
    /// Numeric session identifier.
    pub session_id: u64,
    /// Public string session identifier (`sess_<n>`).
    pub public_session_id: String,
    /// Account / principal identifier that owns this session.
    pub account_id: String,
    /// Transport used when this session was admitted.
    pub transport: AccessTransport,
    /// `true` when this session is a multiplexed virtual session riding over a parent link.
    pub is_routed: bool,
    /// Admission mechanism used by this session.
    pub kind: AdmissionSessionKind,
    /// Optional mutable session scope applied via `access.session.set_scope`.
    pub scope: Arc<Mutex<Option<SessionScope>>>,
    /// Optional client metadata attached after admission.
    pub metadata: Arc<Mutex<Option<SessionClientMetadata>>>,
    /// Cancelled immediately when evicted (e.g. account/credential revoked or password changed).
    pub cancel: CancellationToken,
}

impl ActiveSessionToken {
    /// Returns the credential ID if this session was admitted with a device credential.
    pub fn credential_id(&self) -> Option<&str> {
        match &self.kind {
            AdmissionSessionKind::DeviceCredential { credential_id } => {
                Some(credential_id.as_str())
            }
            _ => None,
        }
    }

    /// Returns `true` when this session was admitted solely by host password.
    pub fn is_password_only(&self) -> bool {
        matches!(self.kind, AdmissionSessionKind::PasswordOnly)
    }

    /// Returns `true` when this session is an unprotected relay connection.
    pub fn is_unprotected_relay(&self) -> bool {
        self.transport == AccessTransport::Relay
            && matches!(self.kind, AdmissionSessionKind::OpenMode)
    }

    /// Reads a snapshot of the session's current scope.
    pub fn current_scope(&self) -> Option<SessionScope> {
        self.scope.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Registry tracking live sessions for immediate revocation/eviction.
pub struct ActiveSessionRegistry {
    next_id: AtomicU64,
    sessions: Mutex<HashMap<u64, ActiveSessionToken>>,
    changes_tx: broadcast::Sender<()>,
}

impl Default for ActiveSessionRegistry {
    fn default() -> Self {
        let (changes_tx, _) = broadcast::channel(64);
        Self {
            next_id: AtomicU64::new(0),
            sessions: Mutex::new(HashMap::new()),
            changes_tx,
        }
    }
}

impl ActiveSessionRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Subscribes to live session list changes (`daemon.clients.changed`).
    pub fn subscribe_changes(&self) -> broadcast::Receiver<()> {
        self.changes_tx.subscribe()
    }

    fn notify_changed(&self) {
        let _ = self.changes_tx.send(());
    }

    /// Attaches client metadata to a registered session and notifies observers.
    pub fn set_client_metadata(&self, session_id: u64, meta: SessionClientMetadata) {
        let slot = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(&session_id).map(|s| Arc::clone(&s.metadata))
        };
        if let Some(slot) = slot {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(meta);
            self.notify_changed();
        }
    }

    /// Lists currently active sessions as [`DaemonSessionSummary`] entries.
    pub fn list_sessions(&self, include_internal: bool) -> Vec<DaemonSessionSummary> {
        let snapshot: Vec<ActiveSessionToken> = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard.values().cloned().collect()
        };
        let mut out = Vec::with_capacity(snapshot.len());
        for tok in snapshot {
            let meta = tok
                .metadata
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let Some(m) = meta else {
                continue;
            };
            if m.internal && !include_internal {
                continue;
            }
            out.push(DaemonSessionSummary {
                session_id: tok.public_session_id.clone(),
                client_id: m.client_id,
                client_type: m.client_type,
                account_id: tok.account_id.clone(),
                credential_id: tok.credential_id().map(ToOwned::to_owned),
                name: m.name,
                platform: m.platform,
                app_kind: m.app_kind,
                app_version: m.app_version,
                os_name: m.os_name,
                device_model: m.device_model,
                browser_name: m.browser_name,
                transport: m.transport,
                remote_ip: m.remote_ip,
                auth_method: m.auth_method,
                connected_at: m.connected_at,
                permissions: m.permissions,
                via_session_id: m.via_session_id,
                state: "online".to_owned(),
            });
        }
        out.sort_by(|a, b| a.connected_at.cmp(&b.connected_at).then_with(|| a.session_id.cmp(&b.session_id)));
        out
    }

    /// Registers a newly admitted session and returns its eviction handle.
    pub fn register(&self, kind: AdmissionSessionKind) -> ActiveSessionToken {
        self.register_session("owner".to_owned(), kind, AccessTransport::Direct)
    }

    /// Registers a newly admitted physical session with full principal and transport identity.
    pub fn register_session(
        &self,
        account_id: String,
        kind: AdmissionSessionKind,
        transport: AccessTransport,
    ) -> ActiveSessionToken {
        self.register_session_inner(account_id, kind, transport, false)
    }

    /// Registers a multiplexed virtual routed session riding over a parent physical link.
    pub fn register_routed_session(
        &self,
        account_id: String,
        kind: AdmissionSessionKind,
        transport: AccessTransport,
    ) -> ActiveSessionToken {
        self.register_session_inner(account_id, kind, transport, true)
    }

    fn register_session_inner(
        &self,
        account_id: String,
        kind: AdmissionSessionKind,
        transport: AccessTransport,
        is_routed: bool,
    ) -> ActiveSessionToken {
        let session_id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let token = ActiveSessionToken {
            session_id,
            public_session_id: format!("sess_{session_id}"),
            account_id,
            transport,
            is_routed,
            kind,
            scope: Arc::new(Mutex::new(None)),
            metadata: Arc::new(Mutex::new(None)),
            cancel: CancellationToken::new(),
        };
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(session_id, token.clone());
        drop(guard);
        self.notify_changed();
        token
    }

    /// Removes a closed session from the registry.
    pub fn unregister(&self, session_id: u64) {
        let removed = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&session_id).is_some()
        };
        if removed {
            self.notify_changed();
        }
    }

    /// Immediately cancels and removes every `PasswordOnly` session.
    pub fn evict_password_only(&self) -> usize {
        self.evict_matching(|s| s.is_password_only())
    }

    /// Immediately cancels and removes every session matching `session_id` (e.g. `"sess_1"`).
    pub fn evict_by_session_id(&self, session_id: &str) -> usize {
        self.evict_matching(|s| s.public_session_id == session_id)
    }

    /// Immediately cancels and removes every session owned by `account_id`.
    pub fn evict_by_account(&self, account_id: &str) -> usize {
        self.evict_matching(|s| s.account_id == account_id)
    }

    /// Immediately cancels and removes every session authenticated via `credential_id`.
    pub fn evict_by_credential(&self, credential_id: &str) -> usize {
        self.evict_matching(|s| s.credential_id() == Some(credential_id))
    }

    /// Immediately cancels and removes every unprotected `OpenMode` session over `Relay`.
    pub fn evict_unprotected_relay(&self) -> usize {
        self.evict_matching(|s| s.is_unprotected_relay())
    }

    fn evict_matching(&self, predicate: impl Fn(&ActiveSessionToken) -> bool) -> usize {
        let evicted: Vec<ActiveSessionToken> = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let ids: Vec<u64> = guard
                .iter()
                .filter(|(_, s)| predicate(s))
                .map(|(id, _)| *id)
                .collect();
            ids.into_iter().filter_map(|id| guard.remove(&id)).collect()
        };
        let count = evicted.len();
        for s in evicted {
            s.cancel.cancel();
        }
        if count > 0 {
            self.notify_changed();
        }
        count
    }

    /// Applies or clears `scope` on a live session. Returns `true` if the session was found.
    pub fn set_session_scope(&self, session_id: &str, scope: Option<SessionScope>) -> bool {
        let slot = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .values()
                .find(|s| s.public_session_id == session_id)
                .map(|s| Arc::clone(&s.scope))
        };
        let Some(slot) = slot else {
            return false;
        };
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = scope;
        true
    }

    /// Returns the account ID owning `session_id`, if currently active.
    pub fn session_account_id(&self, session_id: &str) -> Option<String> {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .values()
            .find(|s| s.public_session_id == session_id)
            .map(|s| s.account_id.clone())
    }

    /// Returns the current scope of `session_id`, if active and scoped.
    pub fn get_session_scope(&self, session_id: &str) -> Option<SessionScope> {
        let slot = {
            let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .values()
                .find(|s| s.public_session_id == session_id)
                .map(|s| Arc::clone(&s.scope))
        }?;
        slot.lock().unwrap_or_else(|e| e.into_inner()).clone()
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
        if count > 0 {
            self.notify_changed();
        }
        count
    }

    /// Current active session count.
    pub fn len(&self) -> usize {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.len()
    }

    /// Counts active sessions matching a specific transport kind.
    pub fn count_by_transport(&self, transport: AccessTransport) -> usize {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.values().filter(|s| s.transport == transport).count()
    }

    /// Counts active non-routed physical sessions matching a specific transport kind.
    pub fn count_physical_by_transport(&self, transport: AccessTransport) -> usize {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .values()
            .filter(|s| !s.is_routed && s.transport == transport)
            .count()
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
    sign_in_plugin: std::sync::RwLock<Arc<dyn SignInPluginHook>>,
    change_tx: broadcast::Sender<AccessChangeEvent>,
    revocation_bus: Mutex<Option<Arc<RevocationBus>>>,
    plugin_hooks: std::sync::RwLock<Option<Arc<PluginHookDispatcher>>>,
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
        let (change_tx, _rx) = broadcast::channel(DEFAULT_CHANGE_BUS_CAPACITY);
        Self {
            database,
            home,
            server_id,
            keypair,
            password_state: Mutex::new(initial_pw),
            password_limiter,
            sign_in_plugin: std::sync::RwLock::new(sign_in_plugin),
            change_tx,
            revocation_bus: Mutex::new(None),
            plugin_hooks: std::sync::RwLock::new(None),
        }
    }

    /// Attaches the plugin lifecycle hook dispatcher for `access.*` hooks.
    pub fn set_plugin_hooks(&self, hooks: Arc<PluginHookDispatcher>) {
        *self.plugin_hooks.write().unwrap_or_else(|e| e.into_inner()) = Some(hooks);
    }

    fn plugin_hooks(&self) -> Option<Arc<PluginHookDispatcher>> {
        self.plugin_hooks
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Attaches a shared [`RevocationBus`] so password changes also publish revocation events.
    pub fn attach_revocation_bus(&self, bus: Arc<RevocationBus>) {
        *self
            .revocation_bus
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(bus);
    }

    /// Replaces the Step ② [`SignInPluginHook`] only when it is still [`NoopSignInPluginHook`].
    ///
    /// Preserves custom hooks injected directly into [`Self::new`] (e.g. unit/security tests).
    pub fn install_default_sign_in_plugin_hook(&self, hook: Arc<dyn SignInPluginHook>) -> bool {
        let mut guard = self
            .sign_in_plugin
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if guard.is_noop() {
            *guard = hook;
            true
        } else {
            false
        }
    }

    /// Subscribes to live access directory change notifications.
    pub fn subscribe_changes(&self) -> broadcast::Receiver<AccessChangeEvent> {
        self.change_tx.subscribe()
    }

    fn emit_accounts_changed(&self) {
        let _ = self.change_tx.send(AccessChangeEvent::AccountsChanged);
    }

    /// Returns the daemon's server ID bound into Ed25519 challenge transcripts.
    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    /// Returns the daemon's base64-encoded Ed25519 public key.
    pub fn daemon_public_key_b64(&self) -> &str {
        self.keypair.public_key_b64()
    }

    /// Returns a copy of the daemon's Ed25519 seed bytes for outbound host-link auth proofs.
    pub(crate) fn daemon_key_seed(&self) -> [u8; 32] {
        *self.keypair.seed()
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
        let decision = self
            .admit_network_hello_inner(hello, transport, proven_device)
            .await;
        let hooks = self.plugin_hooks();
        match decision {
            AdmissionDecision::Admitted(admission) => {
                if let Some(ref h) = hooks {
                    let check = h
                        .run_blocking(
                            PluginHookName::AccessAdmitBefore,
                            json!({
                                "accountId": admission.account_id,
                                "accountLabel": admission.account_label,
                                "clientId": hello.client_id,
                                "transport": transport_label(transport),
                            }),
                            None,
                        )
                        .await;
                    if let Err(err) = check {
                        let spec = HelloRejectionSpec {
                            reason: err.code.clone(),
                            accepts: self.accepted_methods(),
                            message: Some(err.message.clone()),
                            action: None,
                        };
                        h.emit_fire_and_forget(
                            PluginHookName::AccessDeniedAfter,
                            json!({
                                "clientId": hello.client_id,
                                "accountId": admission.account_id,
                                "reason": err.code,
                                "message": err.message,
                                "transport": transport_label(transport),
                            }),
                        );
                        return AdmissionDecision::Rejected(spec);
                    }
                    h.emit_fire_and_forget(
                        PluginHookName::AccessAdmitAfter,
                        json!({
                            "accountId": admission.account_id,
                            "accountLabel": admission.account_label,
                            "clientId": hello.client_id,
                            "transport": transport_label(transport),
                        }),
                    );
                }
                AdmissionDecision::Admitted(admission)
            }
            AdmissionDecision::Rejected(spec) => {
                if let Some(ref h) = hooks {
                    h.emit_fire_and_forget(
                        PluginHookName::AccessDeniedAfter,
                        json!({
                            "clientId": hello.client_id,
                            "reason": spec.reason,
                            "message": spec.message,
                            "transport": transport_label(transport),
                        }),
                    );
                }
                AdmissionDecision::Rejected(spec)
            }
            AdmissionDecision::Throttled => AdmissionDecision::Throttled,
        }
    }

    async fn admit_network_hello_inner(
        &self,
        hello: &WsHelloMessage,
        transport: AccessTransport,
        proven_device: Option<&WsHelloDevice>,
    ) -> AdmissionDecision {
        // Hard-reject external clients attempting to claim the reserved `plugin:<id>` namespace.
        if is_reserved_plugin_principal(&hello.client_id)
            || matches!(
                &hello.auth,
                Some(WsHelloAuth::LocalCredential { token })
                    if is_reserved_plugin_principal(token)
            )
        {
            return AdmissionDecision::Rejected(HelloRejectionSpec {
                reason: "reserved_identity".to_owned(),
                accepts: self.accepted_methods(),
                message: Some(
                    "The 'plugin:<id>' service account identity is reserved for internal plugin subprocesses"
                        .to_owned(),
                ),
                action: None,
            });
        }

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
        let sign_in_plugin = self
            .sign_in_plugin
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match sign_in_plugin.authenticate(hello, transport).await {
            SignInPluginOutcome::Allow {
                account_id,
                label,
                permissions,
            } => {
                if is_reserved_plugin_principal(&account_id) {
                    return AdmissionDecision::Rejected(HelloRejectionSpec {
                        reason: "reserved_identity".to_owned(),
                        accepts: self.accepted_methods(),
                        message: Some(
                            "Sign-in plugins may not impersonate reserved 'plugin:<id>' accounts"
                                .to_owned(),
                        ),
                        action: None,
                    });
                }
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
                    if is_reserved_plugin_principal(&admission.account_id) {
                        return AdmissionDecision::Rejected(HelloRejectionSpec {
                            reason: "reserved_identity".to_owned(),
                            accepts: self.accepted_methods(),
                            message: Some(
                                "Reserved 'plugin:<id>' identity cannot authenticate over network WS"
                                    .to_owned(),
                            ),
                            action: None,
                        });
                    }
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
        if let Some(hooks) = self.plugin_hooks() {
            hooks.emit_fire_and_forget(
                PluginHookName::AccessPolicyChangeAfter,
                json!({
                    "mode": next.mode.as_str(),
                    "relayRequiresAuth": next.relay_requires_auth,
                }),
            );
        }
        Ok(next)
    }

    /// Reads the current `access_policy` row including `updatedAt`.
    pub fn get_policy_info(&self) -> Result<AccessPolicyInfo, AccessError> {
        let row = self.database.read(|conn| {
            conn.query_row(
                "SELECT mode, relay_requires_auth, updated_at FROM access_policy WHERE id = 1",
                [],
                |r| {
                    let mode: String = r.get(0)?;
                    let relay: i64 = r.get(1)?;
                    let updated_at: String = r.get(2)?;
                    let parsed_mode = AccessMode::from_db(&mode);
                    Ok(AccessPolicyInfo {
                        mode: parsed_mode,
                        relay_requires_auth: relay != 0 || parsed_mode == AccessMode::Protected,
                        updated_at,
                    })
                },
            )
            .map_err(DatabaseError::Sqlite)
        })?;
        Ok(row)
    }

    /// Updates `access_policy` (enforcing the one-way `relay_requires_auth` latch) and returns
    /// both previous and new snapshots.
    pub fn set_policy_with_info(
        &self,
        mode: Option<AccessMode>,
        relay_requires_auth: Option<bool>,
    ) -> Result<AppliedPolicyUpdate, AccessError> {
        let now = now_iso();
        let applied = self.database.write(move |tx| {
            let (prev_mode_s, prev_relay_i, prev_updated): (String, i64, String) = tx.query_row(
                "SELECT mode, relay_requires_auth, updated_at FROM access_policy WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let prev_mode = AccessMode::from_db(&prev_mode_s);
            let previous = AccessPolicyInfo {
                mode: prev_mode,
                relay_requires_auth: prev_relay_i != 0 || prev_mode == AccessMode::Protected,
                updated_at: prev_updated,
            };
            let next_mode = mode.unwrap_or(prev_mode);
            let next_relay = previous.relay_requires_auth
                || next_mode == AccessMode::Protected
                || relay_requires_auth == Some(true);
            tx.execute(
                "UPDATE access_policy SET mode = ?1, relay_requires_auth = ?2, updated_at = ?3 WHERE id = 1",
                params![next_mode.as_str(), i64::from(next_relay), now],
            )?;
            Ok(AppliedPolicyUpdate {
                previous,
                current: AccessPolicyInfo {
                    mode: next_mode,
                    relay_requires_auth: next_relay,
                    updated_at: now,
                },
            })
        })?;
        if let Some(hooks) = self.plugin_hooks() {
            hooks.emit_fire_and_forget(
                PluginHookName::AccessPolicyChangeAfter,
                json!({
                    "previousMode": applied.previous.mode.as_str(),
                    "mode": applied.current.mode.as_str(),
                    "relayRequiresAuth": applied.current.relay_requires_auth,
                }),
            );
        }
        Ok(applied)
    }

    /// Returns a full manager-visible account entry, or `None` if not found / revoked.
    pub fn get_account_entry(&self, account_id: &str) -> Result<Option<AccountEntry>, AccessError> {
        let id = account_id.to_owned();
        let entry = self.database.read(|conn| {
            let row: Option<AccountRowData> = conn
                .query_row(
                    "SELECT id, service, label, avatar_revision, permissions_json, metadata_json, created_at, revoked_at
                     FROM accounts WHERE id = ?1",
                    [&id],
                    read_account_row,
                )
                .optional()
                .map_err(DatabaseError::Sqlite)?;
            let Some(row) = row else {
                return Ok(None);
            };
            if row.revoked_at.is_some() {
                return Ok(None);
            }
            let creds = query_credentials_for_account(conn, &row.id)?;
            Ok(Some(row.into_manager_entry(creds)))
        })?;
        Ok(entry)
    }

    /// Lists active accounts and (for `access.manage` callers) active invitations.
    pub fn list_accounts(
        &self,
        caller_account_id: &str,
        can_manage: bool,
    ) -> Result<AccountsListSnapshot, AccessError> {
        let caller_id = caller_account_id.to_owned();
        let now_dt = Utc::now();
        let snapshot = self.database.read(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, service, label, avatar_revision, permissions_json, metadata_json, created_at, revoked_at
                     FROM accounts WHERE revoked_at IS NULL ORDER BY created_at ASC, id ASC",
                )
                .map_err(DatabaseError::Sqlite)?;
            let rows = stmt
                .query_map([], read_account_row)
                .map_err(DatabaseError::Sqlite)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(DatabaseError::Sqlite)?;

            let mut accounts = Vec::with_capacity(rows.len());
            for row in rows {
                if can_manage {
                    let creds = query_credentials_for_account(conn, &row.id)?;
                    accounts.push(row.into_manager_entry(creds));
                } else {
                    let creds = if row.id == caller_id {
                        Some(query_credentials_for_account(conn, &row.id)?)
                    } else {
                        None
                    };
                    accounts.push(row.into_public_entry(creds));
                }
            }

            let invitations = if can_manage {
                Some(query_active_invitations(conn, now_dt)?)
            } else {
                None
            };

            Ok(AccountsListSnapshot {
                accounts,
                invitations,
            })
        })?;
        Ok(snapshot)
    }

    /// Lists all active (unconsumed, non-expired) pairing invitations without secret tokens.
    pub fn list_invitations(&self) -> Result<Vec<InvitationSummary>, AccessError> {
        let now_dt = Utc::now();
        let list = self
            .database
            .read(|conn| query_active_invitations(conn, now_dt))?;
        Ok(list)
    }

    /// Updates an active account's display label, explicit additive permissions, and/or metadata patch.
    pub fn update_account(
        &self,
        account_id: &str,
        label: Option<&str>,
        permissions: Option<&[DaemonPermission]>,
        metadata_patch: Option<&Map<String, Value>>,
    ) -> Result<AccountEntry, AccessError> {
        let id = account_id.to_owned();
        let label_owned = match label {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.len() > 128 {
                    return Err(AccessError::coded(
                        "invalid_account",
                        "Account label must be between 1 and 128 characters",
                    ));
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };
        let perms_owned = match permissions {
            Some(list) => {
                if list.is_empty() {
                    return Err(AccessError::coded(
                        "invalid_permissions",
                        "Permissions list must not be empty",
                    ));
                }
                let dedup = dedup_permissions(list);
                if id == "owner" && dedup.len() < ALL_DAEMON_PERMISSIONS.len() {
                    return Err(AccessError::coded(
                        "permission_denied",
                        "Built-in owner account permissions cannot be reduced",
                    ));
                }
                Some(dedup)
            }
            None => None,
        };
        let patch_owned = metadata_patch.cloned();

        let updated = self.database.write(move |tx| {
            let row: Option<AccountRowData> = tx
                .query_row(
                    "SELECT id, service, label, avatar_revision, permissions_json, metadata_json, created_at, revoked_at
                     FROM accounts WHERE id = ?1",
                    [&id],
                    read_account_row,
                )
                .optional()?;
            let Some(row) = row else {
                return Err(DatabaseError::Open(format!("NOT_FOUND:account {id}")));
            };
            if row.revoked_at.is_some() {
                return Err(DatabaseError::Open("REVOKED:Account is revoked".to_owned()));
            }
            let next_label = label_owned.unwrap_or(row.label);
            let next_perms_json = match perms_owned {
                Some(ref perms) => {
                    serde_json::to_string(perms).map_err(|e| DatabaseError::Open(e.to_string()))?
                }
                None => row.permissions_json,
            };
            let mut metadata: Map<String, Value> =
                serde_json::from_str(&row.metadata_json).unwrap_or_default();
            if let Some(patch) = patch_owned {
                for (k, v) in patch {
                    if v.is_null() {
                        metadata.remove(&k);
                    } else {
                        metadata.insert(k, v);
                    }
                }
            }
            let next_meta_json =
                serde_json::to_string(&metadata).map_err(|e| DatabaseError::Open(e.to_string()))?;
            tx.execute(
                "UPDATE accounts SET label = ?1, permissions_json = ?2, metadata_json = ?3 WHERE id = ?4",
                params![next_label, next_perms_json, next_meta_json, id],
            )?;
            let updated_row = AccountRowData {
                label: next_label,
                permissions_json: next_perms_json,
                metadata_json: next_meta_json,
                ..row
            };
            let creds = query_credentials_for_account(tx, &id)?;
            Ok(updated_row.into_manager_entry(creds))
        });

        match updated {
            Ok(entry) => {
                self.emit_accounts_changed();
                if let Some(hooks) = self.plugin_hooks() {
                    hooks.emit_fire_and_forget(
                        PluginHookName::AccessAccountChangeAfter,
                        json!({
                            "action": "updated",
                            "accountId": entry.id,
                            "label": entry.label,
                        }),
                    );
                }
                Ok(entry)
            }
            Err(DatabaseError::Open(msg)) if msg.starts_with("NOT_FOUND:") => {
                Err(AccessError::NotFound(msg["NOT_FOUND:".len()..].to_owned()))
            }
            Err(DatabaseError::Open(msg)) if msg.starts_with("REVOKED:") => Err(
                AccessError::coded("account_revoked", msg["REVOKED:".len()..].to_owned()),
            ),
            Err(e) => Err(AccessError::Database(e)),
        }
    }

    /// Creates or updates an external identity-backed account.
    pub fn upsert_external_account(
        &self,
        input: UpsertExternalAccountInput,
    ) -> Result<AccountEntry, AccessError> {
        let provider = input.provider.trim();
        let subject = input.subject.trim();
        let label = input.label.trim();
        if provider.is_empty() || provider.len() > 128 {
            return Err(AccessError::coded(
                "invalid_account",
                "provider must be between 1 and 128 characters",
            ));
        }
        if subject.is_empty() || subject.len() > 256 {
            return Err(AccessError::coded(
                "invalid_account",
                "subject must be between 1 and 256 characters",
            ));
        }
        if label.is_empty() || label.len() > 128 {
            return Err(AccessError::coded(
                "invalid_account",
                "label must be between 1 and 128 characters",
            ));
        }
        if input.permissions.is_empty() {
            return Err(AccessError::coded(
                "invalid_permissions",
                "permissions must not be empty",
            ));
        }
        let perms = dedup_permissions(&input.permissions);
        let perms_json = serde_json::to_string(&perms)?;
        let provider_owned = provider.to_owned();
        let subject_owned = subject.to_owned();
        let label_owned = label.to_owned();
        let service_flag = i64::from(input.service);
        let metadata_patch = input.metadata;
        let allow_reactivate = input.allow_reactivate;
        let now = now_iso();

        let result = self.database.write(move |tx| {
            let existing: Option<AccountRowData> = tx
                .query_row(
                    "SELECT id, service, label, avatar_revision, permissions_json, metadata_json, created_at, revoked_at
                     FROM accounts WHERE external_provider = ?1 AND external_subject = ?2",
                    params![provider_owned, subject_owned],
                    read_account_row,
                )
                .optional()?;

            if let Some(row) = existing {
                if row.revoked_at.is_some() && !allow_reactivate {
                    return Err(DatabaseError::Open(
                        "REVOKED:External account is revoked".to_owned(),
                    ));
                }
                let mut metadata: Map<String, Value> =
                    serde_json::from_str(&row.metadata_json).unwrap_or_default();
                if let Some(patch) = metadata_patch {
                    for (k, v) in patch {
                        if v.is_null() {
                            metadata.remove(&k);
                        } else {
                            metadata.insert(k, v);
                        }
                    }
                }
                let meta_json = serde_json::to_string(&metadata)
                    .map_err(|e| DatabaseError::Open(e.to_string()))?;
                tx.execute(
                    "UPDATE accounts
                     SET label = ?1, service = ?2, permissions_json = ?3, metadata_json = ?4, revoked_at = NULL
                     WHERE id = ?5",
                    params![label_owned, service_flag, perms_json, meta_json, row.id],
                )?;
                let creds = query_credentials_for_account(tx, &row.id)?;
                let updated = AccountRowData {
                    service: input.service,
                    label: label_owned,
                    permissions_json: perms_json,
                    metadata_json: meta_json,
                    revoked_at: None,
                    ..row
                };
                return Ok(updated.into_manager_entry(creds));
            }

            let acc_id = format!("acc_{}", Uuid::new_v4().simple());
            let mut metadata: Map<String, Value> = Map::new();
            if let Some(patch) = metadata_patch {
                for (k, v) in patch {
                    if !v.is_null() {
                        metadata.insert(k, v);
                    }
                }
            }
            let meta_json = serde_json::to_string(&metadata)
                .map_err(|e| DatabaseError::Open(e.to_string()))?;
            tx.execute(
                "INSERT INTO accounts (id, label, avatar_revision, permissions_json, created_at, revoked_at, service, metadata_json, external_provider, external_subject)
                 VALUES (?1, ?2, NULL, ?3, ?4, NULL, ?5, ?6, ?7, ?8)",
                params![
                    acc_id,
                    label_owned,
                    perms_json,
                    now,
                    service_flag,
                    meta_json,
                    provider_owned,
                    subject_owned
                ],
            )?;
            let created = AccountRowData {
                id: acc_id,
                service: input.service,
                label: label_owned,
                avatar_revision: None,
                permissions_json: perms_json,
                metadata_json: meta_json,
                created_at: now,
                revoked_at: None,
            };
            Ok(created.into_manager_entry(Vec::new()))
        });

        match result {
            Ok(entry) => {
                self.emit_accounts_changed();
                if let Some(hooks) = self.plugin_hooks() {
                    hooks.emit_fire_and_forget(
                        PluginHookName::AccessAccountChangeAfter,
                        json!({
                            "action": "updated",
                            "accountId": entry.id,
                            "label": entry.label,
                        }),
                    );
                }
                Ok(entry)
            }
            Err(DatabaseError::Open(msg)) if msg.starts_with("REVOKED:") => Err(
                AccessError::coded("account_revoked", msg["REVOKED:".len()..].to_owned()),
            ),
            Err(e) => Err(AccessError::Database(e)),
        }
    }

    /// Validates and persists (or clears) an account's avatar outside SQLite.
    ///
    /// Supports `{ "type": "default" }` or `{ "type": "upload", "data": "<canonical base64>" }`.
    /// Enforces <= 512 KiB, square dimensions <= 1024×1024, and magic-byte PNG/JPEG/GIF/WebP (no SVG).
    pub fn set_account_avatar(
        &self,
        account_id: &str,
        source: &Value,
    ) -> Result<Option<String>, AccessError> {
        let id = account_id.to_owned();
        let exists = self.database.read(|conn| {
            let row: Option<Option<String>> = conn
                .query_row(
                    "SELECT revoked_at FROM accounts WHERE id = ?1",
                    [&id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(DatabaseError::Sqlite)?;
            Ok(row)
        })?;
        match exists {
            None => return Err(AccessError::NotFound(format!("account {account_id}"))),
            Some(Some(_)) => {
                return Err(AccessError::coded("account_revoked", "Account is revoked"));
            }
            Some(None) => {}
        }

        let source_type = source.get("type").and_then(Value::as_str).unwrap_or("");
        let avatar_path = self.avatar_file_path(account_id);
        let new_revision = match source_type {
            "default" => {
                let _ = std::fs::remove_file(&avatar_path);
                None
            }
            "upload" => {
                let data = source.get("data").and_then(Value::as_str).ok_or_else(|| {
                    AccessError::coded("invalid_avatar", "Avatar data is required")
                })?;
                let validated = validate_avatar_upload(data)?;
                write_file_atomic(&avatar_path, &validated.bytes)?;
                Some(compute_avatar_revision(
                    &validated.mime_type,
                    &validated.b64,
                ))
            }
            _ => {
                return Err(AccessError::coded(
                    "invalid_avatar",
                    "Avatar source type must be 'default' or 'upload'",
                ));
            }
        };

        let rev_db = new_revision.clone();
        let id_db = account_id.to_owned();
        self.database.write(move |tx| {
            tx.execute(
                "UPDATE accounts SET avatar_revision = ?1 WHERE id = ?2",
                params![rev_db, id_db],
            )?;
            Ok(())
        })?;
        self.emit_accounts_changed();
        Ok(new_revision)
    }

    /// Reads an account's stored avatar revision and image payload (if any).
    pub fn get_account_avatar(&self, account_id: &str) -> Result<AvatarSnapshot, AccessError> {
        let id = account_id.to_owned();
        let rev: Option<Option<String>> = self.database.read(|conn| {
            conn.query_row(
                "SELECT avatar_revision FROM accounts WHERE id = ?1",
                [&id],
                |r| r.get(0),
            )
            .optional()
            .map_err(DatabaseError::Sqlite)
        })?;
        let Some(avatar_revision) = rev else {
            return Err(AccessError::NotFound(format!("account {account_id}")));
        };
        let avatar_path = self.avatar_file_path(account_id);
        let avatar = if avatar_path.exists() {
            match read_file_with_retry(&avatar_path) {
                Ok(bytes) => validate_avatar_bytes(&bytes).ok().map(|v| AvatarPayload {
                    data: v.b64,
                    mime_type: v.mime_type,
                }),
                Err(_) => None,
            }
        } else {
            None
        };
        Ok(AvatarSnapshot {
            account_id: account_id.to_owned(),
            avatar_revision,
            avatar,
        })
    }

    fn avatar_file_path(&self, account_id: &str) -> PathBuf {
        self.home
            .join(AVATARS_DIR)
            .join(format!("{}.bin", sha256_hex(account_id)))
    }

    /// Looks up the owning account ID of a device credential (if it exists).
    pub fn credential_owner_account(
        &self,
        credential_id: &str,
    ) -> Result<Option<String>, AccessError> {
        let id = credential_id.to_owned();
        let owner = self.database.read(|conn| {
            conn.query_row(
                "SELECT account_id FROM device_credentials WHERE id = ?1",
                [&id],
                |r| r.get(0),
            )
            .optional()
            .map_err(DatabaseError::Sqlite)
        })?;
        Ok(owner)
    }

    /// Checks whether a principal holds every permission in `requested` (used on invite creation).
    pub fn caller_can_grant_permissions(
        &self,
        caller_perms: &[DaemonPermission],
        requested: &[DaemonPermission],
    ) -> bool {
        caller_perms.contains(&DaemonPermission::AccessManage)
            && requested.iter().all(|p| caller_perms.contains(p))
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

        self.emit_accounts_changed();
        if let Some(hooks) = self.plugin_hooks() {
            hooks.emit_fire_and_forget(
                PluginHookName::AccessInvitationChangeAfter,
                json!({
                    "action": "created",
                    "invitationId": id,
                }),
            );
        }
        Ok(CreatedInvitation {
            id,
            token,
            expires_at,
        })
    }

    /// Cancels an invitation by setting `consumed_at` (shared with redemption -> reports `invite_used`).
    pub fn revoke_invitation(&self, invitation_id: &str) -> Result<(), AccessError> {
        let _ = self.revoke_invitation_checked(invitation_id)?;
        Ok(())
    }

    /// Cancels an invitation and returns `true` if it was newly consumed, `false` if already consumed.
    pub fn revoke_invitation_checked(&self, invitation_id: &str) -> Result<bool, AccessError> {
        let now = now_iso();
        let id = invitation_id.to_owned();
        let state = self.database.write(move |tx| {
            let existing: Option<Option<String>> = tx
                .query_row(
                    "SELECT consumed_at FROM pairing_invitations WHERE id = ?1",
                    [&id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(consumed_at) = existing else {
                return Ok(None);
            };
            if consumed_at.is_some() {
                return Ok(Some(false));
            }
            tx.execute(
                "UPDATE pairing_invitations SET consumed_at = ?1 WHERE id = ?2",
                params![now, id],
            )?;
            Ok(Some(true))
        })?;
        match state {
            None => Err(AccessError::NotFound(format!("invitation {invitation_id}"))),
            Some(newly_revoked) => {
                if newly_revoked {
                    self.emit_accounts_changed();
                    if let Some(hooks) = self.plugin_hooks() {
                        hooks.emit_fire_and_forget(
                            PluginHookName::AccessInvitationChangeAfter,
                            json!({
                                "action": "revoked",
                                "invitationId": invitation_id,
                            }),
                        );
                    }
                }
                Ok(newly_revoked)
            }
        }
    }

    /// Revokes an enrolled device credential.
    pub fn revoke_credential(&self, credential_id: &str) -> Result<(), AccessError> {
        let _ = self.revoke_credential_checked(credential_id)?;
        Ok(())
    }

    /// Revokes a device credential and returns `(newly_revoked, owning_account_id)`.
    pub fn revoke_credential_checked(
        &self,
        credential_id: &str,
    ) -> Result<(bool, String), AccessError> {
        let now = now_iso();
        let id = credential_id.to_owned();
        let res = self.database.write(move |tx| {
            let existing: Option<(String, Option<String>)> = tx
                .query_row(
                    "SELECT account_id, revoked_at FROM device_credentials WHERE id = ?1",
                    [&id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((account_id, revoked_at)) = existing else {
                return Ok(None);
            };
            if revoked_at.is_some() {
                return Ok(Some((false, account_id)));
            }
            tx.execute(
                "UPDATE device_credentials SET revoked_at = ?1 WHERE id = ?2",
                params![now, id],
            )?;
            Ok(Some((true, account_id)))
        })?;
        match res {
            None => Err(AccessError::NotFound(format!("credential {credential_id}"))),
            Some((newly_revoked, account_id)) => {
                if newly_revoked {
                    self.emit_accounts_changed();
                }
                Ok((newly_revoked, account_id))
            }
        }
    }

    /// Revokes an account.
    pub fn revoke_account(&self, account_id: &str) -> Result<(), AccessError> {
        let _ = self.revoke_account_checked(account_id)?;
        Ok(())
    }

    /// Revokes an account and returns `true` if newly revoked, `false` if already revoked.
    pub fn revoke_account_checked(&self, account_id: &str) -> Result<bool, AccessError> {
        if account_id == "owner" {
            return Err(AccessError::coded(
                "permission_denied",
                "Built-in owner account cannot be revoked",
            ));
        }
        let now = now_iso();
        let id = account_id.to_owned();
        let res = self.database.write(move |tx| {
            let existing: Option<Option<String>> = tx
                .query_row(
                    "SELECT revoked_at FROM accounts WHERE id = ?1",
                    [&id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(revoked_at) = existing else {
                return Ok(None);
            };
            if revoked_at.is_some() {
                return Ok(Some(false));
            }
            tx.execute(
                "UPDATE accounts SET revoked_at = ?1 WHERE id = ?2",
                params![now, id],
            )?;
            Ok(Some(true))
        })?;
        match res {
            None => Err(AccessError::NotFound(format!("account {account_id}"))),
            Some(newly_revoked) => {
                if newly_revoked {
                    self.emit_accounts_changed();
                    if let Some(hooks) = self.plugin_hooks() {
                        hooks.emit_fire_and_forget(
                            PluginHookName::AccessAccountChangeAfter,
                            json!({
                                "action": "revoked",
                                "accountId": account_id,
                            }),
                        );
                    }
                }
                Ok(newly_revoked)
            }
        }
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
        if let Some(bus) = self
            .revocation_bus
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            bus.publish(RevocationEvent::PasswordChanged {
                removed: new_password.is_none(),
                reason: if new_password.is_none() {
                    "Host password removed".to_owned()
                } else {
                    "Host password changed".to_owned()
                },
            });
        }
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
            Ok(decision) => {
                if matches!(decision, AdmissionDecision::Admitted(_)) {
                    self.emit_accounts_changed();
                }
                decision
            }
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

struct AccountRowData {
    id: String,
    service: bool,
    label: String,
    avatar_revision: Option<String>,
    permissions_json: String,
    metadata_json: String,
    created_at: String,
    revoked_at: Option<String>,
}

impl AccountRowData {
    fn resolved_permissions(&self) -> Vec<DaemonPermission> {
        if self.id == "owner" {
            return ALL_DAEMON_PERMISSIONS.to_vec();
        }
        serde_json::from_str(&self.permissions_json).unwrap_or_default()
    }

    fn into_manager_entry(self, credentials: Vec<CredentialSummary>) -> AccountEntry {
        let permissions = self.resolved_permissions();
        let metadata: Map<String, Value> =
            serde_json::from_str(&self.metadata_json).unwrap_or_default();
        AccountEntry {
            id: self.id,
            service: self.service,
            label: self.label,
            avatar_revision: self.avatar_revision,
            permissions: Some(permissions),
            metadata: Some(metadata),
            created_at: Some(self.created_at),
            credentials: Some(credentials),
        }
    }

    fn into_public_entry(self, credentials: Option<Vec<CredentialSummary>>) -> AccountEntry {
        AccountEntry {
            id: self.id,
            service: self.service,
            label: self.label,
            avatar_revision: self.avatar_revision,
            permissions: None,
            metadata: None,
            created_at: None,
            credentials,
        }
    }
}

fn read_account_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AccountRowData> {
    let service_int: i64 = r.get(1)?;
    Ok(AccountRowData {
        id: r.get(0)?,
        service: service_int != 0,
        label: r.get(2)?,
        avatar_revision: r.get(3)?,
        permissions_json: r.get(4)?,
        metadata_json: r.get(5)?,
        created_at: r.get(6)?,
        revoked_at: r.get(7)?,
    })
}

fn query_credentials_for_account(
    conn: &rusqlite::Connection,
    account_id: &str,
) -> Result<Vec<CredentialSummary>, DatabaseError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, account_id, alg, public_key_b64, label, client_type, created_at, last_used_at, revoked_at
             FROM device_credentials WHERE account_id = ?1 ORDER BY created_at ASC, id ASC",
        )
        .map_err(DatabaseError::Sqlite)?;
    let rows = stmt
        .query_map([account_id], |r| {
            Ok(CredentialSummary {
                id: r.get(0)?,
                account_id: r.get(1)?,
                alg: r.get(2)?,
                public_key_b64: r.get(3)?,
                label: r.get(4)?,
                client_type: r.get(5)?,
                created_at: r.get(6)?,
                last_used_at: r.get(7)?,
                revoked_at: r.get(8)?,
            })
        })
        .map_err(DatabaseError::Sqlite)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(DatabaseError::Sqlite)?;
    Ok(rows)
}

fn query_active_invitations(
    conn: &rusqlite::Connection,
    now_dt: DateTime<Utc>,
) -> Result<Vec<InvitationSummary>, DatabaseError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, target_kind, target_account_id, target_label, target_permissions_json, expires_at, created_by_account_id, created_at
             FROM pairing_invitations WHERE consumed_at IS NULL ORDER BY created_at DESC, id ASC",
        )
        .map_err(DatabaseError::Sqlite)?;
    let rows = stmt
        .query_map([], |r| {
            let perms_json: Option<String> = r.get(4)?;
            let target_permissions =
                perms_json.and_then(|s| serde_json::from_str::<Vec<DaemonPermission>>(&s).ok());
            Ok(InvitationSummary {
                id: r.get(0)?,
                target_kind: r.get(1)?,
                target_account_id: r.get(2)?,
                target_label: r.get(3)?,
                target_permissions,
                expires_at: r.get(5)?,
                created_by_account_id: r.get(6)?,
                created_at: r.get(7)?,
            })
        })
        .map_err(DatabaseError::Sqlite)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(DatabaseError::Sqlite)?;
    Ok(rows
        .into_iter()
        .filter(|inv| {
            DateTime::parse_from_rfc3339(&inv.expires_at)
                .map(|dt| dt.with_timezone(&Utc) > now_dt)
                .unwrap_or(false)
        })
        .collect())
}

fn dedup_permissions(list: &[DaemonPermission]) -> Vec<DaemonPermission> {
    let mut out = Vec::with_capacity(list.len());
    for perm in list {
        if !out.contains(perm) {
            out.push(*perm);
        }
    }
    out
}

struct ValidatedAvatar {
    bytes: Vec<u8>,
    b64: String,
    mime_type: String,
}

fn compute_avatar_revision(mime_type: &str, canonical_b64: &str) -> String {
    format!(
        "custom:{}",
        sha256_hex(&format!("{mime_type}\0{canonical_b64}"))
    )
}

fn validate_avatar_upload(raw_b64: &str) -> Result<ValidatedAvatar, AccessError> {
    if raw_b64.is_empty()
        || raw_b64.len() > MAX_AVATAR_BASE64_LEN
        || !raw_b64.len().is_multiple_of(4)
        || !raw_b64
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=')
    {
        return Err(AccessError::coded(
            "invalid_avatar",
            "Avatar data must be canonical base64 within 512 KiB",
        ));
    }
    let bytes = STANDARD
        .decode(raw_b64)
        .map_err(|_| AccessError::coded("invalid_avatar", "Avatar data is not valid base64"))?;
    validate_avatar_bytes(&bytes)
}

fn validate_avatar_bytes(bytes: &[u8]) -> Result<ValidatedAvatar, AccessError> {
    if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
        return Err(AccessError::coded(
            "invalid_avatar",
            "Avatar must be 512 KB or smaller",
        ));
    }
    let (mime_type, width, height) = sniff_raster_image(bytes).ok_or_else(|| {
        AccessError::coded(
            "invalid_avatar",
            "Unsupported or invalid avatar image format (PNG, JPEG, GIF, or WebP required)",
        )
    })?;
    if width == 0 || width != height || width > MAX_AVATAR_DIMENSION {
        return Err(AccessError::coded(
            "invalid_avatar",
            "Avatar must be a square image up to 1024x1024",
        ));
    }
    Ok(ValidatedAvatar {
        b64: STANDARD.encode(bytes),
        bytes: bytes.to_vec(),
        mime_type: mime_type.to_owned(),
    })
}

/// Sniffs magic bytes and parses dimensions for PNG, GIF, WebP, and JPEG (rejects SVG/HTML/text).
fn sniff_raster_image(bytes: &[u8]) -> Option<(&'static str, u32, u32)> {
    // PNG: 8-byte signature + IHDR chunk (width u32 BE @ 16, height u32 BE @ 20).
    if bytes.len() >= 24 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return Some(("image/png", w, h));
    }
    // GIF: GIF87a / GIF89a (width u16 LE @ 6, height u16 LE @ 8).
    if bytes.len() >= 10 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return Some(("image/gif", w, h));
    }
    // WebP: RIFF....WEBP (VP8X / VP8L / VP8).
    if bytes.len() >= 30 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let chunk = &bytes[12..16];
        if chunk == b"VP8X" && bytes.len() >= 30 {
            let w = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]) + 1;
            let h = u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]) + 1;
            return Some(("image/webp", w, h));
        }
        if chunk == b"VP8L" && bytes.len() >= 25 && bytes[20] == 0x2F {
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            return Some(("image/webp", w, h));
        }
        if chunk == b"VP8 " && bytes.len() >= 30 && bytes[23..26] == [0x9D, 0x01, 0x2A] {
            let w = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF) as u32;
            let h = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF) as u32;
            return Some(("image/webp", w, h));
        }
        return None;
    }
    // JPEG: SOI (FF D8) scan for SOF0..SOF3/SOF5..SOF7/SOF9..SOF11/SOF13..SOF15.
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2;
        while i + 1 < bytes.len() {
            if bytes[i] != 0xFF {
                return None;
            }
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                return None;
            }
            let marker = bytes[i];
            i += 1;
            if marker == 0xD8 || marker == 0xD9 || marker == 0x01 || (0xD0..=0xD7).contains(&marker)
            {
                continue;
            }
            if i + 1 >= bytes.len() {
                return None;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                return None;
            }
            let is_sof = matches!(
                marker,
                0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
            );
            if is_sof && seg_len >= 7 {
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                return Some(("image/jpeg", w, h));
            }
            i += seg_len;
        }
    }
    None
}
