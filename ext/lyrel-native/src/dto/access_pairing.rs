//! Typed DTOs and pure JSON parsers for pairing, **Relay**, **Access**, and **Pairing invitation** management.

use nsh_core::prelude::*;
use serde_json::Value;

use crate::dto::{opt_str, opt_str_vec, payload_of, req_str, str_vec};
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
