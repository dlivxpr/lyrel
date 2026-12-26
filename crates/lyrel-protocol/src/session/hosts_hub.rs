//! Hosts & **Hub** Session RPC domain (`16` inbound / `18` outbound).
//!
//! Covers host directory CRUD, logical host links (`hosts.link.ack.request` has no response),
//! routed text frames, **Hub** execution control, and **Hub** daemon management.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`HostsHubInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "hosts.list.request",
    "hosts.add.request",
    "hosts.update.request",
    "hosts.remove.request",
    "hosts.link.open.request",
    "hosts.link.ack.request",
    "hosts.route.open.request",
    "hosts.route.frame.request",
    "hosts.route.close.request",
    "hub.execution.agent.create.request",
    "hub.execution.agent.validate.request",
    "hub.execution.control.request",
    "hub.management.daemon.connect.request",
    "hub.management.daemon.get_status.request",
    "hub.management.daemon.disconnect.request",
    "hub.management.daemon.permissions.update.request",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`HostsHubOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "hosts.list.response",
    "hosts.changed",
    "hosts.add.response",
    "hosts.update.response",
    "hosts.remove.response",
    "hosts.link.open.response",
    "hosts.route.open.response",
    "hosts.route.frame",
    "hosts.route.closed",
    "hub.execution.agent.create.response",
    "hub.execution.agent.validate.response",
    "hub.execution.control.response",
    "hub.execution.agent.update",
    "hub.execution.agent.stream",
    "hub.management.daemon.connect.response",
    "hub.management.daemon.get_status.response",
    "hub.management.daemon.disconnect.response",
    "hub.management.daemon.permissions.update.response",
];

/// Request payload for `hosts.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsListRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional subscription flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observe: Option<bool>,
}

/// Request payload for `hosts.add.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsAddRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Host registration input object.
    pub input: Value,
}

/// Request payload for `hosts.update.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsUpdateRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target host registration identifier.
    pub registration_id: String,
    /// Host patch object.
    pub patch: Value,
}

/// Request payload for `hosts.remove.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsRemoveRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target host registration identifier.
    pub registration_id: String,
}

/// Request payload for `hosts.link.open.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsLinkOpenRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Logical channel identifier.
    pub channel_id: String,
    /// Optional flow-control opt-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_control: Option<bool>,
}

/// Request payload for `hosts.link.ack.request` (one-way; no response message).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsLinkAckRequest {
    /// Target route identifier.
    pub route_id: String,
    /// Highest acknowledged frame sequence number.
    pub sequence: u64,
}

/// Request payload for `hosts.route.open.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsRouteOpenRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target daemon server identifier.
    pub server_id: String,
    /// Logical scope identifier.
    pub scope_id: String,
}

/// Request payload for `hosts.route.frame.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsRouteFrameRequest {
    /// Target route identifier.
    pub route_id: String,
    /// UTF-8 text frame payload.
    pub data: String,
    /// Always `false` for JSON-framed route messages.
    pub binary: bool,
}

/// Request payload for `hosts.route.close.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsRouteCloseRequest {
    /// Optional route identifier to close.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_id: Option<String>,
    /// Optional scope identifier to close.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_id: Option<String>,
}

/// Request payload for `hub.execution.agent.create.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubExecutionAgentCreateRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Execution identifier assigned by the **Hub**.
    pub execution_id: String,
    /// Agent provider identifier.
    pub provider: String,
    /// Working directory path.
    pub cwd: String,
    /// Initial prompt text.
    pub prompt: String,
    /// Optional legacy workspace identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Optional model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional mode identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<String>,
    /// Optional thinking option identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_option_id: Option<String>,
    /// Optional legacy feature values map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feature_values: Option<Value>,
    /// Optional provider options object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_options: Option<Value>,
    /// Optional tool policy object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_policy: Option<Value>,
    /// Optional environment variable map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<Value>,
}

/// Request payload for `hub.execution.agent.validate.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubExecutionAgentValidateRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Agent provider identifier.
    pub provider: String,
    /// Optional working directory path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Optional model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional mode identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<String>,
    /// Optional thinking option identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_option_id: Option<String>,
    /// Optional provider options object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_options: Option<Value>,
}

/// Request payload for `hub.execution.control.request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubExecutionControlRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target execution identifier.
    pub execution_id: String,
    /// Control action payload.
    pub action: Value,
}

/// Request payload for `hub.management.daemon.connect.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubManagementDaemonConnectRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target **Hub** URL.
    pub hub_url: String,
    /// Pairing/enrollment token.
    pub token: String,
    /// Permissions granted to the **Hub**.
    #[serde(default)]
    pub permissions: Vec<String>,
}

