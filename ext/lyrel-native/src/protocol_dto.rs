//! Narrow, `From`-mapped DTO facade exposing `lyrel-protocol` contracts to TSX.
//!
//! All fallible functions return `Result<_, String>` so Web builds compiled with
//! `panic = "abort"` never rely on panic catching.

use lyrel_protocol::capabilities::{
    ClientCapabilities, HelloRejectionMode, NegotiatedSessionCaps, ServerFeatures, SourceSocketId,
    SubscriptionOwnership, TerminalReplayMode, TransportLocality,
};
use lyrel_protocol::close_codes::{DaemonCloseCode, RelayClientCloseCode};
use lyrel_protocol::envelope::{WsInboundEnvelope, decode_inbound_envelope};
use lyrel_protocol::limits;
use lyrel_protocol::validation::WireDecodeError;
use nsh_core::prelude::*;

/// Transport locality used when negotiating session capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum ProtocolTransportLocality {
    /// Local loopback or IPC transport (compression disabled unless overridden).
    Local,
    /// Remote transport (TCP, SSH tunnel, relay, or routed remote host).
    Remote,
}

impl From<ProtocolTransportLocality> for TransportLocality {
    fn from(value: ProtocolTransportLocality) -> Self {
        match value {
            ProtocolTransportLocality::Local => Self::Local,
            ProtocolTransportLocality::Remote => Self::Remote,
        }
    }
}

impl From<TransportLocality> for ProtocolTransportLocality {
    fn from(value: TransportLocality) -> Self {
        match value {
            TransportLocality::Local => Self::Local,
            TransportLocality::Remote => Self::Remote,
        }
    }
}

/// Negotiated `hello.rejected` response format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum ProtocolHelloRejectionMode {
    /// Client accepts open `reason`, `accepts`, `message`, and `action` fields.
    Evolvable,
    /// Client accepts legacy `hello.rejected` frames only.
    Legacy,
    /// Client receives bare WebSocket close codes only.
    CloseOnly,
}

impl From<HelloRejectionMode> for ProtocolHelloRejectionMode {
    fn from(value: HelloRejectionMode) -> Self {
        match value {
            HelloRejectionMode::Evolvable => Self::Evolvable,
            HelloRejectionMode::Legacy => Self::Legacy,
            HelloRejectionMode::CloseOnly => Self::CloseOnly,
        }
    }
}

/// Negotiated subscription ownership model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum ProtocolSubscriptionOwnership {
    /// Connection-owned explicit subscriptions.
    Modern,
    /// Legacy broadcast subscriptions.
    Legacy,
}

impl From<SubscriptionOwnership> for ProtocolSubscriptionOwnership {
    fn from(value: SubscriptionOwnership) -> Self {
        match value {
            SubscriptionOwnership::Modern => Self::Modern,
            SubscriptionOwnership::Legacy => Self::Legacy,
        }
    }
}

/// Negotiated terminal replay strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum ProtocolTerminalReplayMode {
    /// Chunked replay frames (`0x06`–`0x08`).
    Chunked,
    /// Mode-aware restore snapshot (`terminal-restore-modes`).
    Restore,
    /// Neither chunked replay nor mode restore is available.
    Unsupported,
}

impl From<TerminalReplayMode> for ProtocolTerminalReplayMode {
    fn from(value: TerminalReplayMode) -> Self {
        match value {
            TerminalReplayMode::Chunked => Self::Chunked,
            TerminalReplayMode::Restore => Self::Restore,
            TerminalReplayMode::Unsupported => Self::Unsupported,
        }
    }
}

