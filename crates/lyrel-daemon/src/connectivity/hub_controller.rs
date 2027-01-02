//! Pure-outbound **Hub** relationship controller with dual-identity isolation,
//! `0600` atomic persistence, legacy `hub.execution.*` permission migration, and
//! exact `4403` permission-mismatch vs permanent-revocation handling.
//!
//! Security invariants:
//! - Human CLI credentials (`$LYREL_HOME/hub-cli-auth.json`) and daemon relationship
//!   credentials (`$LYREL_HOME/hub-relationship.json`) are strictly separated and never share state.
//! - Daemon connects outbound directly to the **Hub** origin (never via **Relay**).
//! - Default enrollment grants **zero** execution permissions; explicit `hub.execute` is required.
//! - WS `4403` with exact reason `"daemon session permissions do not match enrollment"` keeps
//!   credentials, records an actionable remediation hint, and reconnects with exponential backoff.
//! - Any other WS `4403` or HTTP `401`/`403` atomically deletes local relationship credentials,
//!   transitions to `revoked` with a sanitized reason, and permanently stops reconnecting.
//! - Secrets, tokens, credentials, and raw prompts are never logged or exposed in `Debug`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::fs;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use chrono::{SecondsFormat, Utc};
use futures_util::{SinkExt, StreamExt};
use lyrel_protocol::close_codes::{HUB_CLOSE_CODE_FORBIDDEN, HUB_PERMISSION_MISMATCH_REASON};
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::hosts_hub::{HubRelationshipState, HubRelationshipStatus};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{AUTHORIZATION, HeaderValue};
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use crate::atomic_fs::{AtomicFsError, read_file_with_retry, write_json_atomic};

/// Private filename for human CLI **Hub** credentials keyed by normalized origin.
pub const HUB_CLI_AUTH_FILE: &str = "hub-cli-auth.json";

/// Private filename for the daemon-to-**Hub** machine relationship record.
pub const HUB_RELATIONSHIP_FILE: &str = "hub-relationship.json";

/// Principal prefix assigned to authenticated **Hub** sessions.
pub const HUB_PRINCIPAL_PREFIX: &str = "hub:";

/// Actionable remediation hint recorded when **Hub** closes with permission-mismatch `4403`.
pub const HUB_PERMISSION_MISMATCH_HINT: &str = "Hub and daemon permissions differ. Update local Hub permissions (grant or revoke hub.execute) to align with enrollment.";

/// Default outbound HTTP/WS request timeout.
pub const DEFAULT_HUB_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum HTTP response body read from the **Hub** API (`1 MiB`).
const MAX_HUB_HTTP_BODY_BYTES: usize = 1024 * 1024;

/// Returns `true` when `principal_id` identifies a **Hub** session.
pub fn is_hub_principal(principal_id: &str) -> bool {
    principal_id.starts_with(HUB_PRINCIPAL_PREFIX)
}

/// Maps **Hub** `executionId` -> local `agentId` for `hub.execution.control` and event forwarding.
#[derive(Default)]
pub struct HubExecutionRegistry {
    by_execution: Mutex<HashMap<String, String>>,
    by_agent: Mutex<HashMap<String, String>>,
}

impl HubExecutionRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Associates a **Hub** `execution_id` with a local `agent_id`.
    pub fn bind(&self, execution_id: impl Into<String>, agent_id: impl Into<String>) {
        let exec = execution_id.into();
        let agent = agent_id.into();
        self.by_execution
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(exec.clone(), agent.clone());
        self.by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(agent, exec);
    }

    /// Looks up the local `agent_id` for a **Hub** `execution_id`.
    pub fn agent_for_execution(&self, execution_id: &str) -> Option<String> {
        self.by_execution
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(execution_id)
            .cloned()
    }

    /// Looks up the **Hub** `execution_id` for a local `agent_id`.
    pub fn execution_for_agent(&self, agent_id: &str) -> Option<String> {
        self.by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .cloned()
    }
}

/// Errors returned by **Hub** URL validation, credential storage, or relationship management.
#[derive(Debug, Error)]
pub enum HubError {
    /// Invalid or unsafe **Hub** URL / WebSocket origin mismatch.
    #[error("Invalid Hub URL: {0}")]
    InvalidUrl(String),
    /// Invalid or unknown permission identifier.
    #[error("Invalid permission: {0}")]
    InvalidPermission(String),
    /// Caller lacks required permission or attempted privilege escalation.
    #[error("{0}")]
    PermissionDenied(String),
    /// Relationship state does not allow the requested operation.
    #[error("{0}")]
    InvalidState(String),
    /// TLS required (`https://` / `wss://`) but TLS transport feature is unavailable.
    #[error("{0}")]
    TlsUnavailable(String),
    /// Remote **Hub** rejected enrollment or authentication (`401`/`403`).
    #[error("Hub rejected authentication ({status_code})")]
    AuthRejected {
        /// HTTP status code (`401` or `403`).
        status_code: u16,
    },
    /// Remote **Hub** request failed or returned an unexpected payload.
    #[error("Hub remote error: {0}")]
    Remote(String),
    /// Persistence error.
    #[error("Hub storage error: {0}")]
    Storage(String),
}

impl HubError {
    /// Stable wire error code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidUrl(_) => "invalid_hub_url",
            Self::InvalidPermission(_) => "invalid_permission",
            Self::PermissionDenied(_) => "permission_denied",
            Self::InvalidState(_) => "hub_invalid_state",
            Self::TlsUnavailable(_) => "hub_tls_unavailable",
            Self::AuthRejected { .. } => "hub_auth_rejected",
            Self::Remote(_) => "hub_remote_error",
            Self::Storage(_) => "hub_storage_error",
        }
    }
}

impl From<AtomicFsError> for HubError {
    fn from(err: AtomicFsError) -> Self {
        Self::Storage(err.to_string())
    }
}