/// Request payload for `hub.management.daemon.get_status.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubManagementDaemonGetStatusRequest {
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `hub.management.daemon.disconnect.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubManagementDaemonDisconnectRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional forced disconnect flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force: Option<bool>,
}

/// Request payload for `hub.management.daemon.permissions.update.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubManagementDaemonPermissionsUpdateRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Permissions to grant.
    #[serde(default)]
    pub grant: Vec<String>,
    /// Permissions to revoke.
    #[serde(default)]
    pub revoke: Vec<String>,
}

/// Inbound Session RPC variants for the `HostsHub` domain (`16` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum HostsHubInbound {
    /// `hosts.list.request`
    #[serde(rename = "hosts.list.request")]
    HostsListRequest(HostsListRequest),
    /// `hosts.add.request`
    #[serde(rename = "hosts.add.request")]
    HostsAddRequest(HostsAddRequest),
    /// `hosts.update.request`
    #[serde(rename = "hosts.update.request")]
    HostsUpdateRequest(HostsUpdateRequest),
    /// `hosts.remove.request`
    #[serde(rename = "hosts.remove.request")]
    HostsRemoveRequest(HostsRemoveRequest),
    /// `hosts.link.open.request`
    #[serde(rename = "hosts.link.open.request")]
    HostsLinkOpenRequest(HostsLinkOpenRequest),
    /// `hosts.link.ack.request`
    #[serde(rename = "hosts.link.ack.request")]
    HostsLinkAckRequest(HostsLinkAckRequest),
    /// `hosts.route.open.request`
    #[serde(rename = "hosts.route.open.request")]
    HostsRouteOpenRequest(HostsRouteOpenRequest),
    /// `hosts.route.frame.request`
    #[serde(rename = "hosts.route.frame.request")]
    HostsRouteFrameRequest(HostsRouteFrameRequest),
    /// `hosts.route.close.request`
    #[serde(rename = "hosts.route.close.request")]
    HostsRouteCloseRequest(HostsRouteCloseRequest),
    /// `hub.execution.agent.create.request`
    #[serde(rename = "hub.execution.agent.create.request")]
    HubExecutionAgentCreateRequest(HubExecutionAgentCreateRequest),
    /// `hub.execution.agent.validate.request`
    #[serde(rename = "hub.execution.agent.validate.request")]
    HubExecutionAgentValidateRequest(HubExecutionAgentValidateRequest),
    /// `hub.execution.control.request`
    #[serde(rename = "hub.execution.control.request")]
    HubExecutionControlRequest(HubExecutionControlRequest),
    /// `hub.management.daemon.connect.request`
    #[serde(rename = "hub.management.daemon.connect.request")]
    HubManagementDaemonConnectRequest(HubManagementDaemonConnectRequest),
    /// `hub.management.daemon.get_status.request`
    #[serde(rename = "hub.management.daemon.get_status.request")]
    HubManagementDaemonGetStatusRequest(HubManagementDaemonGetStatusRequest),
    /// `hub.management.daemon.disconnect.request`
    #[serde(rename = "hub.management.daemon.disconnect.request")]
    HubManagementDaemonDisconnectRequest(HubManagementDaemonDisconnectRequest),
    /// `hub.management.daemon.permissions.update.request`
    #[serde(rename = "hub.management.daemon.permissions.update.request")]
    HubManagementDaemonPermissionsUpdateRequest(HubManagementDaemonPermissionsUpdateRequest),
}

impl HostsHubInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::HostsListRequest(_) => "hosts.list.request",
            Self::HostsAddRequest(_) => "hosts.add.request",
            Self::HostsUpdateRequest(_) => "hosts.update.request",
            Self::HostsRemoveRequest(_) => "hosts.remove.request",
            Self::HostsLinkOpenRequest(_) => "hosts.link.open.request",
            Self::HostsLinkAckRequest(_) => "hosts.link.ack.request",
            Self::HostsRouteOpenRequest(_) => "hosts.route.open.request",
            Self::HostsRouteFrameRequest(_) => "hosts.route.frame.request",
            Self::HostsRouteCloseRequest(_) => "hosts.route.close.request",
            Self::HubExecutionAgentCreateRequest(_) => "hub.execution.agent.create.request",
            Self::HubExecutionAgentValidateRequest(_) => "hub.execution.agent.validate.request",
            Self::HubExecutionControlRequest(_) => "hub.execution.control.request",
            Self::HubManagementDaemonConnectRequest(_) => "hub.management.daemon.connect.request",
            Self::HubManagementDaemonGetStatusRequest(_) => {
                "hub.management.daemon.get_status.request"
            }
            Self::HubManagementDaemonDisconnectRequest(_) => {
                "hub.management.daemon.disconnect.request"
            }
            Self::HubManagementDaemonPermissionsUpdateRequest(_) => {
                "hub.management.daemon.permissions.update.request"
            }
        }
    }
}

