//! Hosts & **Hub** Session RPC domain (`16` inbound / `18` outbound).
//!
//! Covers host directory CRUD, logical host links (`hosts.link.ack.request` has no response),
//! routed text frames, **Hub** execution control, **Hub** daemon management, strongly-typed
//! Connected host / **Hub** payload contracts, and percent-encoded `route:<principal>:<serverId>:<producer>`
//! provenance qualified names.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::connection_offer::{percent_decode_component, percent_encode_component};
use crate::envelope::DaemonPermission;
use crate::limits::MAX_WEBSOCKET_MESSAGE_BYTES;
use crate::validation::WireDecodeError;

/// Maximum UTF-8 byte length of a **Connected host** connection string.
pub const MAX_HOST_CONNECTION_BYTES: usize = 16 * 1024;
/// Maximum UTF-8 byte length of a **Connected host** display label.
pub const MAX_HOST_LABEL_BYTES: usize = 256;
/// Maximum UTF-8 byte length of a **Connected host** metadata key.
pub const MAX_HOST_METADATA_KEY_BYTES: usize = 256;
/// Maximum UTF-8 byte length of a **Connected host** metadata value.
pub const MAX_HOST_METADATA_VALUE_BYTES: usize = 4096;
/// Maximum UTF-8 byte length of a logical host link `channelId`.
pub const MAX_HOST_CHANNEL_ID_BYTES: usize = 256;
/// Maximum UTF-8 byte length of a `hosts.route.open.request` `scopeId`.
pub const MAX_HOST_ROUTE_SCOPE_BYTES: usize = 256;
/// Maximum UTF-8 byte length of a `sourceKey` on host registration.
pub const MAX_HOST_SOURCE_KEY_BYTES: usize = 256;
/// Maximum concurrent virtual channels multiplexed over one physical host link.
pub const MAX_HOST_LINK_CHANNELS: usize = 128;
/// Maximum concurrent routed sessions opened by a single caller.
pub const MAX_HOST_ROUTED_SESSIONS_PER_CALLER: usize = 32;
/// Canonical prefix for routed provenance source identifiers.
pub const ROUTED_SOURCE_PREFIX: &str = "route:";

/// Lifecycle state of a registered **Connected host**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostStatus {
    /// Initial handshake in progress.
    Connecting,
    /// Physical link authenticated and ready for routed sessions.
    Online,
    /// Temporarily unreachable; retrying with backoff.
    Offline,
    /// Non-transient error (e.g. identity conflict or auth failure) awaiting operator action.
    Error,
    /// Explicitly disabled by operator.
    Disabled,
}

/// Canonical error and identity-conflict codes for **Connected host** operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostErrorCode {
    /// Registration or target `serverId` is unknown.
    HostUnknown,
    /// Target host is currently offline or stopping.
    HostOffline,
    /// Another registration owns the same `(sourceId, sourceKey)`.
    SourceConflict,
    /// Channel, routed session, or registration limit reached.
    ResourceLimit,
    /// Caller lacks required permissions.
    PermissionDenied,
    /// Remote `serverId` differed from the pinned identity.
    ServerIdMismatch,
    /// Connection looped back to this daemon's own `serverId`.
    SelfHost,
    /// Another registration already owns the remote `serverId`.
    DuplicateHost,
    /// Peer does not advertise `connectedHosts` / `hostMultiplexing` or attempted a second hop.
    UnsupportedCapability,
    /// Malformed or unexpected host-link handshake/frame message.
    InvalidMessage,
    /// Authentication against the remote daemon failed.
    AuthFailed,
}

