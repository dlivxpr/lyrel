//! Plugin-registered `TunnelProvider` bridge into shared [`TunnelManager`].
//!
//! Guarantees:
//! - Rejects protected built-in tunnel IDs (`cloudflared-tunnel`, `tailscale-funnel`, `cloudflared`).
//! - Reports `connecting` and `ready` updates along with [`TunnelStability`].
//! - Immediately cancels, cleans up, and sends `__lyrel.tunnel.close` on `close_exposure`,
//!   open cancellation/timeout, or plugin exit/disable/remove.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;

use lyrel_plugin_sdk::extensions::TunnelProviderDescriptor;
use lyrel_plugin_sdk::protocol::{IpcControlMessage, RpcCaller};
use lyrel_protocol::plugin_manifest::is_protected_builtin_plugin_id;
use lyrel_protocol::session::plugins::PluginLogLevel;
use lyrel_protocol::session::tunnels::{
    TunnelExposureTarget, TunnelProviderAvailability, TunnelProviderInfo, TunnelStability,
};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::access::plugin_service_account;
use crate::plugins::PluginRuntimeService;
use crate::plugins::process::{PluginExitStatus, PluginProcessHandle};
use crate::tunnels::{
    BoxFuture, CLOUDFLARED_PROVIDER_ID, DEFAULT_READY_TIMEOUT, TunnelError, TunnelManager,
    TunnelProvider, TunnelSession, TunnelUpdate,
};

/// Reserved `RpcEvent.subscription_id` prefix for streaming tunnel state updates.
pub const TUNNEL_EVENT_SUB_PREFIX: &str = "__lyrel.tunnel.event:";

/// Timeout for best-effort `__lyrel.tunnel.availability` / `__lyrel.tunnel.close` calls.
const TUNNEL_CONTROL_TIMEOUT: Duration = Duration::from_secs(5);

type PendingTunnelWaiter = (String, u64, oneshot::Sender<Result<Value, TunnelError>>);

struct ProviderEntry {
    plugin_id: String,
    instance_id: u64,
    descriptor: TunnelProviderDescriptor,
    handle: Arc<PluginProcessHandle>,
}

struct ActiveTunnelEventSink {
    plugin_id: String,
    instance_id: u64,
    events: mpsc::UnboundedSender<TunnelUpdate>,
    announced_ready: AtomicBool,
}

/// Bridges plugin-registered [`TunnelProviderDescriptor`]s into shared [`TunnelManager`].
pub struct PluginTunnelProviderRegistry {
    runtime: RwLock<Weak<PluginRuntimeService>>,
    tunnels: RwLock<Option<Arc<TunnelManager>>>,
    providers: Mutex<HashMap<String, ProviderEntry>>,
    pending: Mutex<HashMap<String, PendingTunnelWaiter>>,
    active_sessions: Mutex<HashMap<String, Arc<ActiveTunnelEventSink>>>,
    next_request_id: AtomicU64,
    next_session_id: AtomicU64,
    ready_timeout_override: RwLock<Option<Duration>>,
}

impl Default for PluginTunnelProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginTunnelProviderRegistry {
    /// Creates an unbound plugin tunnel provider registry.
    pub fn new() -> Self {
        Self {
            runtime: RwLock::new(Weak::new()),
            tunnels: RwLock::new(None),
            providers: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            active_sessions: Mutex::new(HashMap::new()),
            next_request_id: AtomicU64::new(1),
            next_session_id: AtomicU64::new(1),
            ready_timeout_override: RwLock::new(None),
        }
    }

    /// Binds this registry to its owning [`PluginRuntimeService`].
    pub(crate) fn bind_runtime(&self, runtime: &Arc<PluginRuntimeService>) {
        *self.runtime.write().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(runtime);
    }

    /// Overrides the tunnel readiness timeout (useful for fast deterministic abort tests).
    pub fn set_ready_timeout_override(&self, timeout: Option<Duration>) {
        *self
            .ready_timeout_override
            .write()
            .unwrap_or_else(|e| e.into_inner()) = timeout;
    }

