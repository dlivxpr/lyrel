//! Typed DTOs and pure JSON parsers for Slice 4 (`Relay`, `Access`, **Pairing invitation**,
//! **Connected host**, **Hub**, Triggers-as-Code, and `network-tunnel`).
//!
//! All types and parsers are `wasm32`-clean with zero panics and never echo sensitive tokens,
//! passwords, or private keys in error messages.

use nsh_core::prelude::*;
use serde_json::Value;

use crate::error::{CODE_RPC_ERROR, coded_error};
use crate::qr_codec::{ParsedPairingLinkDto, encode_pairing_qr_data_url};

/// Result of `HostRuntime.pairAndConnect`, combining parsed link metadata and live host summary.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct PairAndConnectResultDto {
    /// Stable client-side host identifier.
    pub host_id: String,
    /// Human-readable host label.
    pub label: String,
    /// Transport used (`"relay"` or `"directWs"`).
    pub transport: String,
    /// Connection state after admission (always `"connected"` on success).
    pub state: String,
    /// Authoritative daemon `serverId` once admitted.
    pub server_id: Option<String>,
    /// Negotiated subscription ownership (`"modern"` or `"legacy"`).
    pub subscription_ownership: Option<String>,
    /// Minimum security mode enforced (`"protected"` for Relay links).
    pub minimum_security_mode: Option<String>,
    /// Non-secret metadata parsed from the pairing link (`invite` / `password` omitted).
    pub link_kind: String,
}

/// Input payload for `HostApi.updateRelayConfig`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct RelayConfigInputDto {
    /// Opt-in flag enabling or disabling outbound relay connectivity.
    pub enabled: bool,
    /// Optional official or self-hosted `getpaseo/paseo-relay` `host:port` endpoint.
    pub endpoint: Option<String>,
    /// Optional TLS toggle for the actual outbound daemon → relay WebSocket connection.
    pub use_tls: Option<bool>,
    /// Optional TLS toggle advertised inside public pairing offers (independent of `use_tls`).
    pub public_use_tls: Option<bool>,
    /// Optional rotatable `v: 3` relay route ID (`^rt-[a-z2-7]{52}$`).
    pub route_id: Option<String>,
    /// Optional pairing URL base prefixed to `#offer=...`.
    pub pairing_base_url: Option<String>,
}

/// Secret-free snapshot of daemon **Relay** configuration and live connection state.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct RelayStatusDto {
    /// Whether outbound relay connectivity is enabled.
    pub enabled: bool,
    /// Connection state (`"disabled"`, `"connecting"`, `"connected"`, `"backoff"`, or `"error"`).
    pub state: String,
    /// Configured relay `host:port` endpoint.
    pub endpoint: String,
    /// TLS flag used for the actual outbound relay WebSocket connection.
    pub use_tls: bool,
    /// TLS flag advertised in public pairing offers.
    pub public_use_tls: bool,
    /// Protected pairing URL carrying `#offer=...` when enabled.
    pub pairing_url: Option<String>,
    /// Redacted last connection error, if any.
    pub last_error: Option<String>,
}

/// Access control policy snapshot returned by `access.status.get` and `access.policy.set`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessPolicyDto {
    /// Policy mode: `"open"` or `"protected"`.
    pub mode: String,
    /// One-way latch: once `true`, relay sessions always require authentication.
    pub relay_requires_auth: bool,
    /// RFC 3339 timestamp of the last policy update.
    pub updated_at: String,
}

/// Caller identity and effective grants returned by `access.status.get`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessCurrentAccountDto {
    /// Principal / account ID.
    pub id: String,
    /// Whether this account is a service account.
    pub service: bool,
    /// Display label.
    pub label: String,
    /// Optional custom avatar revision token.
    pub avatar_revision: Option<String>,
    /// Effective additive daemon permissions held by the calling session.
    pub permissions: Vec<String>,
}

/// Combined response for `HostApi.accessStatusGet`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessStatusDto {
    /// Current host access policy.
    pub policy: AccessPolicyDto,
    /// Calling principal identity and permissions.
    pub current_account: AccessCurrentAccountDto,
}

/// Input payload for `HostApi.accessPolicySet`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessPolicySetInputDto {
    /// Optional target mode (`"open"` or `"protected"`).
    pub mode: Option<String>,
    /// Optional one-way latch setting requiring relay auth even in `"open"` mode.
    pub relay_requires_auth: Option<bool>,
}

/// Response for `HostApi.accessPolicySet`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessPolicySetResultDto {
    /// Applied host access policy.
    pub policy: AccessPolicyDto,
    /// Caller's enrolled device credential ID, if authenticated via device key.
    pub enrolled_credential_id: Option<String>,
    /// Number of unprotected relay sessions immediately disconnected by tightening policy.
    pub disconnected_session_count: u32,
}