/// Immutable capability negotiation snapshot projected to TSX.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct NegotiatedCapabilitiesDto {
    /// Physical source socket identifier.
    pub socket_id: u64,
    /// Effective transport locality used for negotiation.
    pub locality: ProtocolTransportLocality,
    /// Selected frame compression codec ID, if enabled.
    pub frame_codec: Option<String>,
    /// Whether `FrameTransport` (`0x31`) multi-frame chunking is enabled.
    pub binary_chunking_v1: bool,
    /// Negotiated `hello.rejected` response format.
    pub hello_rejection_mode: ProtocolHelloRejectionMode,
    /// Negotiated subscription ownership model.
    pub subscription_ownership: ProtocolSubscriptionOwnership,
    /// Negotiated terminal replay mode.
    pub terminal_replay_mode: ProtocolTerminalReplayMode,
}

impl From<&NegotiatedSessionCaps> for NegotiatedCapabilitiesDto {
    fn from(caps: &NegotiatedSessionCaps) -> Self {
        Self {
            socket_id: caps.socket_id().0,
            locality: caps.locality().into(),
            frame_codec: caps.frame_codec().map(ToOwned::to_owned),
            binary_chunking_v1: caps.binary_chunking_v1(),
            hello_rejection_mode: caps.hello_rejection_mode().into(),
            subscription_ownership: caps.subscription_ownership().into(),
            terminal_replay_mode: caps.terminal_replay_mode().into(),
        }
    }
}

/// Key wire limits and Lyrel isolation defaults projected to TSX.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProtocolLimitsDto {
    /// WebSocket wire protocol version.
    pub ws_protocol_version: u32,
    /// Maximum WebSocket message size in bytes accepted by the daemon.
    pub max_websocket_message_bytes: usize,
    /// Maximum encrypted frame size in bytes accepted by the relay.
    pub max_relay_websocket_message_bytes: usize,
    /// High-watermark for buffered outbound bytes on a physical socket.
    pub max_physical_socket_buffered_bytes: usize,
    /// Maximum `host-route` (`0x30`) frame header length in bytes.
    pub max_host_route_header_bytes: usize,
    /// Maximum `plugin` (`0x20`–`0x22`) frame header length in bytes.
    pub max_plugin_frame_header_bytes: usize,
    /// Target batch size for streaming binary diff `Bodies` frames.
    pub diff_batch_bytes: usize,
    /// Minimum frame size before attempting compression.
    pub default_frame_compression_min_bytes: usize,
    /// Threshold above which runtimes offload frame compression asynchronously.
    pub async_codec_offload_threshold_bytes: usize,
    /// Default isolated Lyrel home directory name (`.lyrel`).
    pub default_lyrel_home_dir_name: String,
    /// Default isolated Lyrel daemon port (`6789`).
    pub default_lyrel_port: u16,
}

/// Disambiguated WebSocket close code metadata projected to TSX.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct CloseCodeInfoDto {
    /// Numeric RFC 6455 close code.
    pub code: u16,
    /// Owning close-code namespace (`"daemon"` or `"relay_client"`).
    pub namespace: String,
    /// Stable variant identifier string.
    pub name: String,
    /// Human-readable description of the close code.
    pub reason: String,
}

impl From<DaemonCloseCode> for CloseCodeInfoDto {
    fn from(code: DaemonCloseCode) -> Self {
        Self {
            code: code.code(),
            namespace: "daemon".to_owned(),
            name: code.name().to_owned(),
            reason: code.reason().to_owned(),
        }
    }
}

impl From<RelayClientCloseCode> for CloseCodeInfoDto {
    fn from(code: RelayClientCloseCode) -> Self {
        Self {
            code: code.code(),
            namespace: "relay_client".to_owned(),
            name: code.name().to_owned(),
            reason: code.reason().to_owned(),
        }
    }
}

/// Stateless protocol contract helpers backed by `lyrel-protocol`.
#[module]
pub struct ProtocolContract;