    /// Attaches the shared [`TunnelManager`] and registers any already-active plugin providers.
    pub fn bind_tunnels(self: &Arc<Self>, tunnels: Arc<TunnelManager>) {
        *self.tunnels.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&tunnels));
        let adapters: Vec<Arc<PluginTunnelProviderAdapter>> = {
            let guard = self.providers.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .values()
                .map(|entry| {
                    Arc::new(PluginTunnelProviderAdapter {
                        registry: Arc::clone(self),
                        plugin_id: entry.plugin_id.clone(),
                        instance_id: entry.instance_id,
                        descriptor: entry.descriptor.clone(),
                        handle: Arc::clone(&entry.handle),
                    })
                })
                .collect()
        };
        for adapter in adapters {
            tunnels.register_provider(adapter);
        }
    }

    /// Registers `TunnelProvider` descriptors declared by a started plugin instance.
    pub fn handle_plugin_started(
        self: &Arc<Self>,
        plugin_id: &str,
        handle: Arc<PluginProcessHandle>,
    ) {
        let tunnels = self
            .tunnels
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut accepted = Vec::new();
        {
            let mut guard = self.providers.lock().unwrap_or_else(|e| e.into_inner());
            for descriptor in &handle.registration.tunnel_providers {
                let id = descriptor.id.trim();
                if id.is_empty()
                    || id == CLOUDFLARED_PROVIDER_ID
                    || is_protected_builtin_plugin_id(id)
                {
                    self.log_warn(
                        plugin_id,
                        &format!("rejected invalid or protected tunnelProvider id '{id}'"),
                        json!({ "code": "protected_builtin_id", "providerId": descriptor.id }),
                    );
                    continue;
                }
                if let Some(existing) = guard.get(id)
                    && existing.plugin_id != plugin_id
                {
                    self.log_warn(
                        plugin_id,
                        &format!(
                            "tunnelProvider id '{id}' is already owned by plugin '{}'",
                            existing.plugin_id
                        ),
                        json!({ "code": "tunnel_provider_already_registered", "providerId": id }),
                    );
                    continue;
                }
                guard.insert(
                    id.to_owned(),
                    ProviderEntry {
                        plugin_id: plugin_id.to_owned(),
                        instance_id: handle.instance_id,
                        descriptor: descriptor.clone(),
                        handle: Arc::clone(&handle),
                    },
                );
                accepted.push(Arc::new(PluginTunnelProviderAdapter {
                    registry: Arc::clone(self),
                    plugin_id: plugin_id.to_owned(),
                    instance_id: handle.instance_id,
                    descriptor: descriptor.clone(),
                    handle: Arc::clone(&handle),
                }));
            }
        }
        if let Some(tm) = tunnels {
            for adapter in accepted {
                tm.register_provider(adapter);
            }
        }
    }

    /// Unregisters providers and immediately aborts/cleans up active tunnel sessions owned by a
    /// stopped, disabled, or removed plugin instance.
    pub fn handle_plugin_stopped(
        &self,
        plugin_id: &str,
        instance_id: u64,
        status: &PluginExitStatus,
    ) {
        let removed_provider_ids: Vec<String> = {
            let mut guard = self.providers.lock().unwrap_or_else(|e| e.into_inner());
            let ids: Vec<String> = guard
                .iter()
                .filter(|(_, e)| e.plugin_id == plugin_id && e.instance_id == instance_id)
                .map(|(id, _)| id.clone())
                .collect();
            for id in &ids {
                guard.remove(id);
            }
            ids
        };

        // Fail any pending RPC waiters immediately so closing/opening tasks never stall.
        let drained_waiters: Vec<oneshot::Sender<Result<Value, TunnelError>>> = {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = guard
                .iter()
                .filter(|(_, (pid, iid, _))| pid == plugin_id && *iid == instance_id)
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter()
                .filter_map(|k| guard.remove(&k).map(|(_, _, tx)| tx))
                .collect()
        };
        for tx in drained_waiters {
            let _ = tx.send(Err(TunnelError::OpenFailed(format!(
                "plugin '{plugin_id}' stopped: {}",
                status.detail
            ))));
        }

        // Notify every active session immediately before unregistering from TunnelManager.
        let drained_sessions: Vec<Arc<ActiveTunnelEventSink>> = {
            let mut guard = self
                .active_sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = guard
                .iter()
                .filter(|(_, s)| s.plugin_id == plugin_id && s.instance_id == instance_id)
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter().filter_map(|k| guard.remove(&k)).collect()
        };
        for sink in drained_sessions {
            let _ = sink.events.send(TunnelUpdate::Exited {
                message: format!("plugin '{plugin_id}' exited: {}", status.detail),
            });
        }

        if let Some(tm) = self
            .tunnels
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            rt.spawn(async move {
                for id in removed_provider_ids {
                    let _ = tm.unregister_provider(&id).await;
                }
            });
        }
    }

    /// Handles `RpcInvokeResponse` (`ptun_*`) and `RpcEvent` (`__lyrel.tunnel.event:*`) frames.
    pub fn handle_control_message(
        &self,
        plugin_id: &str,
        instance_id: u64,
        msg: &IpcControlMessage,
    ) -> bool {
        match msg {
            IpcControlMessage::RpcInvokeResponse {
                request_id,
                result,
                error,
                ..
            } => {
                if !request_id.starts_with("ptun_") {
                    return false;
                }
                let waiter = {
                    let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                    if guard
                        .get(request_id)
                        .is_some_and(|(pid, iid, _)| pid == plugin_id && *iid == instance_id)
                    {
                        guard.remove(request_id)
                    } else {
                        None
                    }
                };
                if let Some((_, _, tx)) = waiter {
                    let outcome = if let Some(sdk_err) = error {
                        Err(TunnelError::OpenFailed(format!(
                            "{}: {}",
                            sdk_err.code, sdk_err.message
                        )))
                    } else {
                        Ok(result.clone().unwrap_or(Value::Null))
                    };
                    let _ = tx.send(outcome);
                }
                true
            }
            IpcControlMessage::RpcEvent {
                subscription_id,
                data,
                ..
            } => {
                let Some(session_id) = subscription_id.strip_prefix(TUNNEL_EVENT_SUB_PREFIX) else {
                    return false;
                };
                let sink = self
                    .active_sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(session_id)
                    .filter(|s| s.plugin_id == plugin_id && s.instance_id == instance_id)
                    .cloned();
                if let Some(sink) = sink
                    && let Some(update) = parse_tunnel_update(data)
                {
                    if matches!(update, TunnelUpdate::Ready { .. }) {
                        sink.announced_ready.store(true, Ordering::Release);
                    }
                    let _ = sink.events.send(update);
                }
                true
            }
            _ => false,
        }
    }

    async fn invoke_rpc(
        &self,
        handle: &Arc<PluginProcessHandle>,
        method: &str,
        input: Value,
        timeout: Duration,
    ) -> Result<Value, TunnelError> {
        let request_id = format!(
            "ptun_{}",
            self.next_request_id.fetch_add(1, Ordering::Relaxed)
        );
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                request_id.clone(),
                (handle.plugin_id.clone(), handle.instance_id, tx),
            );

        let msg = IpcControlMessage::RpcInvokeRequest {
            request_id: request_id.clone(),
            method: method.to_owned(),
            input: Some(input),
            caller: RpcCaller {
                account_id: plugin_service_account(&handle.plugin_id),
                client_id: Some("daemon:tunnel_provider".to_owned()),
                is_local: true,
            },
        };
        if let Err(err) = handle.send_control(msg).await {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request_id);
            return Err(TunnelError::OpenFailed(err));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => Err(TunnelError::OpenFailed(format!(
                "plugin '{}' dropped tunnel RPC channel",
                handle.plugin_id
            ))),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&request_id);
                Err(TunnelError::Timeout(format!(
                    "plugin '{}' tunnel RPC '{method}' timed out after {}ms",
                    handle.plugin_id,
                    timeout.as_millis()
                )))
            }
        }
    }

    fn alloc_session_id(&self) -> String {
        format!(
            "tsess_{}",
            self.next_session_id.fetch_add(1, Ordering::Relaxed)
        )
    }

    fn log_warn(&self, plugin_id: &str, message: &str, fields: Value) {
        if let Some(rt) = self
            .runtime
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
        {
            rt.logs().append_entry(
                rt.lyrel_home(),
                plugin_id,
                PluginLogLevel::Warn,
                message,
                Some(fields),
            );
        }
    }
}

