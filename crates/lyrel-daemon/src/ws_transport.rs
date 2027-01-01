//! Physical WebSocket transport: keepalive lease isolation, `64 MiB` outbound HWM hard-disconnect,
//! per-connection FIFO `FrameTransport` (`0x31`) codec offload (`> 256 KiB` on `spawn_blocking`),
//! Ed25519 challenge-response handshake, 5-step admission, and session RPC dispatch.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::ws::{CloseFrame, Message as WsMessage, WebSocket};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use lyrel_protocol::binary::file_transfer::{
    FileTransferFrame, FileTransferOpcode, decode_file_transfer_frame,
};
use lyrel_protocol::binary::host_route::HOST_ROUTE_OPCODE;
use lyrel_protocol::binary::plugin::{PLUGIN_OPCODE_RESERVED_END, PLUGIN_OPCODE_RESERVED_START};
use lyrel_protocol::binary::terminal::TerminalStreamOpcode;
use lyrel_protocol::capabilities::{
    ClientCapabilities, NegotiatedSessionCaps, ServerCapabilities, ServerFeatures,
    SessionCapsBinding, SourceSocketId, SubscriptionOwnership, TransportLocality,
    VoiceCapabilities,
};
use lyrel_protocol::close_codes::DaemonCloseCode;
use lyrel_protocol::envelope::{
    SessionPingMessage, SessionPongMessage, SessionPongPayload, WsHelloAuth, WsHelloDevice,
    WsHelloMessage, WsInboundEnvelope, WsOutboundEnvelope, decode_inbound_envelope,
};
use lyrel_protocol::frame_transport::{
    DeflateRawCodec, FRAME_CODEC_DEFLATE_RAW, FRAME_TRANSPORT_OPCODE, FrameTransport,
    FrameTransportConfig, TransportFrame,
};
use lyrel_protocol::limits::{
    APPLICATION_SOCKET_LEASE_CHECK_INTERVAL_MS, APPLICATION_SOCKET_LEASE_MS,
    ASYNC_CODEC_OFFLOAD_THRESHOLD_BYTES, HELLO_TIMEOUT_MS, MAX_PHYSICAL_SOCKET_BUFFERED_BYTES,
    MAX_WEBSOCKET_MESSAGE_BYTES, WS_PROTOCOL_VERSION,
};
use lyrel_protocol::session::browser_automation::{
    BrowserAutomationInbound, BrowserAutomationOutbound,
};
use lyrel_protocol::session::checkout_forge::{CheckoutForgeInbound, CheckoutForgeOutbound};
use lyrel_protocol::session::daemon::{
    DaemonInbound, DaemonOutbound, RequestIdOnly, RpcErrorPayload, SessionEventSubscription,
    StatusPayload,
};
use lyrel_protocol::session::fs::FsOutbound;
use lyrel_protocol::session::projects::{ProjectsInbound, ProjectsOutbound};
use lyrel_protocol::session::sync::{SyncInbound, SyncOutbound};
use lyrel_protocol::session::tunnels::{TunnelsInbound, TunnelsOutbound};
use lyrel_protocol::session::voice_speech::{
    SpeechLocalModelDeleteResponsePayload, SpeechLocalModelDownloadResponsePayload,
    SpeechLocalModelsListResponsePayload, VoiceSpeechInbound, VoiceSpeechOutbound,
};
use lyrel_protocol::compat::validate_lyrel_extension_tag;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::workspaces::{
    ScriptOutputOutbound, WorkspaceScriptOutputRequest, WorkspaceScriptOutputResponsePayload,
    WorkspacesInbound, WorkspacesOutbound,
};
use lyrel_protocol::session::{SessionInboundMessage, decode_session_inbound_raw};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::access::{
    AccessTransport, ActiveSessionToken, AdmissionDecision, HelloRejectionSpec, SessionAdmission,
    close_reason_for_hello_rejection, format_hello_rejected_frame,
};
use crate::authorization::{
    AuthorizationService, InboundOperation, ResourceTarget, SessionAuthorization,
};
use crate::checkout_ops::try_handle_lyrel_checkout_extension;
use crate::connected_hosts::{
    HostLinkEndpoint, RoutedSessionContext, compute_routed_source_id, intersect_permissions,
};
use crate::directory_suggestions::{SearchDirectoryEntriesOptions, search_directory_entries};
use crate::directory_sync::BackgroundVisibility;
use crate::directory_watch::try_handle_lyrel_directory_watch_extension;
use crate::file_guard::{CODE_PATH_FORBIDDEN, DAEMON_STATE_ACCESS_MESSAGE};
use crate::file_transfer::{FileTransferError, FileTransferSession};
use crate::fs_service::handle_fs_message;
use crate::http_server::SharedDaemonState;
use crate::network_tunnel::{NetworkTunnelService, TunnelTicketBinding};
use crate::owned_subscriptions::SourceId;
use crate::receipts::{
    CreationKind, CreationPhase, CreationSnapshot, now_epoch_ms as receipt_now_ms,
};
use crate::relay_transport::try_handle_lyrel_relay_extension;
use crate::triggers::try_handle_lyrel_triggers_extension;
use crate::workflows_runtime::{
    spawn_workflow_event_forwarder, try_handle_lyrel_workflow_extension,
};
use crate::workspaces::WorkspaceRecord;
use crate::worktrees::{
    BranchAction, CreateWorkspaceOptions, WorkspaceIsolation, create_workspace, discover_worktrees,
    inspect_archive, inspect_workspace_recovery,
};
use crate::ws_access_rpc::{AccessCallerContext, handle_access_message};
use crate::ws_agent_rpc::{
    handle_agents_timeline_message, handle_providers_usage_message, spawn_agent_event_forwarder,
    try_handle_lyrel_heartbeat_extension, try_handle_lyrel_provider_extension,
    try_handle_lyrel_provider_instance_extension, try_handle_lyrel_queue_extension,
};
use crate::ws_hub_rpc::{HostsRpcContext, handle_hosts_hub_message};
use crate::ws_terminal_rpc::{
    TerminalWsState, handle_binary_terminal_frame, handle_terminals_message,
    spawn_terminal_event_forwarder, try_handle_lyrel_terminal_extension,
};
use lyrel_plugin_sdk::hooks::PluginHookName;

static NEXT_SOURCE_ID: AtomicU64 = AtomicU64::new(1);

/// Configurable transport timing and watermark limits (defaults match `lyrel_protocol::limits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerTimingConfig {
    /// Maximum time allowed for completing the `hello` handshake.
    pub hello_timeout: Duration,
    /// Physical WebSocket keepalive lease duration (default `45_000ms`).
    pub lease_duration: Duration,
    /// Lease expiration sweep interval (default `10_000ms`).
    pub lease_check_interval: Duration,
    /// Outbound buffered byte ceiling before immediate hard disconnect (default `64 MiB`).
    pub max_outbound_buffered_bytes: usize,
    /// Maximum accepted WebSocket message/frame size (default `100 MiB`).
    pub max_message_bytes: usize,
    /// Payload threshold above which `FrameTransport` (`0x31`) offloads to `spawn_blocking` (`256 KiB`).
    pub async_codec_offload_threshold: usize,
}

impl Default for ServerTimingConfig {
    fn default() -> Self {
        Self {
            hello_timeout: Duration::from_millis(HELLO_TIMEOUT_MS),
            lease_duration: Duration::from_millis(APPLICATION_SOCKET_LEASE_MS),
            lease_check_interval: Duration::from_millis(APPLICATION_SOCKET_LEASE_CHECK_INTERVAL_MS),
            max_outbound_buffered_bytes: MAX_PHYSICAL_SOCKET_BUFFERED_BYTES,
            max_message_bytes: MAX_WEBSOCKET_MESSAGE_BYTES,
            async_codec_offload_threshold: ASYNC_CODEC_OFFLOAD_THRESHOLD_BYTES,
        }
    }
}

/// Outbound queue enforcing the physical socket buffered-byte high-water mark (`64 MiB` default).
///
/// If enqueueing a frame would exceed `max_buffered_bytes`, `hard_close` is cancelled immediately
/// so stalled slow clients are disconnected without unbounded memory growth.
#[derive(Clone)]
pub struct OutboundSender {
    tx: mpsc::UnboundedSender<(WsMessage, usize)>,
    buffered_bytes: Arc<AtomicUsize>,
    max_buffered_bytes: usize,
    hard_close: CancellationToken,
}

impl OutboundSender {
    /// Creates a new [`OutboundSender`] backed by an unbounded channel and strict byte accounting.
    pub fn new(
        tx: mpsc::UnboundedSender<(WsMessage, usize)>,
        max_buffered_bytes: usize,
        hard_close: CancellationToken,
    ) -> Self {
        Self {
            tx,
            buffered_bytes: Arc::new(AtomicUsize::new(0)),
            max_buffered_bytes,
            hard_close,
        }
    }

    /// Returns the shared byte counter drained by the socket writer task.
    pub fn buffered_counter(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.buffered_bytes)
    }

    /// Returns a cancellation token triggered when this socket disconnects or hard-closes.
    pub fn hard_close_token(&self) -> CancellationToken {
        self.hard_close.clone()
    }

    /// Current buffered outbound bytes awaiting socket write completion.
    pub fn buffered_bytes(&self) -> usize {
        self.buffered_bytes.load(Ordering::Acquire)
    }

    /// Enqueues a UTF-8 text frame, hard-closing if buffered bytes exceed the watermark.
    pub fn send_text(&self, text: String) -> Result<(), OutboundSendError> {
        let len = text.len();
        self.enqueue(WsMessage::Text(text.into()), len)
    }

    /// Enqueues a binary frame, hard-closing if buffered bytes exceed the watermark.
    pub fn send_binary(&self, data: Bytes) -> Result<(), OutboundSendError> {
        let len = data.len();
        self.enqueue(WsMessage::Binary(data), len)
    }

    /// Enqueues a JSON-serializable envelope as a text frame.
    pub fn send_json<T: serde::Serialize>(&self, value: &T) -> Result<(), OutboundSendError> {
        let text = serde_json::to_string(value).map_err(|_| OutboundSendError::Encode)?;
        self.send_text(text)
    }

    /// Enqueues an RFC 6455 close frame without counting against the data watermark.
    pub fn send_close(&self, code: u16, reason: impl Into<String>) {
        let reason_str: String = reason.into();
        let _ = self.tx.send((
            WsMessage::Close(Some(CloseFrame {
                code,
                reason: reason_str.into(),
            })),
            0,
        ));
    }

    fn enqueue(&self, msg: WsMessage, len: usize) -> Result<(), OutboundSendError> {
        if self.hard_close.is_cancelled() {
            return Err(OutboundSendError::Closed);
        }
        let prev = self.buffered_bytes.fetch_add(len, Ordering::AcqRel);
        if prev.saturating_add(len) > self.max_buffered_bytes {
            self.buffered_bytes.fetch_sub(len, Ordering::AcqRel);
            self.hard_close.cancel();
            return Err(OutboundSendError::BackpressureOverflow);
        }
        if self.tx.send((msg, len)).is_err() {
            self.buffered_bytes.fetch_sub(len, Ordering::AcqRel);
            return Err(OutboundSendError::Closed);
        }
        Ok(())
    }
}

/// Error returned when an outbound WebSocket frame cannot be enqueued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboundSendError {
    /// Physical outbound buffer exceeded the high-water mark (`64 MiB` default); socket hard-closed.
    BackpressureOverflow,
    /// Socket writer is already closed.
    Closed,
    /// Envelope serialization failed.
    Encode,
}

/// Application-layer physical WebSocket lease state.
///
/// Unclaimed until the first top-level `{"type":"ping"}` arrives; once claimed, **any** inbound
/// frame renews the lease. Session-layer RTT `ping`/`pong` does NOT claim an unclaimed lease.
struct SocketLease {
    duration: Duration,
    last_seen: std::sync::Mutex<Option<Instant>>,
}

impl SocketLease {
    fn new(duration: Duration) -> Self {
        Self {
            duration,
            last_seen: std::sync::Mutex::new(None),
        }
    }

    fn claim_and_renew(&self) {
        let mut guard = self.last_seen.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(Instant::now());
    }

    fn renew_if_claimed(&self) {
        let mut guard = self.last_seen.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            *guard = Some(Instant::now());
        }
    }

    fn is_expired(&self, now: Instant) -> bool {
        let guard = self.last_seen.lock().unwrap_or_else(|e| e.into_inner());
        guard.is_some_and(|seen| now.duration_since(seen) >= self.duration)
    }
}

struct PendingChallenge {
    hello: WsHelloMessage,
    nonce: String,
    device: WsHelloDevice,
    caps: NegotiatedSessionCaps,
}

enum HandshakeState {
    AwaitingHello,
    AwaitingProof(Box<PendingChallenge>),
    Admitted {
        caps: NegotiatedSessionCaps,
        authz: SessionAuthorization,
        caller: Box<AccessCallerContext>,
        routed_source_id: Option<String>,
    },
}

pub(crate) enum SessionInbound {
    Frame(TransportFrame),
    PeerClosed,
}

/// Default `ServerFeatures` advertised by Lyrel daemon WebSocket endpoints.
pub fn default_server_features() -> ServerFeatures {
    ServerFeatures {
        owned_subscriptions: Some(true),
        binary_chunking_v1: Some(true),
        frame_codecs: Some(vec![FRAME_CODEC_DEFLATE_RAW.to_owned()]),
        terminal_collection: Some(true),
        workspace_terminals: Some(true),
        terminals_survive_restart: Some(true),
        terminal_restore_modes: Some(true),
        terminal_input_mode_replay: Some(true),
        terminal_size_ownership: Some(true),
        daemon_accounts: Some(true),
        relay_protected_security: Some(true),
        network_tunnel: Some(true),
        hub_relationship: Some(true),
        hub_agent_rpc: Some(true),
        connected_hosts: Some(true),
        host_multiplexing: Some(true),
        usage_setting: Some(true),
        usage_sources: Some(true),
        usage_report_updates: Some(true),
        provider_usage_list: Some(true),
        tunnel_providers: Some(true),
        mcp_server: Some(true),
        mcp_server_oauth: Some(true),
        workspace_script_management: Some(true),
        workspace_script_tunnels: Some(true),
        speech_settings: Some(true),
        workflows: Some(true),
        daemon_status_rpc: Some(true),
        tailscale: Some(true),
        connected_clients: Some(true),
        daemon_password_management: Some(true),
        ..ServerFeatures::default()
    }
}

/// Drives one upgraded `/ws` connection end-to-end.
pub async fn handle_ws_connection(
    socket: WebSocket,
    state: Arc<SharedDaemonState>,
    timing: ServerTimingConfig,
    shutdown: CancellationToken,
    transport_kind: AccessTransport,
) {
    let (mut ws_sink, mut ws_stream) = socket.split();

    let hard_close = CancellationToken::new();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<(WsMessage, usize)>();
    let sender = OutboundSender::new(
        out_tx,
        timing.max_outbound_buffered_bytes,
        hard_close.clone(),
    );
    let buffered_counter = sender.buffered_counter();

    // Writer task drains outbound frames and immediately aborts on hard_close.
    let writer_hard_close = hard_close.clone();
    let writer_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = writer_hard_close.cancelled() => break,
                maybe = out_rx.recv() => {
                    let Some((msg, byte_len)) = maybe else { break };
                    let is_close = matches!(msg, WsMessage::Close(_));
                    let send_res = ws_sink.send(msg).await;
                    if byte_len > 0 {
                        buffered_counter.fetch_sub(byte_len, Ordering::AcqRel);
                    }
                    if send_res.is_err() || is_close {
                        break;
                    }
                }
            }
        }
        let _ = ws_sink.close().await;
    });

    // Ordered FIFO inbound channel guarantees strict decoding order even when large 0x31 frames
    // offload to `spawn_blocking`, and flushes every already-received frame before closing.
    let (in_tx, in_rx) = mpsc::unbounded_channel::<SessionInbound>();
    let reader_hard_close = hard_close.clone();
    let reader_shutdown = shutdown.clone();
    let max_msg_bytes = timing.max_message_bytes;
    let reader_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = reader_hard_close.cancelled() => break,
                _ = reader_shutdown.cancelled() => break,
                maybe = ws_stream.next() => {
                    match maybe {
                        Some(Ok(WsMessage::Text(text))) => {
                            if text.len() > max_msg_bytes {
                                let _ = in_tx.send(SessionInbound::PeerClosed);
                                break;
                            }
                            if in_tx.send(SessionInbound::Frame(TransportFrame::Text(text.to_string()))).is_err() {
                                break;
                            }
                        }
                        Some(Ok(WsMessage::Binary(bin))) => {
                            if bin.len() > max_msg_bytes {
                                let _ = in_tx.send(SessionInbound::PeerClosed);
                                break;
                            }
                            if in_tx.send(SessionInbound::Frame(TransportFrame::Binary(bin))).is_err() {
                                break;
                            }
                        }
                        Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => {
                            let _ = in_tx.send(SessionInbound::PeerClosed);
                            break;
                        }
                        Some(Ok(WsMessage::Ping(_))) | Some(Ok(WsMessage::Pong(_))) => {
                            // Protocol-level WS ping/pong handled by axum/tungstenite.
                        }
                    }
                }
            }
        }
    });

    run_session_loop(
        in_rx,
        sender,
        hard_close,
        writer_task,
        reader_task,
        state,
        timing,
        shutdown,
        transport_kind,
    )
    .await;
}

/// Drives one logical daemon session over any paired inbound/outbound frame transport
/// (direct `/ws` or Noise `NK` protected **Relay**), sharing lease tracking, `64 MiB` HWM
/// backpressure, `FrameTransport` (`0x31`), admission, RPC dispatch, and `RevocationBus`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_session_loop(
    in_rx: mpsc::UnboundedReceiver<SessionInbound>,
    sender: OutboundSender,
    hard_close: CancellationToken,
    writer_task: tokio::task::JoinHandle<()>,
    reader_task: tokio::task::JoinHandle<()>,
    state: Arc<SharedDaemonState>,
    timing: ServerTimingConfig,
    shutdown: CancellationToken,
    transport_kind: AccessTransport,
) {
    run_session_loop_inner(
        in_rx,
        sender,
        hard_close,
        writer_task,
        reader_task,
        state,
        timing,
        shutdown,
        transport_kind,
        None,
    )
    .await;
}

