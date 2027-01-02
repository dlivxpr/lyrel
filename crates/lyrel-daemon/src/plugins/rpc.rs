//! Exclusive per-subscriber plugin RPC router, top-level-only bytes validation across WS & IPC,
//! zero-copy `0x20`–`0x22` binary forwarding, and lifecycle/disconnect cleanup.
//!
//! Guarantees:
//! - Zero implicit cross-subscriber fan-out: every `plugin.rpc.subscribe.request` allocates a
//!   unique `subscriptionId`, triggers an independent handler call inside the plugin subprocess,
//!   and owns an isolated event/cancel/close channel.
//! - Caller identity (`accountId`, `clientId`, `isLocal`) is forwarded to the plugin for
//!   secondary authorization on every JSON invoke and subscribe call.
//! - Top-level-only bytes rule enforced on both inbound (WS → Daemon → Plugin) and outbound
//!   (Plugin → Daemon → WS) JSON paths; raw binary payloads (`0x20`–`0x22`) are never logged.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use lyrel_plugin_sdk::protocol::{IpcControlMessage, PluginSdkError, RpcCaller};
use lyrel_protocol::binary::plugin::{PluginFrame, PluginFrameError, encode_plugin_frame};
use lyrel_protocol::session::plugins::{
    PluginRpcClosedPayload, PluginRpcEventPayload, PluginRpcInvokeResponsePayload,
    PluginRpcSubscribeResponsePayload, PluginWireError, PluginsOutbound,
};
use serde_json::{Map, Value};

use crate::context::{SessionFrameSink, send_sink_session_json};
use crate::owned_subscriptions::SourceId;
use crate::plugins::process::PluginProcessHandle;

/// Stable error code returned when nested bytes appear inside a JSON object or array.
pub const ERR_NESTED_BYTES_FORBIDDEN: &str = "nested_bytes_forbidden";

/// Stable error code returned when an invalid binary opcode/direction is received.
pub const ERR_INVALID_BINARY_FRAME: &str = "invalid_binary_frame";

/// Stable error code returned when the target plugin subprocess is not running.
pub const ERR_PLUGIN_NOT_RUNNING: &str = "plugin_not_running";

/// Stable error code returned when the target plugin stops while a request/stream is active.
pub const ERR_PLUGIN_STOPPED: &str = "plugin_stopped";

/// Structured error returned by [`validate_json_no_nested_bytes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NestedBytesError {
    /// Dotted/indexed JSON path where nested bytes were detected.
    pub path: String,
}

impl NestedBytesError {
    /// Converts to a [`PluginWireError`] with stable code [`ERR_NESTED_BYTES_FORBIDDEN`].
    pub fn to_wire(&self) -> PluginWireError {
        PluginWireError {
            code: ERR_NESTED_BYTES_FORBIDDEN.to_owned(),
            message: format!(
                "nested binary value at '{}' is forbidden; bytes may only be sent as a top-level 0x20-0x22 binary frame",
                self.path
            ),
            retryable: Some(false),
        }
    }
}

/// Validates that a JSON value contains no nested binary wrapper markers (`$bytes`,
/// `__lyrelBytes`, `{"$type": "bytes"}`, or JS `Buffer`/`Uint8Array`/`ArrayBuffer` JSON shapes).
pub fn validate_json_no_nested_bytes(value: &Value, label: &str) -> Result<(), NestedBytesError> {
    find_nested_bytes_in_json(value, label).map_or(Ok(()), |path| Err(NestedBytesError { path }))
}

fn find_nested_bytes_in_json(value: &Value, path: &str) -> Option<String> {
    match value {
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                if let Some(found) = find_nested_bytes_in_json(item, &format!("{path}[{idx}]")) {
                    return Some(found);
                }
            }
            None
        }
        Value::Object(map) => {
            if is_nested_bytes_marker(map) {
                return Some(path.to_owned());
            }
            for (key, entry) in map {
                if let Some(found) = find_nested_bytes_in_json(entry, &format!("{path}.{key}")) {
                    return Some(found);
                }
            }
            None
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => None,
    }
}