fn parse_tunnel_update(data: &Value) -> Option<TunnelUpdate> {
    let kind = data.get("event").and_then(Value::as_str)?;
    match kind {
        "connecting" => {
            let stability = data
                .get("stability")
                .cloned()
                .and_then(|v| serde_json::from_value::<TunnelStability>(v).ok());
            let detail = data
                .get("detail")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Some(TunnelUpdate::Connecting { stability, detail })
        }
        "ready" => {
            let url = data.get("url").and_then(Value::as_str)?.to_owned();
            let stability = data
                .get("stability")
                .cloned()
                .and_then(|v| serde_json::from_value::<TunnelStability>(v).ok())
                .unwrap_or(TunnelStability::Ephemeral);
            let detail = data
                .get("detail")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Some(TunnelUpdate::Ready {
                url,
                stability,
                detail,
            })
        }
        "reconnecting" => {
            let detail = data
                .get("detail")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Some(TunnelUpdate::Reconnecting { detail })
        }
        "error" => {
            let message = data
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("plugin tunnel error")
                .to_owned();
            Some(TunnelUpdate::Error { message })
        }
        "exited" => {
            let message = data
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("plugin tunnel exited")
                .to_owned();
            Some(TunnelUpdate::Exited { message })
        }
        _ => None,
    }
}

