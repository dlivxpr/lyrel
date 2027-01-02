//! Native WebSocket session connection handle, direct/routed dialers, and keepalive loops.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use lyrel_crypto::secure_channel::ProtectedChannel;
use lyrel_protocol::binary::host_route::encode_host_route_frame;
use lyrel_protocol::binary::plugin::{
    PluginFrame, PluginValue, assert_plugin_wire_value, encode_plugin_frame,
};
use lyrel_protocol::binary::terminal::TerminalResizeIntent;
use lyrel_protocol::close_codes::RelayClientCloseCode;
use lyrel_protocol::envelope::{WsOutboundEnvelope, decode_outbound_envelope};
use lyrel_protocol::frame_transport::{
    DeflateRawCodec, FrameTransport, FrameTransportConfig, TransportFrame,
};
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::binary_demux::{dispatch_logical_frame, finalize_disconnected};
use super::noise_channel::{decrypt_inbound_ws, encrypt_outbound_ws, send_close_frame};
use crate::diff_assembler::{DiffStreamAssembler, DiffStreamEventDto};
use crate::error::{CODE_AUTH_REJECTED, CODE_INVALID_ARGUMENT, coded_error, connection_lost_error};
use crate::file_transfer_client::encode_upload_frames;
use crate::keepalive::{
    ClockSample, DualWindowProbe, InFlightFailureAction, ProbeOutcome, WS_KEEPALIVE_PING_INTERVAL,
    classify_connection_loss, classify_rpc_timeout,
};
use crate::secure_store::SecureStoreManager;
use crate::terminal_bridge::{
    TerminalSlotBridge, TerminalStreamEventDto, encode_input_frame, encode_resize_frame,
};

/// Returns the process-global background `tokio` runtime dedicated to host connections.
pub fn client_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("lyrel-native-net")
            .build()
            .expect("failed to start lyrel-native tokio runtime")
    })
}

pub(super) struct PendingRpc {
    pub(super) idempotent: bool,
    pub(super) tx: oneshot::Sender<Result<Value, String>>,
}

pub(super) struct PendingStream {
    pub(super) update_type: String,
    pub(super) update_tx: mpsc::UnboundedSender<Value>,
    pub(super) done_tx: oneshot::Sender<Result<Value, String>>,
}

/// Removes a pending stream waiter if the owning future is dropped early (cancellation/timeout).
struct StreamCleanupGuard {
    pending_streams: Arc<Mutex<HashMap<String, PendingStream>>>,
    req_id: String,
    armed: bool,
}

impl Drop for StreamCleanupGuard {
    fn drop(&mut self) {
        if self.armed {
            self.pending_streams
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.req_id);
        }
    }
}

/// Outcome of a `0x22 Input` binary plugin RPC invocation.
#[derive(Debug, Clone)]
pub enum PluginRpcWireResult {
    /// Daemon answered with a JSON `plugin.rpc.invoke.response`.
    Json(Value),
    /// Daemon answered with a zero-copy `0x21 Output` binary frame.
    Binary(Bytes),
}

/// Outbound event delivered from the connection task to the `HostRuntime`.
#[derive(Debug, Clone)]
pub enum ConnectionEvent {
    /// Inbound session notification frame (e.g. `sync.update`, timeline deltas, status).
    SessionNotification(Value),
    /// Decoded binary terminal stream event (`0x01`–`0x08`).
    TerminalStream(TerminalStreamEventDto),
    /// Reassembled binary diff stream event (`0x40`–`0x42`).
    DiffStream(DiffStreamEventDto),
    /// Zero-copy `0x20 Event` plugin binary subscription frame.
    PluginBinaryEvent {
        /// Owning subscription identifier.
        subscription_id: String,
        /// Raw binary payload (never logged).
        payload: Bytes,
    },
    /// Physical socket disconnected unexpectedly.
    Disconnected {
        /// Disconnect reason string.
        reason: String,
    },
    /// Keepalive `pong` received.
    PongReceived,
}

/// Metadata returned after a successful WebSocket admission handshake.
#[derive(Debug, Clone)]
pub struct AdmittedSessionInfo {
    /// Authoritative daemon `serverId`.
    pub server_id: String,
    /// Admitted account ID.
    pub account_id: String,
    /// Negotiated subscription ownership (`"modern"` or `"legacy"`).
    pub subscription_ownership: String,
    /// Full `server_info` payload JSON.
    pub server_info: Value,
}

/// Inbound event forwarded from a parent physical link into a routed virtual channel.
#[derive(Debug, Clone)]
pub enum RoutedInbound {
    /// Decoded JSON text frame carried inside `hosts.route.frame` (`binary: false`).
    Text(String),
    /// Zero-copy binary payload decoded from a `0x30` `host-route` frame.
    Binary(Bytes),
    /// Route closed cleanly or due to parent physical link loss.
    Closed {
        /// Stable close code (`host_offline`, `resource_limit`, `permission_denied`, etc.).
        code: String,
        /// Human-readable close message.
        message: String,
    },
}

pub(super) type RouteMap = Arc<Mutex<HashMap<String, mpsc::UnboundedSender<RoutedInbound>>>>;
pub(super) type PendingPluginRpcMap =
    Arc<Mutex<HashMap<String, oneshot::Sender<Result<PluginRpcWireResult, String>>>>>;

/// Live handle to one authenticated WebSocket (or routed virtual) connection.
#[derive(Clone)]
pub struct WsConnectionHandle {
    server_id: String,
    is_routed: bool,
    outbound_tx: mpsc::UnboundedSender<WsMessage>,
    pending: Arc<Mutex<HashMap<String, PendingRpc>>>,
    pending_streams: Arc<Mutex<HashMap<String, PendingStream>>>,
    pending_plugin_rpc: PendingPluginRpcMap,
    routes: RouteMap,
    terminal_bridge: Arc<Mutex<TerminalSlotBridge>>,
    diff_assembler: Arc<Mutex<DiffStreamAssembler>>,
    pending_diff_cwd: Arc<Mutex<HashMap<String, String>>>,
    alive: Arc<AtomicBool>,
    last_inbound_ms: Arc<AtomicU64>,
    req_seq: Arc<AtomicU64>,
    probe: Arc<Mutex<DualWindowProbe>>,
    close_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
}

