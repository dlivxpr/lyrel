//! MCP server Session RPC domain (`7` inbound / `9` outbound).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

// COMPAT(mcpServer): added in v0.21.4, remove gate after 2027-06-14.
// COMPAT(mcpServerOAuth): added in v0.21.4, remove gate after 2027-06-14.
// COMPAT(legacyExternalMcpPath): legacy `/mcp/agents` HTTP endpoint, remove after 2027-06-14.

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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfigureRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional enable/disable toggle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Optional tunnel provider identifier (`null` clears).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tunnel_provider_id: Option<String>,
    /// Optional public URL override (`null` clears).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
    /// Optional auth settings patch object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<Value>,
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
    pub permissions: Vec<String>,
    /// Optional expiry timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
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

/// Request payload for `mcp_server.approvals.decide.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerApprovalsDecideRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Pending approval identifier.
    pub approval_id: String,
    /// Decision (`"approve"` or `"deny"`).
    pub decision: String,
    /// Permissions granted when approving.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<String>>,
}

/// Request payload for `mcp_server.approval_codes.create.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerApprovalCodesCreateRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Permissions bound to the one-time approval code.
    pub permissions: Vec<String>,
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
        /// Response payload.
        payload: Value,
    },
    /// `mcp_server.status.changed`
    #[serde(rename = "mcp_server.status.changed")]
    StatusChanged {
        /// Event payload.
        payload: Value,
    },
    /// `mcp_server.configure.response`
    #[serde(rename = "mcp_server.configure.response")]
    ConfigureResponse {
        /// Response payload.
        payload: Value,
    },
    /// `mcp_server.access.list.response`
    #[serde(rename = "mcp_server.access.list.response")]
    AccessListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `mcp_server.access.changed`
    #[serde(rename = "mcp_server.access.changed")]
    AccessChanged {
        /// Event payload.
        payload: Value,
    },
    /// `mcp_server.tokens.create.response`
    #[serde(rename = "mcp_server.tokens.create.response")]
    TokensCreateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `mcp_server.credentials.revoke.response`
    #[serde(rename = "mcp_server.credentials.revoke.response")]
    CredentialsRevokeResponse {
        /// Response payload.
        payload: Value,
    },
    /// `mcp_server.approvals.decide.response`
    #[serde(rename = "mcp_server.approvals.decide.response")]
    ApprovalsDecideResponse {
        /// Response payload.
        payload: Value,
    },
    /// `mcp_server.approval_codes.create.response`
    #[serde(rename = "mcp_server.approval_codes.create.response")]
    ApprovalCodesCreateResponse {
        /// Response payload.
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
