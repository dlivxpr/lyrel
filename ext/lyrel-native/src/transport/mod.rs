//! Candidate transport dispatch (`DirectWs`, `LocalIpc`, plus reserved `Relay`, `SshTunnel`,
//! and `ConnectedHost` slots), native background WebSocket client with `FrameTransport` (`0x31`),
//! `10s` top-level keepalive `ping`, Ed25519 challenge-response handshake, and strict failure
//! semantics (`RPC_TIMEOUT` vs `DAEMON_CONNECTION_LOST` with `outcome: "unknown"`).

#[cfg(not(target_arch = "wasm32"))]
mod binary_demux;
mod endpoint;
#[cfg(not(target_arch = "wasm32"))]
mod local_ipc;
#[cfg(not(target_arch = "wasm32"))]
mod noise_channel;
#[cfg(not(target_arch = "wasm32"))]
mod ws_connection;

pub use endpoint::{
    ParsedConnectedHostTarget, ParsedRelayTarget, TransportKind, parse_connected_host_target,
    parse_relay_target, validate_transport_slot,
};
#[cfg(not(target_arch = "wasm32"))]
pub use local_ipc::send_local_ipc_json;

/// Active native WebSocket client handle surviving TSX hot reloads.
#[cfg(not(target_arch = "wasm32"))]
pub mod native_ws {
    pub use super::noise_channel::connect_relay_ws;
    pub use super::ws_connection::{
        AdmittedSessionInfo, ConnectionEvent, PluginRpcWireResult, RoutedInbound,
        WsConnectionHandle, client_runtime, connect_direct_ws, connect_direct_ws_with_invite,
        connect_routed_host, current_clock_sample,
    };
}
