//! Candidate transport dispatch (`DirectWs`, `LocalIpc`, plus reserved `Relay`, `SshTunnel`,
//! and `ConnectedHost` slots), native background WebSocket client with `FrameTransport` (`0x31`),
//! `10s` top-level keepalive `ping`, Ed25519 challenge-response handshake, and strict failure
//! semantics (`RPC_TIMEOUT` vs `DAEMON_CONNECTION_LOST` with `outcome: "unknown"`).

use serde::{Deserialize, Serialize};
#[cfg(not(target_arch = "wasm32"))]
use serde_json::Value;

use crate::error::feature_unavailable_error;

/// Transport candidate kinds supported or reserved by the client dispatcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TransportKind {
    /// Desktop private local owner IPC (UDS on POSIX, Named Pipe on Windows).
    LocalIpc,
    /// Direct TCP/WebSocket connection (`ws://` or `wss://`).
    DirectWs,
    /// Reserved candidate slot for Noise `NK` Relay transport (Slice 4).
    Relay,
    /// Reserved candidate slot for SSH tunnel transport (Slice 4).
    SshTunnel,
    /// Reserved candidate slot for routed Connected Host transport (`0x30`, Slice 4).
    ConnectedHost,
}

/// Checks whether `kind` is active on the current target in Slice 1.
pub fn validate_transport_slot(kind: TransportKind) -> Result<(), String> {
    match kind {
        TransportKind::DirectWs => Ok(()),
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
        TransportKind::Relay => Err(feature_unavailable_error(
            "Transport.Relay",
            "Relay candidate slot is reserved for Slice 4",
        )),
        TransportKind::SshTunnel => Err(feature_unavailable_error(
            "Transport.SshTunnel",
            "SSH tunnel candidate slot is reserved for Slice 4",
        )),
        TransportKind::ConnectedHost => Err(feature_unavailable_error(
            "Transport.ConnectedHost",
            "Connected Host candidate slot is reserved for Slice 4",
        )),
    }
}

/// Sends a newline-delimited JSON request to a local owner IPC endpoint (UDS or Named Pipe).
#[cfg(not(target_arch = "wasm32"))]
pub fn send_local_ipc_json(endpoint: &str, request: &Value) -> Result<Value, String> {
    use std::io::{BufRead, BufReader, Write};

    let payload = serde_json::to_vec(request)
        .map_err(|err| format!("failed to serialize local IPC request: {err}"))?;

    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let mut stream = UnixStream::connect(endpoint)
            .map_err(|err| format!("failed to connect to UDS '{endpoint}': {err}"))?;
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
        stream
            .write_all(&payload)
            .and_then(|()| stream.write_all(b"\n"))
            .and_then(|()| stream.flush())
            .map_err(|err| format!("failed to write UDS request: {err}"))?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|err| format!("failed to read UDS response: {err}"))?;
        if line.trim().is_empty() {
            return Err("local UDS closed before replying".to_owned());
        }
        serde_json::from_str(line.trim_end())
            .map_err(|err| format!("invalid UDS JSON response: {err}"))
    }

    #[cfg(windows)]
    {
        use std::fs::OpenOptions;
        use std::time::{Duration, Instant};

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut file = loop {
            match OpenOptions::new().read(true).write(true).open(endpoint) {
                Ok(f) => break f,
                Err(err) if Instant::now() < deadline => {
                    let _ = err;
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(err) => {
                    return Err(format!(
                        "failed to connect to named pipe '{endpoint}': {err}"
                    ));
                }
            }
        };
        file.write_all(&payload)
            .and_then(|()| file.write_all(b"\n"))
            .and_then(|()| file.flush())
            .map_err(|err| format!("failed to write named pipe request: {err}"))?;
        let mut reader = BufReader::new(file);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|err| format!("failed to read named pipe response: {err}"))?;
        if line.trim().is_empty() {
            return Err("local named pipe closed before replying".to_owned());
        }
        serde_json::from_str(line.trim_end())
            .map_err(|err| format!("invalid named pipe JSON response: {err}"))
    }
}