/// Normalizes a **Hub** base URL (`http:`/`https:`, no credentials, no query/fragment, no trailing slash).
pub fn normalize_hub_url(raw: &str) -> Result<String, HubError> {
    let url = Url::parse(raw).map_err(|e| HubError::InvalidUrl(e.to_string()))?;
    match url.scheme() {
        "http" | "https" => {}
        other => {
            return Err(HubError::InvalidUrl(format!(
                "Hub URL must use http or https, got '{other}'"
            )));
        }
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(HubError::InvalidUrl(
            "Hub URL must not include embedded credentials".to_owned(),
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(HubError::InvalidUrl(
            "Hub URL must not include a query or fragment".to_owned(),
        ));
    }
    let normalized = url.to_string().trim_end_matches('/').to_owned();
    Ok(normalized)
}

/// Validates that `ws_url` connects directly to `hub_origin` (never via Relay or cross-origin).
pub fn ensure_ws_matches_hub_origin(hub_origin: &str, ws_url: &str) -> Result<String, HubError> {
    let hub = Url::parse(hub_origin).map_err(|e| HubError::InvalidUrl(e.to_string()))?;
    let socket = Url::parse(ws_url).map_err(|e| HubError::InvalidUrl(e.to_string()))?;
    let expected_scheme = if hub.scheme() == "https" { "wss" } else { "ws" };
    if socket.scheme() != expected_scheme {
        return Err(HubError::InvalidUrl(format!(
            "Hub WebSocket URL must use '{expected_scheme}:' matching Hub origin"
        )));
    }
    if socket.host_str() != hub.host_str()
        || socket.port_or_known_default() != hub.port_or_known_default()
    {
        return Err(HubError::InvalidUrl(
            "Hub WebSocket URL host must match Hub origin (direct outbound only)".to_owned(),
        ));
    }
    if !socket.username().is_empty() || socket.password().is_some() {
        return Err(HubError::InvalidUrl(
            "Hub WebSocket URL must not include embedded credentials".to_owned(),
        ));
    }
    if socket.fragment().is_some() {
        return Err(HubError::InvalidUrl(
            "Hub WebSocket URL must not include a fragment".to_owned(),
        ));
    }
    Ok(socket.to_string())
}

/// Parses permission strings while auto-migrating legacy `hub.execution.*` entries to `hub.execute`.
pub fn parse_and_migrate_hub_permissions(
    raw: &[String],
) -> Result<Vec<DaemonPermission>, HubError> {
    let mut set = BTreeSet::new();
    for entry in raw {
        let perm = parse_one_hub_permission(entry)?;
        set.insert(perm_sort_key(perm));
    }
    Ok(set.into_iter().map(perm_from_sort_key).collect())
}

/// Returns `true` when `raw` is a legacy `hub.execution.*` permission name that auto-migrates.
pub fn is_legacy_hub_execution_permission(raw: &str) -> bool {
    raw == "hub.execution" || raw.starts_with("hub.execution.")
}

fn parse_one_hub_permission(raw: &str) -> Result<DaemonPermission, HubError> {
    if is_legacy_hub_execution_permission(raw) {
        return Ok(DaemonPermission::HubExecute);
    }
    serde_json::from_value(serde_json::Value::String(raw.to_owned()))
        .map_err(|_| HubError::InvalidPermission(format!("unknown daemon permission: '{raw}'")))
}

fn perm_sort_key(p: DaemonPermission) -> &'static str {
    match p {
        DaemonPermission::WorkspaceRead => "workspace.read",
        DaemonPermission::WorkspaceWrite => "workspace.write",
        DaemonPermission::WorkspaceManage => "workspace.manage",
        DaemonPermission::DaemonRead => "daemon.read",
        DaemonPermission::DaemonManage => "daemon.manage",
        DaemonPermission::AccessManage => "access.manage",
        DaemonPermission::TunnelManage => "tunnel.manage",
        DaemonPermission::AutomationManage => "automation.manage",
        DaemonPermission::HubExecute => "hub.execute",
    }
}

fn perm_from_sort_key(key: &str) -> DaemonPermission {
    match key {
        "workspace.read" => DaemonPermission::WorkspaceRead,
        "workspace.write" => DaemonPermission::WorkspaceWrite,
        "workspace.manage" => DaemonPermission::WorkspaceManage,
        "daemon.read" => DaemonPermission::DaemonRead,
        "daemon.manage" => DaemonPermission::DaemonManage,
        "access.manage" => DaemonPermission::AccessManage,
        "tunnel.manage" => DaemonPermission::TunnelManage,
        "automation.manage" => DaemonPermission::AutomationManage,
        "hub.execute" => DaemonPermission::HubExecute,
        _ => unreachable!("internal permission sort key"),
    }
}

fn permissions_equal(a: &[DaemonPermission], b: &[DaemonPermission]) -> bool {
    let sa: BTreeSet<&str> = a.iter().map(|p| perm_sort_key(*p)).collect();
    let sb: BTreeSet<&str> = b.iter().map(|p| perm_sort_key(*p)).collect();
    sa == sb
}

fn assert_within_ceiling(
    requested: &[DaemonPermission],
    ceiling: &[DaemonPermission],
) -> Result<(), HubError> {
    let allowed: BTreeSet<&str> = ceiling.iter().map(|p| perm_sort_key(*p)).collect();
    let mut missing = Vec::new();
    for perm in requested {
        let key = perm_sort_key(*perm);
        if !allowed.contains(key) {
            missing.push(key);
        }
    }
    if !missing.is_empty() {
        return Err(HubError::PermissionDenied(format!(
            "Caller lacks permissions required to grant: {}",
            missing.join(", ")
        )));
    }
    Ok(())
}

// ── Human CLI Auth Store (strictly isolated from daemon relationship) ────────

/// Persisted human CLI credential for one normalized **Hub** origin.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubCliCredential {
    /// Access token for human CLI commands (never logged).
    pub access_token: String,
    /// Optional human user identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    /// ISO-8601 timestamp when stored.
    pub updated_at: String,
}

impl fmt::Debug for HubCliCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HubCliCredential")
            .field("access_token", &"[REDACTED]")
            .field("user_id", &self.user_id)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct HubCliAuthFile {
    version: u32,
    origins: BTreeMap<String, HubCliCredential>,
}

/// Isolated store for human CLI **Hub** credentials (`$LYREL_HOME/hub-cli-auth.json`, `0600`).
///
/// Mutating or clearing entries here NEVER modifies `$LYREL_HOME/hub-relationship.json`.
pub struct HubCliAuthStore {
    file_path: PathBuf,
    lock: Mutex<()>,
}

impl HubCliAuthStore {
    /// Opens the CLI auth store under `lyrel_home`.
    pub fn new(lyrel_home: PathBuf) -> Self {
        Self {
            file_path: lyrel_home.join(HUB_CLI_AUTH_FILE),
            lock: Mutex::new(()),
        }
    }

    /// Returns the absolute path to `hub-cli-auth.json`.
    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    /// Stores or replaces the human CLI credential for `hub_url` (keyed by normalized origin).
    pub fn set_credential(
        &self,
        hub_url: &str,
        access_token: impl Into<String>,
        user_id: Option<String>,
    ) -> Result<String, HubError> {
        let origin = normalize_hub_url(hub_url)?;
        let token = access_token.into();
        if token.trim().is_empty() {
            return Err(HubError::InvalidState(
                "CLI Hub access token must not be empty".to_owned(),
            ));
        }
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.load_locked()?;
        data.version = 1;
        data.origins.insert(
            origin.clone(),
            HubCliCredential {
                access_token: token,
                user_id,
                updated_at: now_iso(),
            },
        );
        write_json_atomic(&self.file_path, &data)?;
        Ok(origin)
    }

    /// Retrieves the human CLI credential for `hub_url`, if present.
    pub fn get_credential(&self, hub_url: &str) -> Result<Option<HubCliCredential>, HubError> {
        let origin = normalize_hub_url(hub_url)?;
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let data = self.load_locked()?;
        Ok(data.origins.get(&origin).cloned())
    }

    /// Removes the human CLI credential for `hub_url` (leaves daemon relationship untouched).
    pub fn clear_credential(&self, hub_url: &str) -> Result<bool, HubError> {
        let origin = normalize_hub_url(hub_url)?;
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.load_locked()?;
        let removed = data.origins.remove(&origin).is_some();
        if removed {
            if data.origins.is_empty() {
                remove_file_if_exists(&self.file_path)?;
            } else {
                write_json_atomic(&self.file_path, &data)?;
            }
        }
        Ok(removed)
    }

    /// Lists all normalized origins currently holding human CLI credentials (no secret tokens).
    pub fn list_origins(&self) -> Result<Vec<String>, HubError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let data = self.load_locked()?;
        Ok(data.origins.keys().cloned().collect())
    }

    fn load_locked(&self) -> Result<HubCliAuthFile, HubError> {
        if !self.file_path.exists() {
            return Ok(HubCliAuthFile {
                version: 1,
                origins: BTreeMap::new(),
            });
        }
        let bytes = read_file_with_retry(&self.file_path)?;
        serde_json::from_slice(&bytes).map_err(|e| HubError::Storage(e.to_string()))
    }
}