/// Enrolled Ed25519 device credential summary.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessCredentialDto {
    /// Credential identifier (`cred_...`).
    pub id: String,
    /// Owning account identifier.
    pub account_id: String,
    /// Signature algorithm (e.g. `"ed25519"`).
    pub alg: String,
    /// Base64-encoded public key.
    pub public_key_b64: String,
    /// Device display label.
    pub label: String,
    /// Client type (e.g. `"browser"`, `"mobile"`, `"cli"`).
    pub client_type: String,
    /// Creation timestamp (RFC 3339).
    pub created_at: String,
    /// Last authentication timestamp (RFC 3339).
    pub last_used_at: String,
    /// Optional revocation timestamp (RFC 3339).
    pub revoked_at: Option<String>,
}

/// Principal / account entry returned by `access.accounts.list` and `access.account.update`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessAccountDto {
    /// Account identifier.
    pub id: String,
    /// Whether this entry represents a service account.
    pub service: bool,
    /// Display label.
    pub label: String,
    /// Optional custom avatar revision token.
    pub avatar_revision: Option<String>,
    /// Explicit additive grants (only exposed to `access.manage` callers).
    pub permissions: Option<Vec<String>>,
    /// Creation timestamp (only exposed to `access.manage` callers).
    pub created_at: Option<String>,
    /// Enrolled device credentials visible to the caller.
    pub credentials: Option<Vec<AccessCredentialDto>>,
}

/// Summary of an active (unconsumed, unrevoked) pairing invitation.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessInvitationSummaryDto {
    /// Invitation identifier.
    pub id: String,
    /// Target kind: `"existing_account"` or `"new_account"`.
    pub target_kind: String,
    /// Target account ID when `target_kind == "existing_account"`.
    pub target_account_id: Option<String>,
    /// Target display label when `target_kind == "new_account"`.
    pub target_label: Option<String>,
    /// Explicit additive permission grants when `target_kind == "new_account"`.
    pub target_permissions: Option<Vec<String>>,
    /// Expiration timestamp (RFC 3339).
    pub expires_at: String,
    /// Issuing account ID.
    pub created_by_account_id: String,
    /// Creation timestamp (RFC 3339).
    pub created_at: String,
}

/// Response for `HostApi.accessAccountsList`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessAccountsListResultDto {
    /// Active non-revoked accounts visible to the caller.
    pub accounts: Vec<AccessAccountDto>,
    /// Active invitations (only returned for `access.manage` callers).
    pub invitations: Option<Vec<AccessInvitationSummaryDto>>,
    /// Assigned subscription ID when `observe: true`.
    pub subscription_id: Option<String>,
}

/// Input payload for `HostApi.accessAccountUpdate`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessAccountUpdateInputDto {
    /// Target account ID (defaults to calling account when omitted).
    pub account_id: Option<String>,
    /// Optional replacement display label.
    pub label: Option<String>,
    /// Optional replacement explicit additive permission list.
    pub permissions: Option<Vec<String>>,
    /// Optional JSON-encoded metadata patch object.
    pub metadata_json: Option<String>,
}

/// Response for `HostApi.accessAccountRevoke`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessAccountRevokeResultDto {
    /// Target account ID.
    pub account_id: String,
    /// Whether the account was newly revoked.
    pub revoked: bool,
}

/// Response for `HostApi.accessCredentialRevoke`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessCredentialRevokeResultDto {
    /// Target credential ID.
    pub credential_id: String,
    /// Whether the credential was newly revoked.
    pub revoked: bool,
}

/// Input payload for `HostApi.accessInvitationCreate`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessInvitationCreateInputDto {
    /// Target kind: `"new_account"` or `"existing_account"`.
    pub target_kind: String,
    /// Existing account ID when `target_kind == "existing_account"`.
    pub target_account_id: Option<String>,
    /// Display label when `target_kind == "new_account"`.
    pub target_label: Option<String>,
    /// Explicit additive grants when `target_kind == "new_account"` (never role names).
    pub target_permissions: Option<Vec<String>>,
    /// Optional lifetime in milliseconds (`1..=2592000000`, default 24 hours).
    pub expires_in_ms: Option<u64>,
}

/// Composed **Pairing invitation** links returned by `access.invitation.create`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessInviteLinksDto {
    /// App pairing URL carrying `#offer=...` with `minimumSecurityMode: "protected"`.
    pub app: Option<String>,
    /// Relay pairing URI carrying `security=protected` and `invite=...`.
    pub relay: Option<String>,
    /// Direct `tcp://` pairing URI (omitted for loopback/unspecified bind addresses).
    pub direct: Option<String>,
}

/// Response for `HostApi.accessInvitationCreate` including ready-to-render QR data URL.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessInvitationCreateResultDto {
    /// Summary metadata for the created invitation.
    pub invitation: AccessInvitationSummaryDto,
    /// Single-use plaintext invitation token (returned once; never persisted in plaintext).
    pub token: String,
    /// Composed `app`, `relay`, and `direct` pairing links.
    pub links: AccessInviteLinksDto,
    /// Self-contained `data:image/svg+xml;base64,...` QR code for `<Image src={...} />`.
    pub qr_data_url: Option<String>,
}