impl WsConnectionHandle {
    /// Returns the daemon `server_id` learned during `server_info`.
    pub fn server_id(&self) -> &str {
        &self.server_id
    }

    /// Returns `true` when this connection is already multiplexed over a parent `Host`.
    pub fn is_routed(&self) -> bool {
        self.is_routed
    }

    /// Sends a raw binary frame directly onto this physical connection (used for `0x30` routing).
    pub fn send_raw_binary(&self, bytes: Bytes) -> Result<(), String> {
        if !self.is_alive() {
            return Err(connection_lost_error(
                &self.server_id,
                None,
                "connection is closed",
            ));
        }
        self.outbound_tx
            .send(WsMessage::Binary(bytes))
            .map_err(|_| connection_lost_error(&self.server_id, None, "outbound channel closed"))
    }

    /// Registers an inbound routed virtual channel sender keyed by `route_id`.
    pub fn register_route(&self, route_id: String, tx: mpsc::UnboundedSender<RoutedInbound>) {
        self.routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(route_id, tx);
    }

    /// Removes a routed virtual channel registration.
    pub fn unregister_route(&self, route_id: &str) {
        self.routes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(route_id);
    }

    /// Returns whether the physical WebSocket connection is still open.
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    /// Generates a unique correlation `requestId`.
    pub fn next_request_id(&self, prefix: &str) -> String {
        let n = self.req_seq.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}_{n}")
    }

    /// Sends a top-level keepalive `{"type":"ping"}` frame (renews daemon 45s lease).
    pub fn send_keepalive_ping(&self) -> Result<(), String> {
        if !self.is_alive() {
            return Err(connection_lost_error(
                &self.server_id,
                None,
                "connection is closed",
            ));
        }
        self.outbound_tx
            .send(WsMessage::Text(r#"{"type":"ping"}"#.to_owned().into()))
            .map_err(|_| connection_lost_error(&self.server_id, None, "outbound channel closed"))
    }

    /// Evaluates a foreground-resume dual `5s` window check on this connection.
    pub fn check_foreground_resume(&self, sample: ClockSample) -> ProbeOutcome {
        let mut probe = self.probe.lock().unwrap_or_else(|e| e.into_inner());
        if !probe.is_active() {
            probe.begin_resume(sample);
            let _ = self.send_keepalive_ping();
            return ProbeOutcome::Pending;
        }
        probe.poll(sample)
    }

    /// Sends a correlated session RPC and awaits its response.
    ///
    /// Strictly separates per-RPC timeout (`RPC_TIMEOUT`, connection remains open!)
    /// from connection death (`DAEMON_CONNECTION_LOST`, `outcome: "unknown"`, never auto-replays!).
    pub async fn send_rpc(
        &self,
        mut message: Value,
        idempotent: bool,
        timeout: Duration,
    ) -> Result<Value, String> {
        let req_id = match message.get("requestId").and_then(Value::as_str) {
            Some(existing) if !existing.is_empty() => existing.to_owned(),
            _ => {
                let generated = self.next_request_id("req");
                if let Some(obj) = message.as_object_mut() {
                    obj.insert("requestId".to_owned(), Value::String(generated.clone()));
                }
                generated
            }
        };

        if !self.is_alive() {
            return match classify_connection_loss(
                &self.server_id,
                &req_id,
                idempotent,
                "connection lost before sending request",
            ) {
                InFlightFailureAction::ConnectionLostUnknownOutcome { error, .. }
                | InFlightFailureAction::ConnectionLostIdempotent { error }
                | InFlightFailureAction::TimeoutKeepConnection { error } => Err(error),
            };
        }

        let (tx, rx) = oneshot::channel();
        {
            let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(req_id.clone(), PendingRpc { idempotent, tx });
        }

        let envelope = json!({
            "type": "session",
            "message": message,
        });
        let encoded = serde_json::to_string(&envelope)
            .map_err(|err| format!("failed to serialize session RPC: {err}"))?;

        if self
            .outbound_tx
            .send(WsMessage::Text(encoded.into()))
            .is_err()
        {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_id);
            return match classify_connection_loss(
                &self.server_id,
                &req_id,
                idempotent,
                "socket writer closed during send",
            ) {
                InFlightFailureAction::ConnectionLostUnknownOutcome { error, .. }
                | InFlightFailureAction::ConnectionLostIdempotent { error }
                | InFlightFailureAction::TimeoutKeepConnection { error } => Err(error),
            };
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => match classify_connection_loss(
                &self.server_id,
                &req_id,
                idempotent,
                "socket disconnected while awaiting response",
            ) {
                InFlightFailureAction::ConnectionLostUnknownOutcome { error, .. }
                | InFlightFailureAction::ConnectionLostIdempotent { error }
                | InFlightFailureAction::TimeoutKeepConnection { error } => Err(error),
            },
            Err(_) => {
                // Remove pending entry ONLY; NEVER mark connection dead on single RPC timeout!
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                match classify_rpc_timeout(
                    Some(&self.server_id),
                    &req_id,
                    timeout.as_millis() as u64,
                ) {
                    InFlightFailureAction::TimeoutKeepConnection { error }
                    | InFlightFailureAction::ConnectionLostUnknownOutcome { error, .. }
                    | InFlightFailureAction::ConnectionLostIdempotent { error } => Err(error),
                }
            }
        }
    }

    /// Sends a correlated streaming session RPC (such as `usage.list_reports.request`),
    /// forwarding every frame matching `update_type` immediately to `update_tx` before the
    /// final response resolves `done_tx`.
    ///
    /// Always removes the waiter on completion, `rpc_error`, timeout, disconnect, or future drop.
    pub async fn send_streaming_rpc(
        &self,
        mut message: Value,
        update_type: &str,
        timeout: Duration,
        update_tx: mpsc::UnboundedSender<Value>,
    ) -> Result<(String, Value), String> {
        let req_id = match message.get("requestId").and_then(Value::as_str) {
            Some(existing) if !existing.is_empty() => existing.to_owned(),
            _ => {
                let generated = self.next_request_id("stream");
                if let Some(obj) = message.as_object_mut() {
                    obj.insert("requestId".to_owned(), Value::String(generated.clone()));
                }
                generated
            }
        };

        if !self.is_alive() {
            return match classify_connection_loss(
                &self.server_id,
                &req_id,
                true,
                "connection lost before sending streaming request",
            ) {
                InFlightFailureAction::ConnectionLostUnknownOutcome { error, .. }
                | InFlightFailureAction::ConnectionLostIdempotent { error }
                | InFlightFailureAction::TimeoutKeepConnection { error } => Err(error),
            };
        }

        let (done_tx, done_rx) = oneshot::channel();
        {
            let mut map = self
                .pending_streams
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.insert(
                req_id.clone(),
                PendingStream {
                    update_type: update_type.to_owned(),
                    update_tx,
                    done_tx,
                },
            );
        }
        let mut guard = StreamCleanupGuard {
            pending_streams: Arc::clone(&self.pending_streams),
            req_id: req_id.clone(),
            armed: true,
        };

        let envelope = json!({
            "type": "session",
            "message": message,
        });
        let encoded = serde_json::to_string(&envelope)
            .map_err(|err| format!("failed to serialize streaming RPC: {err}"))?;

        if self
            .outbound_tx
            .send(WsMessage::Text(encoded.into()))
            .is_err()
        {
            return match classify_connection_loss(
                &self.server_id,
                &req_id,
                true,
                "socket writer closed during streaming send",
            ) {
                InFlightFailureAction::ConnectionLostUnknownOutcome { error, .. }
                | InFlightFailureAction::ConnectionLostIdempotent { error }
                | InFlightFailureAction::TimeoutKeepConnection { error } => Err(error),
            };
        }

        match tokio::time::timeout(timeout, done_rx).await {
            Ok(Ok(result)) => {
                guard.armed = false;
                result.map(|val| (req_id, val))
            }
            Ok(Err(_)) => {
                guard.armed = false;
                match classify_connection_loss(
                    &self.server_id,
                    &req_id,
                    true,
                    "socket disconnected while awaiting streaming response",
                ) {
                    InFlightFailureAction::ConnectionLostUnknownOutcome { error, .. }
                    | InFlightFailureAction::ConnectionLostIdempotent { error }
                    | InFlightFailureAction::TimeoutKeepConnection { error } => Err(error),
                }
            }
            Err(_) => match classify_rpc_timeout(
                Some(&self.server_id),
                &req_id,
                timeout.as_millis() as u64,
            ) {
                InFlightFailureAction::TimeoutKeepConnection { error }
                | InFlightFailureAction::ConnectionLostUnknownOutcome { error, .. }
                | InFlightFailureAction::ConnectionLostIdempotent { error } => Err(error),
            },
        }
    }

    /// Uploads a binary attachment using `256 KiB` streaming `file-transfer` (`0x10..=0x12`) frames.
    pub async fn upload_file_binary(
        &self,
        file_name: &str,
        mime_type: &str,
        bytes: Vec<u8>,
        timeout: Duration,
    ) -> Result<Value, String> {
        let req_id = self.next_request_id("upload");
        if !self.is_alive() {
            return Err(connection_lost_error(
                &self.server_id,
                Some(&req_id),
                "connection closed before binary upload",
            ));
        }
        let frames = encode_upload_frames(
            &req_id,
            file_name,
            mime_type,
            &bytes,
            &now_epoch_ms().to_string(),
        )?;

        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                req_id.clone(),
                PendingRpc {
                    idempotent: false,
                    tx,
                },
            );

        for raw in frames {
            if self.outbound_tx.send(WsMessage::Binary(raw)).is_err() {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                return Err(connection_lost_error(
                    &self.server_id,
                    Some(&req_id),
                    "socket closed during binary upload",
                ));
            }
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(connection_lost_error(
                &self.server_id,
                Some(&req_id),
                "socket disconnected during binary upload",
            )),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                match classify_rpc_timeout(
                    Some(&self.server_id),
                    &req_id,
                    timeout.as_millis() as u64,
                ) {
                    InFlightFailureAction::TimeoutKeepConnection { error }
                    | InFlightFailureAction::ConnectionLostUnknownOutcome { error, .. }
                    | InFlightFailureAction::ConnectionLostIdempotent { error } => Err(error),
                }
            }
        }
    }

    /// Sends a zero-copy `0x22 Input` plugin RPC frame enforcing the top-level-only byte rule.
    ///
    /// Resolves on either a raw `0x21 Output` binary frame or a JSON
    /// `plugin.rpc.invoke.response` / `rpc_error` with the matching `requestId`.
    pub async fn send_plugin_binary_rpc(
        &self,
        plugin_id: &str,
        method: &str,
        payload: Bytes,
        timeout: Duration,
    ) -> Result<PluginRpcWireResult, String> {
        assert_plugin_wire_value(&PluginValue::Bytes(payload.clone()), "input")
            .map_err(|err| coded_error("plugin_nested_bytes_forbidden", err.to_string(), false))?;
        let req_id = self.next_request_id("prpc");
        if !self.is_alive() {
            return Err(connection_lost_error(
                &self.server_id,
                Some(&req_id),
                "connection closed before plugin binary RPC",
            ));
        }
        let encoded = encode_plugin_frame(&PluginFrame::Input {
            request_id: req_id.clone(),
            plugin_id: plugin_id.to_owned(),
            method: method.to_owned(),
            payload,
        })
        .map_err(|err| coded_error(CODE_INVALID_ARGUMENT, err.to_string(), false))?;

        let (tx, rx) = oneshot::channel();
        self.pending_plugin_rpc
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(req_id.clone(), tx);

        if self.outbound_tx.send(WsMessage::Binary(encoded)).is_err() {
            self.pending_plugin_rpc
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_id);
            return Err(connection_lost_error(
                &self.server_id,
                Some(&req_id),
                "socket writer closed during plugin binary RPC",
            ));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(connection_lost_error(
                &self.server_id,
                Some(&req_id),
                "socket disconnected during plugin binary RPC",
            )),
            Err(_) => {
                self.pending_plugin_rpc
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                match classify_rpc_timeout(
                    Some(&self.server_id),
                    &req_id,
                    timeout.as_millis() as u64,
                ) {
                    InFlightFailureAction::TimeoutKeepConnection { error }
                    | InFlightFailureAction::ConnectionLostUnknownOutcome { error, .. }
                    | InFlightFailureAction::ConnectionLostIdempotent { error } => Err(error),
                }
            }
        }
    }

    /// Sends a fire-and-forget session message (no `requestId` reply expected).
    pub fn send_session_notification(&self, message: Value) -> Result<(), String> {
        if !self.is_alive() {
            return Err(connection_lost_error(
                &self.server_id,
                None,
                "connection is closed",
            ));
        }
        let envelope = json!({
            "type": "session",
            "message": message,
        });
        let encoded = serde_json::to_string(&envelope)
            .map_err(|err| format!("failed to serialize session message: {err}"))?;
        self.outbound_tx
            .send(WsMessage::Text(encoded.into()))
            .map_err(|_| connection_lost_error(&self.server_id, None, "outbound channel closed"))
    }

    /// Sends raw keyboard/paste bytes over binary slot frame `Input (0x02)`.
    pub fn send_terminal_input(&self, terminal_id: &str, bytes: &[u8]) -> Result<(), String> {
        if !self.is_alive() {
            return Err(connection_lost_error(
                &self.server_id,
                None,
                "connection is closed",
            ));
        }
        let slot = self
            .terminal_bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .slot_for_terminal(terminal_id)
            .ok_or_else(|| {
                coded_error(
                    "terminal_not_subscribed",
                    format!("terminal '{terminal_id}' is not subscribed on this connection"),
                    false,
                )
            })?;
        let encoded = encode_input_frame(slot, bytes);
        self.outbound_tx
            .send(WsMessage::Binary(encoded))
            .map_err(|_| connection_lost_error(&self.server_id, None, "outbound channel closed"))
    }

    /// Sends a binary `Resize (0x03)` frame with explicit `intent: "claim" | "update"`.
    pub fn send_terminal_resize(
        &self,
        terminal_id: &str,
        rows: u32,
        cols: u32,
        intent: TerminalResizeIntent,
    ) -> Result<(), String> {
        if !self.is_alive() {
            return Err(connection_lost_error(
                &self.server_id,
                None,
                "connection is closed",
            ));
        }
        let slot = self
            .terminal_bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .slot_for_terminal(terminal_id)
            .ok_or_else(|| {
                coded_error(
                    "terminal_not_subscribed",
                    format!("terminal '{terminal_id}' is not subscribed on this connection"),
                    false,
                )
            })?;
        let encoded = encode_resize_frame(slot, rows, cols, intent)?;
        self.outbound_tx
            .send(WsMessage::Binary(encoded))
            .map_err(|_| connection_lost_error(&self.server_id, None, "outbound channel closed"))
    }

    /// Registers a binary slot mapping for `terminal_id`.
    pub fn register_terminal_slot(&self, slot: u8, terminal_id: String) {
        self.terminal_bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .register_slot(slot, terminal_id);
    }

    /// Releases the binary slot mapping for `terminal_id`.
    pub fn unregister_terminal_slot(&self, terminal_id: &str) {
        self.terminal_bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unregister_terminal(terminal_id);
    }

    /// Registers the requested `cwd` for an in-flight diff subscribe RPC so the binary
    /// slot can be bound atomically before the first `0x40 Begin` frame arrives.
    pub fn register_pending_diff_cwd(&self, request_id: String, cwd: String) {
        self.pending_diff_cwd
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(request_id, cwd);
    }

    /// Removes a pending diff `cwd` hint if the RPC failed before binding a slot.
    pub fn remove_pending_diff_cwd(&self, request_id: &str) {
        self.pending_diff_cwd
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(request_id);
    }

    /// Releases a binary diff slot mapping when its last subscriber detaches.
    pub fn unregister_diff_slot(&self, slot: u8) {
        self.diff_assembler
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unregister_slot(slot);
    }

    /// Flushes any trailing incomplete UTF-8 carry bytes when a terminal exits.
    pub fn flush_terminal_exit(&self, terminal_id: &str) -> Option<String> {
        self.terminal_bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .flush_terminal_exit(terminal_id)
    }

    /// Milliseconds elapsed since the last inbound frame (monotonic proxy).
    pub fn last_inbound_epoch_ms(&self) -> u64 {
        self.last_inbound_ms.load(Ordering::Acquire)
    }

    /// Gracefully closes this physical WebSocket connection.
    pub fn close(&self) {
        self.alive.store(false, Ordering::Release);
        if let Some(tx) = self
            .close_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = tx.send(());
        }
        let _ = self.outbound_tx.send(WsMessage::Close(None));
    }
}