// ── Persisted Daemon Relationship State Machine (`hub-relationship.json`) ───

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelationshipMeta {
    daemon_id: String,
    idempotency_key: String,
    hub_origin: String,
    created_at: String,
    permissions: Vec<DaemonPermission>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SanitizedRelationshipMeta {
    daemon_id: String,
    hub_origin: String,
    created_at: String,
    permissions: Vec<DaemonPermission>,
}

#[derive(Clone, Serialize, Deserialize)]
struct RelationshipCredential {
    secret: String,
}

impl fmt::Debug for RelationshipCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RelationshipCredential")
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct EnrollmentToken {
    token: String,
}

impl fmt::Debug for EnrollmentToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnrollmentToken")
            .field("token", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelationshipIdentity {
    server_id: String,
    daemon_key_fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelationshipTransport {
    kind: String, // always "direct_websocket"
    web_socket_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum PersistedRelationshipRecord {
    Pending {
        version: u32,
        relationship: RelationshipMeta,
        credential: RelationshipCredential,
        enrollment: EnrollmentToken,
        identity: RelationshipIdentity,
    },
    Active {
        version: u32,
        relationship: RelationshipMeta,
        credential: RelationshipCredential,
        transport: RelationshipTransport,
    },
    Disconnecting {
        version: u32,
        relationship: RelationshipMeta,
        credential: RelationshipCredential,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transport: Option<RelationshipTransport>,
    },
    Revoked {
        version: u32,
        relationship: SanitizedRelationshipMeta,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transport: Option<RelationshipTransport>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

impl PersistedRelationshipRecord {
    fn daemon_id(&self) -> &str {
        match self {
            Self::Pending { relationship, .. }
            | Self::Active { relationship, .. }
            | Self::Disconnecting { relationship, .. } => &relationship.daemon_id,
            Self::Revoked { relationship, .. } => &relationship.daemon_id,
        }
    }

    fn hub_origin(&self) -> &str {
        match self {
            Self::Pending { relationship, .. }
            | Self::Active { relationship, .. }
            | Self::Disconnecting { relationship, .. } => &relationship.hub_origin,
            Self::Revoked { relationship, .. } => &relationship.hub_origin,
        }
    }

    fn permissions(&self) -> &[DaemonPermission] {
        match self {
            Self::Pending { relationship, .. }
            | Self::Active { relationship, .. }
            | Self::Disconnecting { relationship, .. } => &relationship.permissions,
            Self::Revoked { relationship, .. } => &relationship.permissions,
        }
    }
}

// ── Outbound Remote Transport Trait & Default Direct Implementation ──────────

/// Request payload for `POST <hubOrigin>/api/daemons/enroll`.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HubEnrollmentRequest {
    pub daemon_id: String,
    pub idempotency_key: String,
    pub hub_origin: String,
    pub token: String,
    pub hostname: String,
    pub server_id: String,
    pub daemon_public_key: String,
    pub credential_verifier: String,
    pub permissions: Vec<DaemonPermission>,
}

impl fmt::Debug for HubEnrollmentRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HubEnrollmentRequest")
            .field("daemon_id", &self.daemon_id)
            .field("hub_origin", &self.hub_origin)
            .field("token", &"[REDACTED]")
            .field("credential_verifier", &"[REDACTED]")
            .field("permissions", &self.permissions)
            .finish()
    }
}

/// Response payload from `POST <hubOrigin>/api/daemons/enroll`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubEnrollmentResult {
    pub daemon_id: String,
    pub permissions: Vec<String>,
    pub web_socket_url: String,
}

/// Request parameters for `PATCH <hubOrigin>/api/daemons/{daemonId}`.
#[derive(Clone)]
pub struct HubPermissionUpdateRequest {
    pub daemon_id: String,
    pub hub_origin: String,
    pub credential: String,
    pub permissions: Vec<DaemonPermission>,
}

impl fmt::Debug for HubPermissionUpdateRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HubPermissionUpdateRequest")
            .field("daemon_id", &self.daemon_id)
            .field("hub_origin", &self.hub_origin)
            .field("credential", &"[REDACTED]")
            .field("permissions", &self.permissions)
            .finish()
    }
}

/// Request parameters for `DELETE <hubOrigin>/api/daemons/{daemonId}`.
#[derive(Clone)]
pub struct HubRevocationRequest {
    pub daemon_id: String,
    pub hub_origin: String,
    pub credential: String,
}

impl fmt::Debug for HubRevocationRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HubRevocationRequest")
            .field("daemon_id", &self.daemon_id)
            .field("hub_origin", &self.hub_origin)
            .field("credential", &"[REDACTED]")
            .finish()
    }
}

/// Outbound WebSocket connection parameters.
#[derive(Clone)]
pub struct HubSocketCredentials {
    pub daemon_id: String,
    pub web_socket_url: String,
    pub credential: String,
}

impl fmt::Debug for HubSocketCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HubSocketCredentials")
            .field("daemon_id", &self.daemon_id)
            .field("web_socket_url", &self.web_socket_url)
            .field("credential", &"[REDACTED]")
            .finish()
    }
}

/// Outcome of one outbound **Hub** WebSocket session lifecycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HubSocketOutcome {
    /// HTTP upgrade rejected with `401` or `403`.
    HttpRejected(u16),
    /// WebSocket closed by peer with `(code, reason)`.
    Closed { code: u16, reason: String },
    /// Transport or protocol error before/during session.
    Failed(String),
    /// Locally cancelled via shutdown/disconnect.
    Cancelled,
}

/// Boxed future alias for dyn-compatible async traits.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Async handler receiving inbound text JSON messages over an active **Hub** WS session.
pub trait HubSessionHandler: Send + Sync {
    /// Handles one raw JSON message received from **Hub**, returning outbound JSON frames via `tx`.
    fn handle_message<'a>(
        &'a self,
        daemon_id: &'a str,
        effective_permissions: Vec<DaemonPermission>,
        raw_json: String,
        tx: mpsc::UnboundedSender<String>,
    ) -> BoxFuture<'a, ()>;
}

/// Outbound direct HTTP/WS transport abstraction for **Hub** communication.
pub trait HubRemote: Send + Sync {
    /// Enrolls this daemon with the **Hub**.
    fn enroll<'a>(
        &'a self,
        req: HubEnrollmentRequest,
    ) -> BoxFuture<'a, Result<HubEnrollmentResult, HubError>>;

    /// Updates effective permissions on the **Hub**.
    fn update_permissions<'a>(
        &'a self,
        req: HubPermissionUpdateRequest,
    ) -> BoxFuture<'a, Result<Vec<String>, HubError>>;

    /// Best-effort revocation notification on graceful disconnect.
    fn revoke<'a>(&'a self, req: HubRevocationRequest) -> BoxFuture<'a, Result<(), HubError>>;

    /// Opens a direct outbound WebSocket, invokes `on_connected` upon upgrade, pumps messages
    /// through `handler`, and returns how the socket terminated.
    fn run_socket<'a>(
        &'a self,
        creds: HubSocketCredentials,
        cancel: CancellationToken,
        on_connected: Box<dyn FnOnce(mpsc::UnboundedSender<String>) + Send>,
        on_message: Arc<dyn Fn(String, mpsc::UnboundedSender<String>) + Send + Sync>,
    ) -> BoxFuture<'a, HubSocketOutcome>;
}

/// Default direct outbound HTTP/1.1 + WebSocket transport (`tokio-tungstenite`).
///
/// Connects directly to the **Hub** origin and never routes through **Relay**.
pub struct DirectHubRemote {
    timeout: Duration,
}

impl Default for DirectHubRemote {
    fn default() -> Self {
        Self::new(DEFAULT_HUB_TIMEOUT)
    }
}

impl DirectHubRemote {
    /// Creates a new [`DirectHubRemote`] with the given request timeout.
    pub fn new(timeout: Duration) -> Self {
        Self { timeout }
    }

