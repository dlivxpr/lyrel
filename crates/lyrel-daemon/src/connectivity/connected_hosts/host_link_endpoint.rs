//! Server-side inbound host link endpoint: demultiplexes zero-copy `0x30` virtual channels
//! on Daemon B's physical inbound WebSocket and derives isolated virtual sessions.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use lyrel_protocol::binary::host_route::{decode_host_route_frame, encode_host_route_frame};
use lyrel_protocol::capabilities::ClientCapabilities;
use lyrel_protocol::envelope::{DaemonPermission, WsClientType, WsHelloMessage, WsHelloProducer};
use lyrel_protocol::frame_transport::TransportFrame;
use lyrel_protocol::limits::WS_PROTOCOL_VERSION;
use lyrel_protocol::session::hosts_hub::{
    HostErrorCode, HostsHubOutbound, HostsLinkAckRequest, HostsLinkOpenRequest,
    HostsRouteCloseCode, HostsRouteCloseRequest, HostsRouteClosedPayload, HostsRouteFramePayload,
    format_routed_source_id, validate_host_link_ack_request, validate_host_link_open_request,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::access::{AccessCallerContext, AccessTransport};
use crate::context::{ServerTimingConfig, SharedDaemonState};
use crate::owned_subscriptions::SourceId;
use crate::ws_rpc::{OutboundSender, SessionInbound};

use super::{
    ConnectedHostError, ConnectedHostsConfig, DEFAULT_FLOW_CONTROL_WINDOW_BYTES,
    RoutedSessionContext,
};

// ── Server-side HostLinkEndpoint (runs on Daemon B's physical inbound WS) ────

struct VirtualChannelEntry {
    scope_id: String,
    in_tx: mpsc::UnboundedSender<SessionInbound>,
    hard_close: CancellationToken,
    hello_seen: bool,
    flow_control_enabled: bool,
    window_in_flight: Arc<AtomicUsize>,
    next_seq: u64,
    sent_seqs: BTreeMap<u64, usize>,
    closed: Arc<AtomicBool>,
}

/// Server-side endpoint attached to ONE physical inbound WebSocket on Daemon B.
///
/// Hosts up to `max_channels_per_link` concurrent virtual sessions running the full daemon
/// `run_session_loop` with:
/// - `routed = true` (hard forbids second hop!)
/// - `auth` stripped and replaced by `parent_permissions ∩ hello.session_permissions`
/// - provenance `route:<principal>:<serverId>:<producer>`
/// - per-channel buffer limit & flow control window (overflow closes ONLY that channel!)
pub struct HostLinkEndpoint {
    parent_source_id: SourceId,
    parent_principal_id: String,
    parent_permissions: Vec<DaemonPermission>,
    parent_session_id: String,
    parent_credential_id: Option<String>,
    parent_transport: AccessTransport,
    parent_routed: bool,
    peer_server_id: String,
    parent_sender: OutboundSender,
    max_channels: usize,
    max_channel_buffered_bytes: usize,
    channels: Arc<Mutex<HashMap<String, VirtualChannelEntry>>>,
    closed: AtomicBool,
}

impl HostLinkEndpoint {
    /// Creates a new endpoint bound to one admitted physical WebSocket session.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        parent_source_id: SourceId,
        caller: &AccessCallerContext,
        parent_permissions: Vec<DaemonPermission>,
        parent_transport: AccessTransport,
        parent_routed: bool,
        peer_server_id: String,
        parent_sender: OutboundSender,
        config: &ConnectedHostsConfig,
    ) -> Self {
        Self {
            parent_source_id,
            parent_principal_id: caller.account_id.clone(),
            parent_permissions,
            parent_session_id: caller.session_id.clone(),
            parent_credential_id: caller.credential_id.clone(),
            parent_transport,
            parent_routed,
            peer_server_id,
            parent_sender,
            max_channels: config.max_channels_per_link,
            max_channel_buffered_bytes: config.max_channel_buffered_bytes,
            channels: Arc::new(Mutex::new(HashMap::new())),
            closed: AtomicBool::new(false),
        }
    }

    /// Opens a new virtual channel hosted on this physical link (`hosts.link.open.request`).
    pub fn open_channel(
        &self,
        req: &HostsLinkOpenRequest,
        state: &Arc<SharedDaemonState>,
        timing: ServerTimingConfig,
        shutdown: CancellationToken,
    ) -> Result<(String, bool), ConnectedHostError> {
        validate_host_link_open_request(req)
            .map_err(|err| ConnectedHostError::custom("invalid_message", err.to_string()))?;

        // Hard forbid second hop!
        if self.closed.load(Ordering::Acquire) || self.parent_routed {
            return Err(ConnectedHostError::typed(
                HostErrorCode::UnsupportedCapability,
                "Connected hosts support one hop",
            ));
        }

        let route_id = format!("hlr_{}", Uuid::new_v4().simple());
        let flow_control_enabled = req.flow_control.unwrap_or(false);
        let hard_close = CancellationToken::new();
        let closed_flag = Arc::new(AtomicBool::new(false));
        let window_in_flight = Arc::new(AtomicUsize::new(0));
        let (in_tx, in_rx) = mpsc::unbounded_channel::<SessionInbound>();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<(axum::extract::ws::Message, usize)>();

        let virtual_sender =
            OutboundSender::new(out_tx, self.max_channel_buffered_bytes, hard_close.clone());
        let virtual_buffered = virtual_sender.buffered_counter();

        {
            let mut guard = self.channels.lock().unwrap_or_else(|e| e.into_inner());
            if guard.len() >= self.max_channels {
                return Err(ConnectedHostError::typed(
                    HostErrorCode::ResourceLimit,
                    "Too many host channels on physical link",
                ));
            }
            guard.insert(
                route_id.clone(),
                VirtualChannelEntry {
                    scope_id: req.channel_id.clone(),
                    in_tx,
                    hard_close: hard_close.clone(),
                    hello_seen: false,
                    flow_control_enabled,
                    window_in_flight: Arc::clone(&window_in_flight),
                    next_seq: 1,
                    sent_seqs: BTreeMap::new(),
                    closed: Arc::clone(&closed_flag),
                },
            );
        }

        // Virtual channel writer forwards text frames via `hosts.route.frame` and binary frames
        // zero-copy via `0x30` `host-route` frames. Per-channel overflow closes ONLY this channel.
        let parent_sender = self.parent_sender.clone();
        let channels_map = Arc::clone(&self.channels);
        let rid = route_id.clone();
        let max_ch_bytes = self.max_channel_buffered_bytes;
        let writer_hard_close = hard_close.clone();
        let writer_closed_flag = Arc::clone(&closed_flag);
        let writer_win = Arc::clone(&window_in_flight);
        let writer_task = tokio::spawn(async move {
            let mut close_code: Option<(HostsRouteCloseCode, String)> = None;
            loop {
                tokio::select! {
                    biased;
                    _ = writer_hard_close.cancelled() => {
                        if close_code.is_none() {
                            close_code = Some((
                                HostsRouteCloseCode::ResourceLimit,
                                "Host channel output limit reached".to_owned(),
                            ));
                        }
                        break;
                    }
                    maybe = out_rx.recv() => {
                        let Some((msg, byte_len)) = maybe else { break };
                        if byte_len > 0 {
                            virtual_buffered.fetch_sub(byte_len, Ordering::AcqRel);
                        }
                        match msg {
                            axum::extract::ws::Message::Text(text) => {
                                let out = HostsHubOutbound::HostsRouteFrame {
                                    payload: serde_json::to_value(HostsRouteFramePayload {
                                        subscription_id: rid.clone(),
                                        data: text.to_string(),
                                        binary: false,
                                    })
                                    .unwrap_or(Value::Null),
                                };
                                let env = json!({ "type": "session", "message": out });
                                let encoded_len = env.to_string().len();
                                let cur = virtual_buffered.load(Ordering::Acquire);
                                if encoded_len > max_ch_bytes || cur.saturating_add(encoded_len) > max_ch_bytes {
                                    close_code = Some((
                                        HostsRouteCloseCode::ResourceLimit,
                                        "Virtual channel buffer overflow".to_owned(),
                                    ));
                                    break;
                                }
                                if flow_control_enabled {
                                    let win = writer_win.load(Ordering::Acquire);
                                    if win.saturating_add(encoded_len) > DEFAULT_FLOW_CONTROL_WINDOW_BYTES.max(max_ch_bytes) {
                                        close_code = Some((
                                            HostsRouteCloseCode::ResourceLimit,
                                            "Virtual channel flow-control window exhausted".to_owned(),
                                        ));
                                        break;
                                    }
                                    writer_win.fetch_add(encoded_len, Ordering::AcqRel);
                                    if let Some(ch) = channels_map.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&rid) {
                                        let seq = ch.next_seq;
                                        ch.next_seq += 1;
                                        ch.sent_seqs.insert(seq, encoded_len);
                                    }
                                }
                                if parent_sender.send_json(&env).is_err() {
                                    close_code = Some((
                                        HostsRouteCloseCode::HostOffline,
                                        "Physical link closed".to_owned(),
                                    ));
                                    break;
                                }
                            }
                            axum::extract::ws::Message::Binary(bin) => {
                                // Zero-copy `0x30` pass-through (never base64, never re-compressed).
                                let Ok(frame) = encode_host_route_frame(&rid, &bin) else {
                                    close_code = Some((
                                        HostsRouteCloseCode::ResourceLimit,
                                        "Binary frame exceeds 0x30 host-route size limit".to_owned(),
                                    ));
                                    break;
                                };
                                let flen = frame.len();
                                let cur = virtual_buffered.load(Ordering::Acquire);
                                if flen > max_ch_bytes || cur.saturating_add(flen) > max_ch_bytes {
                                    close_code = Some((
                                        HostsRouteCloseCode::ResourceLimit,
                                        "Virtual channel buffer overflow".to_owned(),
                                    ));
                                    break;
                                }
                                if parent_sender.send_binary(frame).is_err() {
                                    close_code = Some((
                                        HostsRouteCloseCode::HostOffline,
                                        "Physical link closed".to_owned(),
                                    ));
                                    break;
                                }
                            }
                            axum::extract::ws::Message::Close(cf) => {
                                let code = match cf.as_ref().map(|c| c.code) {
                                    Some(1009) => HostsRouteCloseCode::ResourceLimit,
                                    Some(1008) | Some(4401) => HostsRouteCloseCode::PermissionDenied,
                                    _ => HostsRouteCloseCode::HostOffline,
                                };
                                let reason = cf
                                    .map(|c| c.reason.to_string())
                                    .unwrap_or_else(|| "Host channel closed".to_owned());
                                close_code = Some((code, reason));
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
            channels_map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&rid);
            if !writer_closed_flag.swap(true, Ordering::AcqRel) {
                let (code, message) = close_code.unwrap_or((
                    HostsRouteCloseCode::HostOffline,
                    "Host channel closed".to_owned(),
                ));
                let out = HostsHubOutbound::HostsRouteClosed {
                    payload: serde_json::to_value(HostsRouteClosedPayload {
                        subscription_id: rid,
                        code: code.as_str().to_owned(),
                        message,
                    })
                    .unwrap_or(Value::Null),
                };
                let env = json!({ "type": "session", "message": out });
                let _ = parent_sender.send_json(&env);
            }
        });

        let dummy_reader_task = tokio::spawn(async {});
        let routed_ctx = RoutedSessionContext {
            parent_principal_id: self.parent_principal_id.clone(),
            parent_permissions: self.parent_permissions.clone(),
            parent_source_id: self.parent_source_id,
            parent_session_id: self.parent_session_id.clone(),
            parent_credential_id: self.parent_credential_id.clone(),
            peer_server_id: self.peer_server_id.clone(),
            route_id: route_id.clone(),
        };
        let state_clone = Arc::clone(state);
        let child_shutdown = shutdown.child_token();
        let parent_transport = self.parent_transport;
        tokio::spawn(async move {
            crate::ws_rpc::run_routed_session_loop(
                in_rx,
                virtual_sender,
                hard_close,
                writer_task,
                dummy_reader_task,
                state_clone,
                timing,
                child_shutdown,
                parent_transport,
                routed_ctx,
            )
            .await;
        });

        Ok((route_id, flow_control_enabled))
    }

    /// Applies flow-control acknowledgment (`hosts.link.ack.request`).
    pub fn acknowledge(&self, req: &HostsLinkAckRequest) {
        if validate_host_link_ack_request(req).is_err() {
            return;
        }
        let mut guard = self.channels.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ch) = guard.get_mut(&req.route_id)
            && ch.flow_control_enabled
        {
            let acked_seqs: Vec<u64> = ch
                .sent_seqs
                .range(..=req.sequence)
                .map(|(k, _)| *k)
                .collect();
            let mut freed = 0usize;
            for seq in acked_seqs {
                if let Some(b) = ch.sent_seqs.remove(&seq) {
                    freed = freed.saturating_add(b);
                }
            }
            if freed > 0 {
                let prev = ch.window_in_flight.load(Ordering::Acquire);
                ch.window_in_flight
                    .store(prev.saturating_sub(freed), Ordering::Release);
            }
        }
    }

    /// Feeds a JSON text frame (`hosts.route.frame.request`) into the target virtual channel.
    pub fn feed_text(&self, route_id: &str, data: &str) -> bool {
        let mut guard = self.channels.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ch) = guard.get_mut(route_id) else {
            return false;
        };
        if ch.closed.load(Ordering::Acquire) {
            return false;
        }
        let payload = if !ch.hello_seen {
            ch.hello_seen = true;
            match transform_server_virtual_hello(
                data,
                &self.parent_principal_id,
                &self.peer_server_id,
            ) {
                Ok(t) => t,
                Err(_) => {
                    let hc = ch.hard_close.clone();
                    hc.cancel();
                    return true;
                }
            }
        } else {
            data.to_owned()
        };
        let _ = ch
            .in_tx
            .send(SessionInbound::Frame(TransportFrame::Text(payload)));
        true
    }

    /// Feeds a binary `0x30` `host-route` frame zero-copy into its virtual channel.
    pub fn feed_binary(&self, raw: Bytes) -> bool {
        let Ok(decoded) = decode_host_route_frame(raw) else {
            return false;
        };
        let guard = self.channels.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ch) = guard.get(&decoded.route_id) else {
            return false;
        };
        if ch.closed.load(Ordering::Acquire) {
            return true;
        }
        let _ = ch.in_tx.send(SessionInbound::Frame(TransportFrame::Binary(
            decoded.payload,
        )));
        true
    }

    /// Closes matching virtual channel(s) by `route_id` or `scope_id`.
    pub fn close_matching(&self, req: &HostsRouteCloseRequest) -> bool {
        let to_close: Vec<(
            String,
            CancellationToken,
            mpsc::UnboundedSender<SessionInbound>,
        )> = {
            let mut guard = self.channels.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = guard
                .iter()
                .filter(|(id, ch)| {
                    req.route_id.as_deref() == Some(id.as_str())
                        || req
                            .scope_id
                            .as_deref()
                            .is_some_and(|sid| sid == ch.scope_id)
                })
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter()
                .filter_map(|k| guard.remove(&k).map(|ch| (k, ch.hard_close, ch.in_tx)))
                .collect()
        };
        let had_any = !to_close.is_empty();
        for (_id, hc, tx) in to_close {
            let _ = tx.send(SessionInbound::PeerClosed);
            hc.cancel();
        }
        had_any
    }

    /// Closes ALL virtual channels hosted on this physical link (parent disconnect/revocation).
    pub fn close_all(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let drained: Vec<(
            String,
            CancellationToken,
            Arc<AtomicBool>,
            mpsc::UnboundedSender<SessionInbound>,
        )> = {
            let mut guard = self.channels.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .drain()
                .map(|(k, ch)| (k, ch.hard_close, ch.closed, ch.in_tx))
                .collect()
        };
        for (_id, hc, closed, tx) in drained {
            closed.store(true, Ordering::Release);
            let _ = tx.send(SessionInbound::PeerClosed);
            hc.cancel();
        }
    }
}