/// Drives one logical routed virtual daemon session hosted inside a physical `host-link`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_routed_session_loop(
    in_rx: mpsc::UnboundedReceiver<SessionInbound>,
    sender: OutboundSender,
    hard_close: CancellationToken,
    writer_task: tokio::task::JoinHandle<()>,
    reader_task: tokio::task::JoinHandle<()>,
    state: Arc<SharedDaemonState>,
    timing: ServerTimingConfig,
    shutdown: CancellationToken,
    transport_kind: AccessTransport,
    routed_ctx: RoutedSessionContext,
) {
    run_session_loop_inner(
        in_rx,
        sender,
        hard_close,
        writer_task,
        reader_task,
        state,
        timing,
        shutdown,
        transport_kind,
        Some(routed_ctx),
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn run_session_loop_inner(
    mut in_rx: mpsc::UnboundedReceiver<SessionInbound>,
    sender: OutboundSender,
    hard_close: CancellationToken,
    writer_task: tokio::task::JoinHandle<()>,
    reader_task: tokio::task::JoinHandle<()>,
    state: Arc<SharedDaemonState>,
    timing: ServerTimingConfig,
    shutdown: CancellationToken,
    transport_kind: AccessTransport,
    routed_ctx: Option<RoutedSessionContext>,
) {
    let source_id = SourceId::new(NEXT_SOURCE_ID.fetch_add(1, Ordering::Relaxed));

    let lease = Arc::new(SocketLease::new(timing.lease_duration));
    let lease_expired = CancellationToken::new();
    let lease_task = {
        let lease = Arc::clone(&lease);
        let expired = lease_expired.clone();
        let stop = hard_close.clone();
        let interval_dur = timing.lease_check_interval.max(Duration::from_millis(5));
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval_dur);
            ticker.tick().await; // skip immediate first tick
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = ticker.tick() => {
                        if lease.is_expired(Instant::now()) {
                            expired.cancel();
                            break;
                        }
                    }
                }
            }
        })
    };

    let authz_service = AuthorizationService::new();
    let mut caps_binding = SessionCapsBinding::new();
    let mut handshake = HandshakeState::AwaitingHello;
    let mut file_transfer_session = Some(FileTransferSession::new(
        state.file_transfer.max_upload_bytes(),
    ));
    let mut frame_transport = Some(
        FrameTransport::new(
            FrameTransportConfig {
                max_message_bytes: timing.max_message_bytes,
                ..FrameTransportConfig::default()
            },
            Some(Box::new(DeflateRawCodec)),
        )
        .expect("default FrameTransport config is valid"),
    );

    let hello_deadline = tokio::time::sleep(timing.hello_timeout);
    tokio::pin!(hello_deadline);

    let mut close_code: Option<(u16, String)> = None;
    let mut active_session_token: Option<ActiveSessionToken> = None;
    let mut revocation_rx = state.revocation.subscribe();
    let mut event_forwarder: Option<tokio::task::JoinHandle<()>> = None;
    let mut terminal_event_forwarder: Option<tokio::task::JoinHandle<()>> = None;
    let mut script_event_forwarder: Option<tokio::task::JoinHandle<()>> = None;
    let mut terminal_ws_state: Option<Arc<TerminalWsState>> = None;
    let mut link_endpoint: Option<Arc<HostLinkEndpoint>> = None;

    loop {
        let eviction_token = active_session_token.as_ref().map(|t| t.cancel.clone());
        let is_admitted = matches!(handshake, HandshakeState::Admitted { .. });

        let next_item = tokio::select! {
            biased;
            _ = hard_close.cancelled() => {
                // Immediate hard disconnect (e.g. outbound 64 MiB HWM overflow).
                break;
            }
            _ = shutdown.cancelled() => {
                close_code = Some((
                    DaemonCloseCode::ServerShutdown.code(),
                    DaemonCloseCode::ServerShutdown.reason().to_owned(),
                ));
                break;
            }
            _ = lease_expired.cancelled() => {
                close_code = Some((
                    DaemonCloseCode::PolicyViolation.code(),
                    "Keepalive lease expired".to_owned(),
                ));
                break;
            }
            _ = async {
                match eviction_token {
                    Some(tok) => tok.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                close_code = Some((
                    DaemonCloseCode::DaemonAuthFailed.code(),
                    "Session evicted".to_owned(),
                ));
                break;
            }
            rev_evt = revocation_rx.recv(), if active_session_token.is_some() || routed_ctx.is_some() => {
                if let Ok(evt) = rev_evt {
                    let matched_self = active_session_token.as_ref().is_some_and(|tok| {
                        evt.matches(
                            &tok.account_id,
                            &tok.public_session_id,
                            tok.credential_id(),
                            tok.is_password_only(),
                            tok.is_unprotected_relay(),
                        )
                    });
                    let matched_parent = routed_ctx.as_ref().is_some_and(|rctx| {
                        evt.matches(
                            &rctx.parent_principal_id,
                            &rctx.parent_session_id,
                            rctx.parent_credential_id.as_deref(),
                            false,
                            false,
                        )
                    });
                    if matched_self || matched_parent {
                        close_code = Some((
                            DaemonCloseCode::DaemonAuthFailed.code(),
                            evt.reason().to_owned(),
                        ));
                        break;
                    }
                }
                continue;
            }
            _ = &mut hello_deadline, if !is_admitted => {
                close_code = Some((
                    DaemonCloseCode::HelloTimeout.code(),
                    DaemonCloseCode::HelloTimeout.reason().to_owned(),
                ));
                break;
            }
            item = in_rx.recv() => item,
        };

        let Some(item) = next_item else {
            break;
        };

        match item {
            SessionInbound::PeerClosed => {
                // Drain/flush any already-queued inbound frames in strict FIFO order before closing.
                while let Ok(SessionInbound::Frame(queued)) = in_rx.try_recv() {
                    if process_single_frame(
                        queued,
                        source_id,
                        &state,
                        &authz_service,
                        &sender,
                        &lease,
                        &mut frame_transport,
                        timing.async_codec_offload_threshold,
                        &mut caps_binding,
                        &mut handshake,
                        &mut file_transfer_session,
                        &mut active_session_token,
                        &mut event_forwarder,
                        &mut terminal_event_forwarder,
                        &mut script_event_forwarder,
                        &mut terminal_ws_state,
                        &mut link_endpoint,
                        routed_ctx.as_ref(),
                        &timing,
                        &shutdown,
                        transport_kind,
                    )
                    .await
                    .is_err()
                    {
                        break;
                    }
                }
                break;
            }
            SessionInbound::Frame(raw_frame) => {
                match process_single_frame(
                    raw_frame,
                    source_id,
                    &state,
                    &authz_service,
                    &sender,
                    &lease,
                    &mut frame_transport,
                    timing.async_codec_offload_threshold,
                    &mut caps_binding,
                    &mut handshake,
                    &mut file_transfer_session,
                    &mut active_session_token,
                    &mut event_forwarder,
                    &mut terminal_event_forwarder,
                    &mut script_event_forwarder,
                    &mut terminal_ws_state,
                    &mut link_endpoint,
                    routed_ctx.as_ref(),
                    &timing,
                    &shutdown,
                    transport_kind,
                )
                .await
                {
                    Ok(()) => {}
                    Err(FrameOutcome::Close(code, reason)) => {
                        close_code = Some((code, reason));
                        break;
                    }
                }
            }
        }
    }

    // Cleanup session ownership and active session registration.
    if let Some(fwd) = event_forwarder {
        fwd.abort();
    }
    if let Some(tfwd) = terminal_event_forwarder {
        tfwd.abort();
    }
    if let Some(sfwd) = script_event_forwarder {
        sfwd.abort();
    }
    if let Some(ep) = link_endpoint {
        ep.close_all();
    }
    state.connected_hosts.detach_caller_source(source_id);
    state.terminals.detach_source(source_id.get());
    state.speech.voice.detach_source(source_id);
    state.speech.dictation.cleanup_owner(source_id);
    state.plugins.auth_sources().detach_source(source_id);
    state.plugins.rpc().detach_source(source_id);
    state.notifications.detach_client(source_id);
    state.delivery.detach(source_id);
    if let Some(tok) = active_session_token {
        let account_id = state
            .active_sessions
            .session_account_id(&tok.public_session_id);
        state.active_sessions.unregister(tok.session_id);
        state.plugins.hooks().emit_fire_and_forget(
            PluginHookName::AccessSessionCloseAfter,
            json!({
                "sessionId": tok.public_session_id,
                "accountId": account_id,
                "closeCode": close_code.as_ref().map(|(c, _)| *c),
                "closeReason": close_code.as_ref().map(|(_, r)| r.as_str()),
            }),
        );
    }

    if let Some((code, reason)) = close_code {
        sender.send_close(code, reason);
        drop(sender);
        let _ = tokio::time::timeout(Duration::from_millis(500), writer_task).await;
    } else {
        hard_close.cancel();
        let _ = writer_task.await;
    }

    hard_close.cancel();
    reader_task.abort();
    lease_task.abort();
}

enum FrameOutcome {
    Close(u16, String),
}

