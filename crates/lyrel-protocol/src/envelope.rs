//! Top-level WebSocket envelopes, tunnel handshake responses, and session keepalive isolation.
//!
//! Top-level keepalive frames (`{"type":"ping"}` / `{"type":"pong"}`) carry no payload and
//! renew the connection lease. Session-layer latency probes ([`SessionPingMessage`] /
//! [`SessionPongMessage`]) travel inside the `session` envelope and carry a `requestId`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::capabilities::ClientCapabilities;
use crate::validation::WireDecodeError;

/// Known `hello.rejected` reason strings defined by Paseo `v0.22.4`.
pub const KNOWN_HELLO_REJECTED_REASONS: [&str; 10] = [
    "password_required",
    "incorrect_password",
    "incompatible_protocol",
    "auth_required",
    "invalid_credential",
    "credential_revoked",
    "invalid_invite",
    "invite_expired",
    "invite_used",
    "account_revoked",
];

/// Client type declared in `hello.clientType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WsClientType {
    /// Native mobile client (iOS / Android).
    Mobile,
    /// Browser or web client.
    Browser,
    /// Command-line client.
    Cli,
    /// MCP server bridge client.
    Mcp,
    /// Outbound **Hub** control-plane client.
    Hub,
}

/// Platform identifier declared in `hello.clientInfo.platform`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelloClientPlatform {
    /// macOS desktop.
    Macos,
    /// Linux desktop or server.
    Linux,
    /// Windows desktop.
    Windows,
    /// iOS mobile.
    Ios,
    /// Android mobile.
    Android,
    /// Web browser.
    Web,
    /// Unknown or unreported platform.
    Unknown,
}

/// Optional additive client metadata declared in `hello.clientInfo`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloClientInfo {
    /// Display name of the client application.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Client platform classification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<HelloClientPlatform>,
    /// Application kind hint (e.g. `"desktop"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_kind: Option<String>,
    /// Operating system name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_name: Option<String>,
    /// Operating system version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_version: Option<String>,
    /// Hardware device model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_model: Option<String>,
    /// Browser name when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_name: Option<String>,
}

/// Additive semantic permissions scoped to a session or principal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DaemonPermission {
    /// Read daemon status and metadata.
    #[serde(rename = "daemon.read")]
    DaemonRead,
    /// Manage daemon configuration and lifecycle.
    #[serde(rename = "daemon.manage")]
    DaemonManage,
    /// Manage tunnels.
    #[serde(rename = "tunnel.manage")]
    TunnelManage,
    /// Manage principals, credentials, and invitations.
    #[serde(rename = "access.manage")]
    AccessManage,
    /// Read projects and workspaces.
    #[serde(rename = "workspace.read")]
    WorkspaceRead,
    /// Modify workspace files, terminals, and agents.
    #[serde(rename = "workspace.write")]
    WorkspaceWrite,
    /// Create, archive, or configure workspaces.
    #[serde(rename = "workspace.manage")]
    WorkspaceManage,
    /// Manage automation schedules and workflows.
    #[serde(rename = "automation.manage")]
    AutomationManage,
    /// Execute **Hub**-originated actions.
    #[serde(rename = "hub.execute")]
    HubExecute,
}

/// Producer identity attached to a `hello` frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsHelloProducer {
    /// Originating daemon server identifier.
    pub server_id: String,
    /// Originating source identifier within the server.
    pub source_id: String,
}

/// Authentication credential variant carried in `hello.auth`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WsHelloAuth {
    /// Password authentication.
    Password {
        /// Plaintext password transmitted over the protected transport.
        password: String,
    },
    /// Local credential token authentication.
    LocalCredential {
        /// Ephemeral or persisted local credential token.
        token: String,
    },
    /// Plugin-provided authentication payload.
    Plugin {
        /// Optional plugin identifier handling auth.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plugin_id: Option<String>,
        /// Open plugin authentication payload.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<BTreeMap<String, Value>>,
    },
}

/// Signature algorithm used for device authentication.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKeyAlg {
    /// Ed25519 signature scheme.
    Ed25519,
}

/// Device public key descriptor carried in `hello.device`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsHelloDevice {
    /// Signature algorithm (`"ed25519"`).
    pub alg: DeviceKeyAlg,
    /// Base64-encoded public key bytes.
    pub public_key_b64: String,
    /// Optional human-readable device label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Inbound `hello` handshake frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsHelloMessage {
    /// Optional narrowed session permissions requested by the client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_permissions: Option<Vec<DaemonPermission>>,
    /// Whether this handshake is routed through another host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routed: Option<bool>,
    /// Whether this socket carries a host-to-host link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_link: Option<bool>,
    /// Optional producer identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub producer: Option<WsHelloProducer>,
    /// Stable client identifier.
    pub client_id: String,
    /// Client category.
    pub client_type: WsClientType,
    /// Wire protocol version (`WS_PROTOCOL_VERSION`).
    pub protocol_version: i64,
    /// Optional authentication credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<WsHelloAuth>,
    /// Optional Ed25519 device key identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<WsHelloDevice>,
    /// Optional single-use pairing invitation token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite: Option<String>,
    /// Optional client application version string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    /// Optional client platform and application metadata.
    // COMPAT(connectedClients): added in v0.19.0; older clients omit clientInfo, remove after wire-compat freeze.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_info: Option<HelloClientInfo>,
    /// Optional client capabilities advertised for immutable negotiation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ClientCapabilities>,
}