struct PluginTunnelProviderAdapter {
    registry: Arc<PluginTunnelProviderRegistry>,
    plugin_id: String,
    instance_id: u64,
    descriptor: TunnelProviderDescriptor,
    handle: Arc<PluginProcessHandle>,
}

impl TunnelProvider for PluginTunnelProviderAdapter {
    fn id(&self) -> &str {
        &self.descriptor.id
    }

    fn static_info(&self) -> TunnelProviderInfo {
        TunnelProviderInfo {
            id: self.descriptor.id.clone(),
            plugin_id: self.plugin_id.clone(),
            label: self.descriptor.label.clone(),
            description: self.descriptor.description.clone(),
            docs_url: self.descriptor.docs_url.clone(),
            availability: TunnelProviderAvailability::Unavailable {
                reason: "Not checked".to_owned(),
                install_url: None,
                fix_hint: None,
            },
        }
    }

    fn availability(&self) -> BoxFuture<'_, TunnelProviderAvailability> {
        let registry = Arc::clone(&self.registry);
        let handle = Arc::clone(&self.handle);
        let provider_id = self.descriptor.id.clone();
        Box::pin(async move {
            if !handle.is_alive() {
                return TunnelProviderAvailability::Unavailable {
                    reason: "Plugin subprocess is not running.".to_owned(),
                    install_url: None,
                    fix_hint: None,
                };
            }
            match registry
                .invoke_rpc(
                    &handle,
                    "__lyrel.tunnel.availability",
                    json!({ "providerId": provider_id }),
                    TUNNEL_CONTROL_TIMEOUT,
                )
                .await
            {
                Ok(val) => serde_json::from_value(val)
                    .unwrap_or(TunnelProviderAvailability::Available { detail: None }),
                Err(_) => TunnelProviderAvailability::Available { detail: None },
            }
        })
    }

    fn ready_timeout(&self) -> Duration {
        self.registry
            .ready_timeout_override
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or(DEFAULT_READY_TIMEOUT)
    }

    fn open(
        &self,
        target: TunnelExposureTarget,
        events: mpsc::UnboundedSender<TunnelUpdate>,
    ) -> BoxFuture<'_, Result<TunnelSession, TunnelError>> {
        let registry = Arc::clone(&self.registry);
        let plugin_id = self.plugin_id.clone();
        let instance_id = self.instance_id;
        let descriptor = self.descriptor.clone();
        let handle = Arc::clone(&self.handle);

        Box::pin(async move {
            if !handle.is_alive() {
                return Err(TunnelError::ProviderUnavailable(descriptor.id));
            }
            let session_id = registry.alloc_session_id();
            let sink = Arc::new(ActiveTunnelEventSink {
                plugin_id,
                instance_id,
                events: events.clone(),
                announced_ready: AtomicBool::new(false),
            });
            registry
                .active_sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(session_id.clone(), Arc::clone(&sink));

            let close_token = CancellationToken::new();
            let done = Arc::new(Notify::new());
            let finished = Arc::new(AtomicBool::new(false));

            let task_close = close_token.clone();
            let task_done = Arc::clone(&done);
            let task_finished = Arc::clone(&finished);
            let ready_timeout = registry
                .ready_timeout_override
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .unwrap_or(DEFAULT_READY_TIMEOUT);

            // Emit initial connecting state with declared stability marker right away.
            let _ = events.send(TunnelUpdate::Connecting {
                stability: Some(descriptor.stability),
                detail: Some(format!("opening via plugin '{}'", handle.plugin_id)),
            });

            tokio::spawn(async move {
                let open_fut = registry.invoke_rpc(
                    &handle,
                    "__lyrel.tunnel.open",
                    json!({
                        "providerId": descriptor.id,
                        "sessionId": session_id,
                        "target": target,
                    }),
                    ready_timeout,
                );
                let mut open_aborted = false;
                tokio::select! {
                    biased;
                    _ = task_close.cancelled() => {
                        open_aborted = true;
                    }
                    res = open_fut => match res {
                        Ok(val) => {
                            if !sink.announced_ready.load(Ordering::Acquire)
                                && val.get("state").and_then(Value::as_str) == Some("ready")
                                && let Some(url) = val.get("url").and_then(Value::as_str)
                            {
                                let stability = val
                                    .get("stability")
                                    .cloned()
                                    .and_then(|v| serde_json::from_value::<TunnelStability>(v).ok())
                                    .unwrap_or(descriptor.stability);
                                let detail = val
                                    .get("detail")
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned);
                                sink.announced_ready.store(true, Ordering::Release);
                                let _ = events.send(TunnelUpdate::Ready {
                                    url: url.to_owned(),
                                    stability,
                                    detail,
                                });
                            }
                        }
                        Err(err) => {
                            let _ = events.send(TunnelUpdate::Error {
                                message: err.to_string(),
                            });
                        }
                    }
                }

                // Wait until explicit close/abort/cancellation if open completed cleanly.
                if !open_aborted && !task_close.is_cancelled() {
                    task_close.cancelled().await;
                }

                // Immediately remove session tracking and send best-effort abort/close to plugin.
                registry
                    .active_sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&session_id);
                if handle.is_alive() {
                    let close_req_id = format!(
                        "ptun_{}",
                        registry.next_request_id.fetch_add(1, Ordering::Relaxed)
                    );
                    let _ = handle
                        .send_control(IpcControlMessage::RpcInvokeRequest {
                            request_id: close_req_id,
                            method: "__lyrel.tunnel.close".to_owned(),
                            input: Some(json!({
                                "providerId": descriptor.id,
                                "sessionId": session_id,
                                "reason": if open_aborted { "aborted" } else { "closed" },
                            })),
                            caller: RpcCaller {
                                account_id: plugin_service_account(&handle.plugin_id),
                                client_id: Some("daemon:tunnel_provider".to_owned()),
                                is_local: true,
                            },
                        })
                        .await;
                }

                task_finished.store(true, Ordering::Release);
                task_done.notify_waiters();
            });

            Ok(TunnelSession::from_parts(close_token, done, finished))
        })
    }
}