#[allow(clippy::too_many_arguments)]
async fn process_single_frame(
    raw_frame: TransportFrame,
    source_id: SourceId,
    state: &Arc<SharedDaemonState>,
    authz_service: &AuthorizationService,
    sender: &OutboundSender,
    lease: &SocketLease,
    frame_transport: &mut Option<FrameTransport>,
    offload_threshold: usize,
    caps_binding: &mut SessionCapsBinding,
    handshake: &mut HandshakeState,
    file_transfer_session: &mut Option<FileTransferSession>,
    active_session_token: &mut Option<ActiveSessionToken>,
    event_forwarder: &mut Option<tokio::task::JoinHandle<()>>,
    terminal_event_forwarder: &mut Option<tokio::task::JoinHandle<()>>,
    script_event_forwarder: &mut Option<tokio::task::JoinHandle<()>>,
    terminal_ws_state: &mut Option<Arc<TerminalWsState>>,
    link_endpoint: &mut Option<Arc<HostLinkEndpoint>>,
    routed_ctx: Option<&RoutedSessionContext>,
    timing: &ServerTimingConfig,
    shutdown: &CancellationToken,
    transport_kind: AccessTransport,
) -> Result<(), FrameOutcome> {
    // Any inbound frame renews an already-claimed physical lease (does not claim unclaimed lease).
    lease.renew_if_claimed();

    let is_ft_envelope = matches!(
        &raw_frame,
        TransportFrame::Binary(bytes) if bytes.first() == Some(&FRAME_TRANSPORT_OPCODE)
    );

    let logical_frame = if is_ft_envelope {
        let should_offload = raw_frame.byte_len() > offload_threshold;
        let mut ft = frame_transport
            .take()
            .expect("frame_transport present during FIFO decode");
        let decode_res = if should_offload {
            let (ft_back, res) = tokio::task::spawn_blocking(move || {
                let out = ft.decode_inbound(raw_frame);
                (ft, out)
            })
            .await
            .map_err(|_| {
                FrameOutcome::Close(
                    DaemonCloseCode::InternalError.code(),
                    "Frame codec task failed".to_owned(),
                )
            })?;
            *frame_transport = Some(ft_back);
            res
        } else {
            let out = ft.decode_inbound(raw_frame);
            *frame_transport = Some(ft);
            out
        };
        match decode_res {
            Ok(Some(complete)) => complete,
            Ok(None) => return Ok(()), // Wait for remaining fragments in strict FIFO order.
            Err(err) => {
                return Err(FrameOutcome::Close(
                    DaemonCloseCode::ProtocolError.code(),
                    format!("FrameTransport error: {err}"),
                ));
            }
        }
    } else {
        raw_frame
    };

    match logical_frame {
        TransportFrame::Text(text) => {
            handle_text_envelope(
                &text,
                source_id,
                state,
                authz_service,
                sender,
                lease,
                caps_binding,
                handshake,
                active_session_token,
                event_forwarder,
                terminal_event_forwarder,
                script_event_forwarder,
                terminal_ws_state,
                link_endpoint,
                routed_ctx,
                timing,
                shutdown,
                transport_kind,
            )
            .await
        }
        TransportFrame::Binary(bin) => {
            let authz = match handshake {
                HandshakeState::Admitted { authz, .. } => authz,
                _ => {
                    return Err(FrameOutcome::Close(
                        DaemonCloseCode::InvalidHello.code(),
                        "Binary frame received before hello".to_owned(),
                    ));
                }
            };
            if let Some(&first) = bin.first() {
                if first == HOST_ROUTE_OPCODE {
                    if let Some(ep) = link_endpoint.as_ref()
                        && ep.feed_binary(bin.clone())
                    {
                        return Ok(());
                    }
                    let _ = state.connected_hosts.forward_caller_binary(source_id, bin);
                } else if TerminalStreamOpcode::from_byte(first).is_some() {
                    if let Some(tws) = terminal_ws_state.as_ref() {
                        handle_binary_terminal_frame(bin, authz, authz_service, tws, state, sender);
                    }
                } else if FileTransferOpcode::from_byte(first).is_some() {
                    handle_binary_file_transfer(
                        bin,
                        authz,
                        authz_service,
                        state,
                        sender,
                        file_transfer_session,
                    )
                    .await;
                } else if (PLUGIN_OPCODE_RESERVED_START..=PLUGIN_OPCODE_RESERVED_END)
                    .contains(&first)
                {
                    crate::ws_plugin_rpc::handle_binary_plugin_frame(
                        bin,
                        source_id,
                        authz,
                        authz_service,
                        Arc::clone(state),
                        sender.clone(),
                    );
                }
            }
            Ok(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_text_envelope(
    text: &str,
    source_id: SourceId,
    state: &Arc<SharedDaemonState>,
    authz_service: &AuthorizationService,
    sender: &OutboundSender,
    lease: &SocketLease,
    caps_binding: &mut SessionCapsBinding,
    handshake: &mut HandshakeState,
    active_session_token: &mut Option<ActiveSessionToken>,
    event_forwarder: &mut Option<tokio::task::JoinHandle<()>>,
    terminal_event_forwarder: &mut Option<tokio::task::JoinHandle<()>>,
    script_event_forwarder: &mut Option<tokio::task::JoinHandle<()>>,
    terminal_ws_state: &mut Option<Arc<TerminalWsState>>,
    link_endpoint: &mut Option<Arc<HostLinkEndpoint>>,
    routed_ctx: Option<&RoutedSessionContext>,
    timing: &ServerTimingConfig,
    shutdown: &CancellationToken,
    transport_kind: AccessTransport,
) -> Result<(), FrameOutcome> {
    let envelope = decode_inbound_envelope(text).map_err(|err| {
        FrameOutcome::Close(
            DaemonCloseCode::ProtocolError.code(),
            format!("Invalid envelope: {err}"),
        )
    })?;

    match envelope {
        WsInboundEnvelope::Ping => {
            // Top-level payloadless ping claims and renews the physical keepalive lease.
            lease.claim_and_renew();
            let _ = sender.send_json(&WsOutboundEnvelope::Pong);
            Ok(())
        }
        WsInboundEnvelope::RecordingState(_) => Ok(()),
        WsInboundEnvelope::TunnelHello(_) => Err(FrameOutcome::Close(
            DaemonCloseCode::PolicyViolation.code(),
            "Tunnel handshake not supported on /ws".to_owned(),
        )),
        WsInboundEnvelope::Hello(hello) => {
            if !matches!(handshake, HandshakeState::AwaitingHello) {
                return Err(FrameOutcome::Close(
                    DaemonCloseCode::ProtocolError.code(),
                    "Duplicate hello / renegotiation forbidden".to_owned(),
                ));
            }

            let server_features = default_server_features();
            let client_caps = hello
                .capabilities
                .clone()
                .unwrap_or_else(ClientCapabilities::default);
            let locality = if routed_ctx.is_some() || transport_kind == AccessTransport::Relay {
                TransportLocality::Remote
            } else {
                TransportLocality::Local
            };
            let caps = NegotiatedSessionCaps::negotiate(
                SourceSocketId(source_id.get()),
                locality,
                &client_caps,
                &server_features,
                &[FRAME_CODEC_DEFLATE_RAW],
                None,
            );
            caps_binding.bind_once(caps.clone()).map_err(|_| {
                FrameOutcome::Close(
                    DaemonCloseCode::ProtocolError.code(),
                    "Capabilities already negotiated".to_owned(),
                )
            })?;

            // Validate protocol version first.
            if hello.protocol_version != WS_PROTOCOL_VERSION as i64 {
                let spec = HelloRejectionSpec {
                    reason: "incompatible_protocol".to_owned(),
                    accepts: Vec::new(),
                    message: Some(format!(
                        "Expected protocol version {WS_PROTOCOL_VERSION}, got {}",
                        hello.protocol_version
                    )),
                    action: None,
                };
                if let Some(frame) = format_hello_rejected_frame(
                    caps.hello_rejection_mode(),
                    hello.auth.is_some(),
                    &spec,
                ) {
                    let _ = sender.send_json(&WsOutboundEnvelope::HelloRejected(frame));
                }
                return Err(FrameOutcome::Close(
                    DaemonCloseCode::IncompatibleProtocol.code(),
                    DaemonCloseCode::IncompatibleProtocol.reason().to_owned(),
                ));
            }

            // Routed virtual host sessions already authenticated on their parent physical link:
            // admit strictly under `parent_permissions ∩ hello.session_permissions` and preserve
            // `route:<principal>:<serverId>:<producer>` provenance.
            if let Some(rctx) = routed_ctx {
                if crate::access::is_reserved_plugin_principal(&rctx.parent_principal_id)
                    || crate::access::is_reserved_plugin_principal(&hello.client_id)
                {
                    return Err(FrameOutcome::Close(
                        DaemonCloseCode::DaemonAuthFailed.code(),
                        "Reserved 'plugin:<id>' identity cannot connect as a routed session"
                            .to_owned(),
                    ));
                }
                let effective_perms = match hello.session_permissions.as_deref() {
                    Some(requested) => intersect_permissions(&rctx.parent_permissions, requested),
                    None => rctx.parent_permissions.clone(),
                };
                let routed_source =
                    compute_routed_source_id(rctx, hello.producer.as_ref(), &hello.client_id);
                let routed_kind = match rctx.parent_credential_id.clone() {
                    Some(credential_id) => {
                        crate::access::AdmissionSessionKind::DeviceCredential { credential_id }
                    }
                    None => crate::access::AdmissionSessionKind::LocalOwnerIpc,
                };
                let admission = SessionAdmission {
                    account_id: rctx.parent_principal_id.clone(),
                    account_label: format!("routed:{}", rctx.parent_principal_id),
                    permissions: effective_perms,
                    kind: routed_kind,
                };
                state
                    .delivery
                    .attach(source_id, caps.subscription_ownership())
                    .map_err(|err| {
                        FrameOutcome::Close(DaemonCloseCode::ProtocolError.code(), err.to_string())
                    })?;
                let token = state.active_sessions.register_routed_session(
                    admission.account_id.clone(),
                    admission.kind.clone(),
                    transport_kind,
                );
                *active_session_token = Some(token.clone());
                let caller = AccessCallerContext {
                    account_id: admission.account_id.clone(),
                    account_label: admission.account_label.clone(),
                    session_id: token.public_session_id.clone(),
                    credential_id: rctx.parent_credential_id.clone(),
                    is_hub_session: false,
                };
                let authz = SessionAuthorization::from_permissions(admission.permissions.clone());
                send_server_info(
                    sender,
                    ServerInfoParams {
                        server_id: state.access.server_id(),
                        session_id: &token.public_session_id,
                        admission: &admission,
                        caps: &caps,
                        voice_caps: state.speech.capabilities(),
                        desktop_managed: state.is_desktop_managed(),
                        password_configured: state.access.has_host_password(),
                        current_credential_id: token.credential_id(),
                    },
                );
                let tws = Arc::new(TerminalWsState::new(source_id, caps.terminal_replay_mode()));
                *terminal_ws_state = Some(tws);
                *handshake = HandshakeState::Admitted {
                    caps,
                    authz,
                    caller: Box::new(caller),
                    routed_source_id: Some(routed_source),
                };
                return Ok(());
            }

            // All network & relay connections (including 127.0.0.1) carrying a device key
            // MUST complete the Ed25519 challenge before running the 5-step admission check.
            let has_plugin_auth = matches!(hello.auth, Some(WsHelloAuth::Plugin { .. }));
            if let Some(device) = hello.device.clone()
                && !has_plugin_auth
            {
                let challenge = state.access.create_challenge().map_err(|_| {
                    FrameOutcome::Close(
                        DaemonCloseCode::InternalError.code(),
                        DaemonCloseCode::InternalError.reason().to_owned(),
                    )
                })?;
                let nonce = challenge.nonce.clone();
                let _ = sender.send_json(&WsOutboundEnvelope::HelloChallenge(challenge));
                *handshake = HandshakeState::AwaitingProof(Box::new(PendingChallenge {
                    hello: *hello,
                    nonce,
                    device,
                    caps,
                }));
                return Ok(());
            }

            finalize_admission(
                source_id,
                state,
                sender,
                &hello,
                None,
                caps,
                transport_kind,
                handshake,
                active_session_token,
                event_forwarder,
                terminal_event_forwarder,
                script_event_forwarder,
                terminal_ws_state,
            )
            .await
        }
        WsInboundEnvelope::HelloProof(proof) => {
            let pending = match std::mem::replace(handshake, HandshakeState::AwaitingHello) {
                HandshakeState::AwaitingProof(p) => p,
                other => {
                    *handshake = other;
                    return Err(FrameOutcome::Close(
                        DaemonCloseCode::InvalidHello.code(),
                        "Unexpected hello.proof frame".to_owned(),
                    ));
                }
            };
            if let Err(err) = state.access.verify_challenge_proof(
                &pending.nonce,
                &pending.device.public_key_b64,
                &proof.signature_b64,
            ) {
                return Err(FrameOutcome::Close(
                    DaemonCloseCode::DaemonAuthFailed.code(),
                    format!("Device proof verification failed: {err}"),
                ));
            }
            finalize_admission(
                source_id,
                state,
                sender,
                &pending.hello,
                Some(&pending.device),
                pending.caps,
                transport_kind,
                handshake,
                active_session_token,
                event_forwarder,
                terminal_event_forwarder,
                script_event_forwarder,
                terminal_ws_state,
            )
            .await
        }
        WsInboundEnvelope::Session { message } => {
            let (ownership, authz, caller, routed_source_id) = match handshake {
                HandshakeState::Admitted {
                    caps,
                    authz,
                    caller,
                    routed_source_id,
                } => (
                    caps.subscription_ownership(),
                    authz,
                    &**caller,
                    routed_source_id.as_deref(),
                ),
                _ => {
                    return Err(FrameOutcome::Close(
                        DaemonCloseCode::InvalidHello.code(),
                        "Session message received before admission".to_owned(),
                    ));
                }
            };
            let session_cancel = active_session_token
                .as_ref()
                .map(|t| t.cancel.clone())
                .unwrap_or_default();
            handle_session_message(
                source_id,
                ownership,
                authz,
                caller,
                routed_source_id,
                routed_ctx.is_some(),
                transport_kind,
                active_session_token.as_ref(),
                &session_cancel,
                authz_service,
                state,
                sender,
                terminal_ws_state.as_ref(),
                link_endpoint,
                *timing,
                shutdown,
                &message,
            )
            .await;
            Ok(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn finalize_admission(
    source_id: SourceId,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
    hello: &WsHelloMessage,
    proven_device: Option<&WsHelloDevice>,
    caps: NegotiatedSessionCaps,
    transport_kind: AccessTransport,
    handshake: &mut HandshakeState,
    active_session_token: &mut Option<ActiveSessionToken>,
    event_forwarder: &mut Option<tokio::task::JoinHandle<()>>,
    terminal_event_forwarder: &mut Option<tokio::task::JoinHandle<()>>,
    script_event_forwarder: &mut Option<tokio::task::JoinHandle<()>>,
    terminal_ws_state: &mut Option<Arc<TerminalWsState>>,
) -> Result<(), FrameOutcome> {
    match state
        .access
        .admit_network_hello(hello, transport_kind, proven_device)
        .await
    {
        AdmissionDecision::Throttled => Err(FrameOutcome::Close(
            DaemonCloseCode::TryAgainLater.code(),
            "Too many password attempts".to_owned(),
        )),
        AdmissionDecision::Rejected(spec) => {
            if let Some(frame) = format_hello_rejected_frame(
                caps.hello_rejection_mode(),
                hello.auth.is_some(),
                &spec,
            ) {
                let _ = sender.send_json(&WsOutboundEnvelope::HelloRejected(frame));
            }
            let close_code = if spec.reason == "incompatible_protocol" {
                DaemonCloseCode::IncompatibleProtocol.code()
            } else {
                DaemonCloseCode::DaemonAuthFailed.code()
            };
            Err(FrameOutcome::Close(
                close_code,
                close_reason_for_hello_rejection(&spec.reason).to_owned(),
            ))
        }
        AdmissionDecision::Admitted(admission) => {
            state
                .delivery
                .attach(source_id, caps.subscription_ownership())
                .map_err(|err| {
                    FrameOutcome::Close(DaemonCloseCode::ProtocolError.code(), err.to_string())
                })?;

            let token = state.active_sessions.register_session(
                admission.account_id.clone(),
                admission.kind.clone(),
                transport_kind,
            );
            let client_meta = crate::access::SessionClientMetadata {
                client_id: hello.client_id.clone(),
                client_type: match hello.client_type {
                    lyrel_protocol::envelope::WsClientType::Mobile => "mobile",
                    lyrel_protocol::envelope::WsClientType::Browser => "browser",
                    lyrel_protocol::envelope::WsClientType::Cli => "cli",
                    lyrel_protocol::envelope::WsClientType::Mcp => "mcp",
                    lyrel_protocol::envelope::WsClientType::Hub => "hub",
                }
                .to_owned(),
                name: hello.client_info.as_ref().and_then(|i| i.name.clone()),
                platform: hello
                    .client_info
                    .as_ref()
                    .and_then(|i| i.platform)
                    .map(|p| {
                        match p {
                            lyrel_protocol::envelope::HelloClientPlatform::Macos => "macos",
                            lyrel_protocol::envelope::HelloClientPlatform::Linux => "linux",
                            lyrel_protocol::envelope::HelloClientPlatform::Windows => "windows",
                            lyrel_protocol::envelope::HelloClientPlatform::Ios => "ios",
                            lyrel_protocol::envelope::HelloClientPlatform::Android => "android",
                            lyrel_protocol::envelope::HelloClientPlatform::Web => "web",
                            lyrel_protocol::envelope::HelloClientPlatform::Unknown => "unknown",
                        }
                        .to_owned()
                    }),
                app_kind: hello.client_info.as_ref().and_then(|i| i.app_kind.clone()),
                app_version: None,
                os_name: hello.client_info.as_ref().and_then(|i| i.os_name.clone()),
                device_model: hello
                    .client_info
                    .as_ref()
                    .and_then(|i| i.device_model.clone()),
                browser_name: hello
                    .client_info
                    .as_ref()
                    .and_then(|i| i.browser_name.clone()),
                remote_ip: None,
                transport: match transport_kind {
                    AccessTransport::Relay => "relay",
                    AccessTransport::Direct => "direct",
                }
                .to_owned(),
                auth_method: Some(
                    match &admission.kind {
                        crate::access::AdmissionSessionKind::OpenMode => "open",
                        crate::access::AdmissionSessionKind::PasswordOnly => "password",
                        crate::access::AdmissionSessionKind::DeviceCredential { .. } => "device",
                        crate::access::AdmissionSessionKind::Plugin { .. } => "plugin",
                        crate::access::AdmissionSessionKind::LocalOwnerIpc => "local",
                    }
                    .to_owned(),
                ),
                connected_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                permissions: admission.permissions.clone(),
                internal: matches!(
                    hello.client_type,
                    lyrel_protocol::envelope::WsClientType::Hub
                ),
                via_session_id: None,
            };
            state
                .active_sessions
                .set_client_metadata(token.session_id, client_meta);
            *active_session_token = Some(token.clone());
            let caller = AccessCallerContext {
                account_id: admission.account_id.clone(),
                account_label: admission.account_label.clone(),
                session_id: token.public_session_id.clone(),
                credential_id: token.credential_id().map(ToOwned::to_owned),
                is_hub_session: crate::hub_controller::is_hub_principal(&admission.account_id),
            };
            let authz = SessionAuthorization::from_permissions(admission.permissions.clone());
            send_server_info(
                sender,
                ServerInfoParams {
                    server_id: state.access.server_id(),
                    session_id: &token.public_session_id,
                    admission: &admission,
                    caps: &caps,
                    voice_caps: state.speech.capabilities(),
                    desktop_managed: state.is_desktop_managed(),
                    password_configured: state.access.has_host_password(),
                    current_credential_id: token.credential_id(),
                },
            );

            // Spawn live agent event forwarder only for sessions holding workspace read access.
            if event_forwarder.is_none()
                && (authz.allows_permission_for(
                    lyrel_protocol::envelope::DaemonPermission::WorkspaceRead,
                    &crate::authorization::ResourceTarget::Global,
                ) || authz.allows_permission_for(
                    lyrel_protocol::envelope::DaemonPermission::HubExecute,
                    &crate::authorization::ResourceTarget::Global,
                ))
            {
                *event_forwarder = Some(spawn_agent_event_forwarder(
                    Arc::clone(state),
                    sender.clone(),
                    token.cancel.clone(),
                ));
            }
            let tws = Arc::new(TerminalWsState::new(source_id, caps.terminal_replay_mode()));
            if terminal_event_forwarder.is_none()
                && authz.allows_permission_for(
                    lyrel_protocol::envelope::DaemonPermission::WorkspaceRead,
                    &crate::authorization::ResourceTarget::Global,
                )
            {
                *terminal_event_forwarder = Some(spawn_terminal_event_forwarder(
                    Arc::clone(state),
                    Arc::clone(&tws),
                    sender.clone(),
                    token.cancel.clone(),
                ));
            }
            if script_event_forwarder.is_none()
                && authz.allows_permission_for(
                    lyrel_protocol::envelope::DaemonPermission::WorkspaceRead,
                    &crate::authorization::ResourceTarget::Global,
                )
            {
                *script_event_forwarder = Some(spawn_script_status_forwarder(
                    Arc::clone(state),
                    sender.clone(),
                    token.cancel.clone(),
                ));
                drop(spawn_checkout_status_forwarder(
                    Arc::clone(state),
                    sender.clone(),
                    token.cancel.clone(),
                ));
            }
            if authz.allows_permission_for(
                lyrel_protocol::envelope::DaemonPermission::WorkspaceRead,
                &crate::authorization::ResourceTarget::Global,
            ) || authz.allows_permission_for(
                lyrel_protocol::envelope::DaemonPermission::HubExecute,
                &crate::authorization::ResourceTarget::Global,
            ) {
                drop(spawn_workspace_update_forwarder(
                    Arc::clone(state),
                    sender.clone(),
                    token.cancel.clone(),
                ));
            }
            if authz.allows_permission_for(
                lyrel_protocol::envelope::DaemonPermission::WorkspaceRead,
                &crate::authorization::ResourceTarget::Global,
            ) || authz.allows_permission_for(
                lyrel_protocol::envelope::DaemonPermission::DaemonRead,
                &crate::authorization::ResourceTarget::Global,
            ) || authz.allows_permission_for(
                lyrel_protocol::envelope::DaemonPermission::AutomationManage,
                &crate::authorization::ResourceTarget::Global,
            ) {
                drop(spawn_workflow_event_forwarder(
                    Arc::clone(state),
                    sender.clone(),
                    token.cancel.clone(),
                ));
            }
            let can_receive_notifications = AuthorizationService::new()
                .check_outbound(
                    &authz,
                    crate::authorization::OutboundOperation::PluginNotification,
                )
                .is_ok();
            state.notifications.attach_client(
                source_id,
                token.public_session_id.clone(),
                admission.account_id.clone(),
                sender.clone(),
                can_receive_notifications,
            );
            if can_receive_notifications {
                drop(spawn_plugin_notification_forwarder(
                    Arc::clone(state),
                    sender.clone(),
                    token.cancel.clone(),
                ));
            }
            *terminal_ws_state = Some(tws);

            *handshake = HandshakeState::Admitted {
                caps,
                authz,
                caller: Box::new(caller),
                routed_source_id: None,
            };
            Ok(())
        }
    }
}

struct ServerInfoParams<'a> {
    server_id: &'a str,
    session_id: &'a str,
    admission: &'a SessionAdmission,
    caps: &'a NegotiatedSessionCaps,
    voice_caps: VoiceCapabilities,
    desktop_managed: bool,
    password_configured: bool,
    current_credential_id: Option<&'a str>,
}

fn send_server_info(sender: &OutboundSender, params: ServerInfoParams<'_>) {
    let mut extra = serde_json::Map::new();
    extra.insert("serverId".to_owned(), json!(params.server_id));
    extra.insert("sessionId".to_owned(), json!(params.session_id));
    extra.insert("version".to_owned(), json!(env!("CARGO_PKG_VERSION")));
    extra.insert("desktopManaged".to_owned(), json!(params.desktop_managed));
    extra.insert(
        "passwordConfigured".to_owned(),
        json!(params.password_configured),
    );
    extra.insert("passwordManagedByEnv".to_owned(), json!(false));
    if let Some(cid) = params.current_credential_id {
        extra.insert("currentCredentialId".to_owned(), json!(cid));
    }
    extra.insert("accountId".to_owned(), json!(params.admission.account_id));
    extra.insert(
        "accountLabel".to_owned(),
        json!(params.admission.account_label),
    );
    extra.insert("permissions".to_owned(), json!(params.admission.permissions));
    extra.insert(
        "subscriptionOwnership".to_owned(),
        json!(match params.caps.subscription_ownership() {
            SubscriptionOwnership::Modern => "modern",
            SubscriptionOwnership::Legacy => "legacy",
        }),
    );
    extra.insert(
        "features".to_owned(),
        serde_json::to_value(default_server_features()).unwrap_or_default(),
    );
    let server_caps = ServerCapabilities {
        voice: Some(params.voice_caps),
        ..ServerCapabilities::default()
    };
    extra.insert(
        "capabilities".to_owned(),
        serde_json::to_value(server_caps).unwrap_or_default(),
    );

    let msg = DaemonOutbound::Status {
        payload: StatusPayload {
            status: "server_info".to_owned(),
            extra,
        },
    };
    send_session_outbound(sender, &msg);
}

#[allow(clippy::too_many_arguments)]
async fn handle_session_message(
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    authz: &SessionAuthorization,
    caller: &AccessCallerContext,
    routed_source_id: Option<&str>,
    is_routed: bool,
    transport_kind: AccessTransport,
    session_token: Option<&ActiveSessionToken>,
    session_cancel: &CancellationToken,
    authz_service: &AuthorizationService,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
    terminal_ws_state: Option<&Arc<TerminalWsState>>,
    link_endpoint: &mut Option<Arc<HostLinkEndpoint>>,
    timing: ServerTimingConfig,
    shutdown: &CancellationToken,
    raw_msg: &serde_json::value::RawValue,
) {
    let server_received_at = now_epoch_ms();
    let parsed_json: serde_json::Value = match serde_json::from_str(raw_msg.get()) {
        Ok(v) => v,
        Err(err) => {
            send_rpc_error(sender, "", None, "invalid_message", &err.to_string());
            return;
        }
    };
    if let Some(tag) = parsed_json.get("type").and_then(Value::as_str)
        && matches!(
            tag,
            "lyrel.fs.directory.subscribe.request"
                | "fs.file.subscribe.request"
                | "diff.subscribe.request"
                | "subscribe_checkout_diff_request"
                | "create_terminal_request"
        )
    {
        let req_ws_id = parsed_json.get("workspaceId").and_then(Value::as_str);
        let req_cwd = parsed_json.get("cwd").and_then(Value::as_str);
        if is_archiving_blocked(req_ws_id, req_cwd) {
            let req_id = parsed_json
                .get("requestId")
                .and_then(Value::as_str)
                .unwrap_or("");
            send_rpc_error(
                sender,
                req_id,
                Some(tag),
                "workspace_archiving",
                "Workspace is being archived",
            );
            return;
        }
    }
    if try_handle_lyrel_heartbeat_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_queue_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_provider_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_provider_instance_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_terminal_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_checkout_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_relay_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_triggers_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_workflow_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_script_output_extension(&parsed_json, authz, state, sender) {
        return;
    }
    if try_handle_lyrel_mcp_tool_call_extension(&parsed_json, authz, caller, state, sender) {
        return;
    }
    let request_id = parsed_json
        .get("requestId")
        .and_then(|v| v.as_str())
        .map(ToOwned::to_owned);
    let client_subscription_id = parsed_json
        .get("subscriptionId")
        .and_then(|v| v.as_str())
        .map(ToOwned::to_owned);
    if try_handle_lyrel_directory_watch_extension(
        &parsed_json,
        source_id,
        ownership,
        client_subscription_id.as_deref(),
        authz,
        state,
        sender,
    ) {
        return;
    }

    let decoded = match decode_session_inbound_raw(raw_msg) {
        Ok(msg) => msg,
        Err(err) => {
            send_rpc_error(
                sender,
                request_id.as_deref().unwrap_or(""),
                None,
                "invalid_message",
                &err.to_string(),
            );
            return;
        }
    };

    // Enforce centralized AuthorizationService strictly on the parsed domain enum.
    let op = InboundOperation::from(&decoded);
    if let Err(err) = authz_service.check_inbound(authz, op) {
        send_rpc_error(
            sender,
            request_id.as_deref().unwrap_or(""),
            Some(decoded.wire_type()),
            err.code,
            &err.to_string(),
        );
        return;
    }

    match decoded {
        SessionInboundMessage::Daemon(inner) => match *inner {
            DaemonInbound::Ping(SessionPingMessage {
                request_id,
                client_sent_at,
            }) => {
                let server_sent_at = now_epoch_ms();
                let pong = DaemonOutbound::Pong(SessionPongMessage {
                    payload: SessionPongPayload {
                        request_id,
                        client_sent_at,
                        server_received_at,
                        server_sent_at,
                    },
                });
                send_session_outbound(sender, &pong);
            }
            DaemonInbound::SubscriptionReleaseRequest(req) => {
                let released = state
                    .delivery
                    .release_subscription(source_id, &req.subscription_id)
                    || state
                        .plugins
                        .rpc()
                        .unsubscribe(source_id, &req.subscription_id);
                let resp = DaemonOutbound::SubscriptionReleaseResponse {
                    payload: json!({
                        "requestId": req.request_id,
                        "released": released,
                    }),
                };
                send_session_outbound(sender, &resp);
            }
            DaemonInbound::SessionEventsSetSubscriptionRequest(req) => {
                if ownership == SubscriptionOwnership::Modern && client_subscription_id.is_some() {
                    send_rpc_error(
                        sender,
                        &req.request_id,
                        Some("session.events.set_subscription.request"),
                        "invalid_subscription_id",
                        "Subscription IDs are assigned by the host in Modern mode",
                    );
                    return;
                }
                let Ok(ctx) =
                    state
                        .delivery
                        .request_context(source_id, Some(req.request_id.clone()), None)
                else {
                    return;
                };
                let requested = if ownership == SubscriptionOwnership::Legacy {
                    client_subscription_id.as_deref()
                } else {
                    None
                };
                let want_usage_updates = req
                    .events
                    .contains(&SessionEventSubscription::StatusUsageReportChanged);
                let want_config_updates = req
                    .events
                    .contains(&SessionEventSubscription::StatusDaemonConfigChanged);
                let forward_cancel = CancellationToken::new();
                let on_release_cancel = forward_cancel.clone();
                match state.delivery.begin_subscription(
                    &ctx,
                    "session-events",
                    requested,
                    Some("session-events"),
                    Arc::new(|| true),
                    Arc::new(move || on_release_cancel.cancel()),
                ) {
                    Ok(sub) => {
                        if want_usage_updates {
                            let mut rx = state.usage.subscribe();
                            let sender_sub = sender.clone();
                            let stop = forward_cancel.clone();
                            let sub_stop = session_cancel.clone();
                            tokio::spawn(async move {
                                loop {
                                    tokio::select! {
                                        _ = stop.cancelled() => break,
                                        _ = sub_stop.cancelled() => break,
                                        res = rx.recv() => {
                                            match res {
                                                Ok(report) => {
                                                    let mut extra = serde_json::Map::new();
                                                    if let Ok(val) = serde_json::to_value(&report) {
                                                        extra.insert("report".to_owned(), val);
                                                    }
                                                    send_session_outbound(
                                                        &sender_sub,
                                                        &DaemonOutbound::Status {
                                                            payload: StatusPayload {
                                                                status: "usage_report_changed".to_owned(),
                                                                extra,
                                                            },
                                                        },
                                                    );
                                                }
                                                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                                                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                                            }
                                        }
                                    }
                                }
                            });
                        }
                        if want_config_updates {
                            let mut rx = state.daemon_config.subscribe();
                            let sender_sub = sender.clone();
                            let stop = forward_cancel;
                            let sub_stop = session_cancel.clone();
                            tokio::spawn(async move {
                                loop {
                                    tokio::select! {
                                        _ = stop.cancelled() => break,
                                        _ = sub_stop.cancelled() => break,
                                        res = rx.recv() => {
                                            match res {
                                                Ok(config) => {
                                                    let mut extra = serde_json::Map::new();
                                                    extra.insert("config".to_owned(), config);
                                                    send_session_outbound(
                                                        &sender_sub,
                                                        &DaemonOutbound::Status {
                                                            payload: StatusPayload {
                                                                status: "daemon_config_changed".to_owned(),
                                                                extra,
                                                            },
                                                        },
                                                    );
                                                }
                                                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                                                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                                            }
                                        }
                                    }
                                }
                            });
                        }
                        let resp = DaemonOutbound::SessionEventsSetSubscriptionResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "subscriptionId": sub.response_id(),
                            }),
                        };
                        send_session_outbound(sender, &resp);
                    }
                    Err(err) => {
                        send_rpc_error(
                            sender,
                            &req.request_id,
                            Some("session.events.set_subscription.request"),
                            "invalid_subscription_id",
                            &err.to_string(),
                        );
                    }
                }
            }
            DaemonInbound::DiagnosticsRequest(req) => {
                let payload =
                    crate::diagnostics::build_redacted_diagnostics(&req.request_id, state).await;
                send_session_outbound(sender, &DaemonOutbound::DiagnosticsResponse { payload });
            }
            DaemonInbound::GetDaemonConfigRequest(req) => {
                let config = state.daemon_config.get();
                let resp = DaemonOutbound::GetDaemonConfigResponse {
                    payload: json!({
                        "requestId": req.request_id,
                        "config": config,
                    }),
                };
                send_session_outbound(sender, &resp);
            }
            DaemonInbound::SetDaemonConfigRequest(req) => {
                match state.daemon_config.apply_patch(&req.config) {
                    Ok(config) => {
                        state.usage.notify_config_changed();
                        let resp = DaemonOutbound::SetDaemonConfigResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "config": config,
                            }),
                        };
                        send_session_outbound(sender, &resp);
                    }
                    Err(err) => {
                        send_rpc_error(
                            sender,
                            &req.request_id,
                            Some("set_daemon_config_request"),
                            err.code(),
                            &err.to_string(),
                        );
                    }
                }
            }
            DaemonInbound::ClientHeartbeat(hb) => {
                if let Err(err) = state.notifications.record_heartbeat(
                    source_id,
                    &hb,
                    crate::notifications::now_epoch_ms(),
                ) {
                    send_rpc_error(
                        sender,
                        "",
                        Some("client_heartbeat"),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
            DaemonInbound::RegisterPushToken(req) => {
                if let Err(err) = state.notifications.register_push_token(
                    &req.token,
                    &caller.account_id,
                    req.preferences.as_ref(),
                ) {
                    send_rpc_error(
                        sender,
                        "",
                        Some("register_push_token"),
                        err.code(),
                        &err.to_string(),
                    );
                }
            }
            DaemonInbound::PushUnregisterRequest(req) => {
                let is_admin = authz.allows_permission_for(
                    lyrel_protocol::envelope::DaemonPermission::AccessManage,
                    &crate::authorization::ResourceTarget::Global,
                ) || authz.allows_permission_for(
                    lyrel_protocol::envelope::DaemonPermission::DaemonManage,
                    &crate::authorization::ResourceTarget::Global,
                );
                match state.notifications.unregister_push_token(
                    &req.token,
                    &caller.account_id,
                    is_admin,
                ) {
                    Ok(_) => {
                        send_session_outbound(
                            sender,
                            &DaemonOutbound::PushUnregisterResponse {
                                payload: RequestIdOnly {
                                    request_id: req.request_id,
                                },
                            },
                        );
                    }
                    Err(err) => {
                        send_rpc_error(
                            sender,
                            &req.request_id,
                            Some("push.unregister.request"),
                            err.code(),
                            &err.to_string(),
                        );
                    }
                }
            }
            DaemonInbound::DaemonGetStatusRequest(req) => {
                let listen_status = if req.force_refresh == Some(true) {
                    state.listener_manager.refresh_status(None).await
                } else {
                    state.listener_manager.status(None)
                };
                let relay_status = state
                    .relay_controller()
                    .ok()
                    .map(|rc| rc.status());
                let main_listen = state
                    .listener_manager
                    .main_addr()
                    .map(|a| a.to_string());
                let payload = json!({
                    "requestId": req.request_id,
                    "serverId": state.access.server_id(),
                    "version": env!("CARGO_PKG_VERSION"),
                    "pid": state.worker_pid(),
                    "startedAt": state.started_at,
                    "listen": main_listen,
                    "desktopManaged": state.is_desktop_managed(),
                    "relay": relay_status,
                    "tailscale": listen_status.tailscale,
                    "extraListeners": listen_status.extra_listeners,
                    "passwordConfigured": state.access.has_host_password(),
                    "passwordManagedByEnv": false,
                    "providers": [],
                });
                send_session_outbound(
                    sender,
                    &DaemonOutbound::DaemonGetStatusResponse { payload },
                );
            }
            DaemonInbound::DaemonTailscaleSetRequest(req) => {
                let confirmed = req.confirmed == Some(true);
                match state
                    .listener_manager
                    .set_tailscale_enabled(req.enabled, None, confirmed)
                    .await
                {
                    Ok(res) => {
                        send_session_outbound(
                            sender,
                            &DaemonOutbound::DaemonTailscaleSetResponse {
                                payload: json!({
                                    "requestId": req.request_id,
                                    "tailscale": res.tailscale,
                                    "confirmationRequired": res.confirmation_required,
                                }),
                            },
                        );
                    }
                    Err(err) => {
                        send_rpc_error(
                            sender,
                            &req.request_id,
                            Some("daemon.tailscale.set.request"),
                            "tailscale_error",
                            &err,
                        );
                    }
                }
            }
            DaemonInbound::DaemonClientsListRequest(req) => {
                let include_internal = req.include_internal == Some(true);
                let sessions = state.active_sessions.list_sessions(include_internal);
                if req.observe != Some(true) {
                    send_session_outbound(
                        sender,
                        &DaemonOutbound::DaemonClientsListResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "sessions": sessions,
                            }),
                        },
                    );
                } else {
                    let forward_cancel = CancellationToken::new();
                    let on_release_cancel = forward_cancel.clone();
                    let Ok(ctx) = state.delivery.request_context(
                        source_id,
                        Some(req.request_id.clone()),
                        None,
                    ) else {
                        return;
                    };
                    match state.delivery.begin_subscription(
                        &ctx,
                        "daemon-clients",
                        None,
                        None,
                        Arc::new(|| true),
                        Arc::new(move || on_release_cancel.cancel()),
                    ) {
                        Ok(sub) => {
                            let sub_id = sub.response_id().to_owned();
                            let mut rx = state.active_sessions.subscribe_changes();
                            let sender_sub = sender.clone();
                            let state_sub = Arc::clone(state);
                            let sub_stop = session_cancel.clone();
                            let sub_id_fwd = sub_id.clone();
                            tokio::spawn(async move {
                                loop {
                                    tokio::select! {
                                        _ = forward_cancel.cancelled() => break,
                                        _ = sub_stop.cancelled() => break,
                                        res = rx.recv() => match res {
                                            Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                                let updated = state_sub.active_sessions.list_sessions(include_internal);
                                                send_session_outbound(
                                                    &sender_sub,
                                                    &DaemonOutbound::DaemonClientsChanged {
                                                        payload: json!({
                                                            "subscriptionId": sub_id_fwd,
                                                            "sessions": updated,
                                                        }),
                                                    },
                                                );
                                            }
                                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                                        }
                                    }
                                }
                            });
                            send_session_outbound(
                                sender,
                                &DaemonOutbound::DaemonClientsListResponse {
                                    payload: json!({
                                        "requestId": req.request_id,
                                        "subscriptionId": sub_id,
                                        "sessions": sessions,
                                    }),
                                },
                            );
                        }
                        Err(err) => {
                            send_rpc_error(
                                sender,
                                &req.request_id,
                                Some("daemon.clients.list.request"),
                                "invalid_subscription_id",
                                &err.to_string(),
                            );
                        }
                    }
                }
            }
            DaemonInbound::DaemonAuthPasswordSetRequest(req) => {
                let is_local_owner = caller.account_id == "owner"
                    && matches!(
                        session_token.map(|t| &t.kind),
                        Some(crate::access::AdmissionSessionKind::LocalOwnerIpc)
                            | Some(crate::access::AdmissionSessionKind::OpenMode)
                    );
                match state
                    .access
                    .set_host_password(
                        is_local_owner,
                        caller.credential_id.as_deref(),
                        req.password.as_deref(),
                        &state.active_sessions,
                    )
                    .await
                {
                    Ok(evicted) => {
                        send_session_outbound(
                            sender,
                            &DaemonOutbound::DaemonAuthPasswordSetResponse {
                                payload: json!({
                                    "requestId": req.request_id,
                                    "passwordConfigured": req.password.is_some(),
                                    "disconnectedSessionCount": evicted,
                                    "enrolledCredentialId": caller.credential_id,
                                }),
                            },
                        );
                    }
                    Err(err) => {
                        send_rpc_error(
                            sender,
                            &req.request_id,
                            Some("daemon.auth.password.set.request"),
                            err.code(),
                            &err.to_string(),
                        );
                    }
                }
            }
            DaemonInbound::RestartServerRequest(req) => {
                let kill_terminals = req.kill_terminals == Some(true);
                let keep_terminals = !kill_terminals;
                let reason = req
                    .reason
                    .clone()
                    .unwrap_or_else(|| "settings_daemon_restart".to_owned());
                let Some(ipc_endpoint) = state.supervisor_ipc() else {
                    send_rpc_error(
                        sender,
                        &req.request_id,
                        Some("restart_server_request"),
                        "restart_unavailable",
                        "Daemon is not running under a supervisor that supports restart",
                    );
                    return;
                };
                let mut extra = serde_json::Map::new();
                extra.insert("requestId".to_owned(), json!(req.request_id));
                extra.insert("keepTerminals".to_owned(), json!(keep_terminals));
                send_session_outbound(
                    sender,
                    &DaemonOutbound::Status {
                        payload: StatusPayload {
                            status: "server_restarting".to_owned(),
                            extra,
                        },
                    },
                );
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Ok(mut stream) =
                            crate::ipc::connect_ipc(&ipc_endpoint, Duration::from_secs(5))
                        {
                            let _ = stream.write_json(&crate::ipc::ControlRequest::Reload {
                                reason: Some(reason),
                                keep_terminals,
                            });
                        }
                    })
                    .await;
                });
            }
            other => {
                send_rpc_error(
                    sender,
                    request_id.as_deref().unwrap_or(""),
                    Some(other.wire_type()),
                    "not_implemented",
                    "Operation not implemented in Slice 1 transport layer",
                );
            }
        },
        SessionInboundMessage::Access(inner) => {
            handle_access_message(
                *inner,
                source_id,
                ownership,
                client_subscription_id,
                caller,
                authz,
                session_cancel,
                state,
                sender,
            )
            .await;
        }
        SessionInboundMessage::HostsHub(inner) => {
            let mut hosts_ctx = HostsRpcContext {
                source_id,
                is_routed,
                routed_source_id,
                is_password_only: session_token.is_some_and(ActiveSessionToken::is_password_only),
                is_unprotected_relay: session_token
                    .is_some_and(ActiveSessionToken::is_unprotected_relay),
                transport_kind: session_token.map_or(AccessTransport::Direct, |t| t.transport),
                link_endpoint,
                timing,
                shutdown,
            };
            handle_hosts_hub_message(*inner, caller, authz, &mut hosts_ctx, state, sender).await;
        }
        SessionInboundMessage::Projects(inner) => {
            handle_projects_message(*inner, state, sender);
        }
        SessionInboundMessage::Workspaces(inner) => {
            handle_workspaces_message(*inner, state, sender);
        }
        SessionInboundMessage::CheckoutForge(inner) => {
            handle_checkout_forge_message(
                *inner,
                source_id,
                ownership,
                client_subscription_id,
                state,
                sender,
            );
        }
        SessionInboundMessage::Fs(inner) => {
            handle_fs_message(
                *inner,
                source_id,
                ownership,
                client_subscription_id,
                state,
                sender,
            )
            .await;
        }
        SessionInboundMessage::Sync(inner) => {
            handle_sync_message(*inner, state, sender);
        }
        SessionInboundMessage::AgentsTimeline(inner) => {
            handle_agents_timeline_message(
                *inner,
                source_id,
                ownership,
                client_subscription_id,
                state,
                sender,
            );
        }
        SessionInboundMessage::ProvidersUsage(inner) => {
            handle_providers_usage_message(*inner, state, sender);
        }
        SessionInboundMessage::Terminals(inner) => {
            if let Some(tws) = terminal_ws_state {
                handle_terminals_message(*inner, &parsed_json, tws, state, sender);
            } else {
                send_rpc_error(
                    sender,
                    request_id.as_deref().unwrap_or(""),
                    Some(inner.wire_type()),
                    "internal_error",
                    "Terminal session state not initialized",
                );
            }
        }
        SessionInboundMessage::McpServer(inner) => {
            crate::ws_mcp_rpc::handle_mcp_server_rpc(
                *inner,
                crate::ws_mcp_rpc::McpRpcContext {
                    source_id,
                    ownership,
                    client_subscription_id,
                    caller_permissions: authz.list_permissions(),
                    session_cancel,
                    state: Arc::clone(state),
                    sender: sender.clone(),
                },
            );
        }
        SessionInboundMessage::Tunnels(inner) => match *inner {
            TunnelsInbound::NetworkTunnelCreateTicketRequest(req) => {
                let (admission, is_password_only, is_unprotected_relay) = match session_token {
                    Some(tok) => (
                        tok.kind.clone(),
                        tok.is_password_only(),
                        tok.is_unprotected_relay(),
                    ),
                    None => {
                        send_rpc_error(
                            sender,
                            &req.request_id,
                            Some("network.tunnel.create_ticket.request"),
                            "unauthenticated",
                            "Session admission metadata missing",
                        );
                        return;
                    }
                };
                let binding = TunnelTicketBinding {
                    principal_id: caller.account_id.clone(),
                    permissions: authz.list_permissions(),
                    session_id: caller.session_id.clone(),
                    credential_id: caller.credential_id.clone(),
                    admission,
                    is_password_only,
                    is_unprotected_relay,
                };
                match state.network_tunnel.issue_ticket(binding) {
                    Ok(issued) => {
                        let resp = TunnelsOutbound::NetworkTunnelCreateTicketResponse {
                            payload: NetworkTunnelService::format_create_ticket_response(
                                &req.request_id,
                                &issued,
                            ),
                        };
                        send_session_json(sender, &resp);
                    }
                    Err(err) => {
                        send_rpc_error(
                            sender,
                            &req.request_id,
                            Some("network.tunnel.create_ticket.request"),
                            err.code(),
                            err.message(),
                        );
                    }
                }
            }
            other => {
                crate::ws_tunnel_rpc::handle_tunnels_rpc(
                    other,
                    source_id,
                    ownership,
                    client_subscription_id,
                    session_cancel,
                    Arc::clone(state),
                    sender.clone(),
                );
            }
        },
        SessionInboundMessage::BrowserAutomation(inner) => match *inner {
            BrowserAutomationInbound::HostRegisterRequest(req) => {
                let host_window = parsed_json
                    .get("hostWindow")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let workspace_id = parsed_json
                    .get("workspaceId")
                    .or_else(|| parsed_json.get("workspace"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let req_id = req.request_id.clone();
                match state.browser_tools.register_host(
                    source_id,
                    ownership,
                    client_subscription_id.as_deref(),
                    req,
                    host_window,
                    workspace_id,
                    &state.delivery,
                    sender.clone(),
                ) {
                    Ok(resp) => {
                        send_session_json(
                            sender,
                            &BrowserAutomationOutbound::HostRegisterResponse(resp),
                        );
                    }
                    Err(err) => {
                        send_rpc_error(
                            sender,
                            &req_id,
                            Some("browser.host.register.request"),
                            err.code(),
                            &err.to_string(),
                        );
                    }
                }
            }
            BrowserAutomationInbound::ExecuteResponse { payload } => {
                let _ = state.browser_tools.complete_execute(source_id, payload);
            }
        },
        SessionInboundMessage::VoiceSpeech(inner) => match *inner {
            VoiceSpeechInbound::SpeechLocalModelsListRequest(req) => {
                let models = state.speech.models.list();
                send_session_json(
                    sender,
                    &VoiceSpeechOutbound::SpeechLocalModelsListResponse {
                        payload: SpeechLocalModelsListResponsePayload {
                            request_id: req.request_id,
                            models,
                            error: None,
                        },
                    },
                );
            }
            VoiceSpeechInbound::SpeechLocalModelsDownloadRequest(req) => {
                let req_id = req.request_id.clone();
                let model_id = req.model_id.clone();
                let models = Arc::clone(&state.speech.models);
                let result = tokio::task::spawn_blocking(move || models.download(&model_id)).await;
                match result {
                    Ok(Ok(model)) => {
                        send_session_json(
                            sender,
                            &VoiceSpeechOutbound::SpeechLocalModelsDownloadResponse {
                                payload: SpeechLocalModelDownloadResponsePayload {
                                    request_id: req_id,
                                    model_id: req.model_id,
                                    ok: true,
                                    model: Some(model),
                                    error: None,
                                },
                            },
                        );
                    }
                    Ok(Err(err))
                        if matches!(
                            err,
                            crate::speech::models::SpeechModelError::InvalidModelId(_)
                                | crate::speech::models::SpeechModelError::PathTraversal
                        ) =>
                    {
                        send_rpc_error(
                            sender,
                            &req_id,
                            Some("speech.local_models.download.request"),
                            err.code(),
                            &err.to_string(),
                        );
                    }
                    Ok(Err(err)) => {
                        send_session_json(
                            sender,
                            &VoiceSpeechOutbound::SpeechLocalModelsDownloadResponse {
                                payload: SpeechLocalModelDownloadResponsePayload {
                                    request_id: req_id,
                                    model_id: req.model_id,
                                    ok: false,
                                    model: None,
                                    error: Some(err.to_string()),
                                },
                            },
                        );
                    }
                    Err(join_err) => {
                        send_rpc_error(
                            sender,
                            &req_id,
                            Some("speech.local_models.download.request"),
                            "internal_error",
                            &format!("model download task failed: {join_err}"),
                        );
                    }
                }
            }
            VoiceSpeechInbound::SpeechLocalModelsDeleteRequest(req) => {
                let req_id = req.request_id.clone();
                let model_id = req.model_id.clone();
                let models = Arc::clone(&state.speech.models);
                let result = tokio::task::spawn_blocking(move || models.delete(&model_id)).await;
                match result {
                    Ok(Ok(())) => {
                        send_session_json(
                            sender,
                            &VoiceSpeechOutbound::SpeechLocalModelsDeleteResponse {
                                payload: SpeechLocalModelDeleteResponsePayload {
                                    request_id: req_id,
                                    model_id: req.model_id,
                                    ok: true,
                                    error: None,
                                },
                            },
                        );
                    }
                    Ok(Err(err))
                        if matches!(
                            err,
                            crate::speech::models::SpeechModelError::InvalidModelId(_)
                                | crate::speech::models::SpeechModelError::PathTraversal
                        ) =>
                    {
                        send_rpc_error(
                            sender,
                            &req_id,
                            Some("speech.local_models.delete.request"),
                            err.code(),
                            &err.to_string(),
                        );
                    }
                    Ok(Err(err)) => {
                        send_session_json(
                            sender,
                            &VoiceSpeechOutbound::SpeechLocalModelsDeleteResponse {
                                payload: SpeechLocalModelDeleteResponsePayload {
                                    request_id: req_id,
                                    model_id: req.model_id,
                                    ok: false,
                                    error: Some(err.to_string()),
                                },
                            },
                        );
                    }
                    Err(join_err) => {
                        send_rpc_error(
                            sender,
                            &req_id,
                            Some("speech.local_models.delete.request"),
                            "internal_error",
                            &format!("model delete task failed: {join_err}"),
                        );
                    }
                }
            }
            msg @ (VoiceSpeechInbound::DictationStreamStart(_)
            | VoiceSpeechInbound::DictationStreamChunk(_)
            | VoiceSpeechInbound::DictationStreamFinish(_)
            | VoiceSpeechInbound::DictationStreamCancel(_)) => {
                let sender_sink = sender.clone();
                let sink: crate::speech::dictation::DictationEventSink = Arc::new(move |out| {
                    send_session_json(&sender_sink, &out);
                });
                let _ = crate::speech::dictation::handle_dictation_inbound(
                    msg,
                    source_id,
                    Arc::clone(&state.speech.dictation),
                    sink,
                )
                .await;
            }
            other => {
                if let Err(unhandled) = crate::speech::voice_session::handle_voice_inbound(
                    other,
                    source_id,
                    request_id.as_deref(),
                    state,
                    sender,
                )
                .await
                {
                    send_rpc_error(
                        sender,
                        request_id.as_deref().unwrap_or(""),
                        Some(unhandled.wire_type()),
                        "not_implemented",
                        "Voice/dictation RPC not implemented yet",
                    );
                }
            }
        },
        SessionInboundMessage::Authentication(inner) => {
            let ctx = crate::ws_authentication_rpc::AuthenticationRpcContext {
                source_id,
                ownership,
                client_subscription_id,
                server_is_local: !is_routed && transport_kind == AccessTransport::Direct,
                session_cancel,
            };
            crate::ws_authentication_rpc::handle_authentication_message(
                *inner,
                ctx,
                Arc::clone(state),
                sender.clone(),
            );
        }
        SessionInboundMessage::Plugins(inner) => {
            crate::ws_plugin_rpc::handle_plugins_message(
                *inner,
                source_id,
                caller,
                transport_kind,
                is_routed,
                Arc::clone(state),
                sender.clone(),
            );
        }
        SessionInboundMessage::LegacySlash(inner) => {
            let wire_tag = inner.wire_type();
            if !crate::schedules::handle_legacy_slash_schedule_message(
                *inner,
                Arc::clone(state),
                sender.clone(),
            ) {
                send_rpc_error(
                    sender,
                    request_id.as_deref().unwrap_or(""),
                    Some(wire_tag),
                    "not_implemented",
                    "Legacy slash operation not implemented",
                );
            }
        }
    }
}

