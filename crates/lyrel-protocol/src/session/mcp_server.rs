//! MCP server Session RPC domain (`7` inbound / `9` outbound).

use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::envelope::DaemonPermission;
use crate::session::tunnels::{TunnelExposureState, TunnelStability};
use crate::validation::WireDecodeError;

// COMPAT(mcpServer): added in v0.21.4, remove gate after 2027-06-14.
// COMPAT(mcpServerOAuth): added in v0.21.4, remove gate after 2027-06-14.
// COMPAT(legacyExternalMcpPath): legacy `/mcp/agents` HTTP endpoint, remove after 2027-06-14.

/// Maximum UTF-8 byte length of a tunnel provider identifier.
pub const MAX_MCP_SERVER_TUNNEL_PROVIDER_ID_LEN: usize = 256;
/// Maximum UTF-8 byte length of an external MCP `publicUrl`.
pub const MAX_MCP_SERVER_PUBLIC_URL_LEN: usize = 2048;
/// Maximum UTF-8 byte length of a trimmed static token label.
pub const MAX_MCP_SERVER_TOKEN_LABEL_LEN: usize = 100;
/// Maximum UTF-8 byte length of a credential identifier.
pub const MAX_MCP_SERVER_CREDENTIAL_ID_LEN: usize = 256;
/// Maximum UTF-8 byte length of a pending approval identifier.
pub const MAX_MCP_SERVER_APPROVAL_ID_LEN: usize = 256;
/// Maximum number of permissions attached to a token, approval, or default policy.
pub const MAX_MCP_SERVER_PERMISSIONS_LEN: usize = 32;

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`McpServerInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "mcp_server.get_status.request",
    "mcp_server.configure.request",
    "mcp_server.access.list.request",
    "mcp_server.tokens.create.request",
    "mcp_server.credentials.revoke.request",
    "mcp_server.approvals.decide.request",
    "mcp_server.approval_codes.create.request",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`McpServerOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "mcp_server.get_status.response",
    "mcp_server.status.changed",
    "mcp_server.configure.response",
    "mcp_server.access.list.response",
    "mcp_server.access.changed",
    "mcp_server.tokens.create.response",
    "mcp_server.credentials.revoke.response",
    "mcp_server.approvals.decide.response",
    "mcp_server.approval_codes.create.response",
];

/// Validation error for `McpServer` domain DTOs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerValidationError {
    /// Field or rule that failed validation.
    pub field: &'static str,
    /// Concise error detail.
    pub message: String,
}

impl McpServerValidationError {
    fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

impl fmt::Display for McpServerValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.message)
    }
}

impl std::error::Error for McpServerValidationError {}

fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

fn validate_non_empty_len(
    field: &'static str,
    value: &str,
    max: usize,
) -> Result<(), McpServerValidationError> {
    if value.is_empty() || value.len() > max {
        return Err(McpServerValidationError::new(
            field,
            format!("length must be 1..={max} bytes"),
        ));
    }
    Ok(())
}

fn validate_permissions_list(
    field: &'static str,
    permissions: &[DaemonPermission],
    allow_empty: bool,
) -> Result<(), McpServerValidationError> {
    let min = usize::from(!allow_empty);
    if permissions.len() < min || permissions.len() > MAX_MCP_SERVER_PERMISSIONS_LEN {
        return Err(McpServerValidationError::new(
            field,
            format!("count must be {min}..={MAX_MCP_SERVER_PERMISSIONS_LEN}"),
        ));
    }
    Ok(())
}

/// Authentication kind recorded on an external MCP server credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpServerAuthKind {
    /// Static `pmcp_` bearer token created by the daemon owner.
    Token,
    /// Credential minted via OAuth 2.1 + PKCE authorization flow.
    Oauth,
}

/// Decision submitted for a pending OAuth approval request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpServerApprovalDecision {
    /// Approve the pending client authorization with explicit permissions.
    Approve,
    /// Deny and discard the pending authorization request.
    Deny,
}