impl HostErrorCode {
    /// Returns the exact snake_case wire code string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HostUnknown => "host_unknown",
            Self::HostOffline => "host_offline",
            Self::SourceConflict => "source_conflict",
            Self::ResourceLimit => "resource_limit",
            Self::PermissionDenied => "permission_denied",
            Self::ServerIdMismatch => "server_id_mismatch",
            Self::SelfHost => "self_host",
            Self::DuplicateHost => "duplicate_host",
            Self::UnsupportedCapability => "unsupported_capability",
            Self::InvalidMessage => "invalid_message",
            Self::AuthFailed => "auth_failed",
        }
    }

    /// Parses a wire code string into a known [`HostErrorCode`].
    pub fn from_wire(code: &str) -> Option<Self> {
        match code {
            "host_unknown" => Some(Self::HostUnknown),
            "host_offline" => Some(Self::HostOffline),
            "source_conflict" => Some(Self::SourceConflict),
            "resource_limit" => Some(Self::ResourceLimit),
            "permission_denied" => Some(Self::PermissionDenied),
            "server_id_mismatch" => Some(Self::ServerIdMismatch),
            "self_host" => Some(Self::SelfHost),
            "duplicate_host" => Some(Self::DuplicateHost),
            "unsupported_capability" => Some(Self::UnsupportedCapability),
            "invalid_message" => Some(Self::InvalidMessage),
            "auth_failed" => Some(Self::AuthFailed),
            _ => None,
        }
    }

    /// Returns `true` for identity conflicts that must halt in `error` awaiting `replaceIdentity`.
    pub const fn is_identity_conflict(self) -> bool {
        matches!(
            self,
            Self::ServerIdMismatch | Self::SelfHost | Self::DuplicateHost
        )
    }
}

/// Close reason codes carried on `hosts.route.closed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostsRouteCloseCode {
    /// Physical link closed or peer went offline.
    HostOffline,
    /// Per-channel output buffer or channel limit exceeded.
    ResourceLimit,
    /// Route denied by authorization policy or revocation.
    PermissionDenied,
}

impl HostsRouteCloseCode {
    /// Returns the exact snake_case wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HostOffline => "host_offline",
            Self::ResourceLimit => "resource_limit",
            Self::PermissionDenied => "permission_denied",
        }
    }

    /// Parses a wire code string into a [`HostsRouteCloseCode`].
    pub fn from_wire(code: &str) -> Option<Self> {
        match code {
            "host_offline" => Some(Self::HostOffline),
            "resource_limit" => Some(Self::ResourceLimit),
            "permission_denied" => Some(Self::PermissionDenied),
            _ => None,
        }
    }
}

/// Validation error for **Connected host** / **Hub** DTOs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostsHubValidationError {
    /// Stable field or rule identifier.
    pub field: &'static str,
    /// Concise error message.
    pub message: String,
}

impl HostsHubValidationError {
    fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

impl fmt::Display for HostsHubValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.message)
    }
}

impl std::error::Error for HostsHubValidationError {}

/// Error summary attached to a [`HostSummary`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostErrorDetail {
    /// Wire error code (open string for forward compatibility).
    pub code: String,
    /// Human-readable error message.
    pub message: String,
}

impl HostErrorDetail {
    /// Resolves `code` into a known [`HostErrorCode`] when recognized.
    pub fn typed_code(&self) -> Option<HostErrorCode> {
        HostErrorCode::from_wire(&self.code)
    }
}

/// Ownership source recorded on a **Connected host** registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSource {
    /// Owning principal ID (or percent-encoded `route:<principal>:<serverId>:<producer>`).
    pub id: String,
    /// Caller-supplied deduplication key scoped to `id`.
    pub key: String,
}

/// Strongly-typed input object for `hosts.add.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostAddInput {
    /// Target connection URI/spec (`1..=16384` bytes).
    pub connection: String,
    /// Optional human-readable label (`<= 256` bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Optional metadata map (keys `<= 256` bytes, values `<= 4096` bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<BTreeMap<String, String>>,
    /// Optional source deduplication key (`1..=256` bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_key: Option<String>,
}