async fn handle_binary_file_transfer(
    bin: Bytes,
    authz: &SessionAuthorization,
    authz_service: &AuthorizationService,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
    session_slot: &mut Option<FileTransferSession>,
) {
    if let Err(err) = authz_service.check_inbound(authz, InboundOperation::FileUploadRequest) {
        send_rpc_error(
            sender,
            "",
            Some("file.upload.request"),
            err.code,
            &err.to_string(),
        );
        return;
    }
    let frame = match decode_file_transfer_frame(bin) {
        Ok(f) => f,
        Err(err) => {
            send_rpc_error(
                sender,
                "",
                Some("file.upload.request"),
                "invalid_file_transfer",
                &err.to_string(),
            );
            return;
        }
    };
    let req_id = match &frame {
        FileTransferFrame::Begin { request_id, .. }
        | FileTransferFrame::Chunk { request_id, .. }
        | FileTransferFrame::End { request_id } => request_id.clone(),
    };
    let Some(mut session) = session_slot.take() else {
        send_rpc_error(
            sender,
            &req_id,
            Some("file.upload.request"),
            "internal_error",
            "File transfer session unavailable",
        );
        return;
    };
    let store = Arc::clone(&state.file_transfer);
    let task_res = tokio::task::spawn_blocking(move || {
        let res = session.handle_frame(frame, &store);
        (session, res)
    })
    .await;
    let res = match task_res {
        Ok((session_back, out)) => {
            *session_slot = Some(session_back);
            out
        }
        Err(join_err) => {
            send_rpc_error(
                sender,
                &req_id,
                Some("file.upload.request"),
                "internal_error",
                &join_err.to_string(),
            );
            return;
        }
    };
    match res {
        Ok(Some(record)) => {
            let resp = FsOutbound::FileUploadResponse {
                payload: json!({
                    "requestId": req_id,
                    "uploadId": record.upload_id,
                    "fileName": record.file_name,
                    "mimeType": record.mime_type,
                    "size": record.size,
                    "storedPath": record.stored_path.to_string_lossy(),
                }),
            };
            send_session_json(sender, &resp);
        }
        Ok(None) => {}
        Err(FileTransferError::Forbidden { code, message }) => {
            send_rpc_error(sender, &req_id, Some("file.upload.request"), code, &message);
        }
        Err(FileTransferError::TooLarge { .. }) => {
            send_rpc_error(
                sender,
                &req_id,
                Some("file.upload.request"),
                "file_too_large",
                "Uploaded file exceeds maximum allowed size",
            );
        }
        Err(err) => {
            send_rpc_error(
                sender,
                &req_id,
                Some("file.upload.request"),
                "invalid_file_transfer",
                &err.to_string(),
            );
        }
    }
}