/// Built-in permission preset identifiers for external MCP clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpServerPermissionPreset {
    /// Read-only daemon and workspace visibility.
    Read,
    /// Read and write workspaces without lifecycle or automation admin rights.
    Orchestrate,
    /// Full operational access including workspace and automation management.
    Full,
}

impl McpServerPermissionPreset {
    /// Returns the exact wire preset identifier string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Orchestrate => "orchestrate",
            Self::Full => "full",
        }
    }

    /// Returns the expanded additive permission list for this preset.
    pub const fn permissions(self) -> &'static [DaemonPermission] {
        match self {
            Self::Read => &[
                DaemonPermission::DaemonRead,
                DaemonPermission::WorkspaceRead,
            ],
            Self::Orchestrate => &[
                DaemonPermission::DaemonRead,
                DaemonPermission::WorkspaceRead,
                DaemonPermission::WorkspaceWrite,
            ],
            Self::Full => &[
                DaemonPermission::DaemonRead,
                DaemonPermission::WorkspaceRead,
                DaemonPermission::WorkspaceWrite,
                DaemonPermission::WorkspaceManage,
                DaemonPermission::AutomationManage,
            ],
        }
    }
}

/// Canonical display and matching order for external MCP permission presets.
pub const MCP_SERVER_PERMISSION_PRESET_ORDER: &[McpServerPermissionPreset] = &[
    McpServerPermissionPreset::Read,
    McpServerPermissionPreset::Orchestrate,
    McpServerPermissionPreset::Full,
];

/// Entry in [`MCP_SERVER_PERMISSION_PRESETS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpServerPermissionPresetEntry {
    /// Preset identifier.
    pub id: McpServerPermissionPreset,
    /// Expanded additive permissions granted when selecting this preset.
    pub permissions: &'static [DaemonPermission],
}

/// Canonical external MCP permission preset definitions (`read`, `orchestrate`, `full`).
pub const MCP_SERVER_PERMISSION_PRESETS: &[McpServerPermissionPresetEntry] = &[
    McpServerPermissionPresetEntry {
        id: McpServerPermissionPreset::Read,
        permissions: McpServerPermissionPreset::Read.permissions(),
    },
    McpServerPermissionPresetEntry {
        id: McpServerPermissionPreset::Orchestrate,
        permissions: McpServerPermissionPreset::Orchestrate.permissions(),
    },
    McpServerPermissionPresetEntry {
        id: McpServerPermissionPreset::Full,
        permissions: McpServerPermissionPreset::Full.permissions(),
    },
];

/// Matches an explicit permission list against [`MCP_SERVER_PERMISSION_PRESETS`] by exact set equality.
///
/// Order and duplicates in `permissions` are ignored. Returns `None` when the permission set
/// does not match any canonical preset.
pub fn match_mcp_server_permission_preset(
    permissions: &[DaemonPermission],
) -> Option<McpServerPermissionPreset> {
    let actual: HashSet<DaemonPermission> = permissions.iter().copied().collect();
    for preset in MCP_SERVER_PERMISSION_PRESET_ORDER {
        let expected: HashSet<DaemonPermission> = preset.permissions().iter().copied().collect();
        if actual == expected {
            return Some(*preset);
        }
    }
    None
}

/// Patch object for `mcp_server.configure.request` `auth` settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerAuthPatch {
    /// Optional toggle for static `pmcp_` bearer token authentication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_tokens: Option<bool>,
    /// Optional toggle for OAuth 2.1 + PKCE authentication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<bool>,
    /// Optional replacement default permissions when both auth switches are disabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_permissions: Option<Vec<DaemonPermission>>,
}

impl McpServerAuthPatch {
    /// Validates `defaultPermissions` length constraints.
    pub fn validate(&self) -> Result<(), McpServerValidationError> {
        if let Some(ref perms) = self.default_permissions {
            validate_permissions_list("auth.defaultPermissions", perms, true)?;
        }
        Ok(())
    }
}