impl HostAddInput {
    /// Validates Paseo `v0.22.4` `HostAddSchema` constraints.
    pub fn validate(&self) -> Result<(), HostsHubValidationError> {
        if self.connection.is_empty() || self.connection.len() > MAX_HOST_CONNECTION_BYTES {
            return Err(HostsHubValidationError::new(
                "connection",
                format!("length must be 1..={MAX_HOST_CONNECTION_BYTES} bytes"),
            ));
        }
        if let Some(ref label) = self.label
            && label.len() > MAX_HOST_LABEL_BYTES
        {
            return Err(HostsHubValidationError::new(
                "label",
                format!("length must be <= {MAX_HOST_LABEL_BYTES} bytes"),
            ));
        }
        if let Some(ref metadata) = self.metadata {
            validate_host_metadata(metadata)?;
        }
        if let Some(ref source_key) = self.source_key
            && (source_key.is_empty() || source_key.len() > MAX_HOST_SOURCE_KEY_BYTES)
        {
            return Err(HostsHubValidationError::new(
                "sourceKey",
                format!("length must be 1..={MAX_HOST_SOURCE_KEY_BYTES} bytes"),
            ));
        }
        Ok(())
    }
}

fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Strongly-typed patch object for `hosts.update.request`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostUpdatePatch {
    /// Omitted = unchanged, `Some(None)` = clear (`null`), `Some(Some(s))` = set.
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub label: Option<Option<String>>,
    /// Optional replacement metadata map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<BTreeMap<String, String>>,
    /// Optional enable/disable toggle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Optional replacement connection string (`1..=16384` bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    /// Explicit operator confirmation to unpin and replace remote identity (requires `connection`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace_identity: Option<bool>,
}

impl HostUpdatePatch {
    /// Validates Paseo `v0.22.4` `HostUpdateSchema` and `replaceIdentity` invariants.
    pub fn validate(&self) -> Result<(), HostsHubValidationError> {
        if let Some(Some(ref label)) = self.label
            && label.len() > MAX_HOST_LABEL_BYTES
        {
            return Err(HostsHubValidationError::new(
                "label",
                format!("length must be <= {MAX_HOST_LABEL_BYTES} bytes"),
            ));
        }
        if let Some(ref metadata) = self.metadata {
            validate_host_metadata(metadata)?;
        }
        if let Some(ref connection) = self.connection
            && (connection.is_empty() || connection.len() > MAX_HOST_CONNECTION_BYTES)
        {
            return Err(HostsHubValidationError::new(
                "connection",
                format!("length must be 1..={MAX_HOST_CONNECTION_BYTES} bytes"),
            ));
        }
        if self.replace_identity == Some(true) && self.connection.is_none() {
            return Err(HostsHubValidationError::new(
                "replaceIdentity",
                "identity replacement requires a replacement connection",
            ));
        }
        Ok(())
    }
}

fn validate_host_metadata(
    metadata: &BTreeMap<String, String>,
) -> Result<(), HostsHubValidationError> {
    for (k, v) in metadata {
        if k.len() > MAX_HOST_METADATA_KEY_BYTES {
            return Err(HostsHubValidationError::new(
                "metadata",
                format!("key length must be <= {MAX_HOST_METADATA_KEY_BYTES} bytes"),
            ));
        }
        if v.len() > MAX_HOST_METADATA_VALUE_BYTES {
            return Err(HostsHubValidationError::new(
                "metadata",
                format!("value length must be <= {MAX_HOST_METADATA_VALUE_BYTES} bytes"),
            ));
        }
    }
    Ok(())
}

/// Summary view of one **Connected host** registration matching Paseo `HostSummarySchema`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSummary {
    /// Stable registration identifier.
    pub registration_id: String,
    /// Pinned remote daemon `serverId` (once discovered).
    pub server_id: Option<String>,
    /// Optional operator label.
    pub label: Option<String>,
    /// Owning source identity and key.
    pub source: HostSource,
    /// Arbitrary metadata strings.
    pub metadata: BTreeMap<String, String>,
    /// Whether this registration is enabled.
    pub enabled: bool,
    /// Current lifecycle state.
    pub status: HostStatus,
    /// Redacted target description (never contains credentials).
    pub target_description: String,
    /// ISO-8601 timestamp of last successful connection.
    pub last_online_at: Option<String>,
    /// ISO-8601 timestamp of next scheduled retry.
    pub next_retry_at: Option<String>,
    /// Active error detail, if any.
    pub error: Option<HostErrorDetail>,
    /// Optional remote daemon version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Optional granted permissions on the remote link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<DaemonPermission>>,
    /// Optional ISO-8601 timestamp when the current link connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_at: Option<String>,
}