#[module]
impl ProtocolContract {
    /// Returns the canonical Paseo `v0.22.4` wire limits and Lyrel isolation defaults.
    pub fn limits() -> ProtocolLimitsDto {
        ProtocolLimitsDto {
            ws_protocol_version: limits::WS_PROTOCOL_VERSION,
            max_websocket_message_bytes: limits::MAX_WEBSOCKET_MESSAGE_BYTES,
            max_relay_websocket_message_bytes: limits::MAX_RELAY_WEBSOCKET_MESSAGE_BYTES,
            max_physical_socket_buffered_bytes: limits::MAX_PHYSICAL_SOCKET_BUFFERED_BYTES,
            max_host_route_header_bytes: limits::MAX_HOST_ROUTE_HEADER_BYTES,
            max_plugin_frame_header_bytes: limits::MAX_PLUGIN_FRAME_HEADER_BYTES,
            diff_batch_bytes: limits::DIFF_BATCH_BYTES,
            default_frame_compression_min_bytes: limits::DEFAULT_FRAME_COMPRESSION_MIN_BYTES,
            async_codec_offload_threshold_bytes: limits::ASYNC_CODEC_OFFLOAD_THRESHOLD_BYTES,
            default_lyrel_home_dir_name: limits::DEFAULT_LYREL_HOME_DIR_NAME.to_owned(),
            default_lyrel_port: limits::DEFAULT_LYREL_PORT,
        }
    }

    /// Resolves a numeric close code inside the daemon server namespace.
    pub fn describe_daemon_close_code(code: u16) -> Result<CloseCodeInfoDto, String> {
        DaemonCloseCode::from_code(code)
            .map(CloseCodeInfoDto::from)
            .ok_or_else(|| format!("unknown daemon close code: {code}"))
    }

    /// Resolves a numeric close code inside the relay-client namespace.
    pub fn describe_relay_close_code(code: u16) -> Result<CloseCodeInfoDto, String> {
        RelayClientCloseCode::from_code(code)
            .map(CloseCodeInfoDto::from)
            .ok_or_else(|| format!("unknown relay client close code: {code}"))
    }

    /// Computes an immutable session capability negotiation DTO from JSON capability payloads.
    pub fn negotiate_session(
        socket_id: u64,
        locality: ProtocolTransportLocality,
        client_caps_json: String,
        server_features_json: String,
        supported_codecs: Vec<String>,
    ) -> Result<NegotiatedCapabilitiesDto, String> {
        let client_caps: ClientCapabilities = serde_json::from_str(&client_caps_json)
            .map_err(|err| format!("invalid client capabilities JSON: {err}"))?;
        let server_features: ServerFeatures = serde_json::from_str(&server_features_json)
            .map_err(|err| format!("invalid server features JSON: {err}"))?;
        let codec_refs: Vec<&str> = supported_codecs.iter().map(String::as_str).collect();
        let negotiated = NegotiatedSessionCaps::negotiate(
            SourceSocketId(socket_id),
            locality.into(),
            &client_caps,
            &server_features,
            &codec_refs,
            None,
        );
        Ok(NegotiatedCapabilitiesDto::from(&negotiated))
    }

    /// Decodes a top-level inbound WebSocket envelope JSON string and returns its canonical tag.
    ///
    /// Errors are prefixed with `unknown_variant:` or `malformed:` to preserve wire error taxonomy.
    pub fn classify_inbound_envelope(raw_json: String) -> Result<String, String> {
        match decode_inbound_envelope(&raw_json) {
            Ok(WsInboundEnvelope::Ping) => Ok("ping".to_owned()),
            Ok(WsInboundEnvelope::Hello(_)) => Ok("hello".to_owned()),
            Ok(WsInboundEnvelope::HelloProof(_)) => Ok("hello.proof".to_owned()),
            Ok(WsInboundEnvelope::TunnelHello(_)) => Ok("tunnel_hello".to_owned()),
            Ok(WsInboundEnvelope::RecordingState(_)) => Ok("recording_state".to_owned()),
            Ok(WsInboundEnvelope::Session { .. }) => Ok("session".to_owned()),
            Err(err @ WireDecodeError::UnknownVariant { .. }) => {
                Err(format!("unknown_variant: {err}"))
            }
            Err(err @ WireDecodeError::Malformed { .. }) => Err(format!("malformed: {err}")),
        }
    }
}