fn handle_projects_message(
    msg: ProjectsInbound,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match msg {
        ProjectsInbound::ProjectListRequest(req) => {
            let cursor_gen = req
                .sync
                .as_ref()
                .and_then(|s| s.get("generation"))
                .and_then(Value::as_str);
            let after_seq = req
                .sync
                .as_ref()
                .and_then(|s| s.get("afterSeq"))
                .and_then(Value::as_u64);
            let snapshot: Vec<Value> = state
                .projects
                .list()
                .into_iter()
                .filter_map(|p| serde_json::to_value(p).ok())
                .collect();
            let synced = state
                .directory_sync
                .synchronize_projects(&snapshot, cursor_gen, after_seq);
            send_session_json(
                sender,
                &ProjectsOutbound::ProjectListResponse {
                    payload: json!({
                        "requestId": req.request_id,
                        "projects": synced.projects,
                        "sync": synced.sync,
                    }),
                },
            );
        }
        ProjectsInbound::ProjectAddRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let cwd = req.cwd;
            tokio::spawn(async move {
                let state_blocking = Arc::clone(&state);
                let res = tokio::task::spawn_blocking(move || {
                    state_blocking
                        .projects
                        .add_or_open(std::path::Path::new(&cwd))
                })
                .await;
                match res {
                    Ok(Ok(project)) => {
                        state.git_root_watcher.watch_project_root(
                            &project.project_id,
                            std::path::Path::new(&project.root_path),
                        );
                        if let Ok(val) = serde_json::to_value(&project) {
                            state
                                .directory_sync
                                .sequence_project_change(Some(val), &project.project_id);
                        }
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::ProjectAddResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "project": project,
                                }),
                            },
                        );
                    }
                    Ok(Err(err)) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.add.request"),
                        "invalid_directory",
                        &err.to_string(),
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.add.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        ProjectsInbound::OpenProjectRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let cwd = req.cwd;
            tokio::spawn(async move {
                let state_blocking = Arc::clone(&state);
                let res = tokio::task::spawn_blocking(move || {
                    state_blocking
                        .projects
                        .add_or_open(std::path::Path::new(&cwd))
                })
                .await;
                match res {
                    Ok(Ok(project)) => {
                        state.git_root_watcher.watch_project_root(
                            &project.project_id,
                            std::path::Path::new(&project.root_path),
                        );
                        if let Ok(val) = serde_json::to_value(&project) {
                            state
                                .directory_sync
                                .sequence_project_change(Some(val), &project.project_id);
                        }
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::OpenProjectResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "project": project,
                                }),
                            },
                        );
                    }
                    Ok(Err(err)) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("open_project_request"),
                        "invalid_directory",
                        &err.to_string(),
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("open_project_request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        ProjectsInbound::ProjectRenameRequest(req) => {
            match state.projects.rename(&req.project_id, req.custom_name) {
                Ok(project) => {
                    if let Ok(val) = serde_json::to_value(&project) {
                        state
                            .directory_sync
                            .sequence_project_change(Some(val), &project.project_id);
                    }
                    send_session_json(
                        sender,
                        &ProjectsOutbound::ProjectRenameResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "project": project,
                            }),
                        },
                    );
                }
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("project.rename.request"),
                    "project_not_found",
                    &err.to_string(),
                ),
            }
        }
        ProjectsInbound::ProjectIconSetRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let project_id = req.project_id;
            let source = req.source;
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    handle_project_icon_set(&state, &project_id, &source)
                })
                .await;
                match res {
                    Ok(Ok(project)) => {
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::ProjectIconSetResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "project": project,
                                }),
                            },
                        );
                    }
                    Ok(Err((code, msg))) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.icon.set.request"),
                        code,
                        &msg,
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.icon.set.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        ProjectsInbound::ProjectIconGetRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let project_id = req.project_id;
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    state.projects.read_custom_icon(&project_id)
                })
                .await;
                match res {
                    Ok(Ok(Some(icon))) => {
                        use base64::Engine as _;
                        let encoded = base64::engine::general_purpose::STANDARD.encode(&icon.bytes);
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::ProjectIconGetResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "icon": {
                                        "fileName": icon.file_name,
                                        "extension": icon.extension,
                                        "mimeType": icon.mime_type,
                                        "dataBase64": encoded,
                                    },
                                }),
                            },
                        );
                    }
                    Ok(Ok(None)) => {
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::ProjectIconGetResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "icon": Value::Null,
                                }),
                            },
                        );
                    }
                    Ok(Err(err)) => {
                        let code = match err {
                            crate::projects::ProjectError::NotFound(_) => "project_not_found",
                            crate::projects::ProjectError::InvalidIcon(_) => "invalid_project_icon",
                            _ => "project_icon_read_failed",
                        };
                        send_rpc_error(
                            &sender,
                            &request_id,
                            Some("project.icon.get.request"),
                            code,
                            &err.to_string(),
                        );
                    }
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.icon.get.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        ProjectsInbound::ProjectRemoveRequest(req) => {
            match state.projects.remove(&req.project_id) {
                Ok(removed) => {
                    if removed {
                        state.git_root_watcher.unwatch_project(&req.project_id);
                        state
                            .directory_sync
                            .sequence_project_change(None, &req.project_id);
                    }
                    send_session_json(
                        sender,
                        &ProjectsOutbound::ProjectRemoveResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "removed": removed,
                            }),
                        },
                    );
                }
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("project.remove.request"),
                    "project_remove_failed",
                    &err.to_string(),
                ),
            }
        }
        ProjectsInbound::ReadProjectConfigRequest(req) => {
            let sender = sender.clone();
            tokio::spawn(async move {
                let req_id = req.request_id;
                let repo_root_str = req.repo_root;
                let repo_for_task = repo_root_str.clone();
                let res = tokio::task::spawn_blocking(move || {
                    crate::project_config::read_project_config(std::path::Path::new(&repo_for_task))
                })
                .await;
                match res {
                    Ok(Ok(loaded)) => {
                        let payload =
                            lyrel_protocol::session::projects::ReadProjectConfigPayload::Ok {
                                request_id: req_id,
                                repo_root: repo_root_str,
                                ok: true,
                                config: Box::new(loaded.config),
                                revision: loaded.revision,
                                has_uncommitted_worktree_setup_changes: Some(
                                    loaded.has_uncommitted_worktree_setup_changes,
                                ),
                            };
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::ReadProjectConfigResponse { payload },
                        );
                    }
                    Ok(Err(error)) => {
                        let payload =
                            lyrel_protocol::session::projects::ReadProjectConfigPayload::Err {
                                request_id: req_id,
                                repo_root: repo_root_str,
                                ok: false,
                                error,
                            };
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::ReadProjectConfigResponse { payload },
                        );
                    }
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &req_id,
                        Some("project.config.read.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        ProjectsInbound::WriteProjectConfigRequest(req) => {
            let sender = sender.clone();
            tokio::spawn(async move {
                let req_id = req.request_id;
                let repo_root_str = req.repo_root;
                let repo_for_task = repo_root_str.clone();
                let config = req.config;
                let expected_revision = req.expected_revision;
                let res = tokio::task::spawn_blocking(move || {
                    crate::project_config::write_project_config(
                        std::path::Path::new(&repo_for_task),
                        &config,
                        expected_revision.as_ref(),
                    )
                })
                .await;
                match res {
                    Ok(Ok(saved)) => {
                        let payload =
                            lyrel_protocol::session::projects::WriteProjectConfigPayload::Ok {
                                request_id: req_id,
                                repo_root: repo_root_str,
                                ok: true,
                                config: Box::new(saved.config),
                                revision: saved.revision,
                                has_uncommitted_worktree_setup_changes: Some(
                                    saved.has_uncommitted_worktree_setup_changes,
                                ),
                            };
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::WriteProjectConfigResponse { payload },
                        );
                    }
                    Ok(Err(error)) => {
                        let payload =
                            lyrel_protocol::session::projects::WriteProjectConfigPayload::Err {
                                request_id: req_id,
                                repo_root: repo_root_str,
                                ok: false,
                                error,
                            };
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::WriteProjectConfigResponse { payload },
                        );
                    }
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &req_id,
                        Some("project.config.write.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        ProjectsInbound::ProjectCreateDirectoryRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let parent_path = req.parent_path;
            let name = req.name;
            let trimmed_name = name.trim();
            if trimmed_name.is_empty()
                || trimmed_name == "."
                || trimmed_name == ".."
                || trimmed_name.contains('/')
                || trimmed_name.contains('\\')
                || trimmed_name.chars().any(char::is_control)
            {
                send_rpc_error(
                    &sender,
                    &request_id,
                    Some("project.create_directory.request"),
                    "invalid_argument",
                    "Directory name must be a single path segment without slashes or traversal",
                );
                return;
            }
            let dir_name = trimmed_name.to_owned();
            tokio::spawn(async move {
                let state_blocking = Arc::clone(&state);
                let res = tokio::task::spawn_blocking(move || -> Result<_, String> {
                    let parent = std::path::PathBuf::from(parent_path.trim());
                    if !parent.is_dir() {
                        return Err(format!(
                            "Parent directory does not exist: {}",
                            parent.display()
                        ));
                    }
                    let target = parent.join(&dir_name);
                    std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
                    state_blocking
                        .projects
                        .add_or_open(&target)
                        .map_err(|e| e.to_string())
                })
                .await;
                match res {
                    Ok(Ok(project)) => {
                        state.git_root_watcher.watch_project_root(
                            &project.project_id,
                            std::path::Path::new(&project.root_path),
                        );
                        if let Ok(val) = serde_json::to_value(&project) {
                            state
                                .directory_sync
                                .sequence_project_change(Some(val), &project.project_id);
                        }
                        send_session_json(
                            &sender,
                            &ProjectsOutbound::ProjectCreateDirectoryResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "project": project,
                                }),
                            },
                        );
                    }
                    Ok(Err(err)) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.create_directory.request"),
                        "invalid_directory",
                        &err,
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.create_directory.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        ProjectsInbound::ProjectGithubCloneRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let repo = req.repo.trim().to_owned();
            let target_directory = req.target_directory.trim().to_owned();
            let clone_protocol = req.clone_protocol.unwrap_or_else(|| "https".to_owned());
            if repo.is_empty()
                || repo.starts_with('-')
                || repo.chars().any(char::is_control)
                || target_directory.is_empty()
                || target_directory.chars().any(char::is_control)
            {
                send_rpc_error(
                    &sender,
                    &request_id,
                    Some("project.github.clone.request"),
                    "invalid_argument",
                    "Repository and targetDirectory are required and must be valid",
                );
                return;
            }
            let clone_url = if repo.starts_with("https://")
                || repo.starts_with("http://")
                || repo.starts_with("git@")
                || repo.starts_with("ssh://")
            {
                repo.clone()
            } else if clone_protocol.eq_ignore_ascii_case("ssh") {
                format!("git@github.com:{repo}.git")
            } else {
                format!("https://github.com/{repo}.git")
            };
            tokio::spawn(async move {
                let target_path = std::path::PathBuf::from(&target_directory);
                if let Some(parent) = target_path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    let _ = std::fs::create_dir_all(parent);
                }
                let output = tokio::process::Command::new(crate::git_cli::resolved_git_executable())
                    .arg("clone")
                    .arg("--")
                    .arg(&clone_url)
                    .arg(&target_path)
                    .env("GIT_TERMINAL_PROMPT", "0")
                    .output()
                    .await;
                match output {
                    Ok(out) if out.status.success() => {
                        let state_blocking = Arc::clone(&state);
                        let target_for_add = target_path.clone();
                        let res = tokio::task::spawn_blocking(move || {
                            state_blocking.projects.add_or_open(&target_for_add)
                        })
                        .await;
                        match res {
                            Ok(Ok(project)) => {
                                state.git_root_watcher.watch_project_root(
                                    &project.project_id,
                                    std::path::Path::new(&project.root_path),
                                );
                                if let Ok(val) = serde_json::to_value(&project) {
                                    state
                                        .directory_sync
                                        .sequence_project_change(Some(val), &project.project_id);
                                }
                                send_session_json(
                                    &sender,
                                    &ProjectsOutbound::ProjectGithubCloneResponse {
                                        payload: json!({
                                            "requestId": request_id,
                                            "project": project,
                                        }),
                                    },
                                );
                            }
                            Ok(Err(err)) => send_rpc_error(
                                &sender,
                                &request_id,
                                Some("project.github.clone.request"),
                                "invalid_directory",
                                &err.to_string(),
                            ),
                            Err(join_err) => send_rpc_error(
                                &sender,
                                &request_id,
                                Some("project.github.clone.request"),
                                "internal_error",
                                &join_err.to_string(),
                            ),
                        }
                    }
                    Ok(out) => {
                        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                        send_rpc_error(
                            &sender,
                            &request_id,
                            Some("project.github.clone.request"),
                            "clone_failed",
                            if stderr.is_empty() {
                                "git clone failed"
                            } else {
                                &stderr
                            },
                        );
                    }
                    Err(err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("project.github.clone.request"),
                        "clone_failed",
                        &err.to_string(),
                    ),
                }
            });
        }
        other => {
            send_rpc_error(
                sender,
                "",
                Some(other.wire_type()),
                "not_implemented",
                "Operation not implemented in Slice 1 transport layer",
            );
        }
    }
}

fn handle_project_icon_set(
    state: &SharedDaemonState,
    project_id: &str,
    source: &Value,
) -> Result<crate::projects::ProjectRecord, (&'static str, String)> {
    use base64::Engine as _;

    let map_err = |err: crate::projects::ProjectError| {
        let code = match err {
            crate::projects::ProjectError::NotFound(_) => "project_not_found",
            crate::projects::ProjectError::InvalidIcon(_) => "invalid_project_icon",
            _ => "project_icon_write_failed",
        };
        (code, err.to_string())
    };

    if source.is_null()
        || source
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|k| k == "clear" || k == "none")
    {
        return state
            .projects
            .clear_custom_icon(project_id)
            .map_err(map_err);
    }

    let extension = source
        .get("extension")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            (
                "invalid_project_icon",
                "icon extension is required".to_owned(),
            )
        })?;
    let encoded = source
        .get("dataBase64")
        .or_else(|| source.get("base64"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            (
                "invalid_project_icon",
                "icon dataBase64 is required".to_owned(),
            )
        })?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .map_err(|e| {
            (
                "invalid_project_icon",
                format!("invalid base64 icon data: {e}"),
            )
        })?;

    let updated = state
        .projects
        .set_custom_icon(project_id, extension, &bytes)
        .map_err(map_err)?;
    if let Ok(val) = serde_json::to_value(&updated) {
        state
            .directory_sync
            .sequence_project_change(Some(val), &updated.project_id);
    }
    Ok(updated)
}

