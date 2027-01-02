//! Physical and routed WebSocket session loop, keepalive lease isolation, and per-connection
//! FIFO `FrameTransport` (`0x31`) codec offload.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axum::extract::ws::{Message as WsMessage, WebSocket};
use futures_util::{SinkExt, StreamExt};
use lyrel_protocol::binary::file_transfer::FileTransferOpcode;
use lyrel_protocol::binary::host_route::HOST_ROUTE_OPCODE;
use lyrel_protocol::binary::plugin::{PLUGIN_OPCODE_RESERVED_END, PLUGIN_OPCODE_RESERVED_START};
use lyrel_protocol::binary::terminal::TerminalStreamOpcode;
use lyrel_protocol::capabilities::SessionCapsBinding;
use lyrel_protocol::close_codes::DaemonCloseCode;
use lyrel_protocol::frame_transport::{
    DeflateRawCodec, FRAME_TRANSPORT_OPCODE, FrameTransport, FrameTransportConfig, TransportFrame,
};
use serde_json::json;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::admission_handshake::{HandshakeState, handle_text_envelope};
use super::dispatcher::handle_binary_file_transfer;
use super::outbound_sender::OutboundSender;
use super::terminals::{TerminalWsState, handle_binary_terminal_frame};
use crate::access::{AccessTransport, ActiveSessionToken};
use crate::authorization::AuthorizationService;
use crate::connected_hosts::{HostLinkEndpoint, RoutedSessionContext};
use crate::context::{ServerTimingConfig, SharedDaemonState};
use crate::file_transfer::FileTransferSession;
use crate::owned_subscriptions::SourceId;
use lyrel_plugin_sdk::hooks::PluginHookName;

static NEXT_SOURCE_ID: AtomicU64 = AtomicU64::new(1);

///
/// Unclaimed until the first top-level `{"type":"ping"}` arrives; once claimed, **any** inbound
/// frame renews the lease. Session-layer RTT `ping`/`pong` does NOT claim an unclaimed lease.
pub(crate) struct SocketLease {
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

    pub(crate) fn claim_and_renew(&self) {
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

pub(crate) enum SessionInbound {
    Frame(TransportFrame),
    PeerClosed,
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

pub(crate) enum FrameOutcome {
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
                    super::plugins::handle_binary_plugin_frame(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{
        AccessService, ActiveSessionRegistry, DaemonKeyPair, NoopSignInPluginHook,
    };
    use crate::database::DaemonDatabase;
    use crate::owned_subscriptions::SessionDelivery;
    use crate::password_limiter::{PasswordAttemptLimiter, PasswordAttemptLimiterConfig};
    use crate::ws_rpc::workspace_archive_guard::{ArchivingScopeGuard, is_archiving_blocked};
    use crate::ws_rpc::workspaces::handle_workspaces_message;
    use lyrel_protocol::session::workspaces::WorkspaceIdRequest;
    use lyrel_protocol::session::workspaces::WorkspacesInbound;
    use serde_json::Value;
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
        assert!(
            state
                .workspaces
                .get(&ws.workspace_id)
                .unwrap()
                .unwrap()
                .unread
        );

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
        assert!(
            !state
                .workspaces
                .get(&ws.workspace_id)
                .unwrap()
                .unwrap()
                .unread
        );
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
                sender.as_sink(),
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
            assert!(is_archiving_blocked(None, Some(&sub_dir.to_string_lossy())));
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