pub(super) fn extract_server_info(val: &Value) -> Option<AdmittedSessionInfo> {
    if val.get("type").and_then(Value::as_str) == Some("status")
        && val
            .get("payload")
            .and_then(|p| p.get("status"))
            .and_then(Value::as_str)
            == Some("server_info")
    {
        let payload = val.get("payload").cloned().unwrap_or(Value::Null);
        let server_id = payload
            .get("serverId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let account_id = payload
            .get("accountId")
            .and_then(Value::as_str)
            .unwrap_or("owner")
            .to_owned();
        let ownership = payload
            .get("subscriptionOwnership")
            .and_then(Value::as_str)
            .unwrap_or("modern")
            .to_owned();
        return Some(AdmittedSessionInfo {
            server_id,
            account_id,
            subscription_ownership: ownership,
            server_info: payload,
        });
    }
    None
}

/// Connects to `ws_url`, completes the `hello` + optional Ed25519 challenge-response
/// admission, spawns the `10s` keepalive ping & reader/writer tasks, and returns the handle.
pub async fn connect_direct_ws(
    host_id: &str,
    ws_url: &str,
    client_id: &str,
    password: Option<String>,
    secure_store: &SecureStoreManager,
    event_tx: mpsc::UnboundedSender<ConnectionEvent>,
) -> Result<(WsConnectionHandle, AdmittedSessionInfo), String> {
    connect_direct_ws_with_invite(
        host_id,
        ws_url,
        client_id,
        password,
        None,
        secure_store,
        event_tx,
    )
    .await
}

/// Connects to `ws_url` optionally presenting a single-use **Pairing invitation** token
/// in `hello.invite`.
pub async fn connect_direct_ws_with_invite(
    host_id: &str,
    ws_url: &str,
    client_id: &str,
    password: Option<String>,
    invite: Option<String>,
    secure_store: &SecureStoreManager,
    event_tx: mpsc::UnboundedSender<ConnectionEvent>,
) -> Result<(WsConnectionHandle, AdmittedSessionInfo), String> {
    let (mut ws, _) = connect_async(ws_url)
        .await
        .map_err(|err| format!("WebSocket connect failed for '{ws_url}': {err}"))?;

    let existing_pk = secure_store.public_key(host_id)?;
    let mut caps = json!({
        "owned_subscriptions": true,
        "evolvable_hello_rejection": true,
        "binary_chunking_v1": true,
        "terminal_chunked_replay": true,
    });
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    {
        caps["browser_host"] = json!({
            "hostKind": "desktop",
            "supportedCommands": lyrel_protocol::session::browser_automation::BROWSER_AUTOMATION_COMMANDS,
        });
    }
    let mut hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "browser",
        "capabilities": caps,
    });
    if let Some(pk) = existing_pk.clone() {
        hello["device"] = json!({
            "alg": "ed25519",
            "publicKeyB64": pk,
            "label": "Lyrel NSH Client",
        });
    }
    if let Some(pw) = password {
        hello["auth"] = json!({
            "kind": "password",
            "password": pw,
        });
    }
    if let Some(tok) = invite {
        hello["invite"] = Value::String(tok);
    }

    ws.send(WsMessage::Text(hello.to_string().into()))
        .await
        .map_err(|err| format!("failed to send hello frame: {err}"))?;

    // Drive handshake until `server_info` or rejection.
    let mut admitted: Option<AdmittedSessionInfo> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while admitted.is_none() {
        let next = tokio::time::timeout_at(deadline, ws.next())
            .await
            .map_err(|_| "handshake timed out waiting for server_info".to_owned())?;
        let Some(Ok(frame)) = next else {
            return Err("socket closed during handshake".to_owned());
        };
        let text = match frame {
            WsMessage::Text(t) => t.to_string(),
            WsMessage::Close(cf) => {
                let msg = cf
                    .map(|c| format!("{} {}", c.code, c.reason))
                    .unwrap_or_else(|| "closed".to_owned());
                let _ = secure_store.mark_connection_rejected(host_id, &msg);
                return Err(coded_error(
                    CODE_AUTH_REJECTED,
                    format!("daemon rejected handshake: {msg}"),
                    false,
                ));
            }
            _ => continue,
        };

        let envelope = decode_outbound_envelope(&text)
            .map_err(|err| format!("invalid handshake envelope: {err}"))?;
        match envelope {
            WsOutboundEnvelope::HelloChallenge(ch) => {
                let sig = secure_store.sign_challenge(
                    host_id,
                    ch.server_id.as_deref().unwrap_or(""),
                    &ch.daemon_public_key_b64,
                    &ch.nonce,
                )?;
                let proof = json!({
                    "type": "hello.proof",
                    "alg": "ed25519",
                    "signatureB64": sig,
                });
                ws.send(WsMessage::Text(proof.to_string().into()))
                    .await
                    .map_err(|err| format!("failed to send hello.proof: {err}"))?;
            }
            WsOutboundEnvelope::HelloRejected(rej) => {
                let _ = secure_store.mark_connection_rejected(host_id, &rej.reason);
                return Err(coded_error(
                    CODE_AUTH_REJECTED,
                    format!(
                        "hello rejected ({}): {}",
                        rej.reason,
                        rej.message.unwrap_or_default()
                    ),
                    false,
                ));
            }
            WsOutboundEnvelope::Session { message } => {
                let val: Value = serde_json::from_str(message.get())
                    .map_err(|err| format!("invalid session handshake payload: {err}"))?;
                if let Some(info) = extract_server_info(&val) {
                    admitted = Some(info);
                }
            }
            WsOutboundEnvelope::Pong => {}
        }
    }

    let info = admitted.ok_or_else(|| "missing server_info".to_owned())?;
    Ok((
        spawn_ws_handle(host_id, info.clone(), ws, None, event_tx),
        info,
    ))
}