/// Local daemon self-description inside [`HostDirectory`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDirectorySelf {
    /// Local daemon `serverId`.
    pub server_id: String,
    /// Local daemon label.
    pub label: String,
}

/// Complete connected-host directory matching Paseo `HostDirectorySchema`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDirectory {
    /// Local daemon identity.
    #[serde(rename = "self")]
    pub self_info: HostDirectorySelf,
    /// Registered remote hosts.
    pub hosts: Vec<HostSummary>,
}

/// Typed payload for `hosts.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsListResponsePayload {
    /// Correlating request ID.
    pub request_id: String,
    /// Current host directory snapshot.
    pub directory: HostDirectory,
    /// Optional subscription identifier when `observe: true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

/// Typed payload for `hosts.changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsChangedPayload {
    /// Subscription identifier.
    pub subscription_id: String,
    /// Updated host directory snapshot.
    pub directory: HostDirectory,
}

/// Typed payload for `hosts.add.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsAddResponsePayload {
    /// Correlating request ID.
    pub request_id: String,
    /// Newly added host summary.
    pub host: HostSummary,
}

/// Typed payload for `hosts.update.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsUpdateResponsePayload {
    /// Correlating request ID.
    pub request_id: String,
    /// Updated host summary.
    pub host: HostSummary,
}

/// Typed payload for `hosts.remove.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsRemoveResponsePayload {
    /// Correlating request ID.
    pub request_id: String,
}

/// Typed payload for `hosts.link.open.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsLinkOpenResponsePayload {
    /// Correlating request ID.
    pub request_id: String,
    /// Assigned route identifier (used on `0x30` `host-route` frames and `hosts.link.ack.request`).
    pub route_id: String,
    /// Whether flow-control acks are active on this channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_control: Option<bool>,
}

/// Typed payload for `hosts.route.open.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsRouteOpenResponsePayload {
    /// Correlating request ID.
    pub request_id: String,
    /// Assigned route identifier.
    pub route_id: String,
}

/// Typed payload for `hosts.route.frame` (text JSON frames only; binary frames use `0x30`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsRouteFramePayload {
    /// Route subscription identifier.
    pub subscription_id: String,
    /// UTF-8 JSON text payload.
    pub data: String,
    /// Must always be `false`; binary payloads must traverse `0x30` `host-route` frames.
    pub binary: bool,
}

impl HostsRouteFramePayload {
    /// Validates that JSON-framed route messages never carry `binary: true`.
    pub fn validate(&self) -> Result<(), HostsHubValidationError> {
        if self.binary {
            return Err(HostsHubValidationError::new(
                "binary",
                "binary route frames must use 0x30 host-route opcode, not JSON envelope",
            ));
        }
        if self.data.len() > MAX_WEBSOCKET_MESSAGE_BYTES {
            return Err(HostsHubValidationError::new(
                "data",
                format!("payload exceeds {MAX_WEBSOCKET_MESSAGE_BYTES} bytes"),
            ));
        }
        Ok(())
    }
}

/// Typed payload for `hosts.route.closed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostsRouteClosedPayload {
    /// Route subscription identifier.
    pub subscription_id: String,
    /// Wire close reason code (open string for forward compatibility).
    pub code: String,
    /// Human-readable diagnostic message.
    pub message: String,
}

impl HostsRouteClosedPayload {
    /// Resolves `code` into a known [`HostsRouteCloseCode`] when recognized.
    pub fn typed_code(&self) -> Option<HostsRouteCloseCode> {
        HostsRouteCloseCode::from_wire(&self.code)
    }
}

/// Validates `hosts.link.open.request` channel ID constraints.
pub fn validate_host_link_open_request(
    req: &HostsLinkOpenRequest,
) -> Result<(), HostsHubValidationError> {
    if req.channel_id.is_empty() || req.channel_id.len() > MAX_HOST_CHANNEL_ID_BYTES {
        return Err(HostsHubValidationError::new(
            "channelId",
            format!("length must be 1..={MAX_HOST_CHANNEL_ID_BYTES} bytes"),
        ));
    }
    Ok(())
}