/// Response for `HostApi.accessInvitationList`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessInvitationListResultDto {
    /// Active unconsumed pairing invitations.
    pub invitations: Vec<AccessInvitationSummaryDto>,
}

/// Response for `HostApi.accessInvitationRevoke`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessInvitationRevokeResultDto {
    /// Target invitation ID.
    pub invitation_id: String,
    /// Whether the invitation was newly revoked.
    pub revoked: bool,
}

/// Input payload for `HostApi.accessSessionEvict` (provide exactly one field).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessSessionEvictInputDto {
    /// Specific live session ID (`sess_...`) to evict.
    pub session_id: Option<String>,
    /// Account ID whose active sessions should all be evicted.
    pub account_id: Option<String>,
}

/// Response for `HostApi.accessSessionEvict`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessSessionEvictResultDto {
    /// Count of active sessions evicted immediately.
    pub evicted: u32,
}

/// Input payload for `HostApi.accessSessionSetScope`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessSessionScopeInputDto {
    /// Target active session ID (`sess_...`).
    pub session_id: String,
    /// Optional project ID allowlist (`None` clears restriction when all lists are omitted).
    pub project_ids: Option<Vec<String>>,
    /// Optional workspace ID allowlist.
    pub workspace_ids: Option<Vec<String>>,
    /// Optional normalized path prefix allowlist.
    pub path_prefixes: Option<Vec<String>>,
    /// When `true`, explicitly clears any session scope (`scope: null`).
    pub clear: Option<bool>,
}

/// Response for `HostApi.accessSessionSetScope`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AccessSessionSetScopeResultDto {
    /// Target active session ID.
    pub session_id: String,
    /// Whether the target session was found and updated.
    pub updated: bool,
    /// JSON-serialized applied scope (or `None` when cleared).
    pub scope_json: Option<String>,
}

/// Local daemon identity inside a **Connected host** directory snapshot.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ConnectedHostSelfDto {
    /// Local daemon `serverId`.
    pub server_id: String,
    /// Local daemon display label.
    pub label: String,
}

/// Registered remote **Connected host** summary.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ConnectedHostSummaryDto {
    /// Stable registration identifier.
    pub registration_id: String,
    /// Pinned remote daemon `serverId` (once discovered).
    pub server_id: Option<String>,
    /// Optional operator label.
    pub label: Option<String>,
    /// Owning source ID (or percent-encoded `route:<principal>:<serverId>:<producer>`).
    pub source_id: String,
    /// Owning source deduplication key.
    pub source_key: String,
    /// Whether the registration is enabled.
    pub enabled: bool,
    /// Lifecycle status (`"connecting"`, `"online"`, `"offline"`, `"error"`, or `"disabled"`).
    pub status: String,
    /// Redacted target description (never carries credentials).
    pub target_description: String,
    /// ISO-8601 timestamp of the last online connection.
    pub last_online_at: Option<String>,
    /// ISO-8601 timestamp of the next scheduled retry.
    pub next_retry_at: Option<String>,
    /// Optional redacted error code.
    pub error_code: Option<String>,
    /// Optional redacted error message.
    pub error_message: Option<String>,
    /// JSON-serialized metadata map.
    pub metadata_json: String,
}

/// Response for `HostApi.hostsList`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ConnectedHostDirectoryDto {
    /// Local daemon identity.
    pub self_info: ConnectedHostSelfDto,
    /// Registered remote hosts.
    pub hosts: Vec<ConnectedHostSummaryDto>,
    /// Optional subscription ID when `observe: true`.
    pub subscription_id: Option<String>,
}

/// Input payload for `HostApi.hostsAdd`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ConnectedHostAddInputDto {
    /// Target connection URI/spec (e.g. `ws://...`, `relay://...`, or `ssh://...`).
    pub connection: String,
    /// Optional human-readable label.
    pub label: Option<String>,
    /// Optional source deduplication key.
    pub source_key: Option<String>,
    /// Optional JSON-serialized metadata string map (`{ "k": "v" }`).
    pub metadata_json: Option<String>,
}

/// Input payload for `HostApi.hostsUpdate`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ConnectedHostUpdateInputDto {
    /// Target **Connected host** registration ID.
    pub registration_id: String,
    /// Optional replacement label (`clear_label: true` sends `null`).
    pub label: Option<String>,
    /// When `true`, explicitly clears the label (`label: null`).
    pub clear_label: Option<bool>,
    /// Optional enable/disable toggle.
    pub enabled: Option<bool>,
    /// Optional replacement connection URI/spec.
    pub connection: Option<String>,
    /// Explicit operator confirmation to unpin and replace remote identity (requires `connection`).
    pub replace_identity: Option<bool>,
    /// Optional JSON-serialized replacement metadata string map.
    pub metadata_json: Option<String>,
}

/// Response for `HostApi.hostsRemove`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ConnectedHostRemoveResultDto {
    /// Removed registration ID.
    pub registration_id: String,
    /// Always `true` on success.
    pub removed: bool,
}

