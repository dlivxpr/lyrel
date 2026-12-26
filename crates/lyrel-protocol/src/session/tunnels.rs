//! Tunnels & network tunnel Session RPC domain (`5` inbound / `6` outbound).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`TunnelsInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "tunnel.providers.list.request",
    "tunnel.exposures.list.request",
    "tunnel.exposure.open.request",
    "tunnel.exposure.close.request",
    "network.tunnel.create_ticket.request",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`TunnelsOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "tunnel.providers.list.response",
    "tunnel.exposures.list.response",
    "tunnel.exposure.changed",
    "tunnel.exposure.open.response",
    "tunnel.exposure.close.response",
    "network.tunnel.create_ticket.response",
];

/// Request payload for `tunnel.providers.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelProvidersListRequest {
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `tunnel.exposures.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelExposuresListRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional subscription flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observe: Option<bool>,
}

/// Request payload for `tunnel.exposure.open.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelExposureOpenRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Tunnel provider identifier.
    pub provider_id: String,
    /// Target host to expose.
    pub host: String,
    /// Target TCP port (`1..=65535`).
    pub port: u16,
    /// Optional caller-assigned exposure identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Optional human-readable label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Optional requested slug.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
}

/// Request payload for `tunnel.exposure.close.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelExposureCloseRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Exposure identifier to close.
    pub exposure_id: String,
}

/// Request payload for `network.tunnel.create_ticket.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkTunnelCreateTicketRequest {
    /// Correlating request identifier.
    pub request_id: String,
}

/// Inbound Session RPC variants for the `Tunnels` domain (`5` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum TunnelsInbound {
    /// `tunnel.providers.list.request`
    #[serde(rename = "tunnel.providers.list.request")]
    ProvidersListRequest(TunnelProvidersListRequest),
    /// `tunnel.exposures.list.request`
    #[serde(rename = "tunnel.exposures.list.request")]
    ExposuresListRequest(TunnelExposuresListRequest),
    /// `tunnel.exposure.open.request`
    #[serde(rename = "tunnel.exposure.open.request")]
    ExposureOpenRequest(TunnelExposureOpenRequest),
    /// `tunnel.exposure.close.request`
    #[serde(rename = "tunnel.exposure.close.request")]
    ExposureCloseRequest(TunnelExposureCloseRequest),
    /// `network.tunnel.create_ticket.request`
    #[serde(rename = "network.tunnel.create_ticket.request")]
    NetworkTunnelCreateTicketRequest(NetworkTunnelCreateTicketRequest),
}

impl TunnelsInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::ProvidersListRequest(_) => "tunnel.providers.list.request",
            Self::ExposuresListRequest(_) => "tunnel.exposures.list.request",
            Self::ExposureOpenRequest(_) => "tunnel.exposure.open.request",
            Self::ExposureCloseRequest(_) => "tunnel.exposure.close.request",
            Self::NetworkTunnelCreateTicketRequest(_) => "network.tunnel.create_ticket.request",
        }
    }
}

/// Outbound Session RPC variants for the `Tunnels` domain (`6` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum TunnelsOutbound {
    /// `tunnel.providers.list.response`
    #[serde(rename = "tunnel.providers.list.response")]
    ProvidersListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `tunnel.exposures.list.response`
    #[serde(rename = "tunnel.exposures.list.response")]
    ExposuresListResponse {
        /// Response payload.
        payload: Value,
    },
    /// `tunnel.exposure.changed`
    #[serde(rename = "tunnel.exposure.changed")]
    ExposureChanged {
        /// Event payload.
        payload: Value,
    },
    /// `tunnel.exposure.open.response`
    #[serde(rename = "tunnel.exposure.open.response")]
    ExposureOpenResponse {
        /// Response payload.
        payload: Value,
    },
    /// `tunnel.exposure.close.response`
    #[serde(rename = "tunnel.exposure.close.response")]
    ExposureCloseResponse {
        /// Response payload.
        payload: Value,
    },
    /// `network.tunnel.create_ticket.response`
    #[serde(rename = "network.tunnel.create_ticket.response")]
    NetworkTunnelCreateTicketResponse {
        /// Response payload.
        payload: Value,
    },
}

impl TunnelsOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::ProvidersListResponse { .. } => "tunnel.providers.list.response",
            Self::ExposuresListResponse { .. } => "tunnel.exposures.list.response",
            Self::ExposureChanged { .. } => "tunnel.exposure.changed",
            Self::ExposureOpenResponse { .. } => "tunnel.exposure.open.response",
            Self::ExposureCloseResponse { .. } => "tunnel.exposure.close.response",
            Self::NetworkTunnelCreateTicketResponse { .. } => {
                "network.tunnel.create_ticket.response"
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
) -> Result<Option<TunnelsInbound>, WireDecodeError> {
    let msg = match tag {
        "tunnel.providers.list.request" => TunnelsInbound::ProvidersListRequest(parse(raw_json)?),
        "tunnel.exposures.list.request" => TunnelsInbound::ExposuresListRequest(parse(raw_json)?),
        "tunnel.exposure.open.request" => TunnelsInbound::ExposureOpenRequest(parse(raw_json)?),
        "tunnel.exposure.close.request" => TunnelsInbound::ExposureCloseRequest(parse(raw_json)?),
        "network.tunnel.create_ticket.request" => {
            TunnelsInbound::NetworkTunnelCreateTicketRequest(parse(raw_json)?)
        }
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<TunnelsOutbound>, WireDecodeError> {
    let msg = match tag {
        "tunnel.providers.list.response" => TunnelsOutbound::ProvidersListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "tunnel.exposures.list.response" => TunnelsOutbound::ExposuresListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "tunnel.exposure.changed" => TunnelsOutbound::ExposureChanged {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "tunnel.exposure.open.response" => TunnelsOutbound::ExposureOpenResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "tunnel.exposure.close.response" => TunnelsOutbound::ExposureCloseResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "network.tunnel.create_ticket.response" => {
            TunnelsOutbound::NetworkTunnelCreateTicketResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(msg))
}