fn handle_workspaces_message(
    msg: WorkspacesInbound,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match msg {
        WorkspacesInbound::WorkspaceCreateRequest(req) => {
            let isolation = match parse_workspace_isolation(&req.source) {
                Ok(iso) => iso,
                Err((code, msg)) => {
                    send_rpc_error(
                        sender,
                        &req.request_id,
                        Some("workspace.create.request"),
                        code,
                        &msg,
                    );
                    return;
                }
            };
            let project_id = req
                .source
                .get("projectId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let background = req.background.unwrap_or(false);
            let internal = req.internal.unwrap_or(false);
            let desired_id = req
                .workspace_id
                .clone()
                .unwrap_or_else(|| format!("ws_{}", uuid::Uuid::new_v4().simple()));

            // Apply 14-day creation receipt idempotency when client supplies `idempotencyKey`.
            let now_ms = receipt_now_ms();
            let admission = if let Some(ref key) = req.idempotency_key {
                let fp_payload = json!({
                    "source": req.source,
                    "title": req.title,
                    "background": background,
                    "internal": internal,
                });
                match state.creation_receipts.begin_or_lookup(
                    CreationKind::Workspace,
                    key,
                    &fp_payload,
                    &desired_id,
                    &[&desired_id],
                    now_ms,
                ) {
                    Ok(adm) => Some(adm),
                    Err(err) => {
                        send_rpc_error(
                            sender,
                            &req.request_id,
                            Some("workspace.create.request"),
                            err.code(),
                            &err.to_string(),
                        );
                        return;
                    }
                }
            } else {
                None
            };

            if let Some(ref adm) = admission
                && !adm.is_new()
            {
                let existing_ws = adm
                    .snapshot
                    .resource_id
                    .as_deref()
                    .and_then(|id| state.workspaces.get(id).ok().flatten());
                send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceCreateResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "workspace": existing_ws,
                            "replayed": true,
                        }),
                    },
                );
                return;
            }

            let target_id = admission
                .as_ref()
                .and_then(|a| a.snapshot.resource_id.clone())
                .unwrap_or(desired_id);
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let title = req.title;
            tokio::spawn(async move {
                let is_new_worktree = matches!(isolation, WorkspaceIsolation::NewWorktree { .. });
                if let Err(err) = state
                    .plugins
                    .hooks()
                    .run_blocking(
                        PluginHookName::WorkspaceCreateBefore,
                        json!({
                            "workspaceId": target_id,
                            "projectId": project_id,
                            "title": title,
                            "isWorktree": is_new_worktree,
                            "background": background,
                            "internal": internal,
                        }),
                        None,
                    )
                    .await
                {
                    if let Some(adm) = admission {
                        let _ = state.creation_receipts.complete(
                            &adm.identity,
                            CreationSnapshot {
                                kind: CreationKind::Workspace,
                                phase: CreationPhase::Failed,
                                resource_id: None,
                                error_code: Some(err.code.clone()),
                                error_message: Some(err.message.clone()),
                            },
                            receipt_now_ms(),
                        );
                    }
                    send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace_create_request"),
                        &err.code,
                        &err.message,
                    );
                    return;
                }
                if is_new_worktree
                    && let Err(err) = state
                        .plugins
                        .hooks()
                        .run_blocking(
                            PluginHookName::WorktreeCreateBefore,
                            json!({
                                "workspaceId": target_id,
                                "projectId": project_id,
                                "title": title,
                            }),
                            None,
                        )
                        .await
                {
                    if let Some(adm) = admission {
                        let _ = state.creation_receipts.complete(
                            &adm.identity,
                            CreationSnapshot {
                                kind: CreationKind::Workspace,
                                phase: CreationPhase::Failed,
                                resource_id: None,
                                error_code: Some(err.code.clone()),
                                error_message: Some(err.message.clone()),
                            },
                            receipt_now_ms(),
                        );
                    }
                    send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace_create_request"),
                        &err.code,
                        &err.message,
                    );
                    return;
                }
                let res: Result<
                    Result<crate::worktrees::CreateWorkspaceOutcome, (String, String)>,
                    tokio::task::JoinError,
                > = if is_new_worktree && state.plugins.worktree_managers().has_active_manager() {
                    match isolation {
                        WorkspaceIsolation::NewWorktree {
                            repo_root,
                            base_ref,
                            branch_action,
                            branch_name,
                        } => Ok(state
                            .plugins
                            .worktree_managers()
                            .create_worktree(
                                &state.workspaces,
                                crate::plugins::PluginWorktreeCreateRequest {
                                    workspace_id: target_id,
                                    project_id,
                                    repo_root,
                                    base_ref,
                                    branch_action,
                                    branch_name,
                                    title,
                                    background,
                                    internal,
                                },
                                None,
                            )
                            .await
                            .map_err(|e| (e.code, e.message))),
                        other => {
                            let state_blocking = Arc::clone(&state);
                            tokio::task::spawn_blocking(move || {
                                create_workspace(
                                    state_blocking.file_guard.lyrel_home(),
                                    &state_blocking.workspaces,
                                    CreateWorkspaceOptions {
                                        explicit_id: Some(target_id),
                                        project_id,
                                        isolation: other,
                                        title,
                                        background,
                                        internal,
                                    },
                                )
                                .map_err(|e| (e.code().to_owned(), e.to_string()))
                            })
                            .await
                        }
                    }
                } else {
                    let state_blocking = Arc::clone(&state);
                    tokio::task::spawn_blocking(move || {
                        create_workspace(
                            state_blocking.file_guard.lyrel_home(),
                            &state_blocking.workspaces,
                            CreateWorkspaceOptions {
                                explicit_id: Some(target_id),
                                project_id,
                                isolation,
                                title,
                                background,
                                internal,
                            },
                        )
                        .map_err(|e| (e.code().to_owned(), e.to_string()))
                    })
                    .await
                };
                match res {
                    Ok(Ok(outcome)) => {
                        let ws_cwd_path = std::path::Path::new(&outcome.workspace.cwd);
                        state.git_runtime_store.register_workspace(
                            &outcome.workspace.workspace_id,
                            ws_cwd_path,
                        );
                        state
                            .checkout_worktree_watcher
                            .register_workspace_async(&outcome.workspace.workspace_id, ws_cwd_path)
                            .await;
                        if let (Some(pid), Some(rr)) = (
                            outcome.workspace.project_id.as_deref(),
                            outcome.workspace.repo_root.as_deref(),
                        ) {
                            state
                                .git_root_watcher
                                .watch_project_root(pid, std::path::Path::new(rr));
                        }
                        if is_new_worktree
                            && let Err(err) = state
                                .plugins
                                .hooks()
                                .run_blocking(
                                    PluginHookName::WorktreeCreateAfter,
                                    json!({
                                        "workspaceId": outcome.workspace.workspace_id,
                                        "projectId": outcome.workspace.project_id,
                                        "cwd": outcome.workspace.cwd,
                                        "branch": outcome.workspace.branch,
                                    }),
                                    None,
                                )
                                .await
                        {
                            if let Some(adm) = admission {
                                let _ = state.creation_receipts.complete(
                                    &adm.identity,
                                    CreationSnapshot {
                                        kind: CreationKind::Workspace,
                                        phase: CreationPhase::Failed,
                                        resource_id: Some(outcome.workspace.workspace_id.clone()),
                                        error_code: Some(err.code.clone()),
                                        error_message: Some(err.message.clone()),
                                    },
                                    receipt_now_ms(),
                                );
                            }
                            send_rpc_error(
                                &sender,
                                &request_id,
                                Some("workspace_create_request"),
                                &err.code,
                                &err.message,
                            );
                            return;
                        }
                        state.plugins.hooks().emit_fire_and_forget(
                            PluginHookName::WorkspaceCreateAfter,
                            json!({
                                "workspaceId": outcome.workspace.workspace_id,
                                "projectId": outcome.workspace.project_id,
                                "cwd": outcome.workspace.cwd,
                                "kind": outcome.workspace.kind,
                            }),
                        );
                        if let Some(adm) = admission {
                            let _ = state.creation_receipts.complete(
                                &adm.identity,
                                CreationSnapshot {
                                    kind: CreationKind::Workspace,
                                    phase: CreationPhase::Completed,
                                    resource_id: Some(outcome.workspace.workspace_id.clone()),
                                    error_code: None,
                                    error_message: None,
                                },
                                receipt_now_ms(),
                            );
                        }
                        send_session_json(
                            &sender,
                            &WorkspacesOutbound::WorkspaceCreateResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "workspace": outcome.workspace,
                                    "worktreeInclude": outcome.worktree_include,
                                    "setupResults": outcome.setup_results,
                                }),
                            },
                        );
                    }
                    Ok(Err((code, message))) => {
                        if let Some(adm) = admission {
                            let _ = state.creation_receipts.complete(
                                &adm.identity,
                                CreationSnapshot {
                                    kind: CreationKind::Workspace,
                                    phase: CreationPhase::Failed,
                                    resource_id: None,
                                    error_code: Some(code.clone()),
                                    error_message: Some(message.clone()),
                                },
                                receipt_now_ms(),
                            );
                        }
                        send_rpc_error(
                            &sender,
                            &request_id,
                            Some("workspace.create.request"),
                            &code,
                            &message,
                        );
                    }
                    Err(join_err) => {
                        if let Some(adm) = admission {
                            let _ = state.creation_receipts.complete(
                                &adm.identity,
                                CreationSnapshot {
                                    kind: CreationKind::Workspace,
                                    phase: CreationPhase::Failed,
                                    resource_id: None,
                                    error_code: Some("internal_error".to_owned()),
                                    error_message: Some(join_err.to_string()),
                                },
                                receipt_now_ms(),
                            );
                        }
                        send_rpc_error(
                            &sender,
                            &request_id,
                            Some("workspace.create.request"),
                            "internal_error",
                            &join_err.to_string(),
                        );
                    }
                }
            });
        }
        WorkspacesInbound::FetchWorkspacesRequest(req) => {
            let include_bg = req.include_background.unwrap_or(false);
            let visibility = if include_bg {
                BackgroundVisibility::Include
            } else {
                BackgroundVisibility::Exclude
            };
            let cursor_gen = req
                .sync
                .as_ref()
                .and_then(|s| s.get("generation"))
                .and_then(Value::as_str);
            let after_seq = req
                .sync
                .as_ref()
                .and_then(|s| s.get("afterSeq"))
                .and_then(Value::as_u64);
            match state.workspaces.list(include_bg, false) {
                Ok(list) => {
                    for ws in &list {
                        let ws_path = std::path::Path::new(&ws.cwd);
                        state
                            .git_runtime_store
                            .register_workspace(&ws.workspace_id, ws_path);
                        state
                            .checkout_worktree_watcher
                            .register_workspace(&ws.workspace_id, ws_path);
                    }
                    let snapshot: Vec<Value> =
                        list.into_iter().filter_map(workspace_sync_value).collect();
                    let synced = state
                        .directory_sync
                        .synchronize_workspaces(&snapshot, cursor_gen, after_seq, visibility);
                    send_session_json(
                        sender,
                        &WorkspacesOutbound::FetchWorkspacesResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "entries": synced.entries,
                                "emptyProjects": [],
                                "pageInfo": { "nextCursor": null, "prevCursor": null, "hasMore": false },
                                "sync": synced.sync,
                            }),
                        },
                    );
                }
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("fetch_workspaces_request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::FetchWorkspaceRequest(req) => {
            match state.workspaces.get(&req.workspace_id) {
                Ok(Some(ws)) => send_session_json(
                    sender,
                    &WorkspacesOutbound::FetchWorkspaceResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "workspace": ws,
                        }),
                    },
                ),
                Ok(None) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("fetch_workspace_request"),
                    "workspace_not_found",
                    "Workspace not found",
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("fetch_workspace_request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::ArchiveWorkspaceRequest(req) => {
            let force = req.force.unwrap_or(false);
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_id = req.workspace_id;
            tokio::spawn(async move {
                let warnings = match state
                    .plugins
                    .hooks()
                    .run_blocking(
                        PluginHookName::WorkspaceArchiveBefore,
                        json!({
                            "workspaceId": workspace_id,
                            "force": force,
                        }),
                        None,
                    )
                    .await
                {
                    Ok(hook_outcome) => hook_outcome.warnings,
                    Err(err) => {
                        send_rpc_error(
                            &sender,
                            &request_id,
                            Some("archive_workspace_request"),
                            &err.code,
                            &err.message,
                        );
                        return;
                    }
                };
                let _archiving_guard = ArchivingScopeGuard::enter(&state, &workspace_id);
                cleanup_workspace_handles_before_archive(&state, &workspace_id).await;
                let res = state
                    .plugins
                    .worktree_managers()
                    .archive_with_fallback(
                        state.file_guard.lyrel_home(),
                        &state.workspaces,
                        &workspace_id,
                        force,
                    )
                    .await
                    .map(|r| r.outcome);
                match res {
                    Ok(outcome) => {
                        state
                            .git_runtime_store
                            .unregister_workspace_by_id(&outcome.workspace.workspace_id);
                        if let Some(val) = workspace_sync_value(outcome.workspace.clone())
                            && let Ok(mut archive) = state.workspace_archive_sync.lock()
                        {
                            archive.replace(val);
                        }
                        publish_workspace_update(&state, &outcome.workspace);
                        state.plugins.hooks().emit_fire_and_forget(
                            PluginHookName::WorkspaceArchiveAfter,
                            json!({
                                "workspaceId": outcome.workspace.workspace_id,
                                "directoryRemoved": outcome.directory_removed,
                                "directoryLeftBehind": outcome.directory_left_behind,
                            }),
                        );
                        send_session_json(
                            &sender,
                            &WorkspacesOutbound::ArchiveWorkspaceResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "workspace": outcome.workspace,
                                    "directoryRemoved": outcome.directory_removed,
                                    "directoryLeftBehind": outcome.directory_left_behind,
                                    "leftBehindReason": outcome.left_behind_reason,
                                    "keptRef": outcome.kept_ref,
                                    "teardownResults": outcome.teardown_results,
                                    "warnings": warnings,
                                }),
                            },
                        );
                    }
                    Err(err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("archive_workspace_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceArchiveInspectRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_ids = req.workspace_ids;
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    inspect_archive(
                        state.file_guard.lyrel_home(),
                        &state.workspaces,
                        &workspace_ids,
                    )
                })
                .await;
                match res {
                    Ok(Ok(entries)) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceArchiveInspectResponse {
                            payload: json!({
                                "requestId": request_id,
                                "entries": entries,
                            }),
                        },
                    ),
                    Ok(Err(err)) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.archive.inspect.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.archive.inspect.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceArchiveUndoRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_id = req.workspace_id;
            tokio::spawn(async move {
                let res = state
                    .plugins
                    .worktree_managers()
                    .restore_with_fallback(
                        state.file_guard.lyrel_home(),
                        &state.workspaces,
                        &workspace_id,
                    )
                    .await
                    .map(|r| r.workspace);
                match res {
                    Ok(ws) => {
                        state
                            .git_runtime_store
                            .register_workspace(&ws.workspace_id, std::path::Path::new(&ws.cwd));
                        if let Ok(mut archive) = state.workspace_archive_sync.lock() {
                            archive.remove_with_update(&ws.workspace_id, None);
                        }
                        publish_workspace_update(&state, &ws);
                        send_session_json(
                            &sender,
                            &WorkspacesOutbound::WorkspaceArchiveUndoResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "workspace": ws,
                                }),
                            },
                        );
                    }
                    Err(err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.archive.undo.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceRecoveryInspectRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_id = req.workspace_id;
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    inspect_workspace_recovery(&state.workspaces, &workspace_id)
                })
                .await;
                match res {
                    Ok(Ok(info)) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceRecoveryInspectResponse {
                            payload: json!({
                                "requestId": request_id,
                                "recovery": info,
                            }),
                        },
                    ),
                    Ok(Err(err)) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.recovery.inspect.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.recovery.inspect.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceRecoveryRestoreRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_id = req.workspace_id;
            tokio::spawn(async move {
                let res = state
                    .plugins
                    .worktree_managers()
                    .restore_with_fallback(
                        state.file_guard.lyrel_home(),
                        &state.workspaces,
                        &workspace_id,
                    )
                    .await
                    .map(|r| r.workspace);
                match res {
                    Ok(ws) => {
                        state
                            .git_runtime_store
                            .register_workspace(&ws.workspace_id, std::path::Path::new(&ws.cwd));
                        if let Ok(mut archive) = state.workspace_archive_sync.lock() {
                            archive.remove_with_update(&ws.workspace_id, None);
                        }
                        publish_workspace_update(&state, &ws);
                        send_session_json(
                            &sender,
                            &WorkspacesOutbound::WorkspaceRecoveryRestoreResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "workspace": ws,
                                }),
                            },
                        );
                    }
                    Err(err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.recovery.restore.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceBaseBranchSetRequest(req) => {
            let base = req.base_ref;
            match state.workspaces.update_record(&req.workspace_id, move |r| {
                r.base_ref = Some(base);
                r.updated_at =
                    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            }) {
                Ok(ws) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceBaseBranchSetResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "workspace": ws,
                        }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.base_branch.set.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceArchiveListRequest(req) => {
            let include_bg = req.include_background.unwrap_or(false);
            match state
                .workspaces
                .list_archived(req.limit as usize, include_bg)
            {
                Ok(items) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceArchiveListResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "entries": items,
                        }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.archive.list.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceTitleSetRequest(req) => {
            match state.workspaces.set_title(&req.workspace_id, req.title) {
                Ok(ws) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceTitleSetResponse {
                        payload: json!({ "requestId": req.request_id, "workspace": ws }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.title.set.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspacePinSetRequest(req) => {
            match state.workspaces.set_pin(&req.workspace_id, req.pinned) {
                Ok(ws) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspacePinSetResponse {
                        payload: json!({ "requestId": req.request_id, "workspace": ws }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.pin.set.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceMarkUnreadRequest(req) => {
            match state.workspaces.set_unread(&req.workspace_id, true) {
                Ok(ws) => {
                    publish_workspace_update(state, &ws);
                    send_session_json(
                        sender,
                        &WorkspacesOutbound::WorkspaceMarkUnreadResponse {
                            payload: json!({ "requestId": req.request_id, "workspace": ws }),
                        },
                    );
                }
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.mark_unread.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceClearAttentionRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_id = req.workspace_id;
            tokio::spawn(async move {
                match state.workspaces.set_unread(&workspace_id, false) {
                    Ok(ws) => {
                        if let Ok(terms) = state
                            .terminals
                            .list_terminals(None, Some(&workspace_id))
                            .await
                        {
                            for term in terms {
                                // `mark_terminal_read` clears `finished` ONLY and preserves `needs_input`.
                                let _ = state.terminals.mark_terminal_read(&term.terminal_id);
                            }
                        }
                        publish_workspace_update(&state, &ws);
                        send_session_json(
                            &sender,
                            &WorkspacesOutbound::WorkspaceClearAttentionResponse {
                                payload: json!({ "requestId": request_id, "workspace": ws }),
                            },
                        );
                    }
                    Err(err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.clear_attention.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceLabelListRequest(req) => {
            let cursor_gen = req
                .sync
                .as_ref()
                .and_then(|s| s.get("generation"))
                .and_then(Value::as_str);
            let after_seq = req
                .sync
                .as_ref()
                .and_then(|s| s.get("afterSeq"))
                .and_then(Value::as_u64);
            match state.labels.list() {
                Ok(snapshot) => {
                    let synced = state
                        .labels
                        .sequence()
                        .synchronize(&snapshot, cursor_gen, after_seq);
                    send_session_json(
                        sender,
                        &WorkspacesOutbound::WorkspaceLabelListResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "labels": synced.labels,
                                "sync": {
                                    "mode": synced.mode,
                                    "generation": synced.generation,
                                    "headSeq": synced.head_seq,
                                    "removals": synced.removals,
                                },
                            }),
                        },
                    );
                }
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.label.list.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceLabelAssignmentSetRequest(req) => {
            match state
                .labels
                .set_assignment(&req.workspace_id, &req.label, req.assigned)
            {
                Ok(labels) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceLabelAssignmentSetResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "workspaceId": req.workspace_id,
                            "labels": labels,
                        }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.label.assignment.set.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceLabelUpdateRequest(req) => {
            match state
                .labels
                .update_label(&req.name, req.new_name, req.color)
            {
                Ok(label) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceLabelUpdateResponse {
                        payload: json!({ "requestId": req.request_id, "label": label }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.label.update.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceLabelDeleteInspectRequest(req) => {
            match state.labels.inspect_delete(&req.name) {
                Ok(count) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceLabelDeleteInspectResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "name": req.name,
                            "workspaceCount": count,
                        }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.label.delete.inspect.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceLabelDeleteRequest(req) => {
            match state.labels.delete_label(&req.name) {
                Ok(()) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceLabelDeleteResponse {
                        payload: json!({ "requestId": req.request_id, "deleted": true }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.label.delete.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::WorkspaceSetupRunRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_id = req.workspace_id;
            tokio::spawn(async move {
                let workspace = match state.workspaces.get(&workspace_id) {
                    Ok(Some(ws)) => ws,
                    Ok(None) => {
                        send_rpc_error(
                            &sender,
                            &request_id,
                            Some("workspace.setup.run.request"),
                            "workspace_not_found",
                            &format!("Workspace '{workspace_id}' not found"),
                        );
                        return;
                    }
                    Err(err) => {
                        send_rpc_error(
                            &sender,
                            &request_id,
                            Some("workspace.setup.run.request"),
                            err.code(),
                            &err.to_string(),
                        );
                        return;
                    }
                };
                let cwd = std::path::PathBuf::from(&workspace.cwd);
                let repo_root = workspace
                    .repo_root
                    .as_deref()
                    .map(std::path::PathBuf::from)
                    .filter(|p| p.is_dir())
                    .unwrap_or_else(|| cwd.clone());
                let ws_id = workspace.workspace_id.clone();
                let res = tokio::task::spawn_blocking(move || {
                    if crate::git_cli::is_worktree_untrusted(&repo_root) {
                        (true, Vec::new())
                    } else {
                        (
                            false,
                            crate::project_config::run_worktree_setup_commands(
                                &repo_root, &cwd, &ws_id,
                            ),
                        )
                    }
                })
                .await;
                match res {
                    Ok((skipped_untrusted, results)) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceSetupRunResponse {
                            payload: json!({
                                "requestId": request_id,
                                "workspaceId": workspace_id,
                                "skippedUntrusted": skipped_untrusted,
                                "results": results,
                            }),
                        },
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("workspace.setup.run.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceScriptListRequest(req) => {
            match state.workspace_scripts.list_scripts(&req.workspace_id) {
                Ok(scripts) => send_session_json(
                    sender,
                    &WorkspacesOutbound::WorkspaceScriptListResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "workspaceId": req.workspace_id,
                            "scripts": scripts,
                        }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("workspace.script.list.request"),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkspacesInbound::StartWorkspaceScriptRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state
                    .workspace_scripts
                    .start_script(&req.workspace_id, &req.script_name)
                    .await
                {
                    Ok(script) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::StartWorkspaceScriptResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": true,
                                "script": script,
                            }),
                        },
                    ),
                    Err(err) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::StartWorkspaceScriptResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": false,
                                "error": err.to_string(),
                            }),
                        },
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceScriptStartRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state
                    .workspace_scripts
                    .start_script(&req.workspace_id, &req.script_name)
                    .await
                {
                    Ok(script) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptStartResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": true,
                                "script": script,
                            }),
                        },
                    ),
                    Err(err) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptStartResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": false,
                                "error": err.to_string(),
                            }),
                        },
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceScriptStopRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state
                    .workspace_scripts
                    .stop_script(&req.workspace_id, &req.script_name)
                    .await
                {
                    Ok(script) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptStopResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": true,
                                "script": script,
                            }),
                        },
                    ),
                    Err(err) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptStopResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": false,
                                "error": err.to_string(),
                            }),
                        },
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceScriptTunnelOpenRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state
                    .workspace_scripts
                    .open_service_tunnel(&req.workspace_id, &req.script_name, &req.provider_id)
                    .await
                {
                    Ok(tunnel) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptTunnelOpenResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": true,
                                "tunnel": tunnel,
                            }),
                        },
                    ),
                    Err(err) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptTunnelOpenResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": false,
                                "error": err.to_string(),
                            }),
                        },
                    ),
                }
            });
        }
        WorkspacesInbound::WorkspaceScriptTunnelCloseRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            tokio::spawn(async move {
                match state
                    .workspace_scripts
                    .close_service_tunnel(&req.workspace_id, &req.script_name)
                    .await
                {
                    Ok(tunnel) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptTunnelCloseResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": true,
                                "tunnel": tunnel,
                            }),
                        },
                    ),
                    Err(err) => send_session_json(
                        &sender,
                        &WorkspacesOutbound::WorkspaceScriptTunnelCloseResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "workspaceId": req.workspace_id,
                                "scriptName": req.script_name,
                                "ok": false,
                                "error": err.to_string(),
                            }),
                        },
                    ),
                }
            });
        }
        other => {
            send_rpc_error(
                sender,
                "",
                Some(other.wire_type()),
                "not_implemented",
                "Operation not implemented in Slice 1 transport layer",
            );
        }
    }
}

fn spawn_plugin_notification_forwarder(
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let mut rx = state.plugins.notifications().subscribe();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                evt = rx.recv() => match evt {
                    Ok(payload) => {
                        if state.notifications.has_any_presence_tracked() {
                            continue;
                        }
                        send_session_json(
                            &sender,
                            &lyrel_protocol::session::plugins::PluginsOutbound::Notification {
                                payload,
                            },
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    })
}

fn try_handle_lyrel_script_output_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if tag != "lyrel.script.output.request" && tag != "workspace.script.output.request" {
        return false;
    }
    let request_id = raw_json
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if tag.starts_with("lyrel.")
        && let Err(err) = validate_lyrel_extension_tag(tag)
    {
        send_rpc_error(sender, &request_id, Some(tag), "invalid_message", err);
        return true;
    }
    let req: WorkspaceScriptOutputRequest = match serde_json::from_value(raw_json.clone()) {
        Ok(req) => req,
        Err(err) => {
            send_rpc_error(
                sender,
                &request_id,
                Some(tag),
                "invalid_message",
                &err.to_string(),
            );
            return true;
        }
    };
    let project_id = state
        .workspaces
        .get(&req.workspace_id)
        .ok()
        .flatten()
        .and_then(|w| w.project_id);
    if !authz.allows_permission_for(
        DaemonPermission::WorkspaceRead,
        &ResourceTarget::Workspace {
            workspace_id: &req.workspace_id,
            project_id: project_id.as_deref(),
        },
    ) {
        send_rpc_error(
            sender,
            &req.request_id,
            Some(tag),
            "permission_denied",
            "Missing workspace:read permission",
        );
        return true;
    }

    let snap = state
        .workspace_scripts
        .output_snapshot(&req.workspace_id, &req.script_name);
    if tag == "workspace.script.output.request" {
        send_session_json(
            sender,
            &json!({
                "type": "workspace.script.output.response",
                "payload": WorkspaceScriptOutputResponsePayload {
                    request_id: req.request_id,
                    workspace_id: req.workspace_id,
                    script_name: req.script_name,
                    ok: true,
                    text: snap.text,
                    truncated: snap.truncated,
                    max_bytes: snap.max_bytes,
                    error: None,
                },
            }),
        );
    } else {
        send_session_json(
            sender,
            &ScriptOutputOutbound::WorkspaceScriptOutputResponse {
                payload: WorkspaceScriptOutputResponsePayload {
                    request_id: req.request_id,
                    workspace_id: req.workspace_id,
                    script_name: req.script_name,
                    ok: true,
                    text: snap.text,
                    truncated: snap.truncated,
                    max_bytes: snap.max_bytes,
                    error: None,
                },
            },
        );
    }
    true
}

fn try_handle_lyrel_mcp_tool_call_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    caller: &AccessCallerContext,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if tag != "lyrel.mcp.tool_call.request" {
        return false;
    }
    let payload = raw_json.get("payload").unwrap_or(raw_json);
    let request_id = payload
        .get("requestId")
        .or_else(|| raw_json.get("requestId"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if let Err(err) = validate_lyrel_extension_tag(tag) {
        send_rpc_error(sender, &request_id, Some(tag), "invalid_message", err);
        return true;
    }
    let Some(tool_name) = payload
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
    else {
        send_session_json(
            sender,
            &json!({
                "type": "lyrel.mcp.tool_call.response",
                "payload": {
                    "requestId": request_id,
                    "ok": false,
                    "error": {
                        "code": "invalid_message",
                        "message": "Tool 'name' is required",
                    }
                }
            }),
        );
        return true;
    };
    let arguments = payload
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let ext_caller = crate::tool_catalog::ExternalMcpCaller {
        credential_id: caller.credential_id.clone(),
        auth_kind: None,
        permissions: authz.list_permissions(),
    };
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        match state
            .tool_catalog
            .invoke_external_async(&ext_caller, None, &tool_name, arguments)
            .await
        {
            Ok(result) => send_session_json(
                &sender,
                &json!({
                    "type": "lyrel.mcp.tool_call.response",
                    "payload": {
                        "requestId": request_id,
                        "ok": true,
                        "result": result,
                    }
                }),
            ),
            Err(err) => send_session_json(
                &sender,
                &json!({
                    "type": "lyrel.mcp.tool_call.response",
                    "payload": {
                        "requestId": request_id,
                        "ok": false,
                        "error": {
                            "code": err.code(),
                            "message": err.message(),
                        }
                    }
                }),
            ),
        }
    });
    true
}