    async fn http_json_request(
        &self,
        method: &str,
        url_str: &str,
        bearer: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>), HubError> {
        let url = Url::parse(url_str).map_err(|e| HubError::InvalidUrl(e.to_string()))?;
        if url.scheme() == "https" {
            return Err(HubError::TlsUnavailable(
                "HTTPS Hub transport requires a TLS backend not enabled in this build".to_owned(),
            ));
        }
        if url.scheme() != "http" {
            return Err(HubError::InvalidUrl(format!(
                "unsupported Hub HTTP scheme '{}'",
                url.scheme()
            )));
        }
        let host = url
            .host_str()
            .ok_or_else(|| HubError::InvalidUrl("Hub URL missing host".to_owned()))?;
        let port = url.port_or_known_default().unwrap_or(80);
        let addr = format!("{host}:{port}");
        let host_header = if url.port().is_some() {
            format!("{host}:{port}")
        } else {
            host.to_owned()
        };
        let path = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_owned(),
        };

        let mut stream = tokio::time::timeout(self.timeout, TcpStream::connect(&addr))
            .await
            .map_err(|_| HubError::Remote("Hub HTTP connect timed out".to_owned()))?
            .map_err(|e| HubError::Remote(format!("Hub HTTP connect failed: {e}")))?;

        let mut req_buf = String::with_capacity(256);
        req_buf.push_str(&format!("{method} {path} HTTP/1.1\r\n"));
        req_buf.push_str(&format!("Host: {host_header}\r\n"));
        req_buf.push_str(&format!("Authorization: Bearer {bearer}\r\n"));
        req_buf.push_str("Connection: close\r\n");
        if let Some(payload) = body {
            req_buf.push_str("Content-Type: application/json\r\n");
            req_buf.push_str(&format!("Content-Length: {}\r\n", payload.len()));
        }
        req_buf.push_str("\r\n");

        let io_fut = async {
            stream.write_all(req_buf.as_bytes()).await?;
            if let Some(payload) = body {
                stream.write_all(payload).await?;
            }
            stream.flush().await?;
            let mut raw = Vec::new();
            stream
                .take((MAX_HUB_HTTP_BODY_BYTES + 64 * 1024) as u64)
                .read_to_end(&mut raw)
                .await?;
            Ok::<Vec<u8>, io::Error>(raw)
        };

        let raw = tokio::time::timeout(self.timeout, io_fut)
            .await
            .map_err(|_| HubError::Remote("Hub HTTP request timed out".to_owned()))?
            .map_err(|e| HubError::Remote(format!("Hub HTTP I/O failed: {e}")))?;

        parse_http_response(&raw)
    }
}

fn parse_http_response(raw: &[u8]) -> Result<(u16, Vec<u8>), HubError> {
    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| HubError::Remote("malformed HTTP response from Hub".to_owned()))?;
    let head = std::str::from_utf8(&raw[..header_end])
        .map_err(|_| HubError::Remote("invalid UTF-8 in Hub HTTP headers".to_owned()))?;
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| HubError::Remote("missing HTTP status line from Hub".to_owned()))?;
    let status_code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| HubError::Remote("invalid HTTP status code from Hub".to_owned()))?;
    let is_chunked = lines.any(|line| {
        if let Some((k, v)) = line.split_once(':') {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        } else {
            false
        }
    });
    let rest = &raw[header_end + 4..];
    let body = if is_chunked {
        decode_chunked_body(rest)?
    } else {
        rest.to_vec()
    };
    if body.len() > MAX_HUB_HTTP_BODY_BYTES {
        return Err(HubError::Remote(
            "Hub HTTP response body too large".to_owned(),
        ));
    }
    Ok((status_code, body))
}

fn decode_chunked_body(input: &[u8]) -> Result<Vec<u8>, HubError> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < input.len() {
        let line_end = input[pos..]
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| HubError::Remote("truncated chunked HTTP body".to_owned()))?;
        let size_line = std::str::from_utf8(&input[pos..pos + line_end])
            .map_err(|_| HubError::Remote("invalid chunk size line".to_owned()))?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| HubError::Remote("invalid chunk size hex".to_owned()))?;
        pos += line_end + 2;
        if size == 0 {
            break;
        }
        if pos + size > input.len() {
            return Err(HubError::Remote("truncated chunk payload".to_owned()));
        }
        out.extend_from_slice(&input[pos..pos + size]);
        if out.len() > MAX_HUB_HTTP_BODY_BYTES {
            return Err(HubError::Remote(
                "Hub chunked response too large".to_owned(),
            ));
        }
        pos += size;
        if input[pos..].starts_with(b"\r\n") {
            pos += 2;
        }
    }
    Ok(out)
}