/// Validates `hosts.link.ack.request` invariants (`sequence > 0`, non-empty `routeId`).
pub fn validate_host_link_ack_request(
    req: &HostsLinkAckRequest,
) -> Result<(), HostsHubValidationError> {
    if req.route_id.is_empty() {
        return Err(HostsHubValidationError::new(
            "routeId",
            "routeId must not be empty",
        ));
    }
    if req.sequence == 0 {
        return Err(HostsHubValidationError::new(
            "sequence",
            "sequence must be a positive integer",
        ));
    }
    Ok(())
}

/// Validates `hosts.route.open.request` invariants.
pub fn validate_host_route_open_request(
    req: &HostsRouteOpenRequest,
) -> Result<(), HostsHubValidationError> {
    if req.server_id.is_empty() {
        return Err(HostsHubValidationError::new(
            "serverId",
            "serverId must not be empty",
        ));
    }
    if req.scope_id.is_empty() || req.scope_id.len() > MAX_HOST_ROUTE_SCOPE_BYTES {
        return Err(HostsHubValidationError::new(
            "scopeId",
            format!("length must be 1..={MAX_HOST_ROUTE_SCOPE_BYTES} bytes"),
        ));
    }
    Ok(())
}

/// Validates `hosts.route.frame.request` (`binary == false`, size `<= MAX_WEBSOCKET_MESSAGE_BYTES`).
pub fn validate_host_route_frame_request(
    req: &HostsRouteFrameRequest,
) -> Result<(), HostsHubValidationError> {
    if req.route_id.is_empty() {
        return Err(HostsHubValidationError::new(
            "routeId",
            "routeId must not be empty",
        ));
    }
    if req.binary {
        return Err(HostsHubValidationError::new(
            "binary",
            "binary route frames must use 0x30 host-route opcode, not JSON envelope",
        ));
    }
    if req.data.len() > MAX_WEBSOCKET_MESSAGE_BYTES {
        return Err(HostsHubValidationError::new(
            "data",
            format!("payload exceeds {MAX_WEBSOCKET_MESSAGE_BYTES} bytes"),
        ));
    }
    Ok(())
}

/// Decoded provenance qualified source ID: `route:<principal>:<serverId>:<producer>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RoutedSourceId {
    /// Authenticated physical-link principal identifier.
    pub principal_id: String,
    /// Originating daemon `serverId`.
    pub server_id: String,
    /// Originating source identifier within the originating daemon.
    pub producer_id: String,
}

/// Errors produced when formatting or parsing `route:<principal>:<serverId>:<producer>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutedSourceIdError {
    /// Input did not start with `"route:"`.
    MissingPrefix,
    /// Input did not have exactly 3 colon-separated encoded components after `"route:"`.
    WrongSegmentCount(usize),
    /// One of the components was empty.
    EmptyComponent,
    /// A component contained ASCII control characters (e.g. NUL).
    InvalidComponent,
    /// Percent-decoding failed (truncated escape, invalid hex, or invalid UTF-8).
    InvalidPercentEncoding,
}

impl fmt::Display for RoutedSourceIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingPrefix => f.write_str("routed source ID must start with 'route:'"),
            Self::WrongSegmentCount(n) => {
                write!(f, "routed source ID must have 3 segments, got {n}")
            }
            Self::EmptyComponent => f.write_str("routed source ID component must not be empty"),
            Self::InvalidComponent => {
                f.write_str("routed source ID component contains control characters")
            }
            Self::InvalidPercentEncoding => {
                f.write_str("routed source ID contains invalid percent-encoding")
            }
        }
    }
}

impl std::error::Error for RoutedSourceIdError {}

fn validate_source_component(value: &str) -> Result<(), RoutedSourceIdError> {
    if value.is_empty() {
        return Err(RoutedSourceIdError::EmptyComponent);
    }
    if value.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(RoutedSourceIdError::InvalidComponent);
    }
    Ok(())
}