/// **Hub** relationship status snapshot.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct HubStatusDto {
    /// Lifecycle state (`"not_connected"`, `"pending"`, `"active"`, `"disconnecting"`, or `"revoked"`).
    pub state: String,
    /// Assigned daemon ID on the **Hub**, if enrolled.
    pub daemon_id: Option<String>,
    /// Normalized **Hub** origin URL, if enrolled.
    pub hub_origin: Option<String>,
    /// Explicit permissions currently granted to the **Hub** (default empty; requires `hub.execute`).
    pub permissions: Vec<String>,
    /// Timestamp of the last active connection, if any.
    pub connected_at: Option<String>,
    /// Redacted last error or `4403` mismatch/revocation reason.
    pub last_error: Option<String>,
}

/// Input payload for `HostApi.hubConnect`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct HubConnectInputDto {
    /// Direct **Hub** WebSocket URL (`wss://...` or loopback `ws://...`).
    pub hub_url: String,
    /// Enrollment / pairing token (never logged).
    pub token: String,
    /// Explicit permissions granted to the **Hub** (defaults to empty zero-permission grant).
    pub permissions: Option<Vec<String>>,
}

/// Response for `HostApi.hubDisconnect`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct HubDisconnectResultDto {
    /// Updated **Hub** relationship status.
    pub status: HubStatusDto,
    /// Optional non-fatal disconnect warning.
    pub warning: Option<String>,
}

/// Input payload for `HostApi.hubUpdatePermissions`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct HubPermissionsUpdateInputDto {
    /// Permissions to grant explicitly (e.g. `["hub.execute"]`).
    pub grant: Vec<String>,
    /// Permissions to revoke explicitly.
    pub revoke: Vec<String>,
}

/// One diagnostic emitted by `lyrel-workflows` during Triggers-as-Code validation.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct TriggerDiagnosticDto {
    /// Severity level (`"error"` or `"warning"`).
    pub severity: String,
    /// Stable diagnostic code.
    pub code: String,
    /// Logical YAML/IR path.
    pub path: String,
    /// Optional 1-based line number.
    pub line: Option<u32>,
    /// Optional 1-based column number.
    pub column: Option<u32>,
    /// Human-readable message.
    pub message: String,
}

/// Validation result for one trigger YAML file.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct TriggerValidationItemDto {
    /// Trigger file name (e.g. `daily-summary.yaml`).
    pub file_name: String,
    /// Compiled workflow identifier when valid.
    pub workflow_id: Option<String>,
    /// Whether static compilation and cycle checks passed with zero errors.
    pub valid: bool,
    /// Error diagnostics.
    pub errors: Vec<TriggerDiagnosticDto>,
    /// Non-fatal warnings.
    pub warnings: Vec<TriggerDiagnosticDto>,
}

/// Aggregated result for `HostApi.validateProjectTriggers`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProjectTriggersValidationDto {
    /// Scanned directory (`"lyrel"`, `"paseo_compat"`, or `None` if absent).
    pub source_dir: Option<String>,
    /// `true` when every discovered trigger is valid.
    pub all_valid: bool,
    /// Per-file validation outcomes.
    pub triggers: Vec<TriggerValidationItemDto>,
}

/// One-time ticket response for `HostApi.networkTunnelCreateTicket`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct NetworkTunnelTicketDto {
    /// One-time opaque tunnel ticket (never logged).
    pub ticket: String,
    /// RFC 3339 expiration timestamp.
    pub expires_at: String,
    /// Expiration timestamp in Unix epoch milliseconds.
    pub expires_at_ms: i64,
    /// Ticket lifetime in milliseconds (`30000` by default).
    pub ttl_ms: u64,
    /// Binary WebSocket upgrade path on the daemon (e.g. `"/ws/tunnel"`).
    pub path: String,
}

fn payload_of(v: &Value) -> &Value {
    v.get("payload").unwrap_or(v)
}

fn req_str(v: &Value, key: &str) -> Result<String, String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            coded_error(
                CODE_RPC_ERROR,
                format!("response missing string field '{key}'"),
                false,
            )
        })
}

fn opt_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(ToOwned::to_owned)
}

fn opt_str_vec(v: &Value, key: &str) -> Option<Vec<String>> {
    v.get(key).and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(Value::as_str)
            .map(ToOwned::to_owned)
            .collect()
    })
}

fn str_vec(v: &Value, key: &str) -> Vec<String> {
    opt_str_vec(v, key).unwrap_or_default()
}

/// Parses `lyrel.relay.status.get.response` / `lyrel.relay.config.update.response` payloads.
pub fn parse_relay_status_response(resp: &Value) -> Result<RelayStatusDto, String> {
    let payload = payload_of(resp);
    let s = payload.get("status").unwrap_or(payload);
    Ok(RelayStatusDto {
        enabled: s.get("enabled").and_then(Value::as_bool).unwrap_or(false),
        state: req_str(s, "state")?,
        endpoint: req_str(s, "endpoint")?,
        use_tls: s.get("useTls").and_then(Value::as_bool).unwrap_or(false),
        public_use_tls: s
            .get("publicUseTls")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        pairing_url: opt_str(s, "pairingUrl"),
        last_error: opt_str(s, "lastError"),
    })
}