/// Opens a single-hop routed virtual session to `target_server_id` over an already
/// connected parent `Host` physical link using `hosts.route.open` and zero-copy `0x30`
/// binary framing.
///
/// Rejects second-hop routing unconditionally with `unsupported_capability`.
pub async fn connect_routed_host(
    host_id: &str,
    parent: &WsConnectionHandle,
    target_server_id: &str,
    client_id: &str,
    password: Option<String>,
    secure_store: &SecureStoreManager,
    event_tx: mpsc::UnboundedSender<ConnectionEvent>,
) -> Result<(WsConnectionHandle, AdmittedSessionInfo), String> {
    if parent.is_routed() {
        return Err(coded_error(
            "unsupported_capability",
            "second-hop ConnectedHost routing is forbidden (single-hop only)",
            false,
        ));
    }
    if !parent.is_alive() {
        return Err(connection_lost_error(
            parent.server_id(),
            None,
            "parent physical link is not connected",
        ));
    }

    let scope_id = format!("scope_{host_id}");
    let open_resp = parent
        .send_rpc(
            json!({
                "type": "hosts.route.open.request",
                "serverId": target_server_id,
                "scopeId": scope_id,
            }),
            true,
            Duration::from_secs(10),
        )
        .await?;
    let route_id = open_resp
        .get("payload")
        .and_then(|p| p.get("routeId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "hosts.route.open.response missing routeId".to_owned())?
        .to_owned();

    let (route_in_tx, mut route_in_rx) = mpsc::unbounded_channel::<RoutedInbound>();
    parent.register_route(route_id.clone(), route_in_tx);

    // Build virtual hello frame forwarded inside `hosts.route.frame.request`.
    let existing_pk = secure_store.public_key(host_id)?;
    let mut caps = json!({
        "owned_subscriptions": true,
        "evolvable_hello_rejection": true,
        "binary_chunking_v1": true,
        "terminal_chunked_replay": true,
    });
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    {
        caps["browser_host"] = json!({
            "hostKind": "desktop",
            "supportedCommands": lyrel_protocol::session::browser_automation::BROWSER_AUTOMATION_COMMANDS,
        });
    }
    let mut hello = json!({
        "type": "hello",
        "protocolVersion": WS_PROTOCOL_VERSION,
        "clientId": client_id,
        "clientType": "browser",
        "capabilities": caps,
    });
    if let Some(pk) = existing_pk {
        hello["device"] = json!({
            "alg": "ed25519",
            "publicKeyB64": pk,
            "label": "Lyrel NSH Client",
        });
    }
    if let Some(pw) = password {
        hello["auth"] = json!({
            "kind": "password",
            "password": pw,
        });
    }

    let send_routed_text = |text: String| {
        parent.send_session_notification(json!({
            "type": "hosts.route.frame.request",
            "routeId": route_id,
            "data": text,
            "binary": false,
        }))
    };
    if let Err(err) = send_routed_text(hello.to_string()) {
        parent.unregister_route(&route_id);
        return Err(err);
    }

    let mut admitted: Option<AdmittedSessionInfo> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while admitted.is_none() {
        let next = tokio::time::timeout_at(deadline, route_in_rx.recv())
            .await
            .map_err(|_| {
                parent.unregister_route(&route_id);
                "routed handshake timed out waiting for server_info".to_owned()
            })?;
        let Some(inbound) = next else {
            parent.unregister_route(&route_id);
            return Err(connection_lost_error(
                target_server_id,
                None,
                "parent link closed during routed handshake",
            ));
        };
        match inbound {
            RoutedInbound::Closed { code, message } => {
                parent.unregister_route(&route_id);
                let _ = secure_store.mark_connection_rejected(host_id, &code);
                return Err(coded_error(
                    CODE_AUTH_REJECTED,
                    format!("routed host closed ({code}): {message}"),
                    false,
                ));
            }
            RoutedInbound::Binary(_) => continue,
            RoutedInbound::Text(text) => {
                let envelope = decode_outbound_envelope(&text)
                    .map_err(|err| format!("invalid routed handshake envelope: {err}"))?;
                match envelope {
                    WsOutboundEnvelope::HelloChallenge(ch) => {
                        let sig = secure_store.sign_challenge(
                            host_id,
                            ch.server_id.as_deref().unwrap_or(""),
                            &ch.daemon_public_key_b64,
                            &ch.nonce,
                        )?;
                        let proof = json!({
                            "type": "hello.proof",
                            "alg": "ed25519",
                            "signatureB64": sig,
                        });
                        if let Err(err) = send_routed_text(proof.to_string()) {
                            parent.unregister_route(&route_id);
                            return Err(err);
                        }
                    }
                    WsOutboundEnvelope::HelloRejected(rej) => {
                        parent.unregister_route(&route_id);
                        let _ = secure_store.mark_connection_rejected(host_id, &rej.reason);
                        return Err(coded_error(
                            CODE_AUTH_REJECTED,
                            format!(
                                "routed hello rejected ({}): {}",
                                rej.reason,
                                rej.message.unwrap_or_default()
                            ),
                            false,
                        ));
                    }
                    WsOutboundEnvelope::Session { message } => {
                        let val: Value = serde_json::from_str(message.get()).map_err(|err| {
                            format!("invalid routed session handshake payload: {err}")
                        })?;
                        if let Some(info) = extract_server_info(&val) {
                            admitted = Some(info);
                        }
                    }
                    WsOutboundEnvelope::Pong => {}
                }
            }
        }
    }

    let info = admitted.ok_or_else(|| {
        parent.unregister_route(&route_id);
        "missing routed server_info".to_owned()
    })?;
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<WsMessage>();
    let (close_tx, mut close_rx) = oneshot::channel::<()>();
    let pending: Arc<Mutex<HashMap<String, PendingRpc>>> = Arc::new(Mutex::new(HashMap::new()));
    let pending_streams: Arc<Mutex<HashMap<String, PendingStream>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let pending_plugin_rpc: PendingPluginRpcMap = Arc::new(Mutex::new(HashMap::new()));
    let routes: RouteMap = Arc::new(Mutex::new(HashMap::new()));
    let terminal_bridge = Arc::new(Mutex::new(TerminalSlotBridge::new(host_id.to_owned())));
    let diff_assembler = Arc::new(Mutex::new(DiffStreamAssembler::new(host_id.to_owned())));
    let pending_diff_cwd: Arc<Mutex<HashMap<String, String>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let alive = Arc::new(AtomicBool::new(true));
    let last_inbound_ms = Arc::new(AtomicU64::new(now_epoch_ms()));
    let probe = Arc::new(Mutex::new(DualWindowProbe::default()));

    let writer_parent = parent.clone();
    let writer_route_id = route_id.clone();
    let writer_alive = Arc::clone(&alive);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = &mut close_rx => break,
                maybe = out_rx.recv() => {
                    let Some(msg) = maybe else { break };
                    match msg {
                        WsMessage::Text(text) => {
                            let res = writer_parent.send_session_notification(json!({
                                "type": "hosts.route.frame.request",
                                "routeId": writer_route_id,
                                "data": text.to_string(),
                                "binary": false,
                            }));
                            if res.is_err() {
                                break;
                            }
                        }
                        WsMessage::Binary(bytes) => {
                            // Zero-copy 0x30 binary routing: NO base64, NO double compression!
                            let Ok(framed) = encode_host_route_frame(&writer_route_id, &bytes) else {
                                break;
                            };
                            if writer_parent.send_raw_binary(framed).is_err() {
                                break;
                            }
                        }
                        WsMessage::Close(_) => {
                            let _ = writer_parent.send_session_notification(json!({
                                "type": "hosts.route.close.request",
                                "routeId": writer_route_id,
                            }));
                            break;
                        }
                        WsMessage::Ping(_) | WsMessage::Pong(_) | WsMessage::Frame(_) => {}
                    }
                }
            }
        }
        writer_alive.store(false, Ordering::Release);
        writer_parent.unregister_route(&writer_route_id);
    });

    let reader_parent = parent.clone();
    let reader_route_id = route_id;
    let reader_pending = Arc::clone(&pending);
    let reader_pending_streams = Arc::clone(&pending_streams);
    let reader_pending_plugin_rpc = Arc::clone(&pending_plugin_rpc);
    let reader_routes = Arc::clone(&routes);
    let reader_bridge = Arc::clone(&terminal_bridge);
    let reader_diff = Arc::clone(&diff_assembler);
    let reader_pending_diff_cwd = Arc::clone(&pending_diff_cwd);
    let reader_alive = Arc::clone(&alive);
    let reader_last = Arc::clone(&last_inbound_ms);
    let reader_probe = Arc::clone(&probe);
    let reader_server_id = info.server_id.clone();
    tokio::spawn(async move {
        let mut frame_transport = FrameTransport::new(
            FrameTransportConfig::default(),
            Some(Box::new(DeflateRawCodec)),
        )
        .ok();
        let mut disconnect_reason = "parent link disconnected".to_owned();
        while let Some(inbound) = route_in_rx.recv().await {
            let raw = match inbound {
                RoutedInbound::Text(t) => TransportFrame::Text(t),
                RoutedInbound::Binary(b) => TransportFrame::Binary(b),
                RoutedInbound::Closed { code, message } => {
                    disconnect_reason = format!("route closed ({code}): {message}");
                    break;
                }
            };
            reader_last.store(now_epoch_ms(), Ordering::Release);
            reader_probe
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .on_inbound_activity();
            if let Err(err) = dispatch_logical_frame(
                raw,
                &mut frame_transport,
                &reader_pending,
                &reader_pending_streams,
                &reader_pending_plugin_rpc,
                &reader_routes,
                &reader_bridge,
                &reader_diff,
                &reader_pending_diff_cwd,
                &reader_server_id,
                &event_tx,
            ) {
                disconnect_reason = err;
                break;
            }
        }
        reader_parent.unregister_route(&reader_route_id);
        finalize_disconnected(
            &reader_alive,
            &reader_pending,
            &reader_pending_streams,
            &reader_pending_plugin_rpc,
            &reader_routes,
            &reader_bridge,
            &reader_diff,
            &reader_pending_diff_cwd,
            &reader_server_id,
            disconnect_reason,
            &event_tx,
        );
    });

    Ok((
        WsConnectionHandle {
            server_id: info.server_id.clone(),
            is_routed: true,
            outbound_tx: out_tx,
            pending,
            pending_streams,
            pending_plugin_rpc,
            routes,
            terminal_bridge,
            diff_assembler,
            pending_diff_cwd,
            alive,
            last_inbound_ms,
            req_seq: Arc::new(AtomicU64::new(1)),
            probe,
            close_tx: Arc::new(Mutex::new(Some(close_tx))),
        },
        info,
    ))
}