/// Inbound `hello.proof` frame answering a `hello.challenge`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsHelloProofMessage {
    /// Signature algorithm (`"ed25519"`).
    pub alg: DeviceKeyAlg,
    /// Base64-encoded signature over the device auth transcript.
    pub signature_b64: String,
}

/// Inbound `tunnel_hello` frame opening a dedicated network-tunnel WebSocket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsTunnelHelloMessage {
    /// One-time tunnel admission ticket.
    pub ticket: String,
}

/// Inbound `recording_state` hint (ignored by the daemon server).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsRecordingStateMessage {
    /// Whether the client is currently recording audio.
    pub is_recording: bool,
}

/// Outbound `hello.challenge` frame requesting an Ed25519 device proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsHelloChallengeMessage {
    /// Fresh challenge nonce.
    pub nonce: String,
    /// Base64-encoded daemon public key bound to the transcript.
    pub daemon_public_key_b64: String,
    /// Optional server ID bound to the transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
}

/// Optional remediation action attached to an evolvable `hello.rejected` frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HelloRejectedAction {
    /// Prompt the user to open an external authentication URL.
    OpenUrl {
        /// Destination URL.
        url: String,
        /// Optional button label.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
}

/// Outbound `hello.rejected` frame explaining why a `hello` was refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsHelloRejectedMessage {
    /// Open reason string (see [`KNOWN_HELLO_REJECTED_REASONS`]).
    pub reason: String,
    /// Optional accepted authentication methods.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepts: Option<Vec<String>>,
    /// Optional human-readable rejection message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Optional structured remediation action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<HelloRejectedAction>,
}

/// Outbound `tunnel_ready` handshake response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsTunnelReadyMessage {
    /// Maximum data frame payload size in bytes.
    pub max_frame_payload_bytes: u64,
    /// Initial per-stream flow-control window in bytes.
    pub initial_stream_window_bytes: u64,
    /// Initial connection-wide flow-control window in bytes.
    pub initial_connection_window_bytes: u64,
}

/// Outbound `tunnel_error` handshake response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsTunnelErrorMessage {
    /// Stable error code.
    pub code: String,
    /// Human-readable error message.
    pub message: String,
}

/// Tunnel WebSocket handshake response (`tunnel_ready` or `tunnel_error`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsTunnelHandshakeResponse {
    /// Tunnel accepted and ready for binary tunnel frames.
    TunnelReady(WsTunnelReadyMessage),
    /// Tunnel handshake rejected.
    TunnelError(WsTunnelErrorMessage),
}

/// Session-layer latency probe (`type: "ping"` inside `session` envelope).
///
/// Strictly distinct from top-level payloadless [`WsInboundEnvelope::Ping`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPingMessage {
    /// Correlating request identifier.
    pub request_id: String,
    /// Optional client send timestamp in epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_sent_at: Option<i64>,
}

/// Payload of a session-layer `pong` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPongPayload {
    /// Echoed correlating request identifier.
    pub request_id: String,
    /// Optional echoed client send timestamp in epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_sent_at: Option<i64>,
    /// Server receive timestamp in epoch milliseconds.
    pub server_received_at: i64,
    /// Server send timestamp in epoch milliseconds.
    pub server_sent_at: i64,
}

/// Session-layer latency response (`type: "pong"` inside `session` envelope).
///
/// Strictly distinct from top-level payloadless [`WsOutboundEnvelope::Pong`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPongMessage {
    /// Latency measurement payload.
    pub payload: SessionPongPayload,
}

/// Top-level inbound WebSocket envelope (`Client -> Daemon`).
///
/// Use [`decode_inbound_envelope`] for zero-buffering two-stage dispatch on `"type"`,
/// keeping `session.message` as an unbuffered [`RawValue`] for stage-two domain routing.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
pub enum WsInboundEnvelope {
    /// Payloadless transport keepalive frame renewing the socket lease.
    #[serde(rename = "ping")]
    Ping,
    /// Handshake introduction frame.
    #[serde(rename = "hello")]
    Hello(Box<WsHelloMessage>),
    /// Ed25519 challenge-response proof.
    #[serde(rename = "hello.proof")]
    HelloProof(WsHelloProofMessage),
    /// Dedicated network-tunnel handshake request.
    #[serde(rename = "tunnel_hello")]
    TunnelHello(WsTunnelHelloMessage),
    /// Audio recording state hint.
    #[serde(rename = "recording_state")]
    RecordingState(WsRecordingStateMessage),
    /// Raw session RPC envelope hook ready for stage-two domain tag dispatch.
    #[serde(rename = "session")]
    Session {
        /// Unbuffered raw JSON session message payload.
        message: Box<RawValue>,
    },
}