fn parse_policy(v: &Value) -> Result<AccessPolicyDto, String> {
    Ok(AccessPolicyDto {
        mode: req_str(v, "mode")?,
        relay_requires_auth: v
            .get("relayRequiresAuth")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        updated_at: opt_str(v, "updatedAt").unwrap_or_default(),
    })
}

/// Parses `access.status.get.response`.
pub fn parse_access_status_response(resp: &Value) -> Result<AccessStatusDto, String> {
    let payload = payload_of(resp);
    let policy_val = payload
        .get("policy")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing policy in access status", false))?;
    let cur = payload.get("currentAccount").ok_or_else(|| {
        coded_error(
            CODE_RPC_ERROR,
            "missing currentAccount in access status",
            false,
        )
    })?;
    Ok(AccessStatusDto {
        policy: parse_policy(policy_val)?,
        current_account: AccessCurrentAccountDto {
            id: req_str(cur, "id")?,
            service: cur.get("service").and_then(Value::as_bool).unwrap_or(false),
            label: req_str(cur, "label")?,
            avatar_revision: opt_str(cur, "avatarRevision"),
            permissions: str_vec(cur, "permissions"),
        },
    })
}

/// Parses `access.policy.set.response`.
pub fn parse_access_policy_set_response(resp: &Value) -> Result<AccessPolicySetResultDto, String> {
    let payload = payload_of(resp);
    let policy_val = payload
        .get("policy")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing policy in response", false))?;
    Ok(AccessPolicySetResultDto {
        policy: parse_policy(policy_val)?,
        enrolled_credential_id: opt_str(payload, "enrolledCredentialId"),
        disconnected_session_count: payload
            .get("disconnectedSessionCount")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
    })
}

fn parse_credential(v: &Value) -> Result<AccessCredentialDto, String> {
    Ok(AccessCredentialDto {
        id: req_str(v, "id")?,
        account_id: req_str(v, "accountId")?,
        alg: req_str(v, "alg")?,
        public_key_b64: req_str(v, "publicKeyB64")?,
        label: req_str(v, "label")?,
        client_type: opt_str(v, "clientType").unwrap_or_default(),
        created_at: opt_str(v, "createdAt").unwrap_or_default(),
        last_used_at: opt_str(v, "lastUsedAt").unwrap_or_default(),
        revoked_at: opt_str(v, "revokedAt"),
    })
}

/// Parses a single `AccountEntry` JSON object.
pub fn parse_access_account(v: &Value) -> Result<AccessAccountDto, String> {
    let credentials = match v.get("credentials").and_then(Value::as_array) {
        Some(arr) => Some(
            arr.iter()
                .map(parse_credential)
                .collect::<Result<Vec<_>, _>>()?,
        ),
        None => None,
    };
    Ok(AccessAccountDto {
        id: req_str(v, "id")?,
        service: v.get("service").and_then(Value::as_bool).unwrap_or(false),
        label: req_str(v, "label")?,
        avatar_revision: opt_str(v, "avatarRevision"),
        permissions: opt_str_vec(v, "permissions"),
        created_at: opt_str(v, "createdAt"),
        credentials,
    })
}

fn parse_invitation_summary(v: &Value) -> Result<AccessInvitationSummaryDto, String> {
    Ok(AccessInvitationSummaryDto {
        id: req_str(v, "id")?,
        target_kind: req_str(v, "targetKind")?,
        target_account_id: opt_str(v, "targetAccountId"),
        target_label: opt_str(v, "targetLabel"),
        target_permissions: opt_str_vec(v, "targetPermissions"),
        expires_at: req_str(v, "expiresAt")?,
        created_by_account_id: opt_str(v, "createdByAccountId").unwrap_or_default(),
        created_at: opt_str(v, "createdAt").unwrap_or_default(),
    })
}

/// Parses `access.accounts.list.response`.
pub fn parse_access_accounts_list_response(
    resp: &Value,
) -> Result<AccessAccountsListResultDto, String> {
    let payload = payload_of(resp);
    let accounts = payload
        .get("accounts")
        .and_then(Value::as_array)
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing accounts array", false))?
        .iter()
        .map(parse_access_account)
        .collect::<Result<Vec<_>, _>>()?;
    let invitations = match payload.get("invitations").and_then(Value::as_array) {
        Some(arr) => Some(
            arr.iter()
                .map(parse_invitation_summary)
                .collect::<Result<Vec<_>, _>>()?,
        ),
        None => None,
    };
    Ok(AccessAccountsListResultDto {
        accounts,
        invitations,
        subscription_id: opt_str(payload, "subscriptionId"),
    })
}

/// Parses `access.account.update.response`.
pub fn parse_access_account_update_response(resp: &Value) -> Result<AccessAccountDto, String> {
    let payload = payload_of(resp);
    let account = payload
        .get("account")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing account in response", false))?;
    parse_access_account(account)
}