impl HubRemote for DirectHubRemote {
    fn enroll<'a>(
        &'a self,
        req: HubEnrollmentRequest,
    ) -> BoxFuture<'a, Result<HubEnrollmentResult, HubError>> {
        Box::pin(async move {
            let body = serde_json::json!({
                "daemonId": req.daemon_id,
                "idempotencyKey": req.idempotency_key,
                "hostname": req.hostname,
                "serverId": req.server_id,
                "daemonPublicKey": req.daemon_public_key,
                "credentialVerifier": req.credential_verifier,
                "permissions": req.permissions,
            });
            let body_bytes =
                serde_json::to_vec(&body).map_err(|e| HubError::Remote(e.to_string()))?;
            let url = format!("{}/api/daemons/enroll", req.hub_origin);
            let (status, resp_body) = self
                .http_json_request("POST", &url, &req.token, Some(&body_bytes))
                .await?;
            if status == 401 || status == 403 {
                return Err(HubError::AuthRejected {
                    status_code: status,
                });
            }
            if !(200..300).contains(&status) {
                return Err(HubError::Remote(format!(
                    "Hub enrollment failed ({status})"
                )));
            }
            let parsed: HubEnrollmentResult = serde_json::from_slice(&resp_body)
                .map_err(|e| HubError::Remote(format!("invalid enrollment response: {e}")))?;
            ensure_ws_matches_hub_origin(&req.hub_origin, &parsed.web_socket_url)?;
            Ok(parsed)
        })
    }

    fn update_permissions<'a>(
        &'a self,
        req: HubPermissionUpdateRequest,
    ) -> BoxFuture<'a, Result<Vec<String>, HubError>> {
        Box::pin(async move {
            let body_bytes = serde_json::to_vec(&serde_json::json!({
                "permissions": req.permissions,
            }))
            .map_err(|e| HubError::Remote(e.to_string()))?;
            let encoded_id = url_encode_path_segment(&req.daemon_id);
            let url = format!("{}/api/daemons/{encoded_id}", req.hub_origin);
            let (status, resp_body) = self
                .http_json_request("PATCH", &url, &req.credential, Some(&body_bytes))
                .await?;
            if status == 401 || status == 403 {
                return Err(HubError::AuthRejected {
                    status_code: status,
                });
            }
            if !(200..300).contains(&status) {
                return Err(HubError::Remote(format!(
                    "Hub permission update failed ({status})"
                )));
            }
            #[derive(Deserialize)]
            struct Resp {
                permissions: Vec<String>,
            }
            let parsed: Resp = serde_json::from_slice(&resp_body)
                .map_err(|e| HubError::Remote(format!("invalid permission response: {e}")))?;
            Ok(parsed.permissions)
        })
    }

    fn revoke<'a>(&'a self, req: HubRevocationRequest) -> BoxFuture<'a, Result<(), HubError>> {
        Box::pin(async move {
            let encoded_id = url_encode_path_segment(&req.daemon_id);
            let url = format!("{}/api/daemons/{encoded_id}", req.hub_origin);
            let (status, _) = self
                .http_json_request("DELETE", &url, &req.credential, None)
                .await?;
            if (200..300).contains(&status) || matches!(status, 401 | 403 | 404) {
                return Ok(());
            }
            Err(HubError::Remote(format!(
                "Hub revocation failed ({status})"
            )))
        })
    }

    fn run_socket<'a>(
        &'a self,
        creds: HubSocketCredentials,
        cancel: CancellationToken,
        on_connected: Box<dyn FnOnce(mpsc::UnboundedSender<String>) + Send>,
        on_message: Arc<dyn Fn(String, mpsc::UnboundedSender<String>) + Send + Sync>,
    ) -> BoxFuture<'a, HubSocketOutcome> {
        Box::pin(async move {
            if creds.web_socket_url.starts_with("wss://") {
                return HubSocketOutcome::Failed(
                    "WSS Hub transport requires a TLS backend not enabled in this build".to_owned(),
                );
            }
            let mut request = match creds.web_socket_url.clone().into_client_request() {
                Ok(req) => req,
                Err(e) => return HubSocketOutcome::Failed(format!("invalid WS request: {e}")),
            };
            let auth_val = match HeaderValue::from_str(&format!("Bearer {}", creds.credential)) {
                Ok(v) => v,
                Err(_) => {
                    return HubSocketOutcome::Failed("invalid Hub credential header".to_owned());
                }
            };
            request.headers_mut().insert(AUTHORIZATION, auth_val);
            if let Ok(v) = HeaderValue::from_str(&creds.daemon_id) {
                request.headers_mut().insert("x-paseo-daemon-id", v.clone());
                request.headers_mut().insert("x-lyrel-daemon-id", v);
            }
            request
                .headers_mut()
                .insert("x-paseo-session-protocol", HeaderValue::from_static("1"));

            let connect_res = tokio::select! {
                biased;
                _ = cancel.cancelled() => return HubSocketOutcome::Cancelled,
                res = tokio::time::timeout(self.timeout, tokio_tungstenite::connect_async(request)) => res,
            };
            let (ws_stream, _) = match connect_res {
                Ok(Ok(pair)) => pair,
                Ok(Err(WsError::Http(resp))) => {
                    let code = resp.status().as_u16();
                    if code == 401 || code == 403 {
                        return HubSocketOutcome::HttpRejected(code);
                    }
                    return HubSocketOutcome::Failed(format!("Hub WS rejected with HTTP {code}"));
                }
                Ok(Err(e)) => {
                    return HubSocketOutcome::Failed(format!("Hub WS connect failed: {e}"));
                }
                Err(_) => return HubSocketOutcome::Failed("Hub WS connect timed out".to_owned()),
            };

            let (mut sink, mut stream) = ws_stream.split();
            let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
            on_connected(out_tx.clone());

            let writer_cancel = cancel.clone();
            let writer = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = writer_cancel.cancelled() => {
                            let _ = sink.send(WsMessage::Close(None)).await;
                            break;
                        }
                        msg = out_rx.recv() => {
                            match msg {
                                Some(text) => {
                                    if sink.send(WsMessage::Text(text.into())).await.is_err() {
                                        break;
                                    }
                                }
                                None => break,
                            }
                        }
                    }
                }
            });

            let outcome = loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break HubSocketOutcome::Cancelled,
                    next = stream.next() => {
                        match next {
                            Some(Ok(WsMessage::Text(text))) => {
                                on_message(text.to_string(), out_tx.clone());
                            }
                            Some(Ok(WsMessage::Ping(_))) | Some(Ok(WsMessage::Pong(_))) => {}
                            Some(Ok(WsMessage::Close(frame))) => {
                                let (code, reason) = match frame {
                                    Some(cf) => (u16::from(cf.code), cf.reason.to_string()),
                                    None => (1000, String::new()),
                                };
                                break HubSocketOutcome::Closed { code, reason };
                            }
                            Some(Ok(WsMessage::Binary(_))) | Some(Ok(WsMessage::Frame(_))) => {}
                            Some(Err(e)) => {
                                break HubSocketOutcome::Failed(format!("Hub WS read error: {e}"));
                            }
                            None => {
                                break HubSocketOutcome::Closed {
                                    code: 1006,
                                    reason: "connection dropped".to_owned(),
                                };
                            }
                        }
                    }
                }
            };

            drop(out_tx);
            writer.abort();
            outcome
        })
    }
}

// ── Retry Policy ─────────────────────────────────────────────────────────────

/// Bounded exponential backoff configuration for **Hub** reconnection attempts.
#[derive(Debug, Clone, Copy)]
pub struct HubRetryPolicy {
    /// Delay before first retry.
    pub base_delay: Duration,
    /// Upper bound on backoff delay.
    pub max_delay: Duration,
}

impl Default for HubRetryPolicy {
    fn default() -> Self {
        Self {
            base_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(30),
        }
    }
}

impl HubRetryPolicy {
    /// Returns the backoff delay for zero-indexed retry `attempt`.
    pub fn delay_for(&self, attempt: u32) -> Duration {
        let mult = 1u32.checked_shl(attempt.min(16)).unwrap_or(u32::MAX);
        self.base_delay.saturating_mul(mult).min(self.max_delay)
    }
}

// ── Controller ───────────────────────────────────────────────────────────────

/// Configuration options for [`HubRelationshipController`].
pub struct HubControllerOptions {
    /// `$LYREL_HOME` directory holding `hub-relationship.json`.
    pub lyrel_home: PathBuf,
    /// Local host name reported during enrollment.
    pub hostname: String,
    /// Local daemon `serverId`.
    pub server_id: String,
    /// SHA-256 fingerprint of the daemon public key (never a private key).
    pub daemon_key_fingerprint: String,
    /// Outbound direct HTTP/WS transport implementation.
    pub remote: Arc<dyn HubRemote>,
    /// Exponential backoff policy.
    pub retry_policy: HubRetryPolicy,
}

struct InnerState {
    record: Option<PersistedRelationshipRecord>,
    state: HubRelationshipState,
    connected_at: Option<String>,
    last_error: Option<String>,
    generation: u64,
    active_cancel: Option<CancellationToken>,
    outbound_tx: Option<mpsc::UnboundedSender<String>>,
    reconnect_attempts: u32,
}

/// Manages the daemon's single outbound **Hub** relationship lifecycle.
pub struct HubRelationshipController {
    file_path: PathBuf,
    hostname: String,
    server_id: String,
    daemon_key_fingerprint: String,
    remote: Arc<dyn HubRemote>,
    retry_policy: HubRetryPolicy,
    inner: Arc<Mutex<InnerState>>,
    perm_update_lock: AsyncMutex<()>,
    session_handler: Mutex<Option<Arc<dyn HubSessionHandler>>>,
}

impl HubRelationshipController {
    /// Loads existing state from `$LYREL_HOME/hub-relationship.json` (auto-migrating legacy
    /// `hub.execution.*` permissions if present).
    pub fn new(options: HubControllerOptions) -> Self {
        let file_path = options.lyrel_home.join(HUB_RELATIONSHIP_FILE);
        let (record, state, last_error) = load_persisted_relationship(&file_path);
        Self {
            file_path,
            hostname: options.hostname,
            server_id: options.server_id,
            daemon_key_fingerprint: options.daemon_key_fingerprint,
            remote: options.remote,
            retry_policy: options.retry_policy,
            inner: Arc::new(Mutex::new(InnerState {
                record,
                state,
                connected_at: None,
                last_error,
                generation: 0,
                active_cancel: None,
                outbound_tx: None,
                reconnect_attempts: 0,
            })),
            perm_update_lock: AsyncMutex::new(()),
            session_handler: Mutex::new(None),
        }
    }

    /// Returns the absolute path to `hub-relationship.json`.
    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    /// Registers the handler that executes authorized inbound **Hub** RPCs.
    pub fn set_session_handler(&self, handler: Arc<dyn HubSessionHandler>) {
        *self
            .session_handler
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(handler);
    }