fn is_nested_bytes_marker(map: &Map<String, Value>) -> bool {
    if map.contains_key("$bytes") || map.contains_key("__lyrelBytes") {
        return true;
    }
    if map.get("$type").and_then(Value::as_str) == Some("bytes") {
        return true;
    }
    if let Some(kind) = map.get("type").and_then(Value::as_str)
        && matches!(kind, "Buffer" | "Uint8Array" | "ArrayBuffer")
        && let Some(data) = map.get("data")
    {
        return matches!(data, Value::Array(_) | Value::String(_));
    }
    false
}

/// Converts a [`PluginFrameError`] into a wire error with stable machine-readable code.
pub fn plugin_frame_error_to_wire(err: &PluginFrameError) -> PluginWireError {
    let code = match err {
        PluginFrameError::NestedBytes { .. } => ERR_NESTED_BYTES_FORBIDDEN,
        PluginFrameError::PayloadTooLarge(_) => "payload_too_large",
        _ => ERR_INVALID_BINARY_FRAME,
    };
    PluginWireError {
        code: code.to_owned(),
        message: err.to_string(),
        retryable: Some(false),
    }
}

fn sdk_error_to_wire(err: PluginSdkError) -> PluginWireError {
    PluginWireError {
        code: err.code,
        message: err.message,
        retryable: err.retryable,
    }
}

struct PendingInvoke {
    client_request_id: String,
    plugin_id: String,
    instance_id: u64,
    source_id: SourceId,
    sender: Arc<dyn SessionFrameSink>,
}

struct PendingSubscribe {
    client_request_id: String,
    subscription_id: String,
    plugin_id: String,
    instance_id: u64,
    source_id: SourceId,
    sender: Arc<dyn SessionFrameSink>,
}

struct ActiveSubscription {
    plugin_id: String,
    instance_id: u64,
    source_id: SourceId,
    sender: Arc<dyn SessionFrameSink>,
    handle: Arc<PluginProcessHandle>,
}

#[derive(Default)]
struct RouterState {
    pending_invokes: HashMap<String, PendingInvoke>,
    pending_subscribes: HashMap<String, PendingSubscribe>,
    subscriptions: HashMap<String, ActiveSubscription>,
}

/// Routes plugin JSON/binary RPC invocations and exclusive per-subscriber subscriptions.
pub struct PluginRpcRouter {
    next_id: AtomicU64,
    state: Mutex<RouterState>,
}

impl Default for PluginRpcRouter {
    fn default() -> Self {
        Self::new()
    }
}

/// Parameters for dispatching a JSON RPC invoke or subscribe call to a plugin subprocess.
pub struct RpcInvocation {
    /// Owning WebSocket client source ID.
    pub source_id: SourceId,
    /// Client outbound sender handle.
    pub sender: Arc<dyn SessionFrameSink>,
    /// Correlating client `requestId`.
    pub client_request_id: String,
    /// Target plugin RPC or subscription method name.
    pub method: String,
    /// Optional JSON input payload (validated for no nested bytes).
    pub input: Option<Value>,
    /// Verified caller identity & origin context for secondary authorization.
    pub caller: RpcCaller,
}