/// Parses `access.account.revoke.response`.
pub fn parse_access_account_revoke_response(
    resp: &Value,
) -> Result<AccessAccountRevokeResultDto, String> {
    let payload = payload_of(resp);
    Ok(AccessAccountRevokeResultDto {
        account_id: req_str(payload, "accountId")?,
        revoked: payload
            .get("revoked")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// Parses `access.credential.revoke.response`.
pub fn parse_access_credential_revoke_response(
    resp: &Value,
) -> Result<AccessCredentialRevokeResultDto, String> {
    let payload = payload_of(resp);
    Ok(AccessCredentialRevokeResultDto {
        credential_id: req_str(payload, "credentialId")?,
        revoked: payload
            .get("revoked")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// Parses `access.invitation.create.response` and generates a QR data URL when a pairing link exists.
pub fn parse_access_invitation_create_response(
    resp: &Value,
) -> Result<AccessInvitationCreateResultDto, String> {
    let payload = payload_of(resp);
    let inv_val = payload
        .get("invitation")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing invitation in response", false))?;
    let links_val = payload.get("links").unwrap_or(&Value::Null);
    let links = AccessInviteLinksDto {
        app: opt_str(links_val, "app"),
        relay: opt_str(links_val, "relay"),
        direct: opt_str(links_val, "direct"),
    };
    let qr_target = links
        .app
        .as_deref()
        .or(links.relay.as_deref())
        .or(links.direct.as_deref());
    let qr_data_url = match qr_target {
        Some(url) => Some(encode_pairing_qr_data_url(url)?),
        None => None,
    };

    Ok(AccessInvitationCreateResultDto {
        invitation: parse_invitation_summary(inv_val)?,
        token: req_str(payload, "token")?,
        links,
        qr_data_url,
    })
}

/// Parses `access.invitation.list.response`.
pub fn parse_access_invitation_list_response(
    resp: &Value,
) -> Result<AccessInvitationListResultDto, String> {
    let payload = payload_of(resp);
    let invitations = payload
        .get("invitations")
        .and_then(Value::as_array)
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing invitations array", false))?
        .iter()
        .map(parse_invitation_summary)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(AccessInvitationListResultDto { invitations })
}

/// Parses `access.invitation.revoke.response`.
pub fn parse_access_invitation_revoke_response(
    resp: &Value,
) -> Result<AccessInvitationRevokeResultDto, String> {
    let payload = payload_of(resp);
    Ok(AccessInvitationRevokeResultDto {
        invitation_id: req_str(payload, "invitationId")?,
        revoked: payload
            .get("revoked")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// Parses `access.session.evict.response`.
pub fn parse_access_session_evict_response(
    resp: &Value,
) -> Result<AccessSessionEvictResultDto, String> {
    let payload = payload_of(resp);
    Ok(AccessSessionEvictResultDto {
        evicted: payload.get("evicted").and_then(Value::as_u64).unwrap_or(0) as u32,
    })
}

/// Parses `access.session.set_scope.response`.
pub fn parse_access_session_set_scope_response(
    resp: &Value,
) -> Result<AccessSessionSetScopeResultDto, String> {
    let payload = payload_of(resp);
    let scope_json = payload
        .get("scope")
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::to_string(v).ok());
    Ok(AccessSessionSetScopeResultDto {
        session_id: req_str(payload, "sessionId")?,
        updated: payload
            .get("updated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        scope_json,
    })
}

/// Parses a single `HostSummary` JSON object.
pub fn parse_connected_host_summary(v: &Value) -> Result<ConnectedHostSummaryDto, String> {
    let source = v.get("source").unwrap_or(&Value::Null);
    let err_obj = v.get("error").unwrap_or(&Value::Null);
    let metadata_json = v
        .get("metadata")
        .and_then(|m| serde_json::to_string(m).ok())
        .unwrap_or_else(|| "{}".to_owned());
    Ok(ConnectedHostSummaryDto {
        registration_id: req_str(v, "registrationId")?,
        server_id: opt_str(v, "serverId"),
        label: opt_str(v, "label"),
        source_id: opt_str(source, "id").unwrap_or_default(),
        source_key: opt_str(source, "key").unwrap_or_default(),
        enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(false),
        status: req_str(v, "status")?,
        target_description: opt_str(v, "targetDescription").unwrap_or_default(),
        last_online_at: opt_str(v, "lastOnlineAt"),
        next_retry_at: opt_str(v, "nextRetryAt"),
        error_code: opt_str(err_obj, "code").or_else(|| opt_str(v, "errorCode")),
        error_message: opt_str(err_obj, "message").or_else(|| opt_str(v, "errorMessage")),
        metadata_json,
    })
}

/// Parses `hosts.list.response`.
pub fn parse_hosts_list_response(resp: &Value) -> Result<ConnectedHostDirectoryDto, String> {
    let payload = payload_of(resp);
    let dir = payload
        .get("directory")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing directory in hosts.list", false))?;
    let self_val = dir
        .get("self")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing self in host directory", false))?;
    let hosts = dir
        .get("hosts")
        .and_then(Value::as_array)
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing hosts array", false))?
        .iter()
        .map(parse_connected_host_summary)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ConnectedHostDirectoryDto {
        self_info: ConnectedHostSelfDto {
            server_id: req_str(self_val, "serverId")?,
            label: opt_str(self_val, "label").unwrap_or_default(),
        },
        hosts,
        subscription_id: opt_str(payload, "subscriptionId"),
    })
}

/// Parses `hosts.add.response` and `hosts.update.response`.
pub fn parse_hosts_single_response(resp: &Value) -> Result<ConnectedHostSummaryDto, String> {
    let payload = payload_of(resp);
    let host = payload
        .get("host")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing host in response", false))?;
    parse_connected_host_summary(host)
}

/// Parses `hub.management.daemon.*` status objects.
pub fn parse_hub_status_response(resp: &Value) -> Result<HubStatusDto, String> {
    let payload = payload_of(resp);
    let s = payload.get("status").unwrap_or(payload);
    Ok(HubStatusDto {
        state: req_str(s, "state")?,
        daemon_id: opt_str(s, "daemonId"),
        hub_origin: opt_str(s, "hubOrigin"),
        permissions: str_vec(s, "permissions"),
        connected_at: opt_str(s, "connectedAt"),
        last_error: opt_str(s, "lastError"),
    })
}

/// Parses `hub.management.daemon.disconnect.response`.
pub fn parse_hub_disconnect_response(resp: &Value) -> Result<HubDisconnectResultDto, String> {
    let payload = payload_of(resp);
    Ok(HubDisconnectResultDto {
        status: parse_hub_status_response(payload)?,
        warning: opt_str(payload, "warning"),
    })
}

fn parse_diagnostic(v: &Value) -> TriggerDiagnosticDto {
    TriggerDiagnosticDto {
        severity: opt_str(v, "severity").unwrap_or_else(|| "error".to_owned()),
        code: opt_str(v, "code").unwrap_or_default(),
        path: opt_str(v, "path").unwrap_or_default(),
        line: v.get("line").and_then(Value::as_u64).map(|n| n as u32),
        column: v.get("column").and_then(Value::as_u64).map(|n| n as u32),
        message: opt_str(v, "message").unwrap_or_default(),
    }
}

/// Parses `lyrel.triggers.validate.response`.
pub fn parse_triggers_validate_response(
    resp: &Value,
) -> Result<ProjectTriggersValidationDto, String> {
    let payload = payload_of(resp);
    let val = payload
        .get("validation")
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing validation in response", false))?;
    let triggers = val
        .get("triggers")
        .and_then(Value::as_array)
        .ok_or_else(|| coded_error(CODE_RPC_ERROR, "missing triggers array", false))?
        .iter()
        .map(|item| {
            let errors = item
                .get("errors")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(parse_diagnostic).collect::<Vec<_>>())
                .unwrap_or_default();
            let warnings = item
                .get("warnings")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(parse_diagnostic).collect::<Vec<_>>())
                .unwrap_or_default();
            Ok(TriggerValidationItemDto {
                file_name: req_str(item, "fileName")?,
                workflow_id: opt_str(item, "workflowId"),
                valid: item.get("valid").and_then(Value::as_bool).unwrap_or(false),
                errors,
                warnings,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let all_valid = triggers.iter().all(|t| t.valid);
    Ok(ProjectTriggersValidationDto {
        source_dir: opt_str(val, "sourceDir"),
        all_valid,
        triggers,
    })
}

/// Parses `network.tunnel.create_ticket.response`.
pub fn parse_network_tunnel_ticket_response(
    resp: &Value,
) -> Result<NetworkTunnelTicketDto, String> {
    let payload = payload_of(resp);
    Ok(NetworkTunnelTicketDto {
        ticket: req_str(payload, "ticket")?,
        expires_at: req_str(payload, "expiresAt")?,
        expires_at_ms: payload
            .get("expiresAtMs")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        ttl_ms: payload
            .get("ttlMs")
            .and_then(Value::as_u64)
            .unwrap_or(30_000),
        path: opt_str(payload, "path").unwrap_or_else(|| "/ws/tunnel".to_owned()),
    })
}

/// Helper converting a `ParsedPairingLinkDto` into the summary result after admission.
pub fn build_pair_and_connect_result(
    host_id: &str,
    label: &str,
    parsed: &ParsedPairingLinkDto,
    state: &str,
    server_id: Option<String>,
    subscription_ownership: Option<String>,
) -> PairAndConnectResultDto {
    PairAndConnectResultDto {
        host_id: host_id.to_owned(),
        label: label.to_owned(),
        transport: parsed.recommended_transport.clone(),
        state: state.to_owned(),
        server_id,
        subscription_ownership,
        minimum_security_mode: parsed.minimum_security_mode.clone(),
        link_kind: parsed.kind.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use lyrel_protocol::connection_offer::{
        ConnectionOffer, OFFER_FRAGMENT_PREFIX, encode_connection_offer,
    };
    use serde_json::json;

    #[test]
    fn parses_relay_access_hosts_hub_triggers_and_tunnel_payloads() {
        let relay = parse_relay_status_response(&json!({
            "type": "lyrel.relay.status.get.response",
            "payload": {
                "requestId": "r1",
                "status": {
                    "enabled": true,
                    "state": "connecting",
                    "endpoint": "relay.example.com:443",
                    "useTls": false,
                    "publicUseTls": true,
                    "pairingUrl": "lyrel://pair#offer=abc"
                }
            }
        }))
        .unwrap();
        assert!(relay.enabled);
        assert!(!relay.use_tls);
        assert!(relay.public_use_tls);

        let access = parse_access_status_response(&json!({
            "type": "access.status.get.response",
            "payload": {
                "policy": { "mode": "protected", "relayRequiresAuth": true, "updatedAt": "2026-12-27T00:00:00Z" },
                "currentAccount": { "id": "owner", "service": false, "label": "Owner", "permissions": ["access.manage"] }
            }
        }))
        .unwrap();
        assert_eq!(access.policy.mode, "protected");
        assert!(access.policy.relay_requires_auth);
        assert_eq!(access.current_account.permissions, vec!["access.manage"]);

        let pk = STANDARD.encode([3u8; 32]);
        let offer = ConnectionOffer::new_v2(
            "srv_1",
            &pk,
            "relay.example.com:443",
            Some(true),
            Some("inv_tok".to_owned()),
        )
        .unwrap();
        let app_link = format!(
            "lyrel://pair{OFFER_FRAGMENT_PREFIX}{}",
            encode_connection_offer(&offer).unwrap()
        );
        let inv = parse_access_invitation_create_response(&json!({
            "type": "access.invitation.create.response",
            "payload": {
                "invitation": {
                    "id": "inv_1",
                    "targetKind": "new_account",
                    "targetLabel": "Phone",
                    "targetPermissions": ["workspace.read"],
                    "expiresAt": "2026-12-28T00:00:00Z",
                    "createdByAccountId": "owner",
                    "createdAt": "2026-12-27T00:00:00Z"
                },
                "token": "inv_tok",
                "links": { "app": app_link }
            }
        }))
        .unwrap();
        assert!(
            inv.qr_data_url
                .as_deref()
                .unwrap()
                .starts_with("data:image/svg+xml;base64,")
        );

        let hosts = parse_hosts_list_response(&json!({
            "type": "hosts.list.response",
            "payload": {
                "directory": {
                    "self": { "serverId": "srv_a", "label": "Host A" },
                    "hosts": [{
                        "registrationId": "reg_1",
                        "serverId": "srv_b",
                        "label": "Host B",
                        "source": { "id": "owner", "key": "k1" },
                        "metadata": { "env": "dev" },
                        "enabled": true,
                        "status": "online",
                        "targetDescription": "ws://127.0.0.1:6790/ws"
                    }]
                }
            }
        }))
        .unwrap();
        assert_eq!(hosts.self_info.server_id, "srv_a");
        assert_eq!(hosts.hosts.len(), 1);
        assert_eq!(hosts.hosts[0].status, "online");

        let hub = parse_hub_status_response(&json!({
            "type": "hub.management.daemon.get_status.response",
            "payload": {
                "status": {
                    "state": "disconnected",
                    "permissions": []
                }
            }
        }))
        .unwrap();
        assert_eq!(hub.state, "disconnected");
        assert!(hub.permissions.is_empty());

        let trig = parse_triggers_validate_response(&json!({
            "type": "lyrel.triggers.validate.response",
            "payload": {
                "validation": {
                    "sourceDir": "lyrel",
                    "triggers": [{
                        "fileName": "bad.yaml",
                        "valid": false,
                        "errors": [{ "severity": "error", "code": "YAML_SYNTAX", "path": "$", "message": "oops" }],
                        "warnings": []
                    }]
                }
            }
        }))
        .unwrap();
        assert_eq!(trig.source_dir.as_deref(), Some("lyrel"));
        assert!(!trig.all_valid);

        let ticket = parse_network_tunnel_ticket_response(&json!({
            "type": "network.tunnel.create_ticket.response",
            "payload": {
                "ticket": "tkt_abc",
                "expiresAt": "2026-12-27T00:00:30Z",
                "expiresAtMs": 1000,
                "ttlMs": 30000,
                "path": "/ws/tunnel"
            }
        }))
        .unwrap();
        assert_eq!(ticket.ttl_ms, 30_000);
        assert_eq!(ticket.path, "/ws/tunnel");
    }

    #[test]
    fn rejects_missing_required_fields() {
        assert!(parse_relay_status_response(&json!({})).is_err());
        assert!(parse_access_status_response(&json!({})).is_err());
        assert!(parse_hosts_list_response(&json!({})).is_err());
        assert!(parse_hub_status_response(&json!({})).is_err());
        assert!(parse_triggers_validate_response(&json!({})).is_err());
        assert!(parse_network_tunnel_ticket_response(&json!({})).is_err());
    }
}