/// Tunnel status embedded inside [`McpServerStatus`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerTunnelStatus {
    /// Configured tunnel provider identifier.
    pub provider_id: String,
    /// Current tunnel exposure lifecycle state.
    pub state: TunnelExposureState,
    /// Public URL assigned by the tunnel, or `null`.
    pub url: Option<String>,
    /// Address stability classification, or `null`.
    pub stability: Option<TunnelStability>,
    /// Optional human-readable status detail.
    pub detail: Option<String>,
    /// Optional error message when `state` is `error`.
    pub error: Option<String>,
}

/// Effective authentication settings reported in [`McpServerStatus`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerAuthSettings {
    /// Whether static `pmcp_` bearer tokens are accepted.
    pub bearer_tokens: bool,
    /// Whether OAuth 2.1 + PKCE authentication is enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<bool>,
    /// Permissions granted when both auth toggles are disabled.
    pub default_permissions: Vec<DaemonPermission>,
}

/// Complete external MCP server status snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerStatus {
    /// Whether external `/mcp` HTTP serving is enabled.
    pub enabled: bool,
    /// Active tunnel status, or `null` when no tunnel is configured.
    pub tunnel: Option<McpServerTunnelStatus>,
    /// Configured custom public URL override, or `null`.
    pub public_url: Option<String>,
    /// Reachable `/mcp` endpoint URLs for external clients.
    pub mcp_urls: Vec<String>,
    /// Effective authentication configuration.
    pub auth: McpServerAuthSettings,
}

/// Stored credential summary returned by access-list and token-create RPCs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerCredential {
    /// Credential identifier.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Authentication kind (`token` or `oauth`), if reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_kind: Option<McpServerAuthKind>,
    /// OAuth callback redirect host, if applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_host: Option<String>,
    /// Explicit granted additive permissions.
    pub permissions: Vec<DaemonPermission>,
    /// ISO-8601 creation timestamp.
    pub created_at: String,
    /// ISO-8601 last-used timestamp, or `null`.
    pub last_used_at: Option<String>,
    /// ISO-8601 expiry timestamp, or `null` for non-expiring credentials.
    pub expires_at: Option<String>,
}

/// Pending OAuth 2.1 browser authorization request awaiting owner approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerApproval {
    /// Pending approval identifier.
    pub id: String,
    /// Dynamically registered OAuth client name.
    pub client_name: String,
    /// Callback redirect host.
    pub redirect_host: String,
    /// Verification code displayed to the user (`ddd-ddd`).
    pub verification_code: String,
    /// ISO-8601 creation timestamp.
    pub created_at: String,
    /// ISO-8601 expiry timestamp.
    pub expires_at: String,
}

/// Payload for `mcp_server.get_status.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerGetStatusResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Current MCP server status snapshot.
    pub status: McpServerStatus,
    /// Optional subscription identifier when `observe: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

/// Payload for `mcp_server.status.changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerStatusChangedPayload {
    /// Owning subscription identifier.
    pub subscription_id: String,
    /// Updated MCP server status snapshot.
    pub status: McpServerStatus,
}

/// Payload for `mcp_server.configure.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfigureResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Updated MCP server status snapshot.
    pub status: McpServerStatus,
}

/// Payload for `mcp_server.access.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerAccessListResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Saved external MCP credentials.
    pub credentials: Vec<McpServerCredential>,
    /// Pending OAuth approval requests, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvals: Option<Vec<McpServerApproval>>,
    /// Optional subscription identifier when `observe: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

/// Payload for `mcp_server.access.changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerAccessChangedPayload {
    /// Owning subscription identifier.
    pub subscription_id: String,
    /// Updated credential list.
    pub credentials: Vec<McpServerCredential>,
    /// Updated pending OAuth approval requests, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvals: Option<Vec<McpServerApproval>>,
}

/// Payload for `mcp_server.tokens.create.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerTokensCreateResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Metadata for the newly created credential.
    pub credential: McpServerCredential,
    /// Plaintext `pmcp_` token returned exactly once at creation time.
    pub token: String,
}

/// Payload for `mcp_server.credentials.revoke.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerCredentialsRevokeResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Revoked credential identifier.
    pub credential_id: String,
    /// Whether a matching credential existed and was revoked.
    pub revoked: bool,
}