/// Rewrites the initial `hello` inside a virtual host channel on Daemon B:
/// - strips `auth` and `invite` (caller cannot re-authenticate or escalate!)
/// - forces `routed = true` (hard forbids second hop!)
/// - hashes `clientId` as `link-<sha256([parent_principal_id, clientId])>`
/// - preserves `producer` (falling back to parent `peer_server_id` + original `clientId`).
fn transform_server_virtual_hello(
    raw: &str,
    parent_principal_id: &str,
    peer_server_id: &str,
) -> Result<String, ConnectedHostError> {
    let mut val: Value = serde_json::from_str(raw).map_err(|_| {
        ConnectedHostError::typed(HostErrorCode::InvalidMessage, "Malformed virtual hello")
    })?;
    let mut hello: WsHelloMessage = serde_json::from_value(val.clone()).map_err(|_| {
        ConnectedHostError::typed(
            HostErrorCode::InvalidMessage,
            "Invalid virtual hello schema",
        )
    })?;
    if hello.protocol_version != WS_PROTOCOL_VERSION as i64 {
        return Err(ConnectedHostError::typed(
            HostErrorCode::UnsupportedCapability,
            "Incompatible virtual hello protocol version",
        ));
    }
    let original_client_id = hello.client_id.clone();
    let mut hasher = Sha256::new();
    let pair =
        serde_json::to_string(&[parent_principal_id, &original_client_id]).unwrap_or_default();
    hasher.update(pair.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hello.client_id = format!("link-{hex}");
    hello.auth = None;
    hello.invite = None;
    hello.routed = Some(true);
    if hello.producer.is_none() {
        hello.producer = Some(WsHelloProducer {
            server_id: peer_server_id.to_owned(),
            source_id: original_client_id,
        });
    }
    // Re-attach the outer envelope tag `"type": "hello"` (WsHelloMessage does not carry it).
    val = serde_json::to_value(&hello).unwrap_or(val);
    if let Some(obj) = val.as_object_mut() {
        obj.insert("type".to_owned(), Value::String("hello".to_owned()));
    }
    let _ = (WsClientType::Cli, ClientCapabilities::default());
    Ok(val.to_string())
}

/// Computes the canonical provenance qualified name `route:<principal>:<serverId>:<producer>`.
pub fn compute_routed_source_id(
    routed_ctx: &RoutedSessionContext,
    hello_producer: Option<&WsHelloProducer>,
    fallback_producer: &str,
) -> String {
    let origin_server = hello_producer
        .map(|p| p.server_id.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(routed_ctx.peer_server_id.as_str());
    let origin_producer = hello_producer
        .map(|p| p.source_id.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_producer);
    let safe_principal = if routed_ctx.parent_principal_id.is_empty() {
        "unknown"
    } else {
        routed_ctx.parent_principal_id.as_str()
    };
    let safe_server = if origin_server.is_empty() {
        "unknown"
    } else {
        origin_server
    };
    let safe_producer = if origin_producer.is_empty() {
        "unknown"
    } else {
        origin_producer
    };
    format_routed_source_id(safe_principal, safe_server, safe_producer)
        .unwrap_or_else(|_| format!("route:{safe_principal}:{safe_server}:{safe_producer}"))
}