pub(super) fn spawn_ws_handle(
    host_id: &str,
    info: AdmittedSessionInfo,
    ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    protected: Option<Arc<Mutex<ProtectedChannel>>>,
    event_tx: mpsc::UnboundedSender<ConnectionEvent>,
) -> WsConnectionHandle {
    let (mut ws_sink, mut ws_stream) = ws.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<WsMessage>();
    let (close_tx, mut close_rx) = oneshot::channel::<()>();
    let (close_code_tx, mut close_code_rx) = oneshot::channel::<(u16, String)>();
    let pending: Arc<Mutex<HashMap<String, PendingRpc>>> = Arc::new(Mutex::new(HashMap::new()));
    let pending_streams: Arc<Mutex<HashMap<String, PendingStream>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let pending_plugin_rpc: PendingPluginRpcMap = Arc::new(Mutex::new(HashMap::new()));
    let routes: RouteMap = Arc::new(Mutex::new(HashMap::new()));
    let terminal_bridge = Arc::new(Mutex::new(TerminalSlotBridge::new(host_id.to_owned())));
    let diff_assembler = Arc::new(Mutex::new(DiffStreamAssembler::new(host_id.to_owned())));
    let pending_diff_cwd: Arc<Mutex<HashMap<String, String>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let alive = Arc::new(AtomicBool::new(true));
    let last_inbound_ms = Arc::new(AtomicU64::new(now_epoch_ms()));
    let probe = Arc::new(Mutex::new(DualWindowProbe::default()));

    let writer_alive = Arc::clone(&alive);
    let writer_protected = protected.clone();
    tokio::spawn(async move {
        let mut explicit_close: Option<(u16, String)> = None;
        loop {
            tokio::select! {
                biased;
                code_msg = &mut close_code_rx => {
                    if let Ok(pair) = code_msg {
                        explicit_close = Some(pair);
                    }
                    break;
                }
                _ = &mut close_rx => break,
                maybe = out_rx.recv() => {
                    let Some(msg) = maybe else { break };
                    let is_close = matches!(msg, WsMessage::Close(_));
                    let wire_msg = if let Some(ref ch_arc) = writer_protected {
                        let enc_res = {
                            let mut ch = ch_arc.lock().unwrap_or_else(|e| e.into_inner());
                            encrypt_outbound_ws(&mut ch, msg)
                        };
                        match enc_res {
                            Ok(m) => m,
                            Err(err) => {
                                explicit_close = Some((
                                    RelayClientCloseCode::ProtectedRecordFailed.code(),
                                    err,
                                ));
                                break;
                            }
                        }
                    } else {
                        msg
                    };
                    if ws_sink.send(wire_msg).await.is_err() || is_close {
                        break;
                    }
                }
            }
        }
        writer_alive.store(false, Ordering::Release);
        if let Some(ref ch_arc) = writer_protected {
            ch_arc.lock().unwrap_or_else(|e| e.into_inner()).close();
        }
        if let Some((code, reason)) = explicit_close {
            send_close_frame(&mut ws_sink, code, &reason).await;
        } else {
            let _ = ws_sink.close().await;
        }
    });

    let ping_tx = out_tx.clone();
    let ping_alive = Arc::clone(&alive);
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(WS_KEEPALIVE_PING_INTERVAL);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            if !ping_alive.load(Ordering::Acquire) {
                break;
            }
            if ping_tx
                .send(WsMessage::Text(r#"{"type":"ping"}"#.to_owned().into()))
                .is_err()
            {
                break;
            }
        }
    });

    let reader_pending = Arc::clone(&pending);
    let reader_pending_streams = Arc::clone(&pending_streams);
    let reader_pending_plugin_rpc = Arc::clone(&pending_plugin_rpc);
    let reader_routes = Arc::clone(&routes);
    let reader_bridge = Arc::clone(&terminal_bridge);
    let reader_diff = Arc::clone(&diff_assembler);
    let reader_pending_diff_cwd = Arc::clone(&pending_diff_cwd);
    let reader_alive = Arc::clone(&alive);
    let reader_last = Arc::clone(&last_inbound_ms);
    let reader_probe = Arc::clone(&probe);
    let reader_server_id = info.server_id.clone();
    let reader_protected = protected;
    tokio::spawn(async move {
        let mut frame_transport = FrameTransport::new(
            FrameTransportConfig::default(),
            Some(Box::new(DeflateRawCodec)),
        )
        .ok();
        let mut disconnect_reason = "socket closed".to_owned();
        let mut close_code_tx = Some(close_code_tx);

        while let Some(item) = ws_stream.next().await {
            let raw = match item {
                Ok(WsMessage::Close(cf)) => {
                    disconnect_reason = cf
                        .map(|c| format!("closed {} {}", c.code, c.reason))
                        .unwrap_or_else(|| "closed by peer".to_owned());
                    break;
                }
                Ok(WsMessage::Ping(_)) | Ok(WsMessage::Pong(_)) => {
                    reader_last.store(now_epoch_ms(), Ordering::Release);
                    reader_probe
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .on_inbound_activity();
                    continue;
                }
                Ok(WsMessage::Frame(_)) => continue,
                Ok(other) => {
                    if let Some(ref ch_arc) = reader_protected {
                        let dec = {
                            let mut ch = ch_arc.lock().unwrap_or_else(|e| e.into_inner());
                            decrypt_inbound_ws(&mut ch, other)
                        };
                        match dec {
                            Ok(Some(f)) => f,
                            Ok(None) => continue,
                            Err((code, msg)) => {
                                disconnect_reason = format!("close {code}: {msg}");
                                if let Some(tx) = close_code_tx.take() {
                                    let _ = tx.send((code, msg));
                                }
                                break;
                            }
                        }
                    } else {
                        match other {
                            WsMessage::Text(t) => TransportFrame::Text(t.to_string()),
                            WsMessage::Binary(b) => TransportFrame::Binary(b),
                            _ => continue,
                        }
                    }
                }
                Err(err) => {
                    disconnect_reason = format!("socket error: {err}");
                    break;
                }
            };

            reader_last.store(now_epoch_ms(), Ordering::Release);
            reader_probe
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .on_inbound_activity();

            if let Err(err) = dispatch_logical_frame(
                raw,
                &mut frame_transport,
                &reader_pending,
                &reader_pending_streams,
                &reader_pending_plugin_rpc,
                &reader_routes,
                &reader_bridge,
                &reader_diff,
                &reader_pending_diff_cwd,
                &reader_server_id,
                &event_tx,
            ) {
                disconnect_reason = err;
                break;
            }
        }

        finalize_disconnected(
            &reader_alive,
            &reader_pending,
            &reader_pending_streams,
            &reader_pending_plugin_rpc,
            &reader_routes,
            &reader_bridge,
            &reader_diff,
            &reader_pending_diff_cwd,
            &reader_server_id,
            disconnect_reason,
            &event_tx,
        );
    });

    WsConnectionHandle {
        server_id: info.server_id.clone(),
        is_routed: false,
        outbound_tx: out_tx,
        pending,
        pending_streams,
        pending_plugin_rpc,
        routes,
        terminal_bridge,
        diff_assembler,
        pending_diff_cwd,
        alive,
        last_inbound_ms,
        req_seq: Arc::new(AtomicU64::new(1)),
        probe,
        close_tx: Arc::new(Mutex::new(Some(close_tx))),
    }
}

/// Returns a monotonic-ish milliseconds counter paired with wall clock for resume probes.
pub fn current_clock_sample() -> ClockSample {
    static START: OnceLock<Instant> = OnceLock::new();
    let origin = START.get_or_init(Instant::now);
    ClockSample {
        monotonic_ms: origin.elapsed().as_millis() as u64,
        wall_ms: now_epoch_ms(),
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
