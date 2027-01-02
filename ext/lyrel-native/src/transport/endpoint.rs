//! Relay and Connected Host endpoint parsing and platform transport slot validation.

use lyrel_protocol::close_codes::RelayClientCloseCode;
use lyrel_protocol::invite_links::{
    ParsedPairingLink, RelayRole, build_relay_websocket_url, parse_pairing_link,
};
use serde::{Deserialize, Serialize};

#[cfg(target_arch = "wasm32")]
use crate::error::feature_unavailable_error;
use crate::error::{CODE_AUTH_REJECTED, CODE_INVALID_ARGUMENT, coded_error, relay_close_error};
use crate::secure_store::decode_noise_public_key_b64;

/// Transport candidate kinds supported by the client dispatcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TransportKind {
    /// Desktop private local owner IPC (UDS on POSIX, Named Pipe on Windows).
    LocalIpc,
    /// Direct TCP/WebSocket connection (`ws://` or `wss://`).
    DirectWs,
    /// Noise `NK` protected Relay transport (`paseo-relay-e2ee/1`).
    Relay,
    /// Local SSH port-forwarding tunnel (`shell: false`, native targets only).
    SshTunnel,
    /// Multiplexed Connected Host transport over parent physical link (`0x30` binary routing).
    ConnectedHost,
}

/// Parsed and security-validated Relay connection target (`security=protected` mandatory).
#[derive(Clone, PartialEq, Eq)]
pub struct ParsedRelayTarget {
    /// Authoritative Daemon `serverId`.
    pub server_id: String,
    /// Base64-encoded Daemon Noise X25519 static public key.
    pub daemon_public_key_b64: String,
    /// Resolved Relay WebSocket rendezvous URL (`ws://` or `wss://`).
    pub ws_url: String,
    /// Mandatory minimum security mode (always `"protected"`).
    pub minimum_security_mode: String,
    /// Optional password parsed from the URI (redacted in `Debug`).
    pub password: Option<String>,
    /// Optional single-use invite token parsed from the offer/URI (redacted in `Debug`).
    pub invite: Option<String>,
}

impl std::fmt::Debug for ParsedRelayTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParsedRelayTarget")
            .field("server_id", &self.server_id)
            .field("daemon_public_key_b64", &self.daemon_public_key_b64)
            .field("ws_url", &self.ws_url)
            .field("minimum_security_mode", &self.minimum_security_mode)
            .field("has_password", &self.password.is_some())
            .field("has_invite", &self.invite.is_some())
            .finish()
    }
}

/// Parses a `relay://` URI, `#connect=` deep link, or `#offer=` pairing link.
///
/// Always mandates `security=protected` and valid 32-byte Noise public key material,
/// failing closed with browser-safe close code `4002` (`ProtectedHandshakeFailed`) on
/// any downgrade attempt or malformed input without echoing passwords or invite tokens.
pub fn parse_relay_target(raw: &str) -> Result<ParsedRelayTarget, String> {
    let handshake_close = RelayClientCloseCode::ProtectedHandshakeFailed.code();
    let parsed = parse_pairing_link(raw)
        .map_err(|err| relay_close_error(CODE_AUTH_REJECTED, handshake_close, err.message))?;
    let (offer, password) = match parsed {
        ParsedPairingLink::Relay { offer, password } => (offer, password),
        ParsedPairingLink::Offer { offer, .. } => (offer, None),
        ParsedPairingLink::Direct(_) | ParsedPairingLink::InviteCode { .. } => {
            return Err(relay_close_error(
                CODE_AUTH_REJECTED,
                handshake_close,
                "expected relay:// URI, #connect=, or #offer= link",
            ));
        }
    };

    let daemon_public_key_b64 = offer.daemon_public_key_b64().to_owned();
    decode_noise_public_key_b64(&daemon_public_key_b64).map_err(|_| {
        relay_close_error(
            CODE_AUTH_REJECTED,
            handshake_close,
            "invalid daemon Noise public key in relay offer",
        )
    })?;

    let use_tls = offer.use_tls().unwrap_or(false);
    let ws_url = build_relay_websocket_url(
        offer.endpoint(),
        use_tls,
        offer.server_id(),
        offer.route_id(),
        RelayRole::Client,
        None,
        Some("2"),
    )
    .map_err(|err| relay_close_error(CODE_AUTH_REJECTED, handshake_close, err.message))?;

    Ok(ParsedRelayTarget {
        server_id: offer.server_id().to_owned(),
        daemon_public_key_b64,
        ws_url,
        minimum_security_mode: "protected".to_owned(),
        password,
        invite: offer.invite().map(ToOwned::to_owned),
    })
}

/// Parsed `connected://<parent_host_id>/<target_server_id>` route target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedConnectedHostTarget {
    /// Already-connected parent Host ID carrying the physical link.
    pub parent_host_id: String,
    /// Remote Daemon `serverId` advertised by the parent's `hosts.list`.
    pub target_server_id: String,
}

/// Parses and validates `connected://<parent_host_id>/<target_server_id>`.
pub fn parse_connected_host_target(raw: &str) -> Result<ParsedConnectedHostTarget, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "connected host target must not be empty or contain control characters",
            false,
        ));
    }
    let Some(rest) = trimmed.strip_prefix("connected://") else {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "connected host target must start with connected://",
            false,
        ));
    };
    let Some((parent_host_id, target_server_id)) = rest.split_once('/') else {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "connected host target must be connected://<parentHostId>/<targetServerId>",
            false,
        ));
    };
    if parent_host_id.is_empty()
        || target_server_id.is_empty()
        || target_server_id.contains('/')
        || parent_host_id == ".."
        || target_server_id == ".."
    {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "invalid parentHostId or targetServerId in connected:// target",
            false,
        ));
    }
    Ok(ParsedConnectedHostTarget {
        parent_host_id: parent_host_id.to_owned(),
        target_server_id: target_server_id.to_owned(),
    })
}

/// Checks whether `kind` is active on the current target platform.
pub fn validate_transport_slot(kind: TransportKind) -> Result<(), String> {
    match kind {
        TransportKind::DirectWs | TransportKind::Relay | TransportKind::ConnectedHost => Ok(()),
        TransportKind::LocalIpc => {
            #[cfg(not(target_arch = "wasm32"))]
            {
                Ok(())
            }
            #[cfg(target_arch = "wasm32")]
            {
                Err(feature_unavailable_error(
                    "Transport.LocalIpc",
                    "local UDS/Named Pipe IPC is unavailable on web",
                ))
            }
        }
        TransportKind::SshTunnel => {
            #[cfg(not(target_arch = "wasm32"))]
            {
                Ok(())
            }
            #[cfg(target_arch = "wasm32")]
            {
                Err(feature_unavailable_error(
                    "Transport.SshTunnel",
                    "SSH tunnel transport is unavailable on web",
                ))
            }
        }
    }
}