/// Top-level outbound WebSocket envelope (`Daemon -> Client`).
///
/// Use [`decode_outbound_envelope`] for zero-buffering two-stage dispatch on `"type"`,
/// keeping `session.message` as an unbuffered [`RawValue`] for stage-two domain routing.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
pub enum WsOutboundEnvelope {
    /// Payloadless transport keepalive acknowledgement.
    #[serde(rename = "pong")]
    Pong,
    /// Raw session RPC envelope hook ready for stage-two domain tag dispatch.
    #[serde(rename = "session")]
    Session {
        /// Unbuffered raw JSON session message payload.
        message: Box<RawValue>,
    },
    /// Ed25519 device authentication challenge.
    #[serde(rename = "hello.challenge")]
    HelloChallenge(WsHelloChallengeMessage),
    /// Structured handshake rejection.
    #[serde(rename = "hello.rejected")]
    HelloRejected(WsHelloRejectedMessage),
}

#[derive(Deserialize)]
struct EnvelopeTag<'a> {
    #[serde(rename = "type")]
    tag: Option<&'a str>,
}

#[derive(Deserialize)]
struct RawSessionEnvelope {
    message: Box<RawValue>,
}

fn read_envelope_tag(raw_json: &str) -> Result<&str, WireDecodeError> {
    let header: EnvelopeTag<'_> = serde_json::from_str(raw_json)
        .map_err(|err| WireDecodeError::malformed(err.to_string()))?;
    header
        .tag
        .ok_or_else(|| WireDecodeError::malformed("missing or non-string 'type' field"))
}

/// Decodes a top-level inbound WebSocket envelope, distinguishing unknown tags from malformed frames.
pub fn decode_inbound_envelope(raw_json: &str) -> Result<WsInboundEnvelope, WireDecodeError> {
    let tag = read_envelope_tag(raw_json)?;
    let map_err = |err: serde_json::Error| WireDecodeError::malformed(err.to_string());
    match tag {
        "ping" => Ok(WsInboundEnvelope::Ping),
        "hello" => serde_json::from_str(raw_json)
            .map(|msg| WsInboundEnvelope::Hello(Box::new(msg)))
            .map_err(map_err),
        "hello.proof" => serde_json::from_str(raw_json)
            .map(WsInboundEnvelope::HelloProof)
            .map_err(map_err),
        "tunnel_hello" => serde_json::from_str(raw_json)
            .map(WsInboundEnvelope::TunnelHello)
            .map_err(map_err),
        "recording_state" => serde_json::from_str(raw_json)
            .map(WsInboundEnvelope::RecordingState)
            .map_err(map_err),
        "session" => serde_json::from_str::<RawSessionEnvelope>(raw_json)
            .map(|env| WsInboundEnvelope::Session {
                message: env.message,
            })
            .map_err(map_err),
        other => Err(WireDecodeError::unknown_variant(other)),
    }
}

/// Decodes a top-level outbound WebSocket envelope, distinguishing unknown tags from malformed frames.
pub fn decode_outbound_envelope(raw_json: &str) -> Result<WsOutboundEnvelope, WireDecodeError> {
    let tag = read_envelope_tag(raw_json)?;
    let map_err = |err: serde_json::Error| WireDecodeError::malformed(err.to_string());
    match tag {
        "pong" => Ok(WsOutboundEnvelope::Pong),
        "session" => serde_json::from_str::<RawSessionEnvelope>(raw_json)
            .map(|env| WsOutboundEnvelope::Session {
                message: env.message,
            })
            .map_err(map_err),
        "hello.challenge" => serde_json::from_str(raw_json)
            .map(WsOutboundEnvelope::HelloChallenge)
            .map_err(map_err),
        "hello.rejected" => serde_json::from_str(raw_json)
            .map(WsOutboundEnvelope::HelloRejected)
            .map_err(map_err),
        other => Err(WireDecodeError::unknown_variant(other)),
    }
}

/// Decodes a tunnel handshake response (`tunnel_ready` or `tunnel_error`).
pub fn decode_tunnel_handshake_response(
    raw_json: &str,
) -> Result<WsTunnelHandshakeResponse, WireDecodeError> {
    let tag = read_envelope_tag(raw_json)?;
    match tag {
        "tunnel_ready" | "tunnel_error" => serde_json::from_str(raw_json)
            .map_err(|err| WireDecodeError::malformed(err.to_string())),
        other => Err(WireDecodeError::unknown_variant(other)),
    }
}