/// Payload for `mcp_server.approvals.decide.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerApprovalsDecideResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Decided approval identifier.
    pub approval_id: String,
}

/// Payload for `mcp_server.approval_codes.create.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerApprovalCodesCreateResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// One-time pre-authorized approval code (`XXXXX-XXXXX`).
    pub code: String,
    /// ISO-8601 expiry timestamp.
    pub expires_at: String,
}

/// Request payload for `mcp_server.get_status.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerGetStatusRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional subscription flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observe: Option<bool>,
}

/// Request payload for `mcp_server.configure.request`.
///
/// Nullable fields (`tunnel_provider_id`, `public_url`) preserve tri-state patch semantics:
/// `None` = omitted (unchanged), `Some(None)` = explicit JSON `null` (clear),
/// `Some(Some(value))` = set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfigureRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional enable/disable toggle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Tri-state tunnel provider identifier (`None` = unchanged, `Some(None)` = clear).
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub tunnel_provider_id: Option<Option<String>>,
    /// Tri-state public URL override (`None` = unchanged, `Some(None)` = clear).
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub public_url: Option<Option<String>>,
    /// Optional auth settings patch object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<McpServerAuthPatch>,
}

impl McpServerConfigureRequest {
    /// Validates Paseo `v0.22.4` `mcp_server.configure.request` field constraints.
    pub fn validate(&self) -> Result<(), McpServerValidationError> {
        if let Some(Some(ref provider_id)) = self.tunnel_provider_id {
            validate_non_empty_len(
                "tunnelProviderId",
                provider_id,
                MAX_MCP_SERVER_TUNNEL_PROVIDER_ID_LEN,
            )?;
        }
        if let Some(Some(ref public_url)) = self.public_url {
            validate_non_empty_len("publicUrl", public_url, MAX_MCP_SERVER_PUBLIC_URL_LEN)?;
        }
        if let Some(ref auth) = self.auth {
            auth.validate()?;
        }
        Ok(())
    }
}

/// Request payload for `mcp_server.access.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerAccessListRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional subscription flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observe: Option<bool>,
}

/// Request payload for `mcp_server.tokens.create.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerTokensCreateRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Token display label.
    pub label: String,
    /// Granted daemon permissions.
    pub permissions: Vec<DaemonPermission>,
    /// Optional expiry timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

impl McpServerTokensCreateRequest {
    /// Validates token label (trimmed length `1..=100`, no NUL byte) and permission count (`1..=32`).
    pub fn validate(&self) -> Result<(), McpServerValidationError> {
        if self.label.contains('\0') {
            return Err(McpServerValidationError::new(
                "label",
                "must not contain NUL bytes",
            ));
        }
        let trimmed = self.label.trim();
        validate_non_empty_len("label", trimmed, MAX_MCP_SERVER_TOKEN_LABEL_LEN)?;
        validate_permissions_list("permissions", &self.permissions, false)
    }
}

/// Request payload for `mcp_server.credentials.revoke.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerCredentialsRevokeRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Credential identifier to revoke.
    pub credential_id: String,
}

impl McpServerCredentialsRevokeRequest {
    /// Validates `credentialId` bounds (`1..=256`).
    pub fn validate(&self) -> Result<(), McpServerValidationError> {
        validate_non_empty_len(
            "credentialId",
            &self.credential_id,
            MAX_MCP_SERVER_CREDENTIAL_ID_LEN,
        )
    }
}

/// Request payload for `mcp_server.approvals.decide.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerApprovalsDecideRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Pending approval identifier.
    pub approval_id: String,
    /// Decision (`"approve"` or `"deny"`).
    pub decision: McpServerApprovalDecision,
    /// Permissions granted when approving (required when `decision` is `Approve`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<DaemonPermission>>,
}