/// Outbound Session RPC variants for the `HostsHub` domain (`18` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum HostsHubOutbound {
    /// `hosts.list.response`
    #[serde(rename = "hosts.list.response")]
    HostsListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `hosts.changed`
    #[serde(rename = "hosts.changed")]
    HostsChanged {
        /// Event payload.
        payload: Value,
    },
    /// `hosts.add.response`
    #[serde(rename = "hosts.add.response")]
    HostsAddResponse {
        /// Response payload.
        payload: Value,
    },
    /// `hosts.update.response`
    #[serde(rename = "hosts.update.response")]
    HostsUpdateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `hosts.remove.response`
    #[serde(rename = "hosts.remove.response")]
    HostsRemoveResponse {
        /// Response payload.
        payload: Value,
    },
    /// `hosts.link.open.response`
    #[serde(rename = "hosts.link.open.response")]
    HostsLinkOpenResponse {
        /// Response payload.
        payload: Value,
    },
    /// `hosts.route.open.response`
    #[serde(rename = "hosts.route.open.response")]
    HostsRouteOpenResponse {
        /// Response payload.
        payload: Value,
    },
    /// `hosts.route.frame`
    #[serde(rename = "hosts.route.frame")]
    HostsRouteFrame {
        /// Frame payload.
        payload: Value,
    },
    /// `hosts.route.closed`
    #[serde(rename = "hosts.route.closed")]
    HostsRouteClosed {
        /// Close notification payload.
        payload: Value,
    },
    /// `hub.execution.agent.create.response`
    #[serde(rename = "hub.execution.agent.create.response")]
    HubExecutionAgentCreateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `hub.execution.agent.validate.response`
    #[serde(rename = "hub.execution.agent.validate.response")]
    HubExecutionAgentValidateResponse {
        /// Response payload.
        payload: Value,
    },
    /// `hub.execution.control.response`
    #[serde(rename = "hub.execution.control.response")]
    HubExecutionControlResponse {
        /// Response payload.
        payload: Value,
    },
    /// `hub.execution.agent.update`
    #[serde(rename = "hub.execution.agent.update")]
    HubExecutionAgentUpdate {
        /// Update payload.
        payload: Value,
    },
    /// `hub.execution.agent.stream`
    #[serde(rename = "hub.execution.agent.stream")]
    HubExecutionAgentStream {
        /// Stream event payload.
        payload: Value,
    },
    /// `hub.management.daemon.connect.response`
    #[serde(rename = "hub.management.daemon.connect.response")]
    HubManagementDaemonConnectResponse {
        /// Response payload.
        payload: Value,
    },
    /// `hub.management.daemon.get_status.response`
    #[serde(rename = "hub.management.daemon.get_status.response")]
    HubManagementDaemonGetStatusResponse {
        /// Response payload.
        payload: Value,
    },
    /// `hub.management.daemon.disconnect.response`
    #[serde(rename = "hub.management.daemon.disconnect.response")]
    HubManagementDaemonDisconnectResponse {
        /// Response payload.
        payload: Value,
    },
    /// `hub.management.daemon.permissions.update.response`
    #[serde(rename = "hub.management.daemon.permissions.update.response")]
    HubManagementDaemonPermissionsUpdateResponse {
        /// Response payload.
        payload: Value,
    },
}