    /// Returns a sanitized snapshot of the current relationship status.
    pub fn status(&self) -> HubRelationshipStatus {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        HubRelationshipStatus {
            state: guard.state,
            daemon_id: guard.record.as_ref().map(|r| r.daemon_id().to_owned()),
            hub_origin: guard.record.as_ref().map(|r| r.hub_origin().to_owned()),
            permissions: guard
                .record
                .as_ref()
                .map(|r| r.permissions().to_vec())
                .unwrap_or_default(),
            connected_at: guard.connected_at.clone(),
            last_error: guard.last_error.clone(),
        }
    }

    /// Returns the total number of reconnect attempts scheduled so far (useful for observability/tests).
    pub fn reconnect_attempts(&self) -> u32 {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reconnect_attempts
    }

    /// Resumes an active outbound socket on daemon startup (does not reconnect if `revoked`).
    pub fn start(self: &Arc<Self>) {
        let active_creds = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let maybe_creds = if let Some(PersistedRelationshipRecord::Active {
                relationship,
                credential,
                transport,
                ..
            }) = guard.record.as_ref()
            {
                Some(HubSocketCredentials {
                    daemon_id: relationship.daemon_id.clone(),
                    web_socket_url: transport.web_socket_url.clone(),
                    credential: credential.secret.clone(),
                })
            } else {
                None
            };
            if let Some(creds) = maybe_creds {
                guard.generation += 1;
                let generation = guard.generation;
                guard.state = HubRelationshipState::Connecting;
                Some((generation, creds))
            } else {
                None
            }
        };
        if let Some((generation, creds)) = active_creds {
            self.spawn_socket_loop(generation, creds, false);
        }
    }

    /// Cancels all active sockets and background retry tasks gracefully.
    pub fn stop(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.generation += 1;
        guard.outbound_tx = None;
        if let Some(cancel) = guard.active_cancel.take() {
            cancel.cancel();
        }
    }

    /// Enrolls with a **Hub** and starts the pure-outbound direct WebSocket connection.
    ///
    /// Initial enrollment defaults to **zero** execution permissions unless explicitly passed.
    /// Legacy `hub.execution.*` strings are auto-migrated to `hub.execute`.
    pub async fn connect(
        self: &Arc<Self>,
        hub_url: &str,
        token: &str,
        raw_permissions: &[String],
        caller_permissions: &[DaemonPermission],
    ) -> Result<HubRelationshipStatus, HubError> {
        let hub_origin = normalize_hub_url(hub_url)?;
        if token.trim().is_empty() {
            return Err(HubError::InvalidState(
                "Hub enrollment token must not be empty".to_owned(),
            ));
        }
        let permissions = parse_and_migrate_hub_permissions(raw_permissions)?;
        assert_within_ceiling(&permissions, caller_permissions)?;

        let (pending, generation) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref existing) = guard.record {
                match existing {
                    PersistedRelationshipRecord::Revoked { .. } => {}
                    _ => {
                        return Err(HubError::InvalidState(
                            "This daemon already has a Hub relationship".to_owned(),
                        ));
                    }
                }
            }
            let daemon_id = Uuid::new_v4().to_string();
            let idempotency_key = Uuid::new_v4().to_string();
            let secret = generate_random_secret();
            let pending = PersistedRelationshipRecord::Pending {
                version: 2,
                relationship: RelationshipMeta {
                    daemon_id,
                    idempotency_key,
                    hub_origin: hub_origin.clone(),
                    created_at: now_iso(),
                    permissions: permissions.clone(),
                },
                credential: RelationshipCredential { secret },
                enrollment: EnrollmentToken {
                    token: token.to_owned(),
                },
                identity: RelationshipIdentity {
                    server_id: self.server_id.clone(),
                    daemon_key_fingerprint: self.daemon_key_fingerprint.clone(),
                },
            };
            write_json_atomic(&self.file_path, &pending)?;
            guard.generation += 1;
            let generation = guard.generation;
            guard.record = Some(pending.clone());
            guard.state = HubRelationshipState::Connecting;
            guard.connected_at = None;
            guard.last_error = None;
            guard.reconnect_attempts = 0;
            (pending, generation)
        };

        let PersistedRelationshipRecord::Pending {
            relationship,
            credential,
            enrollment,
            identity,
            ..
        } = pending
        else {
            unreachable!()
        };

        let verifier = sha256_b64url(&credential.secret);
        let enroll_res = self
            .remote
            .enroll(HubEnrollmentRequest {
                daemon_id: relationship.daemon_id.clone(),
                idempotency_key: relationship.idempotency_key.clone(),
                hub_origin: relationship.hub_origin.clone(),
                token: enrollment.token,
                hostname: self.hostname.clone(),
                server_id: identity.server_id,
                daemon_public_key: identity.daemon_key_fingerprint,
                credential_verifier: verifier,
                permissions: relationship.permissions.clone(),
            })
            .await;

        let enrolled = match enroll_res {
            Ok(res) => res,
            Err(err @ HubError::AuthRejected { .. }) => {
                // HTTP 401/403 during enrollment -> delete pending credentials, transition to revoked.
                self.revoke_permanently(generation, format!("Hub rejected enrollment ({})", err));
                return Err(err);
            }
            Err(err) => {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if guard.generation == generation {
                    guard.last_error = Some(sanitize_error_message(&err.to_string()));
                    guard.state = HubRelationshipState::NotConnected;
                    guard.record = None;
                    let _ = remove_file_if_exists(&self.file_path);
                }
                return Err(err);
            }
        };

        if enrolled.daemon_id != relationship.daemon_id {
            self.revoke_permanently(
                generation,
                "Hub enrollment response daemonId did not match".to_owned(),
            );
            return Err(HubError::Remote(
                "Hub enrollment response daemonId mismatch".to_owned(),
            ));
        }
        let returned_perms = parse_and_migrate_hub_permissions(&enrolled.permissions)?;
        if !permissions_equal(&returned_perms, &relationship.permissions) {
            self.revoke_permanently(
                generation,
                "Hub enrollment response permissions did not match".to_owned(),
            );
            return Err(HubError::Remote(
                "Hub enrollment response permissions mismatch".to_owned(),
            ));
        }
        let validated_ws_url =
            ensure_ws_matches_hub_origin(&relationship.hub_origin, &enrolled.web_socket_url)?;

        let active = PersistedRelationshipRecord::Active {
            version: 2,
            relationship: relationship.clone(),
            credential: credential.clone(),
            transport: RelationshipTransport {
                kind: "direct_websocket".to_owned(),
                web_socket_url: validated_ws_url.clone(),
            },
        };

        let creds = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.generation != generation {
                return Err(HubError::InvalidState(
                    "Hub connection was cancelled during enrollment".to_owned(),
                ));
            }
            write_json_atomic(&self.file_path, &active)?;
            guard.record = Some(active);
            guard.state = HubRelationshipState::Connecting;
            HubSocketCredentials {
                daemon_id: relationship.daemon_id,
                web_socket_url: validated_ws_url,
                credential: credential.secret,
            }
        };

        self.spawn_socket_loop(generation, creds, false);
        Ok(self.status())
    }

    /// Updates effective permissions granted to the active **Hub** relationship.
    ///
    /// Auto-migrates legacy `hub.execution.*` strings to `hub.execute`. Enforces `access.manage`
    /// and caller permission ceiling on `grant`.
    pub async fn update_permissions(
        self: &Arc<Self>,
        raw_grant: &[String],
        raw_revoke: &[String],
        caller_permissions: &[DaemonPermission],
    ) -> Result<HubRelationshipStatus, HubError> {
        let _queue_guard = self.perm_update_lock.lock().await;
        if !caller_permissions.contains(&DaemonPermission::AccessManage) {
            return Err(HubError::PermissionDenied(
                "Caller lacks permission to manage Hub access: access.manage".to_owned(),
            ));
        }
        let grant = parse_and_migrate_hub_permissions(raw_grant)?;
        let revoke = parse_and_migrate_hub_permissions(raw_revoke)?;
        assert_within_ceiling(&grant, caller_permissions)?;

        let grant_set: BTreeSet<&str> = grant.iter().map(|p| perm_sort_key(*p)).collect();
        for p in &revoke {
            if grant_set.contains(perm_sort_key(*p)) {
                return Err(HubError::InvalidPermission(format!(
                    "permission '{}' cannot be both granted and revoked",
                    perm_sort_key(*p)
                )));
            }
        }

        let (generation, expected_daemon_id, hub_origin, credential, next_permissions) = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(PersistedRelationshipRecord::Active {
                relationship,
                credential,
                ..
            }) = guard.record.as_ref()
            else {
                return Err(HubError::InvalidState(
                    "This daemon is not connected to a Hub".to_owned(),
                ));
            };
            let revoke_set: BTreeSet<&str> = revoke.iter().map(|p| perm_sort_key(*p)).collect();
            let mut merged: BTreeSet<&str> = relationship
                .permissions
                .iter()
                .map(|p| perm_sort_key(*p))
                .filter(|k| !revoke_set.contains(*k))
                .collect();
            for p in &grant {
                merged.insert(perm_sort_key(*p));
            }
            let next_perms: Vec<DaemonPermission> =
                merged.into_iter().map(perm_from_sort_key).collect();
            (
                guard.generation,
                relationship.daemon_id.clone(),
                relationship.hub_origin.clone(),
                credential.secret.clone(),
                next_perms,
            )
        };

        let remote_res = self
            .remote
            .update_permissions(HubPermissionUpdateRequest {
                daemon_id: expected_daemon_id.clone(),
                hub_origin: hub_origin.clone(),
                credential: credential.clone(),
                permissions: next_permissions.clone(),
            })
            .await;

        let returned_raw = match remote_res {
            Ok(perms) => perms,
            Err(err @ HubError::AuthRejected { status_code }) => {
                self.revoke_permanently(
                    generation,
                    format!("Hub rejected permission update ({status_code})"),
                );
                return Err(err);
            }
            Err(err) => return Err(err),
        };

        let returned_perms = parse_and_migrate_hub_permissions(&returned_raw)?;
        if !permissions_equal(&returned_perms, &next_permissions) {
            return Err(HubError::Remote(
                "Hub permission response did not match the requested grant".to_owned(),
            ));
        }

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(PersistedRelationshipRecord::Active {
            version,
            relationship,
            credential: existing_cred,
            transport,
        }) = guard.record.clone()
        else {
            return Err(HubError::InvalidState(
                "Hub relationship changed while updating permissions".to_owned(),
            ));
        };
        if relationship.daemon_id != expected_daemon_id
            || relationship.hub_origin != hub_origin
            || existing_cred.secret != credential
        {
            return Err(HubError::InvalidState(
                "Hub relationship changed while updating permissions".to_owned(),
            ));
        }
        let updated = PersistedRelationshipRecord::Active {
            version,
            relationship: RelationshipMeta {
                permissions: next_permissions,
                ..relationship
            },
            credential: existing_cred,
            transport,
        };
        write_json_atomic(&self.file_path, &updated)?;
        guard.record = Some(updated);
        guard.last_error = None;
        Ok(HubRelationshipStatus {
            state: guard.state,
            daemon_id: guard.record.as_ref().map(|r| r.daemon_id().to_owned()),
            hub_origin: guard.record.as_ref().map(|r| r.hub_origin().to_owned()),
            permissions: guard
                .record
                .as_ref()
                .map(|r| r.permissions().to_vec())
                .unwrap_or_default(),
            connected_at: guard.connected_at.clone(),
            last_error: None,
        })
    }

    /// Disconnects the active **Hub** relationship and removes local relationship credentials.
    pub async fn disconnect(
        &self,
        force: bool,
    ) -> Result<(HubRelationshipStatus, Option<String>), HubError> {
        let revoke_req = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.generation += 1;
            guard.outbound_tx = None;
            if let Some(cancel) = guard.active_cancel.take() {
                cancel.cancel();
            }
            match guard.record.clone() {
                Some(PersistedRelationshipRecord::Active {
                    relationship,
                    credential,
                    transport,
                    ..
                }) => {
                    let disc = PersistedRelationshipRecord::Disconnecting {
                        version: 2,
                        relationship: relationship.clone(),
                        credential: credential.clone(),
                        transport: Some(transport),
                    };
                    let _ = write_json_atomic(&self.file_path, &disc);
                    guard.record = Some(disc);
                    guard.state = HubRelationshipState::Disconnecting;
                    Some(HubRevocationRequest {
                        daemon_id: relationship.daemon_id,
                        hub_origin: relationship.hub_origin,
                        credential: credential.secret,
                    })
                }
                Some(PersistedRelationshipRecord::Pending {
                    relationship,
                    credential,
                    ..
                }) => Some(HubRevocationRequest {
                    daemon_id: relationship.daemon_id,
                    hub_origin: relationship.hub_origin,
                    credential: credential.secret,
                }),
                _ => None,
            }
        };

        let mut warning = None;
        if !force
            && let Some(req) = revoke_req
            && let Err(err) = self.remote.revoke(req).await
        {
            warning = Some(format!(
                "Hub could not be reached; local relationship removed ({})",
                sanitize_error_message(&err.to_string())
            ));
        }

        let _ = remove_file_if_exists(&self.file_path);
        let status = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.record = None;
            guard.state = HubRelationshipState::NotConnected;
            guard.connected_at = None;
            guard.last_error = None;
            guard.reconnect_attempts = 0;
            HubRelationshipStatus {
                state: guard.state,
                daemon_id: None,
                hub_origin: None,
                permissions: Vec::new(),
                connected_at: None,
                last_error: None,
            }
        };
        Ok((status, warning))
    }

    /// Sends one raw JSON frame over the active outbound **Hub** WebSocket, if connected.
    pub fn send_to_hub(&self, raw_json: String) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref tx) = guard.outbound_tx {
            tx.send(raw_json).is_ok()
        } else {
            false
        }
    }

    fn spawn_socket_loop(
        self: &Arc<Self>,
        generation: u64,
        creds: HubSocketCredentials,
        is_reconnect: bool,
    ) {
        let cancel = CancellationToken::new();
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.generation != generation {
                return;
            }
            if let Some(prev) = guard.active_cancel.replace(cancel.clone()) {
                prev.cancel();
            }
            guard.state = if is_reconnect {
                HubRelationshipState::Reconnecting
            } else {
                HubRelationshipState::Connecting
            };
        }

        let controller = Arc::clone(self);
        tokio::spawn(async move {
            let on_connected_ctrl = Arc::clone(&controller);
            let on_connected = Box::new(move |tx: mpsc::UnboundedSender<String>| {
                let mut guard = on_connected_ctrl
                    .inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if guard.generation == generation {
                    guard.state = HubRelationshipState::Connected;
                    guard.connected_at = Some(now_iso());
                    guard.last_error = None;
                    guard.outbound_tx = Some(tx);
                    guard.reconnect_attempts = 0;
                }
            });

            let on_msg_ctrl = Arc::clone(&controller);
            let daemon_id_for_msg = creds.daemon_id.clone();
            let on_message: Arc<dyn Fn(String, mpsc::UnboundedSender<String>) + Send + Sync> =
                Arc::new(move |raw_json: String, tx: mpsc::UnboundedSender<String>| {
                    let handler = on_msg_ctrl
                        .session_handler
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    let Some(handler) = handler else {
                        return;
                    };
                    let perms = on_msg_ctrl
                        .inner
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .record
                        .as_ref()
                        .map(|r| r.permissions().to_vec())
                        .unwrap_or_default();
                    let did = daemon_id_for_msg.clone();
                    tokio::spawn(async move {
                        handler.handle_message(&did, perms, raw_json, tx).await;
                    });
                });

            let outcome = controller
                .remote
                .run_socket(creds.clone(), cancel.clone(), on_connected, on_message)
                .await;

            // Clear live outbound sender.
            {
                let mut guard = controller.inner.lock().unwrap_or_else(|e| e.into_inner());
                if guard.generation == generation {
                    guard.outbound_tx = None;
                }
            }

            controller.handle_socket_outcome(generation, creds, outcome);
        });
    }

    fn handle_socket_outcome(
        self: &Arc<Self>,
        generation: u64,
        creds: HubSocketCredentials,
        outcome: HubSocketOutcome,
    ) {
        match outcome {
            HubSocketOutcome::Cancelled => {}
            HubSocketOutcome::HttpRejected(status_code) => {
                // HTTP 401/403 -> delete relationship credentials permanently & stop reconnecting.
                self.revoke_permanently(
                    generation,
                    format!("Hub rejected socket authentication ({status_code})"),
                );
            }
            HubSocketOutcome::Closed { code, reason }
                if code == HUB_CLOSE_CODE_FORBIDDEN && reason == HUB_PERMISSION_MISMATCH_REASON =>
            {
                // Exact 4403 permission mismatch -> KEEP credentials, record hint, reconnect.
                self.schedule_reconnect(
                    generation,
                    creds,
                    Some(HUB_PERMISSION_MISMATCH_HINT.to_owned()),
                );
            }
            HubSocketOutcome::Closed { code, .. } if code == HUB_CLOSE_CODE_FORBIDDEN => {
                // Any other 4403 -> delete relationship credentials permanently & stop reconnecting.
                self.revoke_permanently(generation, "Hub revoked this relationship".to_owned());
            }
            HubSocketOutcome::Closed { code, reason } => {
                let sanitized = if reason.is_empty() {
                    format!("Hub connection closed ({code})")
                } else {
                    format!(
                        "Hub connection closed ({code}): {}",
                        sanitize_error_message(&reason)
                    )
                };
                self.schedule_reconnect(generation, creds, Some(sanitized));
            }
            HubSocketOutcome::Failed(msg) => {
                self.schedule_reconnect(generation, creds, Some(sanitize_error_message(&msg)));
            }
        }
    }

    fn revoke_permanently(&self, generation: u64, reason: String) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.generation != generation {
            return;
        }
        guard.generation += 1;
        guard.outbound_tx = None;
        if let Some(cancel) = guard.active_cancel.take() {
            cancel.cancel();
        }
        let sanitized_record =
            guard
                .record
                .as_ref()
                .map(|r| PersistedRelationshipRecord::Revoked {
                    version: 2,
                    relationship: SanitizedRelationshipMeta {
                        daemon_id: r.daemon_id().to_owned(),
                        hub_origin: r.hub_origin().to_owned(),
                        created_at: now_iso(),
                        permissions: r.permissions().to_vec(),
                    },
                    transport: None,
                    reason: Some(reason.clone()),
                });
        // Security invariant: atomically DELETE local relationship credentials on permanent revocation.
        let _ = remove_file_if_exists(&self.file_path);
        guard.record = sanitized_record;
        guard.state = HubRelationshipState::Revoked;
        guard.connected_at = None;
        guard.last_error = Some(reason);
    }

    fn schedule_reconnect(
        self: &Arc<Self>,
        generation: u64,
        creds: HubSocketCredentials,
        reason: Option<String>,
    ) {
        let (delay, cancel) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.generation != generation {
                return;
            }
            let Some(PersistedRelationshipRecord::Active { .. }) = guard.record else {
                return;
            };
            let attempt = guard.reconnect_attempts;
            guard.reconnect_attempts = guard.reconnect_attempts.saturating_add(1);
            guard.state = HubRelationshipState::Reconnecting;
            if let Some(msg) = reason {
                guard.last_error = Some(msg);
            }
            let cancel = CancellationToken::new();
            if let Some(prev) = guard.active_cancel.replace(cancel.clone()) {
                prev.cancel();
            }
            (self.retry_policy.delay_for(attempt), cancel)
        };

        let controller = Arc::clone(self);
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(delay) => {}
            }
            let still_active = {
                let guard = controller.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.generation == generation
                    && matches!(
                        guard.record,
                        Some(PersistedRelationshipRecord::Active { .. })
                    )
            };
            if still_active {
                controller.spawn_socket_loop(generation, creds, true);
            }
        });
    }
}