/// Formats a percent-encoded provenance qualified name `route:<principal>:<serverId>:<producer>`.
pub fn format_routed_source_id(
    principal_id: &str,
    server_id: &str,
    producer_id: &str,
) -> Result<String, RoutedSourceIdError> {
    validate_source_component(principal_id)?;
    validate_source_component(server_id)?;
    validate_source_component(producer_id)?;
    Ok(format!(
        "{ROUTED_SOURCE_PREFIX}{}:{}:{}",
        percent_encode_component(principal_id),
        percent_encode_component(server_id),
        percent_encode_component(producer_id),
    ))
}

/// Strictly parses a percent-encoded provenance qualified name `route:<principal>:<serverId>:<producer>`.
pub fn parse_routed_source_id(value: &str) -> Result<RoutedSourceId, RoutedSourceIdError> {
    let rest = value
        .strip_prefix(ROUTED_SOURCE_PREFIX)
        .ok_or(RoutedSourceIdError::MissingPrefix)?;
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.len() != 3 {
        return Err(RoutedSourceIdError::WrongSegmentCount(parts.len()));
    }
    let principal_id = percent_decode_component(parts[0])
        .map_err(|_| RoutedSourceIdError::InvalidPercentEncoding)?;
    let server_id = percent_decode_component(parts[1])
        .map_err(|_| RoutedSourceIdError::InvalidPercentEncoding)?;
    let producer_id = percent_decode_component(parts[2])
        .map_err(|_| RoutedSourceIdError::InvalidPercentEncoding)?;
    validate_source_component(&principal_id)?;
    validate_source_component(&server_id)?;
    validate_source_component(&producer_id)?;
    Ok(RoutedSourceId {
        principal_id,
        server_id,
        producer_id,
    })
}

/// State machine for the daemon-to-**Hub** outbound relationship.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HubRelationshipState {
    /// No active **Hub** relationship configured.
    NotConnected,
    /// Initial connection or enrollment in progress.
    Connecting,
    /// Active authenticated WebSocket connection to **Hub**.
    Connected,
    /// Disconnected transiently (or recovering permission mismatch); backing off.
    Reconnecting,
    /// Graceful disconnect in progress.
    Disconnecting,
    /// Permanently revoked by **Hub** (credentials cleared; no reconnect).
    Revoked,
}

/// Strongly-typed status object matching Paseo `HubRelationshipStatusSchema`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubRelationshipStatus {
    /// Current relationship state.
    pub state: HubRelationshipState,
    /// Assigned daemon ID on the **Hub**, if enrolled.
    pub daemon_id: Option<String>,
    /// Normalized **Hub** origin URL.
    pub hub_origin: Option<String>,
    /// Effective permissions granted to the **Hub** relationship.
    pub permissions: Vec<DaemonPermission>,
    /// ISO-8601 timestamp when last connected.
    pub connected_at: Option<String>,
    /// Redacted last error or remediation message.
    pub last_error: Option<String>,
}

/// Typed payload for `hub.management.daemon.connect.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubManagementDaemonConnectResponsePayload {
    /// Correlating request ID.
    pub request_id: String,
    /// Updated relationship status.
    pub status: HubRelationshipStatus,
}

/// Typed payload for `hub.management.daemon.get_status.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubManagementDaemonGetStatusResponsePayload {
    /// Correlating request ID.
    pub request_id: String,
    /// Current relationship status.
    pub status: HubRelationshipStatus,
}

/// Typed payload for `hub.management.daemon.disconnect.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubManagementDaemonDisconnectResponsePayload {
    /// Correlating request ID.
    pub request_id: String,
    /// Updated relationship status.
    pub status: HubRelationshipStatus,
    /// Optional non-fatal disconnect warning (e.g. remote unreachable during force disconnect).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Typed payload for `hub.management.daemon.permissions.update.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubManagementDaemonPermissionsUpdateResponsePayload {
    /// Correlating request ID.
    pub request_id: String,
    /// Updated relationship status.
    pub status: HubRelationshipStatus,
}