impl HostsHubOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::HostsListResponse { .. } => "hosts.list.response",
            Self::HostsChanged { .. } => "hosts.changed",
            Self::HostsAddResponse { .. } => "hosts.add.response",
            Self::HostsUpdateResponse { .. } => "hosts.update.response",
            Self::HostsRemoveResponse { .. } => "hosts.remove.response",
            Self::HostsLinkOpenResponse { .. } => "hosts.link.open.response",
            Self::HostsRouteOpenResponse { .. } => "hosts.route.open.response",
            Self::HostsRouteFrame { .. } => "hosts.route.frame",
            Self::HostsRouteClosed { .. } => "hosts.route.closed",
            Self::HubExecutionAgentCreateResponse { .. } => "hub.execution.agent.create.response",
            Self::HubExecutionAgentValidateResponse { .. } => {
                "hub.execution.agent.validate.response"
            }
            Self::HubExecutionControlResponse { .. } => "hub.execution.control.response",
            Self::HubExecutionAgentUpdate { .. } => "hub.execution.agent.update",
            Self::HubExecutionAgentStream { .. } => "hub.execution.agent.stream",
            Self::HubManagementDaemonConnectResponse { .. } => {
                "hub.management.daemon.connect.response"
            }
            Self::HubManagementDaemonGetStatusResponse { .. } => {
                "hub.management.daemon.get_status.response"
            }
            Self::HubManagementDaemonDisconnectResponse { .. } => {
                "hub.management.daemon.disconnect.response"
            }
            Self::HubManagementDaemonPermissionsUpdateResponse { .. } => {
                "hub.management.daemon.permissions.update.response"
            }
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
) -> Result<Option<HostsHubInbound>, WireDecodeError> {
    let msg = match tag {
        "hosts.list.request" => HostsHubInbound::HostsListRequest(parse(raw_json)?),
        "hosts.add.request" => HostsHubInbound::HostsAddRequest(parse(raw_json)?),
        "hosts.update.request" => HostsHubInbound::HostsUpdateRequest(parse(raw_json)?),
        "hosts.remove.request" => HostsHubInbound::HostsRemoveRequest(parse(raw_json)?),
        "hosts.link.open.request" => HostsHubInbound::HostsLinkOpenRequest(parse(raw_json)?),
        "hosts.link.ack.request" => HostsHubInbound::HostsLinkAckRequest(parse(raw_json)?),
        "hosts.route.open.request" => HostsHubInbound::HostsRouteOpenRequest(parse(raw_json)?),
        "hosts.route.frame.request" => HostsHubInbound::HostsRouteFrameRequest(parse(raw_json)?),
        "hosts.route.close.request" => HostsHubInbound::HostsRouteCloseRequest(parse(raw_json)?),
        "hub.execution.agent.create.request" => {
            HostsHubInbound::HubExecutionAgentCreateRequest(parse(raw_json)?)
        }
        "hub.execution.agent.validate.request" => {
            HostsHubInbound::HubExecutionAgentValidateRequest(parse(raw_json)?)
        }
        "hub.execution.control.request" => {
            HostsHubInbound::HubExecutionControlRequest(parse(raw_json)?)
        }
        "hub.management.daemon.connect.request" => {
            HostsHubInbound::HubManagementDaemonConnectRequest(parse(raw_json)?)
        }
        "hub.management.daemon.get_status.request" => {
            HostsHubInbound::HubManagementDaemonGetStatusRequest(parse(raw_json)?)
        }
        "hub.management.daemon.disconnect.request" => {
            HostsHubInbound::HubManagementDaemonDisconnectRequest(parse(raw_json)?)
        }
        "hub.management.daemon.permissions.update.request" => {
            HostsHubInbound::HubManagementDaemonPermissionsUpdateRequest(parse(raw_json)?)
        }
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<HostsHubOutbound>, WireDecodeError> {
    let msg = match tag {
        "hosts.list.response" => HostsHubOutbound::HostsListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "hosts.changed" => HostsHubOutbound::HostsChanged {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "hosts.add.response" => HostsHubOutbound::HostsAddResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "hosts.update.response" => HostsHubOutbound::HostsUpdateResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "hosts.remove.response" => HostsHubOutbound::HostsRemoveResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "hosts.link.open.response" => HostsHubOutbound::HostsLinkOpenResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "hosts.route.open.response" => HostsHubOutbound::HostsRouteOpenResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "hosts.route.frame" => HostsHubOutbound::HostsRouteFrame {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "hosts.route.closed" => HostsHubOutbound::HostsRouteClosed {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "hub.execution.agent.create.response" => {
            HostsHubOutbound::HubExecutionAgentCreateResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "hub.execution.agent.validate.response" => {
            HostsHubOutbound::HubExecutionAgentValidateResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "hub.execution.control.response" => HostsHubOutbound::HubExecutionControlResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "hub.execution.agent.update" => HostsHubOutbound::HubExecutionAgentUpdate {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "hub.execution.agent.stream" => HostsHubOutbound::HubExecutionAgentStream {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "hub.management.daemon.connect.response" => {
            HostsHubOutbound::HubManagementDaemonConnectResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "hub.management.daemon.get_status.response" => {
            HostsHubOutbound::HubManagementDaemonGetStatusResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "hub.management.daemon.disconnect.response" => {
            HostsHubOutbound::HubManagementDaemonDisconnectResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "hub.management.daemon.permissions.update.response" => {
            HostsHubOutbound::HubManagementDaemonPermissionsUpdateResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(msg))
}
