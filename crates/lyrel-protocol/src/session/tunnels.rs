//! Tunnels & network tunnel Session RPC domain (`5` inbound / `6` outbound).

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::validation::WireDecodeError;

/// Maximum UTF-8 byte length of tunnel provider, exposure, and host identifiers.
pub const MAX_TUNNEL_ID_LEN: usize = 256;
/// Maximum UTF-8 byte length of a tunnel target label.
pub const MAX_TUNNEL_LABEL_LEN: usize = 256;
/// Maximum UTF-8 byte length of a tunnel target slug.
pub const MAX_TUNNEL_SLUG_LEN: usize = 256;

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

/// Validation error for `Tunnels` domain DTOs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelValidationError {
    /// Field or rule that failed validation.
    pub field: &'static str,
    /// Concise error detail.
    pub message: String,
}

impl TunnelValidationError {
    fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

impl fmt::Display for TunnelValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.message)
    }
}

impl std::error::Error for TunnelValidationError {}

/// Address stability classification for a tunnel exposure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelStability {
    /// Temporary public URL that changes on restart (e.g. Cloudflare quick tunnel).
    Ephemeral,
    /// Stable public URL across restarts (e.g. Tailscale Funnel).
    Stable,
}

/// Lifecycle state of a tunnel exposure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelExposureState {
    /// Establishing the public tunnel connection.
    Connecting,
    /// Tunnel is live and forwarding traffic.
    Ready,
    /// Tunnel dropped and is attempting to reconnect.
    Reconnecting,
    /// Tunnel failed to start or terminated unexpectedly.
    Error,
    /// Tunnel was explicitly closed.
    Closed,
}

/// Availability status for a tunnel provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TunnelProviderAvailability {
    /// Provider is installed and ready to open exposures.
    Available {
        /// Optional diagnostic detail (e.g. CLI version).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// Provider cannot currently open exposures.
    #[serde(rename_all = "camelCase")]
    Unavailable {
        /// Human-readable reason the provider is unavailable.
        reason: String,
        /// Optional URL where the user can install the provider binary.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        install_url: Option<String>,
        /// Optional actionable hint to resolve the issue.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fix_hint: Option<String>,
    },
}

/// Descriptor for a registered tunnel provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelProviderInfo {
    /// Provider identifier (e.g. `"cloudflared"`, `"tailscale-funnel"`).
    pub id: String,
    /// Owning built-in or plugin module identifier.
    pub plugin_id: String,
    /// Human-readable display label.
    pub label: String,
    /// Optional description of the provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional documentation URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docs_url: Option<String>,
    /// Current availability check result.
    pub availability: TunnelProviderAvailability,
}

/// Local network target exposed through a tunnel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelExposureTarget {
    /// Target local hostname or IP address.
    pub host: String,
    /// Target TCP port (`1..=65535`).
    pub port: u16,
    /// Optional human-readable label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Optional slug hint for the exposure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
}

impl TunnelExposureTarget {
    /// Validates target host, port, label, and slug bounds.
    pub fn validate(&self) -> Result<(), TunnelValidationError> {
        validate_non_empty_len("host", &self.host, MAX_TUNNEL_ID_LEN)?;
        if self.port == 0 {
            return Err(TunnelValidationError::new("port", "must be in 1..=65535"));
        }
        if let Some(ref label) = self.label
            && label.len() > MAX_TUNNEL_LABEL_LEN
        {
            return Err(TunnelValidationError::new(
                "label",
                format!("length must be <= {MAX_TUNNEL_LABEL_LEN} bytes"),
            ));
        }
        if let Some(ref slug) = self.slug
            && slug.len() > MAX_TUNNEL_SLUG_LEN
        {
            return Err(TunnelValidationError::new(
                "slug",
                format!("length must be <= {MAX_TUNNEL_SLUG_LEN} bytes"),
            ));
        }
        Ok(())
    }
}

/// Full runtime record for an active or recently closed tunnel exposure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelExposure {
    /// Unique exposure identifier.
    pub id: String,
    /// Tunnel provider owning this exposure.
    pub provider_id: String,
    /// Local target forwarded by the tunnel.
    pub target: TunnelExposureTarget,
    /// Current lifecycle state.
    pub state: TunnelExposureState,
    /// Public URL once assigned, or `null`.
    pub url: Option<String>,
    /// URL stability classification once known, or `null`.
    pub stability: Option<TunnelStability>,
    /// Optional human-readable status detail.
    pub detail: Option<String>,
    /// Optional error message when `state` is `error`.
    pub error: Option<String>,
    /// ISO-8601 creation timestamp.
    pub created_at: String,
    /// ISO-8601 last-update timestamp.
    pub updated_at: String,
}

