//! Inbound logical frame demultiplexing (routes, plugin binary, terminal, diff, RPC waiters)
//! and disconnect fan-out finalization.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use lyrel_protocol::binary::diff::DiffOpcode;
use lyrel_protocol::binary::host_route::{HOST_ROUTE_OPCODE, decode_host_route_frame};
use lyrel_protocol::binary::plugin::{PluginFrame, PluginFrameOpcode, decode_plugin_frame};
use lyrel_protocol::binary::terminal::{TerminalStreamOpcode, decode_terminal_stream_frame};
use lyrel_protocol::envelope::{WsOutboundEnvelope, decode_outbound_envelope};
use lyrel_protocol::frame_transport::{FRAME_TRANSPORT_OPCODE, FrameTransport, TransportFrame};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use super::ws_connection::{
    ConnectionEvent, PendingPluginRpcMap, PendingRpc, PendingStream, PluginRpcWireResult, RouteMap,
    RoutedInbound,
};
use crate::diff_assembler::{DiffSlotMeta, DiffStreamAssembler};
use crate::error::{connection_lost_error, daemon_rpc_error};
use crate::keepalive::{InFlightFailureAction, classify_connection_loss};
use crate::terminal_bridge::TerminalSlotBridge;

#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_logical_frame(
    raw: TransportFrame,
    frame_transport: &mut Option<FrameTransport>,
    pending: &Arc<Mutex<HashMap<String, PendingRpc>>>,
    pending_streams: &Arc<Mutex<HashMap<String, PendingStream>>>,
    pending_plugin_rpc: &PendingPluginRpcMap,
    routes: &RouteMap,
    bridge: &Arc<Mutex<TerminalSlotBridge>>,
    diff: &Arc<Mutex<DiffStreamAssembler>>,
    pending_diff_cwd: &Arc<Mutex<HashMap<String, String>>>,
    server_id: &str,
    event_tx: &mpsc::UnboundedSender<ConnectionEvent>,
) -> Result<(), String> {
    let is_ft = matches!(
        &raw,
        TransportFrame::Binary(b) if b.first() == Some(&FRAME_TRANSPORT_OPCODE)
    );
    let logical = if is_ft {
        let Some(ft) = frame_transport.as_mut() else {
            return Ok(());
        };
        match ft.decode_inbound(raw) {
            Ok(Some(done)) => done,
            Ok(None) => return Ok(()),
            Err(err) => return Err(format!("FrameTransport error: {err}")),
        }
    } else {
        raw
    };

    if let TransportFrame::Text(text) = logical {
        let Ok(env) = decode_outbound_envelope(&text) else {
            return Ok(());
        };
        match env {
            WsOutboundEnvelope::Pong => {
                let _ = event_tx.send(ConnectionEvent::PongReceived);
            }
            WsOutboundEnvelope::Session { message } => {
                let Ok(val) = serde_json::from_str::<Value>(message.get()) else {
                    return Ok(());
                };
                let msg_type = val.get("type").and_then(Value::as_str).unwrap_or("");

                // Demux inbound `hosts.route.frame` / `hosts.route.closed` for virtual routes.
                if msg_type == "hosts.route.frame"
                    && let Some(payload) = val.get("payload")
                    && let Some(sub_id) = payload.get("subscriptionId").and_then(Value::as_str)
                {
                    let sender = routes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get(sub_id)
                        .cloned();
                    if let Some(tx) = sender {
                        if payload.get("binary").and_then(Value::as_bool) == Some(true) {
                            routes
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(sub_id);
                            let _ = tx.send(RoutedInbound::Closed {
                                code: "protocol_error".to_owned(),
                                message: "binary route frames must use 0x30 opcode".to_owned(),
                            });
                        } else if let Some(data) = payload.get("data").and_then(Value::as_str) {
                            let _ = tx.send(RoutedInbound::Text(data.to_owned()));
                        }
                        return Ok(());
                    }
                }
                if msg_type == "hosts.route.closed"
                    && let Some(payload) = val.get("payload")
                    && let Some(sub_id) = payload.get("subscriptionId").and_then(Value::as_str)
                {
                    let removed = routes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(sub_id);
                    if let Some(tx) = removed {
                        let code = payload
                            .get("code")
                            .and_then(Value::as_str)
                            .unwrap_or("host_offline")
                            .to_owned();
                        let msg = payload
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("route closed")
                            .to_owned();
                        let _ = tx.send(RoutedInbound::Closed { code, message: msg });
                        return Ok(());
                    }
                }

                if msg_type == "subscribe_terminal_response"
                    && let Some(payload) = val.get("payload")
                    && let (Some(tid), Some(slot)) = (
                        payload.get("terminalId").and_then(Value::as_str),
                        payload.get("slot").and_then(Value::as_u64),
                    )
                    && slot > 0
                    && slot <= u8::MAX as u64
                {
                    bridge
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .register_slot(slot as u8, tid.to_owned());
                }
                let req_id = val
                    .get("payload")
                    .and_then(|p| p.get("requestId"))
                    .and_then(Value::as_str)
                    .or_else(|| val.get("requestId").and_then(Value::as_str));

                if (msg_type == "diff.subscribe.response"
                    || msg_type == "subscribe_checkout_diff_response")
                    && let Some(payload) = val.get("payload")
                    && let Some(slot) = payload.get("slot").and_then(Value::as_u64)
                    && slot <= u8::MAX as u64
                {
                    let cwd = req_id
                        .and_then(|rid| {
                            pending_diff_cwd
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
                    diff.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .register_slot(
                            slot as u8,
                            DiffSlotMeta {
                                server_id: server_id.to_owned(),
                                cwd,
                                compare_key,
                                subscription_id,
                            },
                        );
                }

                if let Some(rid) = req_id {
                    // Streaming RPCs deliver zero or more `update_type` frames before
                    // resolving and removing the pending stream entry on final response.
                    let stream_update_tx = {
                        let map = pending_streams.lock().unwrap_or_else(|e| e.into_inner());
                        map.get(rid).and_then(|s| {
                            if s.update_type == msg_type {
                                Some(s.update_tx.clone())
                            } else {
                                None
                            }
                        })
                    };
                    if let Some(tx) = stream_update_tx {
                        let _ = tx.send(val);
                        return Ok(());
                    }
                    let stream_waiter = pending_streams
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(rid);
                    if let Some(pending_stream) = stream_waiter {
                        if msg_type == "rpc_error" {
                            let payload = val.get("payload").unwrap_or(&val);
                            let code = payload.get("code").and_then(Value::as_str);
                            let err_msg = payload
                                .get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("daemon RPC error");
                            let _ = pending_stream.done_tx.send(Err(daemon_rpc_error(
                                Some(server_id),
                                Some(rid),
                                code,
                                err_msg,
                            )));
                        } else {
                            let _ = pending_stream.done_tx.send(Ok(val));
                        }
                        return Ok(());
                    }

                    let plugin_waiter = pending_plugin_rpc
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(rid);
                    if let Some(tx) = plugin_waiter {
                        if msg_type == "rpc_error" {
                            let payload = val.get("payload").unwrap_or(&val);
                            let code = payload.get("code").and_then(Value::as_str);
                            let err_msg = payload
                                .get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("daemon RPC error");
                            let _ = tx.send(Err(daemon_rpc_error(
                                Some(server_id),
                                Some(rid),
                                code,
                                err_msg,
                            )));
                        } else {
                            let _ = tx.send(Ok(PluginRpcWireResult::Json(val)));
                        }
                        return Ok(());
                    }

                    let waiter = pending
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
                                Some(server_id),
                                Some(rid),
                                code,
                                err_msg,
                            )));
                        } else {
                            let _ = pending_rpc.tx.send(Ok(val));
                        }
                        return Ok(());
                    }
                }
                let _ = event_tx.send(ConnectionEvent::SessionNotification(val));
            }
            _ => {}
        }
    } else if let TransportFrame::Binary(bytes) = logical
        && let Some(&op_byte) = bytes.first()
    {
        if op_byte == HOST_ROUTE_OPCODE {
            // Zero-copy 0x30 binary routing into matching virtual route.
            if let Ok(decoded) = decode_host_route_frame(bytes) {
                let sender = routes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&decoded.route_id)
                    .cloned();
                if let Some(tx) = sender {
                    let _ = tx.send(RoutedInbound::Binary(decoded.payload));
                }
            }
        } else if PluginFrameOpcode::from_byte(op_byte).is_some() {
            if let Ok(frame) = decode_plugin_frame(bytes) {
                match frame {
                    PluginFrame::Event {
                        subscription_id,
                        payload,
                    } => {
                        let _ = event_tx.send(ConnectionEvent::PluginBinaryEvent {
                            subscription_id,
                            payload,
                        });
                    }
                    PluginFrame::Output {
                        request_id,
                        payload,
                    } => {
                        let waiter = pending_plugin_rpc
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&request_id);
                        if let Some(tx) = waiter {
                            let _ = tx.send(Ok(PluginRpcWireResult::Binary(payload)));
                        }
                    }
                    PluginFrame::Input { .. } => {}
                }
            }
        } else if TerminalStreamOpcode::from_byte(op_byte).is_some() {
            if let Ok(frame) = decode_terminal_stream_frame(bytes) {
                let events = bridge
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .ingest_binary_frame(frame);
                for ev in events {
                    let _ = event_tx.send(ConnectionEvent::TerminalStream(ev));
                }
            }
        } else if DiffOpcode::from_byte(op_byte).is_some()
            && let Ok(Some(ev)) = diff
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .ingest_bytes(&bytes)
        {
            let _ = event_tx.send(ConnectionEvent::DiffStream(ev));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_disconnected(
    alive: &Arc<AtomicBool>,
    pending: &Arc<Mutex<HashMap<String, PendingRpc>>>,
    pending_streams: &Arc<Mutex<HashMap<String, PendingStream>>>,
    pending_plugin_rpc: &PendingPluginRpcMap,
    routes: &RouteMap,
    bridge: &Arc<Mutex<TerminalSlotBridge>>,
    diff: &Arc<Mutex<DiffStreamAssembler>>,
    pending_diff_cwd: &Arc<Mutex<HashMap<String, String>>>,
    server_id: &str,
    disconnect_reason: String,
    event_tx: &mpsc::UnboundedSender<ConnectionEvent>,
) {
    bridge.lock().unwrap_or_else(|e| e.into_inner()).clear();
    diff.lock().unwrap_or_else(|e| e.into_inner()).clear();
    pending_diff_cwd
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    alive.store(false, Ordering::Release);

    // Cascade parent link drop to every multiplexed routed virtual channel.
    let drained_routes: Vec<(String, mpsc::UnboundedSender<RoutedInbound>)> = {
        let mut map = routes.lock().unwrap_or_else(|e| e.into_inner());
        map.drain().collect()
    };
    for (_, tx) in drained_routes {
        let _ = tx.send(RoutedInbound::Closed {
            code: "host_offline".to_owned(),
            message: disconnect_reason.clone(),
        });
    }

    let drained_streams: Vec<(String, PendingStream)> = {
        let mut map = pending_streams.lock().unwrap_or_else(|e| e.into_inner());
        map.drain().collect()
    };
    for (rid, stream) in drained_streams {
        let err = match classify_connection_loss(server_id, &rid, true, &disconnect_reason) {
            InFlightFailureAction::ConnectionLostUnknownOutcome { error, .. }
            | InFlightFailureAction::ConnectionLostIdempotent { error }
            | InFlightFailureAction::TimeoutKeepConnection { error } => error,
        };
        let _ = stream.done_tx.send(Err(err));
    }

    let drained_plugin_rpcs: Vec<(String, oneshot::Sender<Result<PluginRpcWireResult, String>>)> = {
        let mut map = pending_plugin_rpc.lock().unwrap_or_else(|e| e.into_inner());
        map.drain().collect()
    };
    for (rid, tx) in drained_plugin_rpcs {
        let _ = tx.send(Err(connection_lost_error(
            server_id,
            Some(&rid),
            &disconnect_reason,
        )));
    }

    let drained: Vec<(String, PendingRpc)> = {
        let mut map = pending.lock().unwrap_or_else(|e| e.into_inner());
        map.drain().collect()
    };
    for (rid, rpc) in drained {
        let err =
            match classify_connection_loss(server_id, &rid, rpc.idempotent, &disconnect_reason) {
                InFlightFailureAction::ConnectionLostUnknownOutcome { error, .. }
                | InFlightFailureAction::ConnectionLostIdempotent { error }
                | InFlightFailureAction::TimeoutKeepConnection { error } => error,
            };
        let _ = rpc.tx.send(Err(err));
    }
    let _ = event_tx.send(ConnectionEvent::Disconnected {
        reason: disconnect_reason,
    });
}