// ── Helpers ──────────────────────────────────────────────────────────────────

fn load_persisted_relationship(
    file_path: &Path,
) -> (
    Option<PersistedRelationshipRecord>,
    HubRelationshipState,
    Option<String>,
) {
    if !file_path.exists() {
        return (None, HubRelationshipState::NotConnected, None);
    }
    let Ok(bytes) = read_file_with_retry(file_path) else {
        return (None, HubRelationshipState::NotConnected, None);
    };
    let Ok(mut raw_val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return (
            None,
            HubRelationshipState::NotConnected,
            Some("Corrupt hub-relationship.json ignored".to_owned()),
        );
    };

    // Auto-migrate legacy `hub.execution.*` permission strings in persisted relationship JSON.
    let mut migrated = false;
    if let Some(perms_val) = raw_val
        .get_mut("relationship")
        .and_then(|r| r.get_mut("permissions"))
        .and_then(|p| p.as_array_mut())
    {
        let raw_strs: Vec<String> = perms_val
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        if raw_strs
            .iter()
            .any(|s| is_legacy_hub_execution_permission(s))
            && let Ok(parsed) = parse_and_migrate_hub_permissions(&raw_strs)
            && let Ok(serde_json::Value::Array(new_arr)) = serde_json::to_value(&parsed)
        {
            *perms_val = new_arr;
            migrated = true;
        }
    }

    let Ok(record) = serde_json::from_value::<PersistedRelationshipRecord>(raw_val) else {
        return (
            None,
            HubRelationshipState::NotConnected,
            Some("Unsupported hub-relationship.json schema ignored".to_owned()),
        );
    };

    if migrated {
        let _ = write_json_atomic(file_path, &record);
    }

    match &record {
        PersistedRelationshipRecord::Disconnecting { .. } => {
            let _ = remove_file_if_exists(file_path);
            (None, HubRelationshipState::NotConnected, None)
        }
        PersistedRelationshipRecord::Revoked { reason, .. } => {
            let _ = remove_file_if_exists(file_path);
            (
                Some(record.clone()),
                HubRelationshipState::Revoked,
                reason.clone(),
            )
        }
        PersistedRelationshipRecord::Pending { .. }
        | PersistedRelationshipRecord::Active { .. } => {
            (Some(record), HubRelationshipState::Connecting, None)
        }
    }
}

fn remove_file_if_exists(path: &Path) -> Result<(), HubError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(HubError::Storage(err.to_string())),
    }
}

fn generate_random_secret() -> String {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).expect("OS CSPRNG unavailable");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

fn sha256_b64url(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

fn url_encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn sanitize_error_message(msg: &str) -> String {
    let trimmed = msg.trim();
    if trimmed.len() > 240 {
        format!("{}...", &trimmed[..240])
    } else {
        trimmed.to_owned()
    }
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Computes SHA-256 fingerprint of a daemon public key (never private material).
pub fn daemon_public_key_fingerprint(public_key_bytes: &[u8]) -> String {
    let digest = Sha256::digest(public_key_bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}