impl PluginRpcRouter {
    /// Creates an empty router.
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            state: Mutex::new(RouterState::default()),
        }
    }

    /// Returns the number of currently active subscriptions (useful for cleanup assertions).
    pub fn active_subscription_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subscriptions
            .len()
    }

    /// Dispatches a JSON `plugin.rpc.invoke.request` to `handle`.
    pub async fn invoke_json(&self, handle: Arc<PluginProcessHandle>, req: RpcInvocation) {
        let RpcInvocation {
            source_id,
            sender,
            client_request_id,
            method,
            input,
            caller,
        } = req;
        if let Some(ref val) = input
            && let Err(err) = validate_json_no_nested_bytes(val, "input")
        {
            send_invoke_error(
                &*sender,
                client_request_id,
                Some(handle.plugin_id.clone()),
                err.to_wire(),
            );
            return;
        }

        let ipc_request_id = self.alloc_id("prpc");
        let plugin_id = handle.plugin_id.clone();
        let instance_id = handle.instance_id;

        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.pending_invokes.insert(
                ipc_request_id.clone(),
                PendingInvoke {
                    client_request_id: client_request_id.clone(),
                    plugin_id: plugin_id.clone(),
                    instance_id,
                    source_id,
                    sender: sender.clone(),
                },
            );
        }

        let msg = IpcControlMessage::RpcInvokeRequest {
            request_id: ipc_request_id.clone(),
            method,
            input,
            caller,
        };
        if let Err(err) = handle.send_control(msg).await {
            let pending = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_invokes
                .remove(&ipc_request_id);
            if let Some(p) = pending {
                send_invoke_error(
                    &*p.sender,
                    p.client_request_id,
                    Some(p.plugin_id),
                    PluginWireError {
                        code: ERR_PLUGIN_NOT_RUNNING.to_owned(),
                        message: err,
                        retryable: Some(true),
                    },
                );
            }
        }
    }

    /// Dispatches a zero-copy `0x22 Input` binary RPC frame to `handle`.
    ///
    /// On success the plugin replies with a `0x21 Output` binary frame routed directly back to
    /// `sender` with zero JSON response following.
    pub async fn invoke_binary(
        &self,
        handle: Arc<PluginProcessHandle>,
        source_id: SourceId,
        sender: Arc<dyn SessionFrameSink>,
        client_request_id: String,
        method: String,
        payload: bytes::Bytes,
    ) {
        let ipc_request_id = self.alloc_id("prpcb");
        let plugin_id = handle.plugin_id.clone();
        let instance_id = handle.instance_id;

        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.pending_invokes.insert(
                ipc_request_id.clone(),
                PendingInvoke {
                    client_request_id,
                    plugin_id: plugin_id.clone(),
                    instance_id,
                    source_id,
                    sender,
                },
            );
        }

        let frame = PluginFrame::Input {
            request_id: ipc_request_id.clone(),
            plugin_id,
            method,
            payload,
        };
        if let Err(err) = handle.send_binary(frame).await {
            let pending = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_invokes
                .remove(&ipc_request_id);
            if let Some(p) = pending {
                send_invoke_error(
                    &*p.sender,
                    p.client_request_id,
                    Some(p.plugin_id),
                    PluginWireError {
                        code: ERR_PLUGIN_NOT_RUNNING.to_owned(),
                        message: err,
                        retryable: Some(true),
                    },
                );
            }
        }
    }

    /// Opens an exclusive per-subscriber RPC subscription on `handle` (zero implicit fan-out).
    pub async fn subscribe(&self, handle: Arc<PluginProcessHandle>, req: RpcInvocation) {
        let RpcInvocation {
            source_id,
            sender,
            client_request_id,
            method,
            input,
            caller,
        } = req;
        if let Some(ref val) = input
            && let Err(err) = validate_json_no_nested_bytes(val, "input")
        {
            send_subscribe_error(&*sender, client_request_id, err.to_wire());
            return;
        }

        let ipc_request_id = self.alloc_id("psubreq");
        let subscription_id = self.alloc_id("psub");
        let plugin_id = handle.plugin_id.clone();
        let instance_id = handle.instance_id;

        // Register the active subscription BEFORE sending the IPC request so early events emitted
        // inside `PluginHandler::subscribe` (before `RpcSubscribeResponse`) are delivered in order!
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.pending_subscribes.insert(
                ipc_request_id.clone(),
                PendingSubscribe {
                    client_request_id,
                    subscription_id: subscription_id.clone(),
                    plugin_id: plugin_id.clone(),
                    instance_id,
                    source_id,
                    sender: sender.clone(),
                },
            );
            guard.subscriptions.insert(
                subscription_id.clone(),
                ActiveSubscription {
                    plugin_id: plugin_id.clone(),
                    instance_id,
                    source_id,
                    sender,
                    handle: Arc::clone(&handle),
                },
            );
        }

        let msg = IpcControlMessage::RpcSubscribeRequest {
            request_id: ipc_request_id.clone(),
            subscription_id: subscription_id.clone(),
            method,
            input,
            caller,
        };
        if let Err(err) = handle.send_control(msg).await {
            let pending = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.subscriptions.remove(&subscription_id);
                guard.pending_subscribes.remove(&ipc_request_id)
            };
            if let Some(p) = pending {
                send_subscribe_error(
                    &*p.sender,
                    p.client_request_id,
                    PluginWireError {
                        code: ERR_PLUGIN_NOT_RUNNING.to_owned(),
                        message: err,
                        retryable: Some(true),
                    },
                );
            }
        }
    }

    /// Cancels a single subscription owned by `source_id` without affecting other subscribers.
    /// Returns `true` if a matching plugin subscription existed and was cancelled.
    pub fn unsubscribe(&self, source_id: SourceId, subscription_id: &str) -> bool {
        let removed = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .subscriptions
                .get(subscription_id)
                .is_some_and(|s| s.source_id == source_id)
            {
                guard.subscriptions.remove(subscription_id)
            } else {
                None
            }
        };

        let Some(sub) = removed else {
            return false;
        };

        let sub_id = subscription_id.to_owned();
        let handle = sub.handle;
        tokio::spawn(async move {
            let _ = handle
                .send_control(IpcControlMessage::RpcUnsubscribe {
                    subscription_id: sub_id,
                })
                .await;
        });

        send_sink_session_json(
            &*sub.sender,
            &PluginsOutbound::RpcClosed {
                payload: PluginRpcClosedPayload {
                    subscription_id: subscription_id.to_owned(),
                    reason: Some("unsubscribed".to_owned()),
                    code: None,
                    message: None,
                },
            },
        );
        true
    }

    /// Cancels every pending invoke and active subscription belonging to a disconnected WS client.
    pub fn detach_source(&self, source_id: SourceId) {
        let detached_subs: Vec<(String, Arc<PluginProcessHandle>)> = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .pending_invokes
                .retain(|_, p| p.source_id != source_id);
            guard
                .pending_subscribes
                .retain(|_, p| p.source_id != source_id);
            let matching_ids: Vec<String> = guard
                .subscriptions
                .iter()
                .filter(|(_, s)| s.source_id == source_id)
                .map(|(id, _)| id.clone())
                .collect();
            matching_ids
                .into_iter()
                .filter_map(|id| guard.subscriptions.remove(&id).map(|s| (id, s.handle)))
                .collect()
        };

        for (sub_id, handle) in detached_subs {
            tokio::spawn(async move {
                let _ = handle
                    .send_control(IpcControlMessage::RpcUnsubscribe {
                        subscription_id: sub_id,
                    })
                    .await;
            });
        }
    }

    /// Fails all pending requests and closes all active subscriptions owned by a stopped or
    /// replaced plugin subprocess instance.
    pub fn cleanup_plugin_instance(&self, plugin_id: &str, instance_id: u64, reason: &str) {
        let (invokes, pending_subs, active_subs) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());

            let inv_keys: Vec<String> = guard
                .pending_invokes
                .iter()
                .filter(|(_, p)| p.plugin_id == plugin_id && p.instance_id == instance_id)
                .map(|(k, _)| k.clone())
                .collect();
            let invokes: Vec<PendingInvoke> = inv_keys
                .into_iter()
                .filter_map(|k| guard.pending_invokes.remove(&k))
                .collect();

            let psub_keys: Vec<String> = guard
                .pending_subscribes
                .iter()
                .filter(|(_, p)| p.plugin_id == plugin_id && p.instance_id == instance_id)
                .map(|(k, _)| k.clone())
                .collect();
            let pending_subs: Vec<PendingSubscribe> = psub_keys
                .into_iter()
                .filter_map(|k| guard.pending_subscribes.remove(&k))
                .collect();

            let sub_keys: Vec<String> = guard
                .subscriptions
                .iter()
                .filter(|(_, s)| s.plugin_id == plugin_id && s.instance_id == instance_id)
                .map(|(k, _)| k.clone())
                .collect();
            let active_subs: Vec<(String, ActiveSubscription)> = sub_keys
                .into_iter()
                .filter_map(|k| guard.subscriptions.remove(&k).map(|s| (k, s)))
                .collect();

            (invokes, pending_subs, active_subs)
        };

        for p in invokes {
            send_invoke_error(
                &*p.sender,
                p.client_request_id,
                Some(p.plugin_id),
                PluginWireError {
                    code: ERR_PLUGIN_STOPPED.to_owned(),
                    message: reason.to_owned(),
                    retryable: Some(true),
                },
            );
        }

        for p in pending_subs {
            send_subscribe_error(
                &*p.sender,
                p.client_request_id,
                PluginWireError {
                    code: ERR_PLUGIN_STOPPED.to_owned(),
                    message: reason.to_owned(),
                    retryable: Some(true),
                },
            );
        }

        for (sub_id, sub) in active_subs {
            send_sink_session_json(
                &*sub.sender,
                &PluginsOutbound::RpcClosed {
                    payload: PluginRpcClosedPayload {
                        subscription_id: sub_id,
                        reason: Some(reason.to_owned()),
                        code: Some(ERR_PLUGIN_STOPPED.to_owned()),
                        message: Some(reason.to_owned()),
                    },
                },
            );
        }
    }

    /// Routes an inbound JSON control message from a plugin subprocess.
    /// Returns `true` if the message belonged to the RPC router and was consumed.
    pub fn handle_plugin_control(
        &self,
        plugin_id: &str,
        instance_id: u64,
        msg: &IpcControlMessage,
    ) -> bool {
        match msg {
            IpcControlMessage::RpcInvokeResponse {
                request_id,
                result,
                binary,
                error,
            } => {
                let pending = {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    match guard.pending_invokes.get(request_id) {
                        Some(p) if p.plugin_id == plugin_id && p.instance_id == instance_id => {
                            guard.pending_invokes.remove(request_id)
                        }
                        _ => None,
                    }
                };
                if let Some(p) = pending {
                    if let Some(err) = error.clone() {
                        send_invoke_error(
                            &*p.sender,
                            p.client_request_id,
                            Some(p.plugin_id),
                            sdk_error_to_wire(err),
                        );
                    } else if let Some(ref val) = *result
                        && let Err(nested) = validate_json_no_nested_bytes(val, "result")
                    {
                        send_invoke_error(
                            &*p.sender,
                            p.client_request_id,
                            Some(p.plugin_id),
                            nested.to_wire(),
                        );
                    } else {
                        send_sink_session_json(
                            &*p.sender,
                            &PluginsOutbound::RpcInvokeResponse {
                                payload: PluginRpcInvokeResponsePayload {
                                    request_id: p.client_request_id,
                                    plugin_id: Some(p.plugin_id),
                                    result: result.clone(),
                                    binary: if *binary { Some(true) } else { None },
                                    error: None,
                                },
                            },
                        );
                    }
                }
                true
            }
            IpcControlMessage::RpcSubscribeResponse {
                request_id,
                subscription_id,
                ok,
                error,
            } => {
                let pending = {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    let matched = match guard.pending_subscribes.get(request_id) {
                        Some(p)
                            if p.plugin_id == plugin_id
                                && p.instance_id == instance_id
                                && p.subscription_id == *subscription_id =>
                        {
                            guard.pending_subscribes.remove(request_id)
                        }
                        _ => None,
                    };
                    if let Some(ref p) = matched
                        && !*ok
                    {
                        guard.subscriptions.remove(&p.subscription_id);
                    }
                    matched
                };
                if let Some(p) = pending {
                    send_sink_session_json(
                        &*p.sender,
                        &PluginsOutbound::RpcSubscribeResponse {
                            payload: PluginRpcSubscribeResponsePayload {
                                request_id: p.client_request_id,
                                subscription_id: if *ok { Some(p.subscription_id) } else { None },
                                ok: *ok,
                                error: error.clone().map(sdk_error_to_wire),
                            },
                        },
                    );
                }
                true
            }
            IpcControlMessage::RpcEvent {
                subscription_id,
                data,
                seq,
            } => {
                if let Err(nested) = validate_json_no_nested_bytes(data, "data") {
                    let removed = {
                        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        match guard.subscriptions.get(subscription_id) {
                            Some(s) if s.plugin_id == plugin_id && s.instance_id == instance_id => {
                                guard.subscriptions.remove(subscription_id)
                            }
                            _ => None,
                        }
                    };
                    if let Some(sub) = removed {
                        let sub_id = subscription_id.clone();
                        let handle = sub.handle;
                        tokio::spawn(async move {
                            let _ = handle
                                .send_control(IpcControlMessage::RpcUnsubscribe {
                                    subscription_id: sub_id,
                                })
                                .await;
                        });
                        let wire_err = nested.to_wire();
                        send_sink_session_json(
                            &*sub.sender,
                            &PluginsOutbound::RpcClosed {
                                payload: PluginRpcClosedPayload {
                                    subscription_id: subscription_id.clone(),
                                    reason: Some(ERR_NESTED_BYTES_FORBIDDEN.to_owned()),
                                    code: Some(wire_err.code),
                                    message: Some(wire_err.message),
                                },
                            },
                        );
                    }
                    return true;
                }

                let target_sender = {
                    let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard
                        .subscriptions
                        .get(subscription_id)
                        .filter(|s| s.plugin_id == plugin_id && s.instance_id == instance_id)
                        .map(|s| s.sender.clone())
                };
                if let Some(sender) = target_sender {
                    send_sink_session_json(
                        &*sender,
                        &PluginsOutbound::RpcEvent {
                            payload: PluginRpcEventPayload {
                                subscription_id: subscription_id.clone(),
                                data: Some(data.clone()),
                                seq: *seq,
                            },
                        },
                    );
                }
                true
            }
            IpcControlMessage::RpcClosed {
                subscription_id,
                reason,
                code,
            } => {
                let removed = {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    match guard.subscriptions.get(subscription_id) {
                        Some(s) if s.plugin_id == plugin_id && s.instance_id == instance_id => {
                            guard.subscriptions.remove(subscription_id)
                        }
                        _ => None,
                    }
                };
                if let Some(sub) = removed {
                    send_sink_session_json(
                        &*sub.sender,
                        &PluginsOutbound::RpcClosed {
                            payload: PluginRpcClosedPayload {
                                subscription_id: subscription_id.clone(),
                                reason: reason.clone(),
                                code: code.clone(),
                                message: None,
                            },
                        },
                    );
                }
                true
            }
            _ => false,
        }
    }

    /// Routes an inbound zero-copy binary frame (`0x20 Event` or `0x21 Output`) from a plugin
    /// subprocess directly to the single owning subscriber or invoker. Never logs payload bytes.
    pub fn handle_plugin_binary(&self, plugin_id: &str, instance_id: u64, frame: PluginFrame) {
        match frame {
            PluginFrame::Event {
                subscription_id,
                payload,
            } => {
                let target_sender = {
                    let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard
                        .subscriptions
                        .get(&subscription_id)
                        .filter(|s| s.plugin_id == plugin_id && s.instance_id == instance_id)
                        .map(|s| s.sender.clone())
                };
                if let Some(sender) = target_sender
                    && let Ok(encoded) = encode_plugin_frame(&PluginFrame::Event {
                        subscription_id,
                        payload,
                    })
                {
                    let _ = sender.send_binary(encoded);
                }
            }
            PluginFrame::Output {
                request_id,
                payload,
            } => {
                let pending = {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    match guard.pending_invokes.get(&request_id) {
                        Some(p) if p.plugin_id == plugin_id && p.instance_id == instance_id => {
                            guard.pending_invokes.remove(&request_id)
                        }
                        _ => None,
                    }
                };
                if let Some(p) = pending
                    && let Ok(encoded) = encode_plugin_frame(&PluginFrame::Output {
                        request_id: p.client_request_id,
                        payload,
                    })
                {
                    let _ = p.sender.send_binary(encoded);
                }
            }
            PluginFrame::Input { .. } => {
                // Plugins must never send inbound `0x22 Input` frames to the daemon.
            }
        }
    }

    fn alloc_id(&self, prefix: &str) -> String {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}_{seq}")
    }
}