impl McpServerApprovalsDecideRequest {
    /// Validates `approvalId` bounds and requires `1..=32` permissions when approving.
    pub fn validate(&self) -> Result<(), McpServerValidationError> {
        validate_non_empty_len(
            "approvalId",
            &self.approval_id,
            MAX_MCP_SERVER_APPROVAL_ID_LEN,
        )?;
        match self.decision {
            McpServerApprovalDecision::Approve => {
                let perms = self.permissions.as_deref().ok_or_else(|| {
                    McpServerValidationError::new(
                        "permissions",
                        "required when decision is approve",
                    )
                })?;
                validate_permissions_list("permissions", perms, false)
            }
            McpServerApprovalDecision::Deny => {
                if let Some(ref perms) = self.permissions {
                    validate_permissions_list("permissions", perms, true)?;
                }
                Ok(())
            }
        }
    }
}

/// Request payload for `mcp_server.approval_codes.create.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerApprovalCodesCreateRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Permissions bound to the one-time approval code.
    pub permissions: Vec<DaemonPermission>,
}

impl McpServerApprovalCodesCreateRequest {
    /// Validates `permissions` count (`1..=32`).
    pub fn validate(&self) -> Result<(), McpServerValidationError> {
        validate_permissions_list("permissions", &self.permissions, false)
    }
}

/// Inbound Session RPC variants for the `McpServer` domain (`7` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum McpServerInbound {
    /// `mcp_server.get_status.request`
    #[serde(rename = "mcp_server.get_status.request")]
    GetStatusRequest(McpServerGetStatusRequest),
    /// `mcp_server.configure.request`
    #[serde(rename = "mcp_server.configure.request")]
    ConfigureRequest(McpServerConfigureRequest),
    /// `mcp_server.access.list.request`
    #[serde(rename = "mcp_server.access.list.request")]
    AccessListRequest(McpServerAccessListRequest),
    /// `mcp_server.tokens.create.request`
    #[serde(rename = "mcp_server.tokens.create.request")]
    TokensCreateRequest(McpServerTokensCreateRequest),
    /// `mcp_server.credentials.revoke.request`
    #[serde(rename = "mcp_server.credentials.revoke.request")]
    CredentialsRevokeRequest(McpServerCredentialsRevokeRequest),
    /// `mcp_server.approvals.decide.request`
    #[serde(rename = "mcp_server.approvals.decide.request")]
    ApprovalsDecideRequest(McpServerApprovalsDecideRequest),
    /// `mcp_server.approval_codes.create.request`
    #[serde(rename = "mcp_server.approval_codes.create.request")]
    ApprovalCodesCreateRequest(McpServerApprovalCodesCreateRequest),
}

impl McpServerInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::GetStatusRequest(_) => "mcp_server.get_status.request",
            Self::ConfigureRequest(_) => "mcp_server.configure.request",
            Self::AccessListRequest(_) => "mcp_server.access.list.request",
            Self::TokensCreateRequest(_) => "mcp_server.tokens.create.request",
            Self::CredentialsRevokeRequest(_) => "mcp_server.credentials.revoke.request",
            Self::ApprovalsDecideRequest(_) => "mcp_server.approvals.decide.request",
            Self::ApprovalCodesCreateRequest(_) => "mcp_server.approval_codes.create.request",
        }
    }
}

/// Outbound Session RPC variants for the `McpServer` domain (`9` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum McpServerOutbound {
    /// `mcp_server.get_status.response`
    #[serde(rename = "mcp_server.get_status.response")]
    GetStatusResponse {
        /// Response payload ([`McpServerGetStatusResponsePayload`]).
        payload: Value,
    },
    /// `mcp_server.status.changed`
    #[serde(rename = "mcp_server.status.changed")]
    StatusChanged {
        /// Event payload ([`McpServerStatusChangedPayload`]).
        payload: Value,
    },
    /// `mcp_server.configure.response`
    #[serde(rename = "mcp_server.configure.response")]
    ConfigureResponse {
        /// Response payload ([`McpServerConfigureResponsePayload`]).
        payload: Value,
    },
    /// `mcp_server.access.list.response`
    #[serde(rename = "mcp_server.access.list.response")]
    AccessListResponse {
        /// Response payload ([`McpServerAccessListResponsePayload`]).
        payload: Value,
    },
    /// `mcp_server.access.changed`
    #[serde(rename = "mcp_server.access.changed")]
    AccessChanged {
        /// Event payload ([`McpServerAccessChangedPayload`]).
        payload: Value,
    },
    /// `mcp_server.tokens.create.response`
    #[serde(rename = "mcp_server.tokens.create.response")]
    TokensCreateResponse {
        /// Response payload ([`McpServerTokensCreateResponsePayload`]).
        payload: Value,
    },
    /// `mcp_server.credentials.revoke.response`
    #[serde(rename = "mcp_server.credentials.revoke.response")]
    CredentialsRevokeResponse {
        /// Response payload ([`McpServerCredentialsRevokeResponsePayload`]).
        payload: Value,
    },
    /// `mcp_server.approvals.decide.response`
    #[serde(rename = "mcp_server.approvals.decide.response")]
    ApprovalsDecideResponse {
        /// Response payload ([`McpServerApprovalsDecideResponsePayload`]).
        payload: Value,
    },
    /// `mcp_server.approval_codes.create.response`
    #[serde(rename = "mcp_server.approval_codes.create.response")]
    ApprovalCodesCreateResponse {
        /// Response payload ([`McpServerApprovalCodesCreateResponsePayload`]).
        payload: Value,
    },
}