fn spawn_script_status_forwarder(
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let mut rx = state.workspace_scripts.subscribe_events();
    let mut output_rx = state.workspace_scripts.subscribe_output_events();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                evt = rx.recv() => match evt {
                    Ok(payload) => {
                        if let Ok(val) = serde_json::to_value(payload) {
                            send_session_json(
                                &sender,
                                &WorkspacesOutbound::ScriptStatusUpdate { payload: val },
                            );
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
                out_evt = output_rx.recv() => match out_evt {
                    Ok(payload) => {
                        send_session_json(
                            &sender,
                            &ScriptOutputOutbound::ScriptOutputUpdate { payload },
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    })
}

fn spawn_checkout_status_forwarder(
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let mut rx = state.subscribe_checkout_status();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                evt = rx.recv() => match evt {
                    Ok(payload) => {
                        send_session_json(
                            &sender,
                            &CheckoutForgeOutbound::CheckoutStatusUpdate { payload },
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    })
}

fn spawn_workspace_update_forwarder(
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let mut rx = state.subscribe_workspace_updates();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                evt = rx.recv() => match evt {
                    Ok(payload) => {
                        send_session_json(
                            &sender,
                            &WorkspacesOutbound::WorkspaceUpdate { payload },
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    })
}

fn publish_workspace_update(state: &SharedDaemonState, ws: &WorkspaceRecord) {
    let visibility = if ws.background {
        BackgroundVisibility::Include
    } else {
        BackgroundVisibility::Exclude
    };
    if let Some(val) = workspace_sync_value(ws.clone()) {
        state
            .directory_sync
            .sequence_workspace_change(Some(val), &ws.workspace_id, visibility);
    }
    state.broadcast_workspace_update(ws);
}

fn parse_workspace_isolation(source: &Value) -> Result<WorkspaceIsolation, (&'static str, String)> {
    let isolation = source
        .get("isolation")
        .or_else(|| source.get("kind"))
        .and_then(Value::as_str)
        .unwrap_or("project_directory");

    match isolation {
        "project_directory" | "directory" | "local" => {
            let cwd = source
                .get("cwd")
                .or_else(|| source.get("path"))
                .and_then(Value::as_str)
                .ok_or((
                    "invalid_directory",
                    "workspace source.cwd is required".to_owned(),
                ))?;
            Ok(WorkspaceIsolation::ProjectDirectory {
                cwd: std::path::PathBuf::from(cwd),
            })
        }
        "new_worktree" => {
            let repo_root = source
                .get("repoRoot")
                .or_else(|| source.get("cwd"))
                .or_else(|| source.get("path"))
                .and_then(Value::as_str)
                .ok_or((
                    "invalid_directory",
                    "source.repoRoot is required for new_worktree".to_owned(),
                ))?;
            let base_ref = source
                .get("baseRef")
                .or_else(|| source.get("baseBranch"))
                .and_then(Value::as_str)
                .unwrap_or("HEAD")
                .to_owned();
            let branch_action = match source
                .get("branchAction")
                .and_then(Value::as_str)
                .unwrap_or("branch_off")
            {
                "check_out" | "checkout" => BranchAction::CheckOut,
                _ => BranchAction::BranchOff,
            };
            let branch_name = source
                .get("branchName")
                .or_else(|| source.get("branch"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Ok(WorkspaceIsolation::NewWorktree {
                repo_root: std::path::PathBuf::from(repo_root),
                base_ref,
                branch_action,
                branch_name,
            })
        }
        "existing_worktree" | "worktree" => {
            let path = source
                .get("worktreePath")
                .or_else(|| source.get("path"))
                .or_else(|| source.get("cwd"))
                .and_then(Value::as_str)
                .ok_or((
                    "invalid_directory",
                    "source.path is required for existing_worktree".to_owned(),
                ))?;
            let repo_root = source
                .get("repoRoot")
                .and_then(Value::as_str)
                .map(std::path::PathBuf::from);
            Ok(WorkspaceIsolation::ExistingWorktree {
                worktree_path: std::path::PathBuf::from(path),
                repo_root,
            })
        }
        other => Err((
            "invalid_isolation",
            format!("unsupported workspace isolation: {other}"),
        )),
    }
}

fn handle_checkout_forge_message(
    msg: CheckoutForgeInbound,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match msg {
        CheckoutForgeInbound::DiffSubscribeRequest(req) => {
            crate::diff_service::handle_diff_subscribe(
                req,
                source_id,
                ownership,
                client_subscription_id,
                state,
                sender,
            );
        }
        CheckoutForgeInbound::DiffUnsubscribeRequest(req) => {
            crate::diff_service::handle_diff_unsubscribe(req, source_id, state);
        }
        CheckoutForgeInbound::SubscribeCheckoutDiffRequest(req) => {
            crate::diff_service::handle_subscribe_checkout_diff(
                req,
                source_id,
                ownership,
                client_subscription_id,
                state,
                sender,
            );
        }
        CheckoutForgeInbound::UnsubscribeCheckoutDiffRequest(req) => {
            crate::diff_service::handle_diff_unsubscribe(req, source_id, state);
        }
        CheckoutForgeInbound::CheckoutDiffGetRequest(req) => {
            crate::diff_service::handle_checkout_diff_get(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutStatusRequest(req) => {
            crate::checkout_ops::handle_checkout_status(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutRefreshRequest(req) => {
            crate::checkout_ops::handle_checkout_refresh(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutCommitRequest(req) => {
            crate::checkout_ops::handle_checkout_commit(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutMergeRequest(req) => {
            crate::checkout_ops::handle_checkout_merge(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutMergeFromBaseRequest(req) => {
            crate::checkout_ops::handle_checkout_merge_from_base(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutPullRequest(req) => {
            crate::checkout_ops::handle_checkout_pull(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutPushRequest(req) => {
            crate::checkout_ops::handle_checkout_push(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutDiscardChangesRequest(req) => {
            crate::checkout_ops::handle_checkout_discard_changes(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutSwitchBranchRequest(req) => {
            crate::checkout_ops::handle_checkout_switch_branch(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutRenameBranchRequest(req) => {
            crate::checkout_ops::handle_checkout_rename_branch(req, state, sender);
        }
        CheckoutForgeInbound::StashSaveRequest(req) => {
            crate::checkout_ops::handle_stash_save(req, state, sender);
        }
        CheckoutForgeInbound::StashPopRequest(req) => {
            crate::checkout_ops::handle_stash_pop(req, state, sender);
        }
        CheckoutForgeInbound::StashListRequest(req) => {
            crate::checkout_ops::handle_stash_list(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutCommitsListRequest(req) => {
            crate::checkout_ops::handle_checkout_commits_list(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutCommitFileDiffRequest(req) => {
            crate::checkout_ops::handle_checkout_commit_file_diff(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutPrStatusRequest(req) => {
            crate::forge::handle_checkout_pr_status(req, state, sender);
        }
        CheckoutForgeInbound::PullRequestTimelineRequest(req) => {
            crate::forge::handle_pull_request_timeline(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutPrCreateRequest(req) => {
            crate::forge::handle_checkout_pr_create(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutPrMergeRequest(req) => {
            crate::forge::handle_checkout_pr_merge(req, state, sender);
        }
        CheckoutForgeInbound::CheckoutForgeSetAutoMergeRequest(req) => {
            crate::forge::handle_set_auto_merge(req, false, state, sender);
        }
        // COMPAT(checkoutGithubSetAutoMerge): remove after 2027-01-17.
        CheckoutForgeInbound::CheckoutGithubSetAutoMergeRequest(req) => {
            crate::forge::handle_set_auto_merge(req, true, state, sender);
        }
        CheckoutForgeInbound::CheckoutForgeGetCheckDetailsRequest(req) => {
            crate::forge::handle_get_check_details(req, false, state, sender);
        }
        // COMPAT(githubCheckDetails): remove after 2027-01-17.
        CheckoutForgeInbound::CheckoutGithubGetCheckDetailsRequest(req) => {
            crate::forge::handle_get_check_details(req, true, state, sender);
        }
        CheckoutForgeInbound::ForgeSearchRequest(req) => {
            crate::forge::handle_forge_search(req, false, state, sender);
        }
        // COMPAT(githubSearchRpc): remove after 2027-01-17.
        CheckoutForgeInbound::GithubSearchRequest(req) => {
            crate::forge::handle_forge_search(req, true, state, sender);
        }
        CheckoutForgeInbound::DirectorySuggestionsRequest(req) => {
            handle_directory_suggestions(req.request_id, &req.extra, state, sender);
        }
        CheckoutForgeInbound::CheckoutWorktreesListRequest(req) => {
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let cwd = req.cwd;
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    discover_worktrees(state.file_guard.lyrel_home(), std::path::Path::new(&cwd))
                })
                .await;
                match res {
                    Ok(Ok(worktrees)) => send_session_json(
                        &sender,
                        &CheckoutForgeOutbound::CheckoutWorktreesListResponse {
                            payload: json!({
                                "requestId": request_id,
                                "worktrees": worktrees,
                            }),
                        },
                    ),
                    Ok(Err(err)) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("checkout.worktrees.list.request"),
                        err.code(),
                        &err.to_string(),
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("checkout.worktrees.list.request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        CheckoutForgeInbound::PaseoWorktreeListRequest(req) => {
            let Some(cwd) = req
                .extra
                .get("repoRoot")
                .or_else(|| req.extra.get("cwd"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
            else {
                send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("paseo_worktree_list_request"),
                    "invalid_directory",
                    "cwd or repoRoot is required",
                );
                return;
            };
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    discover_worktrees(state.file_guard.lyrel_home(), std::path::Path::new(&cwd))
                })
                .await;
                match res {
                    Ok(Ok(all)) => {
                        let managed: Vec<_> = all.into_iter().filter(|w| w.managed).collect();
                        send_session_json(
                            &sender,
                            &CheckoutForgeOutbound::PaseoWorktreeListResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "worktrees": managed,
                                }),
                            },
                        );
                    }
                    Ok(Err(err)) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("paseo_worktree_list_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("paseo_worktree_list_request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        CheckoutForgeInbound::CreatePaseoWorktreeRequest(req) => {
            if let Some(fc) = req
                .extra
                .get("forgeCheckout")
                .or_else(|| req.extra.get("forge_checkout"))
                .filter(|v| !v.is_null())
                .cloned()
            {
                crate::forge::handle_create_worktree_from_forge_checkout(req, fc, state, sender);
                return;
            }
            let mut source_obj = serde_json::Map::new();
            for (k, v) in &req.extra {
                source_obj.insert(k.clone(), v.clone());
            }
            source_obj
                .entry("isolation".to_owned())
                .or_insert_with(|| json!("new_worktree"));
            let isolation = match parse_workspace_isolation(&Value::Object(source_obj)) {
                Ok(i) => i,
                Err((code, message)) => {
                    send_rpc_error(
                        sender,
                        &req.request_id,
                        Some("create_paseo_worktree_request"),
                        code,
                        &message,
                    );
                    return;
                }
            };
            let project_id = req
                .extra
                .get("projectId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let title = req
                .extra
                .get("title")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            tokio::spawn(async move {
                if let Err(err) = state
                    .plugins
                    .hooks()
                    .run_blocking(
                        PluginHookName::WorkspaceCreateBefore,
                        json!({
                            "projectId": project_id,
                            "title": title,
                            "isWorktree": true,
                        }),
                        None,
                    )
                    .await
                {
                    send_rpc_error(
                        &sender,
                        &request_id,
                        Some("create_paseo_worktree_request"),
                        &err.code,
                        &err.message,
                    );
                    return;
                }
                if let Err(err) = state
                    .plugins
                    .hooks()
                    .run_blocking(
                        PluginHookName::WorktreeCreateBefore,
                        json!({
                            "projectId": project_id,
                            "title": title,
                        }),
                        None,
                    )
                    .await
                {
                    send_rpc_error(
                        &sender,
                        &request_id,
                        Some("create_paseo_worktree_request"),
                        &err.code,
                        &err.message,
                    );
                    return;
                }
                let res: Result<
                    Result<crate::worktrees::CreateWorkspaceOutcome, (String, String)>,
                    tokio::task::JoinError,
                > = if state.plugins.worktree_managers().has_active_manager() {
                    match isolation {
                        WorkspaceIsolation::NewWorktree {
                            repo_root,
                            base_ref,
                            branch_action,
                            branch_name,
                        } => Ok(state
                            .plugins
                            .worktree_managers()
                            .create_worktree(
                                &state.workspaces,
                                crate::plugins::PluginWorktreeCreateRequest {
                                    workspace_id: format!("ws_{}", uuid::Uuid::new_v4().simple()),
                                    project_id,
                                    repo_root,
                                    base_ref,
                                    branch_action,
                                    branch_name,
                                    title,
                                    background: false,
                                    internal: false,
                                },
                                None,
                            )
                            .await
                            .map_err(|e| (e.code, e.message))),
                        other => {
                            let state_blocking = Arc::clone(&state);
                            tokio::task::spawn_blocking(move || {
                                create_workspace(
                                    state_blocking.file_guard.lyrel_home(),
                                    &state_blocking.workspaces,
                                    CreateWorkspaceOptions {
                                        explicit_id: None,
                                        project_id,
                                        isolation: other,
                                        title,
                                        background: false,
                                        internal: false,
                                    },
                                )
                                .map_err(|e| (e.code().to_owned(), e.to_string()))
                            })
                            .await
                        }
                    }
                } else {
                    let state_blocking = Arc::clone(&state);
                    tokio::task::spawn_blocking(move || {
                        create_workspace(
                            state_blocking.file_guard.lyrel_home(),
                            &state_blocking.workspaces,
                            CreateWorkspaceOptions {
                                explicit_id: None,
                                project_id,
                                isolation,
                                title,
                                background: false,
                                internal: false,
                            },
                        )
                        .map_err(|e| (e.code().to_owned(), e.to_string()))
                    })
                    .await
                };
                match res {
                    Ok(Ok(outcome)) => {
                        let ws_cwd_path = std::path::Path::new(&outcome.workspace.cwd);
                        state.git_runtime_store.register_workspace(
                            &outcome.workspace.workspace_id,
                            ws_cwd_path,
                        );
                        state
                            .checkout_worktree_watcher
                            .register_workspace_async(&outcome.workspace.workspace_id, ws_cwd_path)
                            .await;
                        if let (Some(pid), Some(rr)) = (
                            outcome.workspace.project_id.as_deref(),
                            outcome.workspace.repo_root.as_deref(),
                        ) {
                            state
                                .git_root_watcher
                                .watch_project_root(pid, std::path::Path::new(rr));
                        }
                        if let Err(err) = state
                            .plugins
                            .hooks()
                            .run_blocking(
                                PluginHookName::WorktreeCreateAfter,
                                json!({
                                    "workspaceId": outcome.workspace.workspace_id,
                                    "projectId": outcome.workspace.project_id,
                                    "cwd": outcome.workspace.cwd,
                                    "branch": outcome.workspace.branch,
                                }),
                                None,
                            )
                            .await
                        {
                            send_rpc_error(
                                &sender,
                                &request_id,
                                Some("create_paseo_worktree_request"),
                                &err.code,
                                &err.message,
                            );
                            return;
                        }
                        state.plugins.hooks().emit_fire_and_forget(
                            PluginHookName::WorkspaceCreateAfter,
                            json!({
                                "workspaceId": outcome.workspace.workspace_id,
                                "projectId": outcome.workspace.project_id,
                                "cwd": outcome.workspace.cwd,
                                "kind": outcome.workspace.kind,
                            }),
                        );
                        send_session_json(
                            &sender,
                            &CheckoutForgeOutbound::CreatePaseoWorktreeResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "workspace": outcome.workspace,
                                    "worktreeInclude": outcome.worktree_include,
                                    "setupResults": outcome.setup_results,
                                }),
                            },
                        );
                    }
                    Ok(Err((code, message))) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("create_paseo_worktree_request"),
                        &code,
                        &message,
                    ),
                    Err(join_err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("create_paseo_worktree_request"),
                        "internal_error",
                        &join_err.to_string(),
                    ),
                }
            });
        }
        CheckoutForgeInbound::PaseoWorktreeArchiveRequest(req) => {
            let Some(workspace_id) = req.extra.get("workspaceId").and_then(Value::as_str) else {
                send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("paseo_worktree_archive_request"),
                    "workspace_not_found",
                    "workspaceId is required",
                );
                return;
            };
            let force = req
                .extra
                .get("force")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let state = Arc::clone(state);
            let sender = sender.clone();
            let request_id = req.request_id;
            let workspace_id = workspace_id.to_owned();
            tokio::spawn(async move {
                let warnings = match state
                    .plugins
                    .hooks()
                    .run_blocking(
                        PluginHookName::WorkspaceArchiveBefore,
                        json!({
                            "workspaceId": workspace_id,
                            "force": force,
                        }),
                        None,
                    )
                    .await
                {
                    Ok(hook_outcome) => hook_outcome.warnings,
                    Err(err) => {
                        send_rpc_error(
                            &sender,
                            &request_id,
                            Some("paseo_worktree_archive_request"),
                            &err.code,
                            &err.message,
                        );
                        return;
                    }
                };
                let _archiving_guard = ArchivingScopeGuard::enter(&state, &workspace_id);
                cleanup_workspace_handles_before_archive(&state, &workspace_id).await;
                let res = state
                    .plugins
                    .worktree_managers()
                    .archive_with_fallback(
                        state.file_guard.lyrel_home(),
                        &state.workspaces,
                        &workspace_id,
                        force,
                    )
                    .await
                    .map(|r| r.outcome);
                match res {
                    Ok(outcome) => {
                        state
                            .git_runtime_store
                            .unregister_workspace_by_id(&outcome.workspace.workspace_id);
                        if let Some(val) = workspace_sync_value(outcome.workspace.clone())
                            && let Ok(mut archive) = state.workspace_archive_sync.lock()
                        {
                            archive.replace(val);
                        }
                        publish_workspace_update(&state, &outcome.workspace);
                        state.plugins.hooks().emit_fire_and_forget(
                            PluginHookName::WorkspaceArchiveAfter,
                            json!({
                                "workspaceId": outcome.workspace.workspace_id,
                                "directoryRemoved": outcome.directory_removed,
                                "directoryLeftBehind": outcome.directory_left_behind,
                            }),
                        );
                        send_session_json(
                            &sender,
                            &CheckoutForgeOutbound::PaseoWorktreeArchiveResponse {
                                payload: json!({
                                    "requestId": request_id,
                                    "workspace": outcome.workspace,
                                    "directoryRemoved": outcome.directory_removed,
                                    "directoryLeftBehind": outcome.directory_left_behind,
                                    "leftBehindReason": outcome.left_behind_reason,
                                    "keptRef": outcome.kept_ref,
                                    "teardownResults": outcome.teardown_results,
                                    "warnings": warnings,
                                }),
                            },
                        );
                    }
                    Err(err) => send_rpc_error(
                        &sender,
                        &request_id,
                        Some("paseo_worktree_archive_request"),
                        err.code(),
                        &err.to_string(),
                    ),
                }
            });
        }
        CheckoutForgeInbound::BranchSuggestionsRequest(req) => {
            let Some(cwd) = req
                .extra
                .get("cwd")
                .or_else(|| req.extra.get("repoRoot"))
                .and_then(Value::as_str)
            else {
                send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("branch_suggestions_request"),
                    "invalid_directory",
                    "cwd is required",
                );
                return;
            };
            let query = req
                .extra
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            match crate::git_cli::list_branches(std::path::Path::new(cwd)) {
                Ok(branches) => {
                    let filtered: Vec<String> = if query.is_empty() {
                        branches
                    } else {
                        branches
                            .into_iter()
                            .filter(|b| b.to_ascii_lowercase().contains(&query))
                            .collect()
                    };
                    send_session_json(
                        sender,
                        &CheckoutForgeOutbound::BranchSuggestionsResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "branches": filtered,
                            }),
                        },
                    );
                }
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("branch_suggestions_request"),
                    "git_error",
                    &err.to_string(),
                ),
            }
        }
        CheckoutForgeInbound::ValidateBranchRequest(req) => {
            let Some(cwd) = req
                .extra
                .get("cwd")
                .or_else(|| req.extra.get("repoRoot"))
                .and_then(Value::as_str)
            else {
                send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("validate_branch_request"),
                    "invalid_directory",
                    "cwd is required",
                );
                return;
            };
            let name = req
                .extra
                .get("branch")
                .or_else(|| req.extra.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match crate::git_cli::validate_branch_name(std::path::Path::new(cwd), name) {
                Ok(valid) => send_session_json(
                    sender,
                    &CheckoutForgeOutbound::ValidateBranchResponse {
                        payload: json!({
                            "requestId": req.request_id,
                            "branch": name,
                            "valid": valid,
                        }),
                    },
                ),
                Err(err) => send_rpc_error(
                    sender,
                    &req.request_id,
                    Some("validate_branch_request"),
                    "git_error",
                    &err.to_string(),
                ),
            }
        }
    }
}

fn handle_directory_suggestions(
    request_id: String,
    fields: &std::collections::BTreeMap<String, Value>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let Some(cwd) = fields.get("cwd").and_then(Value::as_str) else {
        send_rpc_error(
            sender,
            &request_id,
            Some("directory_suggestions_request"),
            "invalid_directory",
            "cwd is required",
        );
        return;
    };
    let cwd_path = std::path::Path::new(cwd);
    if state.file_guard.is_path_refused(cwd_path, false) {
        send_rpc_error(
            sender,
            &request_id,
            Some("directory_suggestions_request"),
            CODE_PATH_FORBIDDEN,
            DAEMON_STATE_ACCESS_MESSAGE,
        );
        return;
    }
    let query = fields
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let limit = fields
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let include_files = fields
        .get("includeFiles")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let include_directories = fields
        .get("includeDirectories")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let respect_git_ignore = fields
        .get("respectGitIgnore")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let entries = search_directory_entries(
        &SearchDirectoryEntriesOptions {
            root: cwd_path.to_path_buf(),
            query,
            include_files,
            include_directories,
            respect_git_ignore,
            limit,
            ..SearchDirectoryEntriesOptions::default()
        },
        &state.file_guard,
    );
    send_session_json(
        sender,
        &CheckoutForgeOutbound::DirectorySuggestionsResponse {
            payload: json!({
                "requestId": request_id,
                "entries": entries,
            }),
        },
    );
}

fn handle_sync_message(msg: SyncInbound, state: &Arc<SharedDaemonState>, sender: &OutboundSender) {
    match msg {
        SyncInbound::WorkspaceArchiveSyncRequest(req) => {
            let payload = state
                .workspace_archive_sync
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sync_response(req.request_id, req.sync, None);
            send_session_json(
                sender,
                &SyncOutbound::WorkspaceArchiveSyncResponse { payload },
            );
        }
        SyncInbound::AgentArchiveSyncRequest(req) => {
            let payload = state
                .agent_archive_sync
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sync_response(req.request_id, req.sync, None);
            send_session_json(sender, &SyncOutbound::AgentArchiveSyncResponse { payload });
        }
        SyncInbound::AgentQueueSyncRequest(req) => {
            let payload = state
                .agent_queue_sync
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sync_response(req.request_id, req.sync, None);
            send_session_json(sender, &SyncOutbound::AgentQueueSyncResponse { payload });
        }
    }
}

fn workspace_sync_value(ws: WorkspaceRecord) -> Option<Value> {
    let mut val = serde_json::to_value(ws).ok()?;
    if let Some(obj) = val.as_object_mut()
        && let Some(id) = obj.get("workspaceId").cloned()
    {
        obj.insert("id".to_owned(), id);
    }
    Some(val)
}

#[derive(Default)]
struct ArchivingGuardRegistry {
    workspace_counts: HashMap<String, usize>,
    cwd_counts: HashMap<String, usize>,
}

fn archiving_guard_registry() -> &'static Mutex<ArchivingGuardRegistry> {
    static REGISTRY: OnceLock<Mutex<ArchivingGuardRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(ArchivingGuardRegistry::default()))
}

fn normalize_archiving_cwd_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let stripped = if cfg!(windows) {
        if let Some(unc) = trimmed.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}")
        } else if let Some(local) = trimmed.strip_prefix(r"\\?\") {
            local.to_owned()
        } else {
            trimmed.to_owned()
        }
    } else {
        trimmed.to_owned()
    };
    let mut slashed = stripped.replace('\\', "/");
    while slashed.len() > 1 && slashed.ends_with('/') {
        if cfg!(windows) && slashed.len() == 3 && slashed.as_bytes()[1] == b':' {
            break;
        }
        slashed.pop();
    }
    if cfg!(windows) {
        slashed.to_ascii_lowercase()
    } else {
        slashed
    }
}

fn collect_archiving_cwd_keys(raw: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let lex = normalize_archiving_cwd_key(raw);
    if !lex.is_empty() {
        keys.push(lex);
    }
    let raw_path = std::path::Path::new(raw);
    if let Ok(canon) = std::fs::canonicalize(raw_path) {
        let ck = normalize_archiving_cwd_key(&canon.to_string_lossy());
        if !ck.is_empty() && !keys.contains(&ck) {
            keys.push(ck);
        }
    }
    keys
}

struct ArchivingScopeGuard {
    workspace_id: String,
    cwd_keys: Vec<String>,
}

impl ArchivingScopeGuard {
    fn enter(state: &SharedDaemonState, workspace_id: &str) -> Self {
        let cwd_keys = state
            .workspaces
            .get(workspace_id)
            .ok()
            .flatten()
            .map(|ws| collect_archiving_cwd_keys(&ws.cwd))
            .unwrap_or_default();
        let mut reg = archiving_guard_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *reg.workspace_counts
            .entry(workspace_id.to_owned())
            .or_insert(0) += 1;
        for key in &cwd_keys {
            *reg.cwd_counts.entry(key.clone()).or_insert(0) += 1;
        }
        Self {
            workspace_id: workspace_id.to_owned(),
            cwd_keys,
        }
    }
}

impl Drop for ArchivingScopeGuard {
    fn drop(&mut self) {
        let mut reg = archiving_guard_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(count) = reg.workspace_counts.get_mut(&self.workspace_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                reg.workspace_counts.remove(&self.workspace_id);
            }
        }
        for key in &self.cwd_keys {
            if let Some(count) = reg.cwd_counts.get_mut(key) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    reg.cwd_counts.remove(key);
                }
            }
        }
    }
}

fn cwd_key_is_equal_or_under(candidate: &str, root: &str) -> bool {
    if candidate == root {
        return true;
    }
    if root == "/" {
        return candidate.starts_with('/');
    }
    if root.ends_with('/') {
        candidate.starts_with(root)
    } else {
        candidate.len() > root.len()
            && candidate.starts_with(root)
            && candidate.as_bytes().get(root.len()) == Some(&b'/')
    }
}

fn is_archiving_blocked(workspace_id: Option<&str>, cwd: Option<&str>) -> bool {
    let reg = archiving_guard_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(ws_id) = workspace_id
        && reg.workspace_counts.contains_key(ws_id)
    {
        return true;
    }
    if let Some(raw_cwd) = cwd
        && !reg.cwd_counts.is_empty()
    {
        let keys = collect_archiving_cwd_keys(raw_cwd);
        for candidate in &keys {
            for arch_key in reg.cwd_counts.keys() {
                if cwd_key_is_equal_or_under(candidate, arch_key) {
                    return true;
                }
            }
        }
    }
    false
}

pub(crate) async fn cleanup_workspace_handles_before_archive(
    state: &SharedDaemonState,
    workspace_id: &str,
) {
    let target_ws = state.workspaces.get(workspace_id).ok().flatten();
    let ws_cwd_buf = target_ws.as_ref().map(|ws| std::path::PathBuf::from(&ws.cwd));

    // 1. Unregister from `git_runtime_store` FIRST so no debounced `git_root_watcher` or
    //    `checkout_worktree_watcher` event re-attaches `ws_cwd` during teardown.
    state
        .git_runtime_store
        .unregister_workspace_by_id(workspace_id);

    // 2. Stop any running scripts/services bound to this workspace (including those removed from config).
    state
        .workspace_scripts
        .stop_all_for_workspace(workspace_id)
        .await;

    // 3. Kill all terminals owned by this workspace or running in/under `ws_cwd` and wait for
    //    the worker to confirm child/ConPTY release.
    let _ = state
        .terminals
        .kill_terminals_for_workspace(workspace_id, ws_cwd_buf.as_deref())
        .await;

    // 4. Detach all directory/diff/fs/checkout watchers and invoke `file_observer.unsubscribe_cwd`
    //    as a final catch-all barrier so zero `ReadDirectoryChangesW` handles remain.
    let _ = state
        .checkout_worktree_watcher
        .unwatch_workspace(workspace_id)
        .await;
    if let Some(ref ws_cwd) = ws_cwd_buf {
        let _ = state.checkout_worktree_watcher.unwatch_cwd(ws_cwd).await;
        state.directory_watch.detach_cwd(ws_cwd).await;
        state.diff_service.unsubscribe_cwd(ws_cwd).await;
        state.fs_subscriptions.unsubscribe_cwd(ws_cwd).await;
        let _ = state.file_observer.unsubscribe_cwd(ws_cwd).await;
    }

    // 5. `notify::RecommendedWatcher::drop()` and ConPTY `ClosePseudoConsole` on Windows release
    //    kernel directory handles asynchronously; yield briefly and sweep once more in case any
    //    in-flight subscribe/create task raced into registration just before the archiving guard.
    tokio::time::sleep(Duration::from_millis(150)).await;
    if let Some(ref ws_cwd) = ws_cwd_buf {
        let _ = state
            .terminals
            .kill_terminals_for_workspace(workspace_id, Some(ws_cwd))
            .await;
        state.directory_watch.detach_cwd(ws_cwd).await;
        state.diff_service.unsubscribe_cwd(ws_cwd).await;
        state.fs_subscriptions.unsubscribe_cwd(ws_cwd).await;
        let _ = state.file_observer.unsubscribe_cwd(ws_cwd).await;
    }
}

pub(crate) fn send_session_json_pub<T: serde::Serialize>(sender: &OutboundSender, msg: &T) {
    send_session_json(sender, msg);
}

pub(crate) fn send_rpc_error_pub(
    sender: &OutboundSender,
    request_id: &str,
    request_type: Option<&str>,
    code: &str,
    error: &str,
) {
    send_rpc_error(sender, request_id, request_type, code, error);
}

fn send_session_json<T: serde::Serialize>(sender: &OutboundSender, msg: &T) {
    if let Ok(json_str) = serde_json::to_string(msg)
        && let Ok(raw) = serde_json::value::RawValue::from_string(json_str)
    {
        let _ = sender.send_json(&WsOutboundEnvelope::Session { message: raw });
    }
}

fn send_session_outbound(sender: &OutboundSender, msg: &DaemonOutbound) {
    send_session_json(sender, msg);
}

fn send_rpc_error(
    sender: &OutboundSender,
    request_id: &str,
    request_type: Option<&str>,
    code: &str,
    error: &str,
) {
    let msg = DaemonOutbound::RpcError {
        payload: RpcErrorPayload {
            request_id: request_id.to_owned(),
            request_type: request_type.map(ToOwned::to_owned),
            error: error.to_owned(),
            code: Some(code.to_owned()),
        },
    };
    send_session_outbound(sender, &msg);
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook};
    use crate::database::DaemonDatabase;
    use crate::owned_subscriptions::SessionDelivery;
    use crate::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
    use lyrel_protocol::session::workspaces::WorkspaceIdRequest;
    use tempfile::TempDir;

    #[tokio::test]
    async fn workspace_mark_unread_and_clear_attention_emit_workspace_update_and_persist() {
        let home = TempDir::new().expect("home");
        let ws_dir = TempDir::new().expect("ws_dir");
        let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).expect("open db"));
        let kp = DaemonKeyPair::load_or_generate(home.path()).expect("kp");
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home.path().to_path_buf(),
            "srv_ws_unread_test".to_owned(),
            kp,
            Arc::new(PasswordAttemptLimiter::new(
                PasswordAttemptLimiterConfig::default(),
            )),
            Arc::new(NoopSignInPluginHook),
        ));
        let state = Arc::new(
            SharedDaemonState::initialize(
                db,
                access,
                Arc::new(ActiveSessionRegistry::new()),
                Arc::new(SessionDelivery::new()),
                home.path().to_path_buf(),
            )
            .expect("init state"),
        );

        let ws = state
            .workspaces
            .create_directory_workspace(
                None,
                ws_dir.path(),
                Some("Unread Test".to_owned()),
                false,
                false,
            )
            .expect("create ws");
        assert!(!ws.unread);

        let (tx, mut rx) = mpsc::unbounded_channel();
        let sender = OutboundSender::new(tx, 1024 * 1024, CancellationToken::new());
        let mut update_rx = state.subscribe_workspace_updates();

        handle_workspaces_message(
            WorkspacesInbound::WorkspaceMarkUnreadRequest(WorkspaceIdRequest {
                workspace_id: ws.workspace_id.clone(),
                request_id: "req_unread_1".to_owned(),
            }),
            &state,
            &sender,
        );

        let upd = update_rx
            .recv()
            .await
            .expect("workspace_update after mark_unread");
        assert_eq!(upd["workspace"]["unread"], true);

        let (msg, _) = rx.recv().await.expect("mark_unread response");
        let WsMessage::Text(txt) = msg else {
            panic!("expected text frame");
        };
        let v: Value = serde_json::from_str(&txt).unwrap();
        assert_eq!(v["message"]["type"], "workspace.mark_unread.response");
        assert_eq!(v["message"]["payload"]["workspace"]["unread"], true);
        assert!(state.workspaces.get(&ws.workspace_id).unwrap().unwrap().unread);

        handle_workspaces_message(
            WorkspacesInbound::WorkspaceClearAttentionRequest(WorkspaceIdRequest {
                workspace_id: ws.workspace_id.clone(),
                request_id: "req_clear_1".to_owned(),
            }),
            &state,
            &sender,
        );

        let upd2 = tokio::time::timeout(Duration::from_secs(2), update_rx.recv())
            .await
            .expect("timeout waiting workspace_update after clear_attention")
            .expect("workspace_update after clear_attention");
        assert_eq!(upd2["workspace"]["unread"], false);

        let (msg2, _) = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .expect("timeout waiting clear_attention response")
            .expect("clear_attention response");
        let WsMessage::Text(txt2) = msg2 else {
            panic!("expected text frame");
        };
        let v2: Value = serde_json::from_str(&txt2).unwrap();
        assert_eq!(v2["message"]["type"], "workspace.clear_attention.response");
        assert_eq!(v2["message"]["payload"]["workspace"]["unread"], false);
        assert!(!state.workspaces.get(&ws.workspace_id).unwrap().unwrap().unread);
    }

    #[tokio::test]
    async fn archive_workspace_detaches_watchers_and_removes_worktree_cleanly() {
        use std::process::Command;

        let home = TempDir::new().expect("home");
        let repo_dir = home.path().join("repo");
        std::fs::create_dir_all(&repo_dir).expect("create repo");
        std::fs::write(repo_dir.join("README.md"), "hello\n").expect("write readme");
        let init = Command::new(crate::git_cli::resolved_git_executable())
            .args(["init", "-b", "main"])
            .current_dir(&repo_dir)
            .output()
            .expect("git init");
        if !init.status.success() {
            let init2 = Command::new(crate::git_cli::resolved_git_executable())
                .args(["init"])
                .current_dir(&repo_dir)
                .output()
                .expect("git init fallback");
            assert!(init2.status.success());
        }
        let _ = Command::new(crate::git_cli::resolved_git_executable())
            .args(["config", "user.email", "test@lyrel.dev"])
            .current_dir(&repo_dir)
            .output();
        let _ = Command::new(crate::git_cli::resolved_git_executable())
            .args(["config", "user.name", "Lyrel Test"])
            .current_dir(&repo_dir)
            .output();
        let _ = Command::new(crate::git_cli::resolved_git_executable())
            .args(["add", "README.md"])
            .current_dir(&repo_dir)
            .output();
        let _ = Command::new(crate::git_cli::resolved_git_executable())
            .args(["commit", "-m", "initial"])
            .current_dir(&repo_dir)
            .output();

        let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).expect("open db"));
        let kp = DaemonKeyPair::load_or_generate(home.path()).expect("kp");
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home.path().to_path_buf(),
            "srv_ws_archive_test".to_owned(),
            kp,
            Arc::new(PasswordAttemptLimiter::new(
                PasswordAttemptLimiterConfig::default(),
            )),
            Arc::new(NoopSignInPluginHook),
        ));
        let state = Arc::new(
            SharedDaemonState::initialize(
                db,
                access,
                Arc::new(ActiveSessionRegistry::new()),
                Arc::new(SessionDelivery::new()),
                home.path().to_path_buf(),
            )
            .expect("init state"),
        );

        let created = crate::worktrees::create_workspace(
            state.file_guard.lyrel_home(),
            &state.workspaces,
            crate::worktrees::CreateWorkspaceOptions {
                explicit_id: Some("ws_archive_watch_1".to_owned()),
                project_id: Some("prj_0123456789abcdef".to_owned()),
                isolation: crate::worktrees::WorkspaceIsolation::NewWorktree {
                    repo_root: repo_dir.clone(),
                    base_ref: "main".to_owned(),
                    branch_action: crate::worktrees::BranchAction::BranchOff,
                    branch_name: Some("feat/archive-watch".to_owned()),
                },
                title: Some("Archive Watch Test".to_owned()),
                background: false,
                internal: false,
            },
        )
        .expect("create managed worktree");
        let wt_cwd = std::path::PathBuf::from(&created.workspace.cwd);
        assert!(wt_cwd.is_dir());

        state
            .checkout_worktree_watcher
            .register_workspace_async(&created.workspace.workspace_id, &wt_cwd)
            .await;
        assert_eq!(state.checkout_worktree_watcher.watched_cwd_count(), 1);

        let (tx, mut rx) = mpsc::unbounded_channel();
        let sender = OutboundSender::new(tx, 1024 * 1024, CancellationToken::new());
        let src_id = crate::owned_subscriptions::SourceId::new(1);
        state
            .delivery
            .attach(
                src_id,
                lyrel_protocol::capabilities::SubscriptionOwnership::Modern,
            )
            .expect("attach delivery");
        let ctx = state
            .delivery
            .request_context(src_id, Some("req_sub_1".to_owned()), None)
            .expect("request context");
        let handle = state
            .delivery
            .begin_subscription(
                &ctx,
                "directory-watch",
                None,
                None,
                Arc::new(|| true),
                Arc::new(|| {}),
            )
            .expect("register delivery");
        state
            .directory_watch
            .register(
                wt_cwd.clone(),
                created.workspace.cwd.clone(),
                String::new(),
                handle,
                sender.clone(),
            )
            .await
            .expect("register directory_watch");
        assert_eq!(state.directory_watch.active_subscription_count(), 1);

        let mut update_rx = state.subscribe_workspace_updates();
        handle_workspaces_message(
            WorkspacesInbound::ArchiveWorkspaceRequest(
                lyrel_protocol::session::workspaces::ArchiveWorkspaceRequest {
                    workspace_id: created.workspace.workspace_id.clone(),
                    force: Some(true),
                    request_id: "req_arch_1".to_owned(),
                },
            ),
            &state,
            &sender,
        );

        let upd = tokio::time::timeout(Duration::from_secs(10), update_rx.recv())
            .await
            .expect("timeout waiting workspace_update after archive")
            .expect("workspace_update after archive");
        assert_eq!(
            upd["workspace"]["workspaceId"],
            created.workspace.workspace_id
        );
        assert!(upd["workspace"]["archivedAt"].is_string(), "{upd}");

        let (msg, _) = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("timeout waiting archive_workspace_response")
            .expect("archive_workspace_response");
        let WsMessage::Text(txt) = msg else {
            panic!("expected text frame");
        };
        let v: Value = serde_json::from_str(&txt).unwrap();
        assert_eq!(v["message"]["type"], "archive_workspace_response", "{v}");
        assert_eq!(v["message"]["payload"]["directoryRemoved"], true, "{v}");
        assert_eq!(v["message"]["payload"]["directoryLeftBehind"], false, "{v}");
        assert_eq!(state.checkout_worktree_watcher.watched_cwd_count(), 0);
        assert_eq!(state.directory_watch.active_subscription_count(), 0);
        assert!(!wt_cwd.exists());
    }

    #[test]
    fn archiving_scope_guard_blocks_workspace_and_subdirs_until_dropped() {
        let home = TempDir::new().expect("home");
        let ws_dir = TempDir::new().expect("ws_dir");
        let other_dir = TempDir::new().expect("other_dir");
        let db = Arc::new(DaemonDatabase::open(&home.path().join("lyrel.db")).expect("open db"));
        let kp = DaemonKeyPair::load_or_generate(home.path()).expect("kp");
        let access = Arc::new(AccessService::new(
            Arc::clone(&db),
            home.path().to_path_buf(),
            "srv_ws_guard_test".to_owned(),
            kp,
            Arc::new(PasswordAttemptLimiter::new(
                PasswordAttemptLimiterConfig::default(),
            )),
            Arc::new(NoopSignInPluginHook),
        ));
        let state = Arc::new(
            SharedDaemonState::initialize(
                db,
                access,
                Arc::new(ActiveSessionRegistry::new()),
                Arc::new(SessionDelivery::new()),
                home.path().to_path_buf(),
            )
            .expect("init state"),
        );

        let ws = state
            .workspaces
            .create_directory_workspace(
                None,
                ws_dir.path(),
                Some("Guard Test".to_owned()),
                false,
                false,
            )
            .expect("create ws");
        let sub_dir = ws_dir.path().join("src");
        std::fs::create_dir_all(&sub_dir).expect("mkdir src");

        {
            let _guard = ArchivingScopeGuard::enter(&state, &ws.workspace_id);
            assert!(is_archiving_blocked(Some(&ws.workspace_id), None));
            assert!(is_archiving_blocked(
                None,
                Some(&ws_dir.path().to_string_lossy())
            ));
            assert!(is_archiving_blocked(
                None,
                Some(&sub_dir.to_string_lossy())
            ));
            assert!(!is_archiving_blocked(
                Some("ws_other"),
                Some(&other_dir.path().to_string_lossy())
            ));
        }

        assert!(!is_archiving_blocked(Some(&ws.workspace_id), None));
        assert!(!is_archiving_blocked(
            None,
            Some(&ws_dir.path().to_string_lossy())
        ));
    }
}