/// Active native WebSocket client handle surviving TSX hot reloads.
#[cfg(not(target_arch = "wasm32"))]
pub mod native_ws {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use futures_util::{SinkExt, StreamExt};
    use lyrel_protocol::binary::diff::DiffOpcode;
    use lyrel_protocol::binary::terminal::{
        TerminalResizeIntent, TerminalStreamOpcode, decode_terminal_stream_frame,
    };
    use lyrel_protocol::envelope::{WsOutboundEnvelope, decode_outbound_envelope};
    use lyrel_protocol::frame_transport::{
        DeflateRawCodec, FRAME_TRANSPORT_OPCODE, FrameTransport, FrameTransportConfig,
        TransportFrame,
    };
    use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
    use serde_json::{Value, json};
    use tokio::sync::{mpsc, oneshot};
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    use crate::diff_assembler::{DiffSlotMeta, DiffStreamAssembler, DiffStreamEventDto};
    use crate::error::{CODE_AUTH_REJECTED, coded_error, connection_lost_error, daemon_rpc_error};
    use crate::file_transfer_client::encode_upload_frames;
    use crate::keepalive::{
        ClockSample, DualWindowProbe, InFlightFailureAction, ProbeOutcome,
        WS_KEEPALIVE_PING_INTERVAL, classify_connection_loss, classify_rpc_timeout,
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

    struct PendingRpc {
        idempotent: bool,
        tx: oneshot::Sender<Result<Value, String>>,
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

    /// Live handle to one authenticated WebSocket connection.
    #[derive(Clone)]
    pub struct WsConnectionHandle {
        server_id: String,
        outbound_tx: mpsc::UnboundedSender<WsMessage>,
        pending: Arc<Mutex<HashMap<String, PendingRpc>>>,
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
                .map_err(|_| {
                    connection_lost_error(&self.server_id, None, "outbound channel closed")
                })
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
                .map_err(|_| {
                    connection_lost_error(&self.server_id, None, "outbound channel closed")
                })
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
                .map_err(|_| {
                    connection_lost_error(&self.server_id, None, "outbound channel closed")
                })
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
                .map_err(|_| {
                    connection_lost_error(&self.server_id, None, "outbound channel closed")
                })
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
        let (mut ws, _) = connect_async(ws_url)
            .await
            .map_err(|err| format!("WebSocket connect failed for '{ws_url}': {err}"))?;

        let existing_pk = secure_store.public_key(host_id)?;
        let mut hello = json!({
            "type": "hello",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "clientId": client_id,
            "clientType": "browser",
            "capabilities": {
                "owned_subscriptions": true,
                "evolvable_hello_rejection": true,
                "binary_chunking_v1": true,
                "terminal_chunked_replay": true,
            }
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
                "type": "password",
                "password": pw,
            });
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
                        admitted = Some(AdmittedSessionInfo {
                            server_id,
                            account_id,
                            subscription_ownership: ownership,
                            server_info: payload,
                        });
                    }
                }
                WsOutboundEnvelope::Pong => {}
            }
        }

        let info = admitted.ok_or_else(|| "missing server_info".to_owned())?;
        let (mut ws_sink, mut ws_stream) = ws.split();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<WsMessage>();
        let (close_tx, mut close_rx) = oneshot::channel::<()>();
        let pending: Arc<Mutex<HashMap<String, PendingRpc>>> = Arc::new(Mutex::new(HashMap::new()));
        let terminal_bridge = Arc::new(Mutex::new(TerminalSlotBridge::new(host_id.to_owned())));
        let diff_assembler = Arc::new(Mutex::new(DiffStreamAssembler::new(host_id.to_owned())));
        let pending_diff_cwd: Arc<Mutex<HashMap<String, String>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let last_inbound_ms = Arc::new(AtomicU64::new(now_epoch_ms()));
        let probe = Arc::new(Mutex::new(DualWindowProbe::default()));

        let writer_alive = Arc::clone(&alive);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut close_rx => break,
                    maybe = out_rx.recv() => {
                        let Some(msg) = maybe else { break };
                        let is_close = matches!(msg, WsMessage::Close(_));
                        if ws_sink.send(msg).await.is_err() || is_close {
                            break;
                        }
                    }
                }
            }
            writer_alive.store(false, Ordering::Release);
            let _ = ws_sink.close().await;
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
            let mut disconnect_reason = "socket closed".to_owned();

            while let Some(item) = ws_stream.next().await {
                let raw = match item {
                    Ok(WsMessage::Text(t)) => TransportFrame::Text(t.to_string()),
                    Ok(WsMessage::Binary(b)) => TransportFrame::Binary(b),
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

                let is_ft = matches!(
                    &raw,
                    TransportFrame::Binary(b) if b.first() == Some(&FRAME_TRANSPORT_OPCODE)
                );
                let logical = if is_ft {
                    let Some(ft) = frame_transport.as_mut() else {
                        continue;
                    };
                    match ft.decode_inbound(raw) {
                        Ok(Some(done)) => done,
                        Ok(None) => continue,
                        Err(err) => {
                            disconnect_reason = format!("FrameTransport error: {err}");
                            break;
                        }
                    }
                } else {
                    raw
                };

                if let TransportFrame::Text(text) = logical {
                    let Ok(env) = decode_outbound_envelope(&text) else {
                        continue;
                    };
                    match env {
                        WsOutboundEnvelope::Pong => {
                            let _ = event_tx.send(ConnectionEvent::PongReceived);
                        }
                        WsOutboundEnvelope::Session { message } => {
                            let Ok(val) = serde_json::from_str::<Value>(message.get()) else {
                                continue;
                            };
                            let msg_type = val.get("type").and_then(Value::as_str).unwrap_or("");
                            // Atomically register terminal binary slot BEFORE resolving the RPC
                            // waiter so immediately following `ReplayBegin (0x06)` frames match.
                            if msg_type == "subscribe_terminal_response"
                                && let Some(payload) = val.get("payload")
                                && let (Some(tid), Some(slot)) = (
                                    payload.get("terminalId").and_then(Value::as_str),
                                    payload.get("slot").and_then(Value::as_u64),
                                )
                                && slot > 0
                                && slot <= u8::MAX as u64
                            {
                                reader_bridge
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .register_slot(slot as u8, tid.to_owned());
                            }
                            let req_id = val
                                .get("payload")
                                .and_then(|p| p.get("requestId"))
                                .and_then(Value::as_str)
                                .or_else(|| val.get("requestId").and_then(Value::as_str));

                            // Atomically register binary diff slot BEFORE resolving the RPC
                            // waiter so immediately following `0x40 Begin` frames match.
                            if (msg_type == "diff.subscribe.response"
                                || msg_type == "subscribe_checkout_diff_response")
                                && let Some(payload) = val.get("payload")
                                && let Some(slot) = payload.get("slot").and_then(Value::as_u64)
                                && slot <= u8::MAX as u64
                            {
                                let cwd = req_id
                                    .and_then(|rid| {
                                        reader_pending_diff_cwd
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .remove(rid)
                                    })
                                    .unwrap_or_default();
                                let compare_key = payload
                                    .get("compareKey")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned();
                                let subscription_id = payload
                                    .get("subscriptionId")
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned);
                                reader_diff
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .register_slot(
                                        slot as u8,
                                        DiffSlotMeta {
                                            server_id: reader_server_id.clone(),
                                            cwd,
                                            compare_key,
                                            subscription_id,
                                        },
                                    );
                            }

                            if let Some(rid) = req_id {
                                let waiter = reader_pending
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(rid);
                                if let Some(pending_rpc) = waiter {
                                    if msg_type == "rpc_error" {
                                        let payload = val.get("payload").unwrap_or(&val);
                                        let code = payload.get("code").and_then(Value::as_str);
                                        let err_msg = payload
                                            .get("error")
                                            .and_then(Value::as_str)
                                            .unwrap_or("daemon RPC error");
                                        let _ = pending_rpc.tx.send(Err(daemon_rpc_error(
                                            Some(&reader_server_id),
                                            Some(rid),
                                            code,
                                            err_msg,
                                        )));
                                    } else {
                                        let _ = pending_rpc.tx.send(Ok(val));
                                    }
                                    continue;
                                }
                            }
                            let _ = event_tx.send(ConnectionEvent::SessionNotification(val));
                        }
                        _ => {}
                    }
                } else if let TransportFrame::Binary(bytes) = logical
                    && let Some(&op_byte) = bytes.first()
                {
                    if TerminalStreamOpcode::from_byte(op_byte).is_some() {
                        if let Ok(frame) = decode_terminal_stream_frame(bytes) {
                            let events = reader_bridge
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .ingest_binary_frame(frame);
                            for ev in events {
                                let _ = event_tx.send(ConnectionEvent::TerminalStream(ev));
                            }
                        }
                    } else if DiffOpcode::from_byte(op_byte).is_some()
                        && let Ok(Some(ev)) = reader_diff
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .ingest_bytes(&bytes)
                    {
                        let _ = event_tx.send(ConnectionEvent::DiffStream(ev));
                    }
                }
            }

            reader_bridge
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            reader_diff
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            reader_pending_diff_cwd
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            reader_alive.store(false, Ordering::Release);
            let drained: Vec<(String, PendingRpc)> = {
                let mut map = reader_pending.lock().unwrap_or_else(|e| e.into_inner());
                map.drain().collect()
            };
            for (rid, rpc) in drained {
                let err = match classify_connection_loss(
                    &reader_server_id,
                    &rid,
                    rpc.idempotent,
                    &disconnect_reason,
                ) {
                    InFlightFailureAction::ConnectionLostUnknownOutcome { error, .. }
                    | InFlightFailureAction::ConnectionLostIdempotent { error }
                    | InFlightFailureAction::TimeoutKeepConnection { error } => error,
                };
                let _ = rpc.tx.send(Err(err));
            }
            let _ = event_tx.send(ConnectionEvent::Disconnected {
                reason: disconnect_reason,
            });
        });

        let handle = WsConnectionHandle {
            server_id: info.server_id.clone(),
            outbound_tx: out_tx,
            pending,
            terminal_bridge,
            diff_assembler,
            pending_diff_cwd,
            alive,
            last_inbound_ms,
            req_seq: Arc::new(AtomicU64::new(1)),
            probe,
            close_tx: Arc::new(Mutex::new(Some(close_tx))),
        };
        Ok((handle, info))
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
}
