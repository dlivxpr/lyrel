//! Access store, Ed25519 device challenge, 5-step admission state machine,
//! password-change eviction & self-lockout guard, and `hello.rejected` downgrade formatting.

mod accounts_invitations;
mod active_sessions;
mod admission_service;
pub mod authorization;
mod avatars;
mod host_keypair;
pub mod password_limiter;
pub mod revocation;

pub use active_sessions::{
    ActiveSessionRegistry, ActiveSessionToken, DaemonSessionSummary, SessionClientMetadata,
};
pub use admission_service::{close_reason_for_hello_rejection, format_hello_rejected_frame};
pub use host_keypair::DaemonKeyPair;

/// Authenticated session caller identity supplied to domain/RPC handlers.
#[derive(Debug, Clone)]
pub struct AccessCallerContext {
    /// Owning account / principal ID.
    pub account_id: String,
    /// Display label of the calling account.
    pub account_label: String,
    /// Public live session ID (`sess_<n>`).
    pub session_id: String,
    /// Enrolled device credential ID if authenticated via device key.
    pub credential_id: Option<String>,
    /// `true` when this session belongs to an authenticated **Hub** relationship.
    pub is_hub_session: bool,
}

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, SecondsFormat, Utc};
use lyrel_protocol::envelope::{DaemonPermission, HelloRejectedAction, WsHelloMessage};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::broadcast;

use crate::atomic_fs::AtomicFsError;
use crate::database::{DaemonDatabase, DatabaseError};
use crate::password_limiter::{PasswordAttemptLimiter, PasswordHashError};
use crate::plugins::hooks::PluginHookDispatcher;
use crate::revocation::RevocationBus;
use host_keypair::{PasswordState, load_host_password_file};

pub(super) fn transport_label(transport: AccessTransport) -> &'static str {
    match transport {
        AccessTransport::Direct => "direct",
        AccessTransport::Relay => "relay",
    }
}

const DEFAULT_CHANGE_BUS_CAPACITY: usize = 256;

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

    pub(super) fn from_db(raw: &str) -> Self {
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

/// Centralized access store and 5-step admission engine.
pub struct AccessService {
    pub(in crate::access) database: Arc<DaemonDatabase>,
    pub(in crate::access) home: PathBuf,
    pub(in crate::access) server_id: String,
    pub(in crate::access) keypair: DaemonKeyPair,
    pub(in crate::access) password_state: Mutex<PasswordState>,
    pub(in crate::access) password_limiter: Arc<PasswordAttemptLimiter>,
    pub(in crate::access) sign_in_plugin: std::sync::RwLock<Arc<dyn SignInPluginHook>>,
    pub(in crate::access) change_tx: broadcast::Sender<AccessChangeEvent>,
    pub(in crate::access) revocation_bus: Mutex<Option<Arc<RevocationBus>>>,
    pub(in crate::access) plugin_hooks: std::sync::RwLock<Option<Arc<PluginHookDispatcher>>>,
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

    pub(super) fn plugin_hooks(&self) -> Option<Arc<PluginHookDispatcher>> {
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

    pub(super) fn emit_accounts_changed(&self) {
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
        self.keypair.seed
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
}

pub(super) fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub(super) fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(super) fn dedup_permissions(list: &[DaemonPermission]) -> Vec<DaemonPermission> {
    let mut out = Vec::with_capacity(list.len());
    for perm in list {
        if !out.contains(perm) {
            out.push(*perm);
        }
    }
    out
}