/// Validates a **Hub** permission patch (`grant` / `revoke` lists).
///
/// Rejects unknown permission strings and overlapping entries present in both `grant` and `revoke`.
pub fn validate_hub_permissions_update(
    grant: &[String],
    revoke: &[String],
) -> Result<(Vec<DaemonPermission>, Vec<DaemonPermission>), HostsHubValidationError> {
    let parse_list = |items: &[String],
                      field: &'static str|
     -> Result<Vec<DaemonPermission>, HostsHubValidationError> {
        let mut parsed = Vec::with_capacity(items.len());
        for raw in items {
            let quoted = serde_json::Value::String(raw.clone());
            let perm: DaemonPermission = serde_json::from_value(quoted).map_err(|_| {
                HostsHubValidationError::new(field, format!("unknown daemon permission: '{raw}'"))
            })?;
            parsed.push(perm);
        }
        Ok(parsed)
    };
    let granted = parse_list(grant, "grant")?;
    let revoked = parse_list(revoke, "revoke")?;
    let grant_set: BTreeSet<String> = grant.iter().cloned().collect();
    for r in revoke {
        if grant_set.contains(r) {
            return Err(HostsHubValidationError::new(
                "revoke",
                format!("permission '{r}' cannot be both granted and revoked"),
            ));
        }
    }
    Ok((granted, revoked))
}

/// Execution control action matching Paseo `HubExecutionControlActionSchema`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HubExecutionControlAction {
    /// Interrupt the running execution turn.
    Interrupt,
    /// Archive the execution's agent.
    Archive,
}

/// Field-level validation issue reported by **Hub** execution RPCs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubExecutionAgentValidationIssue {
    /// Path segments (strings or numeric array indices).
    pub path: Vec<Value>,
    /// Issue description.
    pub message: String,
}

/// Structured error union matching Paseo `HubExecutionAgentCreateErrorSchema`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum HubExecutionAgentCreateError {
    /// Provider options failed validation.
    ProviderOptionsInvalid {
        /// Target provider identifier.
        provider: String,
        /// Individual schema/option issues.
        issues: Vec<HubExecutionAgentValidationIssue>,
        /// Summary error message.
        message: String,
    },
    /// Legacy tool policy error retained for wire compatibility.
    ToolPolicyUnsupported {
        /// Target provider identifier.
        provider: String,
        /// Summary error message.
        message: String,
    },
    /// General creation failure.
    CreateFailed {
        /// Summary error message.
        message: String,
    },
}

/// Typed payload for `hub.execution.agent.create.response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubExecutionAgentCreateResponsePayload {
    /// Correlating request ID.
    pub request_id: String,
    /// **Hub** execution identifier.
    pub execution_id: String,
    /// Created agent ID, when successful.
    pub agent_id: Option<String>,
    /// Snapshot payload for the created agent, when successful.
    pub agent: Option<Value>,
    /// Whether agent creation succeeded.
    pub success: bool,
    /// Optional marker when tool policy was applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_policy_applied: Option<bool>,
    /// Structured error when `success == false`.
    pub error: Option<HubExecutionAgentCreateError>,
}

/// Typed payload for `hub.execution.agent.validate.response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubExecutionAgentValidateResponsePayload {
    /// Correlating request ID.
    pub request_id: String,
    /// Whether the requested execution configuration is valid.
    pub valid: bool,
    /// Validation issues when `valid == false`.
    pub issues: Vec<HubExecutionAgentValidationIssue>,
    /// Optional top-level error message.
    pub error: Option<String>,
}

/// Typed payload for `hub.execution.control.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubExecutionControlResponsePayload {
    /// Correlating request ID.
    pub request_id: String,
    /// Target **Hub** execution ID.
    pub execution_id: String,
    /// Control action applied.
    pub action: HubExecutionControlAction,
    /// Whether the control action succeeded.
    pub success: bool,
    /// Optional error message.
    pub error: Option<String>,
}

/// Typed payload for `hub.execution.agent.update`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubExecutionAgentUpdatePayload {
    /// Optional subscription identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Target **Hub** execution ID.
    pub execution_id: String,
    /// Target agent ID.
    pub agent_id: String,
    /// Agent snapshot payload.
    pub agent: Value,
}

/// Typed payload for `hub.execution.agent.stream`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubExecutionAgentStreamPayload {
    /// Optional subscription identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Target **Hub** execution ID.
    pub execution_id: String,
    /// Target agent ID.
    pub agent_id: String,
    /// Agent stream event payload.
    pub event: Value,
}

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