/// Tunnel summary attached to a workspace script/service record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceScriptTunnel {
    /// Associated exposure identifier.
    pub exposure_id: String,
    /// Tunnel provider identifier.
    pub provider_id: String,
    /// Current lifecycle state.
    pub state: TunnelExposureState,
    /// Public URL once assigned, or `null`.
    pub url: Option<String>,
    /// URL stability classification once known, or `null`.
    pub stability: Option<TunnelStability>,
    /// Optional human-readable status detail.
    pub detail: Option<String>,
    /// Optional error message when `state` is `error`.
    pub error: Option<String>,
}

/// Payload for `tunnel.providers.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelProvidersListResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Registered tunnel providers and their availability.
    pub providers: Vec<TunnelProviderInfo>,
}

/// Payload for `tunnel.exposures.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelExposuresListResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Current tunnel exposures.
    pub exposures: Vec<TunnelExposure>,
    /// Optional subscription identifier when `observe: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

/// Payload for `tunnel.exposure.changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelExposureChangedPayload {
    /// Owning subscription identifier.
    pub subscription_id: String,
    /// Updated exposure snapshot.
    pub exposure: TunnelExposure,
}

/// Payload for `tunnel.exposure.open.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelExposureOpenResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Created or opened exposure snapshot.
    pub exposure: TunnelExposure,
}

/// Payload for `tunnel.exposure.close.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelExposureCloseResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Exposure identifier targeted by the close request.
    pub exposure_id: String,
    /// Whether an active exposure was closed.
    pub closed: bool,
}

/// Payload for `network.tunnel.create_ticket.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkTunnelCreateTicketResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// One-time tunnel ticket secret.
    pub ticket: String,
    /// ISO-8601 expiry timestamp.
    pub expires_at: String,
    /// Unix epoch expiry timestamp in milliseconds.
    pub expires_at_ms: i64,
    /// Ticket time-to-live in milliseconds.
    pub ttl_ms: u64,
    /// WebSocket path accepting the tunnel ticket.
    pub path: String,
}

fn validate_non_empty_len(
    field: &'static str,
    value: &str,
    max: usize,
) -> Result<(), TunnelValidationError> {
    if value.is_empty() || value.len() > max {
        return Err(TunnelValidationError::new(
            field,
            format!("length must be 1..={max} bytes"),
        ));
    }
    Ok(())
}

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

impl TunnelExposureOpenRequest {
    /// Validates Paseo `v0.22.4` length and port constraints.
    pub fn validate(&self) -> Result<(), TunnelValidationError> {
        validate_non_empty_len("providerId", &self.provider_id, MAX_TUNNEL_ID_LEN)?;
        validate_non_empty_len("host", &self.host, MAX_TUNNEL_ID_LEN)?;
        if self.port == 0 {
            return Err(TunnelValidationError::new("port", "must be in 1..=65535"));
        }
        if let Some(ref id) = self.id {
            validate_non_empty_len("id", id, MAX_TUNNEL_ID_LEN)?;
        }
        if let Some(ref label) = self.label
            && label.len() > MAX_TUNNEL_LABEL_LEN
        {
            return Err(TunnelValidationError::new(
                "label",
                format!("length must be <= {MAX_TUNNEL_LABEL_LEN} bytes"),
            ));
        }
        if let Some(ref slug) = self.slug
            && slug.len() > MAX_TUNNEL_SLUG_LEN
        {
            return Err(TunnelValidationError::new(
                "slug",
                format!("length must be <= {MAX_TUNNEL_SLUG_LEN} bytes"),
            ));
        }
        Ok(())
    }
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

impl TunnelExposureCloseRequest {
    /// Validates Paseo `v0.22.4` `exposureId` bounds.
    pub fn validate(&self) -> Result<(), TunnelValidationError> {
        validate_non_empty_len("exposureId", &self.exposure_id, MAX_TUNNEL_ID_LEN)
    }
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
        /// Response payload ([`TunnelProvidersListResponsePayload`]).
        payload: Value,
    },
    /// `tunnel.exposures.list.response`
    #[serde(rename = "tunnel.exposures.list.response")]
    ExposuresListResponse {
        /// Response payload ([`TunnelExposuresListResponsePayload`]).
        payload: Value,
    },
    /// `tunnel.exposure.changed`
    #[serde(rename = "tunnel.exposure.changed")]
    ExposureChanged {
        /// Event payload ([`TunnelExposureChangedPayload`]).
        payload: Value,
    },
    /// `tunnel.exposure.open.response`
    #[serde(rename = "tunnel.exposure.open.response")]
    ExposureOpenResponse {
        /// Response payload ([`TunnelExposureOpenResponsePayload`]).
        payload: Value,
    },
    /// `tunnel.exposure.close.response`
    #[serde(rename = "tunnel.exposure.close.response")]
    ExposureCloseResponse {
        /// Response payload ([`TunnelExposureCloseResponsePayload`]).
        payload: Value,
    },
    /// `network.tunnel.create_ticket.response`
    #[serde(rename = "network.tunnel.create_ticket.response")]
    NetworkTunnelCreateTicketResponse {
        /// Response payload ([`NetworkTunnelCreateTicketResponsePayload`]).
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