/// Sends a structured `plugin.rpc.invoke.response` error envelope to a client socket.
pub fn send_invoke_error(
    sender: &dyn SessionFrameSink,
    request_id: String,
    plugin_id: Option<String>,
    error: PluginWireError,
) {
    send_sink_session_json(
        sender,
        &PluginsOutbound::RpcInvokeResponse {
            payload: PluginRpcInvokeResponsePayload {
                request_id,
                plugin_id,
                result: None,
                binary: None,
                error: Some(error),
            },
        },
    );
}

/// Sends a structured `plugin.rpc.subscribe.response` error envelope to a client socket.
pub fn send_subscribe_error(
    sender: &dyn SessionFrameSink,
    request_id: String,
    error: PluginWireError,
) {
    send_sink_session_json(
        sender,
        &PluginsOutbound::RpcSubscribeResponse {
            payload: PluginRpcSubscribeResponsePayload {
                request_id,
                subscription_id: None,
                ok: false,
                error: Some(error),
            },
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use lyrel_protocol::binary::plugin::{PluginValue, assert_plugin_wire_value};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn validates_nested_bytes_markers_without_false_positives() {
        assert!(
            validate_json_no_nested_bytes(&json!({ "bytes": 1024, "msg": "ok" }), "input").is_ok()
        );
        assert!(validate_json_no_nested_bytes(&json!({ "data": [1, 2, 3] }), "input").is_ok());
        assert!(validate_json_no_nested_bytes(&json!({ "type": "Buffer" }), "input").is_ok());

        let node_buf = json!({ "payload": { "type": "Buffer", "data": [1, 2, 3] } });
        let err = validate_json_no_nested_bytes(&node_buf, "input").unwrap_err();
        assert_eq!(err.path, "input.payload");
        assert_eq!(err.to_wire().code, ERR_NESTED_BYTES_FORBIDDEN);

        let dollar_bytes = json!({ "items": [{ "$bytes": "deadbeef" }] });
        let err = validate_json_no_nested_bytes(&dollar_bytes, "result").unwrap_err();
        assert_eq!(err.path, "result.items[0]");

        let typed_bytes = json!({ "a": { "$type": "bytes", "value": "AQID" } });
        assert_eq!(
            validate_json_no_nested_bytes(&typed_bytes, "data")
                .unwrap_err()
                .path,
            "data.a"
        );

        let uint8 = json!({ "buf": { "type": "Uint8Array", "data": [222, 173] } });
        assert_eq!(
            validate_json_no_nested_bytes(&uint8, "input")
                .unwrap_err()
                .path,
            "input.buf"
        );
    }

    #[test]
    fn plugin_value_top_level_bytes_rule_reuses_protocol_validator() {
        assert!(
            assert_plugin_wire_value(&PluginValue::Bytes(Bytes::from_static(b"ok")), "arg").is_ok()
        );
        let mut map = BTreeMap::new();
        map.insert(
            "nested".to_owned(),
            PluginValue::Bytes(Bytes::from_static(b"no")),
        );
        let err = assert_plugin_wire_value(&PluginValue::Object(map), "arg").unwrap_err();
        assert!(matches!(err, PluginFrameError::NestedBytes { .. }));
    }
}