impl McpServerOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::GetStatusResponse { .. } => "mcp_server.get_status.response",
            Self::StatusChanged { .. } => "mcp_server.status.changed",
            Self::ConfigureResponse { .. } => "mcp_server.configure.response",
            Self::AccessListResponse { .. } => "mcp_server.access.list.response",
            Self::AccessChanged { .. } => "mcp_server.access.changed",
            Self::TokensCreateResponse { .. } => "mcp_server.tokens.create.response",
            Self::CredentialsRevokeResponse { .. } => "mcp_server.credentials.revoke.response",
            Self::ApprovalsDecideResponse { .. } => "mcp_server.approvals.decide.response",
            Self::ApprovalCodesCreateResponse { .. } => "mcp_server.approval_codes.create.response",
        }
    }
}

#[derive(Deserialize)]
struct PayloadWrapper<T> {
    payload: T,
}

fn parse<T: serde::de::DeserializeOwned>(raw_json: &str) -> Result<T, WireDecodeError> {
    serde_json::from_str(raw_json).map_err(|err| WireDecodeError::malformed(err.to_string()))
}

pub(super) fn decode_inbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<McpServerInbound>, WireDecodeError> {
    let msg = match tag {
        "mcp_server.get_status.request" => McpServerInbound::GetStatusRequest(parse(raw_json)?),
        "mcp_server.configure.request" => McpServerInbound::ConfigureRequest(parse(raw_json)?),
        "mcp_server.access.list.request" => McpServerInbound::AccessListRequest(parse(raw_json)?),
        "mcp_server.tokens.create.request" => {
            McpServerInbound::TokensCreateRequest(parse(raw_json)?)
        }
        "mcp_server.credentials.revoke.request" => {
            McpServerInbound::CredentialsRevokeRequest(parse(raw_json)?)
        }
        "mcp_server.approvals.decide.request" => {
            McpServerInbound::ApprovalsDecideRequest(parse(raw_json)?)
        }
        "mcp_server.approval_codes.create.request" => {
            McpServerInbound::ApprovalCodesCreateRequest(parse(raw_json)?)
        }
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<McpServerOutbound>, WireDecodeError> {
    let msg = match tag {
        "mcp_server.get_status.response" => McpServerOutbound::GetStatusResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "mcp_server.status.changed" => McpServerOutbound::StatusChanged {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "mcp_server.configure.response" => McpServerOutbound::ConfigureResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "mcp_server.access.list.response" => McpServerOutbound::AccessListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "mcp_server.access.changed" => McpServerOutbound::AccessChanged {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "mcp_server.tokens.create.response" => McpServerOutbound::TokensCreateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "mcp_server.credentials.revoke.response" => McpServerOutbound::CredentialsRevokeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "mcp_server.approvals.decide.response" => McpServerOutbound::ApprovalsDecideResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "mcp_server.approval_codes.create.response" => {
            McpServerOutbound::ApprovalCodesCreateResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(msg))
}
