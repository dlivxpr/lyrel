//! Single-write-owner HostRuntime module and supporting runtime subsystems.
//!
//! Process-global state survives ~120ms TSX hot reloads so live Host connections,
//! owned_subscriptions, ReplicaCache, SecureStore, and reactive Signal views
//! remain intact across hot updates.

pub mod connection_lifecycle;
pub mod engine_dispatch;
pub mod host_registry;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use nsh_core::prelude::*;
use serde_json::Value;
#[cfg(not(target_arch = "wasm32"))]
use serde_json::json;

use crate::dto::access_pairing::PairAndConnectResultDto;
#[cfg(not(target_arch = "wasm32"))]
use crate::dto::access_pairing::build_pair_and_connect_result;
use crate::dto::fs_transfer::{
    AgentAttentionEventDto, DirectoryWatchUpdateEventDto, TerminalAttentionEventDto,
};
use crate::dto::git_forge::CheckoutStatusUpdateEventDto;
use crate::dto::speech_voice::VoiceCapabilitiesDto;
#[cfg(target_arch = "wasm32")]
use crate::dto::speech_voice::parse_voice_capabilities;
use crate::dto::usage_daemon::HostServerFeaturesDto;
#[cfg(target_arch = "wasm32")]
use crate::dto::usage_daemon::parse_server_features;
#[cfg(target_arch = "wasm32")]
use crate::error::feature_unavailable_error;
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};
use crate::host_api::HostApi;
#[cfg(not(target_arch = "wasm32"))]
use crate::keepalive::ProbeOutcome;
use crate::qr_codec::{ParsedPairingLinkDto, parse_pairing_link_dto};
#[cfg(not(target_arch = "wasm32"))]
use crate::runtime::connection_lifecycle::finish_connected_host;
use crate::runtime::engine_dispatch::{
    ENGINE_AGENT_ATTENTION_LISTENERS, ENGINE_CHECKOUT_STATUS_LISTENERS,
    ENGINE_DIRECTORY_UPDATE_LISTENERS, ENGINE_EVENT_LISTENERS, ENGINE_TERMINAL_ATTENTION_LISTENERS,
    drain_pending_engine_dispatches, ensure_engine_pump, maybe_prune_thread_mailbox,
    try_start_engine_pump_if_needed,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::runtime::host_registry::RuntimeCore;
use crate::runtime::host_registry::{HostEntry, core};
use crate::secure_store::shared_secure_store;
#[cfg(not(target_arch = "wasm32"))]
use crate::ssh_tunnel::{
    SshBackoffConfig, SshTunnelHandle, SshTunnelSpec, start_ssh_tunnel_with_backoff,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::transport::native_ws::{
    ConnectionEvent, WsConnectionHandle, client_runtime, connect_direct_ws,
    connect_direct_ws_with_invite, connect_relay_ws, connect_routed_host,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::transport::parse_connected_host_target;
use crate::transport::{TransportKind, validate_transport_slot};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum HostTransportKind {
    /// Desktop private local owner IPC (UDS or Named Pipe).
    LocalIpc,
    /// Direct TCP/WebSocket endpoint (`ws://` or `wss://`).
    DirectWs,
    /// Noise `NK` protected Relay transport (`paseo-relay-e2ee/1`).
    Relay,
    /// Managed local SSH port-forwarding tunnel (`shell: false`, native targets only).
    SshTunnel,
    /// Single-hop routed Connected Host transport (`0x30` binary routing).
    ConnectedHost,
}

impl From<HostTransportKind> for TransportKind {
    fn from(value: HostTransportKind) -> Self {
        match value {
            HostTransportKind::LocalIpc => Self::LocalIpc,
            HostTransportKind::DirectWs => Self::DirectWs,
            HostTransportKind::Relay => Self::Relay,
            HostTransportKind::SshTunnel => Self::SshTunnel,
            HostTransportKind::ConnectedHost => Self::ConnectedHost,
        }
    }
}

impl From<TransportKind> for HostTransportKind {
    fn from(value: TransportKind) -> Self {
        match value {
            TransportKind::LocalIpc => Self::LocalIpc,
            TransportKind::DirectWs => Self::DirectWs,
            TransportKind::Relay => Self::Relay,
            TransportKind::SshTunnel => Self::SshTunnel,
            TransportKind::ConnectedHost => Self::ConnectedHost,
        }
    }
}

/// Connection lifecycle state for one configured Host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum HostConnectionState {
    /// Not connected.
    Disconnected,
    /// Handshake in progress.
    Connecting,
    /// Admitted and live.
    Connected,
    /// Reconnecting after confirmed socket loss.
    Reconnecting,
    /// Last attempt failed or was rejected.
    Error,
}

/// Narrow read-only host summary projected to TSX.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct HostSummaryDto {
    /// Stable client-side host identifier.
    pub host_id: String,
    /// Human-readable label shown in the shell.
    pub label: String,
    /// Target endpoint (`ws://host:port/ws` or local IPC path).
    pub url: String,
    /// Preferred candidate transport.
    pub transport: HostTransportKind,
    /// Current connection state.
    pub state: HostConnectionState,
    /// Authoritative daemon `serverId` once admitted.
    pub server_id: Option<String>,
    /// Remote daemon version string learned from `server_info.version` on admission.
    pub server_version: Option<String>,
    /// Most recent measured session-layer RTT ping latency in milliseconds.
    pub latency_ms: Option<u32>,
    /// Negotiated subscription ownership (`"modern"` or `"legacy"`).
    pub subscription_ownership: Option<String>,
    /// Last error string when `state == "error"`.
    pub last_error: Option<String>,
    /// Count of active `owned_subscriptions` tracked for automatic restore on reconnect.
    pub active_subscriptions: u32,
    /// Whether this host has a saved controlled password.
    pub has_saved_password: bool,
    /// Whether this client advertises `keeps_host_password: true`.
    pub keeps_host_password: bool,
    /// Negotiated server capability flags learned from `server_info.features` on admission.
    pub server_features: Option<HostServerFeaturesDto>,
    /// Negotiated voice capabilities learned from `server_info.capabilities.voice`.
    pub voice_capabilities: Option<VoiceCapabilitiesDto>,
}

/// Reactive wrapper stored inside `nsh_core::global::<HostListSnapshot>()`.
#[derive(Debug, Clone, Default, PartialEq, Eq, JsObject)]
pub struct HostListSnapshot {
    /// Monotonic revision bumped on every host list state change.
    pub revision: u64,
    /// Current snapshot of all configured hosts.
    pub hosts: Vec<HostSummaryDto>,
}

/// Runtime lifecycle event pushed to `HostRuntime.onEvent` listeners.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct RuntimeEventDto {
    /// Event kind (`"hostAdded"`, `"hostUpdated"`, `"hostRemoved"`, `"connected"`, `"disconnected"`, `"subscriptionsRestored"`, `"notification"`).
    pub kind: String,
    /// Affected host identifier.
    pub host_id: String,
    /// Optional detail string or JSON payload.
    pub detail: Option<String>,
}

/// Input DTO for adding a new host configuration.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AddHostInputDto {
    /// Optional explicit host ID (auto-generated if omitted).
    pub host_id: Option<String>,
    /// Human-readable display label.
    pub label: String,
    /// WebSocket URL (`ws://127.0.0.1:6789/ws`) or local owner IPC path.
    pub url: String,
    /// Preferred transport (`"directWs"` or `"localIpc"`).
    pub transport: Option<HostTransportKind>,
}

/// Patch DTO for updating an existing host configuration.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct UpdateHostInputDto {
    /// Updated display label.
    pub label: Option<String>,
    /// Updated endpoint URL or local IPC path.
    pub url: Option<String>,
    /// Updated transport kind.
    pub transport: Option<HostTransportKind>,
}

/// Outcome of removing a host via `HostRuntime.removeHost`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct RemoveHostResultDto {
    /// Removed host ID.
    pub host_id: String,
    /// Whether online remote credential revocation completed before local key deletion.
    pub revoked_online: bool,
    /// Whether local cached data, keypair, and saved password were removed.
    pub removed_local: bool,
}

/// Outcome of a foreground-resume dual `5s` check for one host.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ResumeProbeResultDto {
    /// Evaluated host ID.
    pub host_id: String,
    /// Outcome (`"healthy"`, `"pending"`, `"discardedSuspend"`, `"reconnected"`, `"disconnected"`).
    pub outcome: String,
    /// Number of `owned_subscriptions` restored if reconnected.
    pub restored_subscriptions: u32,
}

/// Deterministic cross-Host merged workspace label DTO.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct MergedWorkspaceLabelDto {
    /// Deterministic key `"{hostId}:{name}"`.
    pub key: String,
    /// Owning host ID.
    pub host_id: String,
    /// Host-local label name.
    pub name: String,
    /// Host-local label color preserved independently per host.
    pub color: String,
}

/// Per-Host `ReplicaCache` usage metrics DTO.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct CacheStatsDto {
    /// Current cached bytes for this host.
    pub used_bytes: usize,
    /// Soft cap bytes (`128 MiB` default).
    pub soft_cap_bytes: usize,
    /// Cached entity row count for this host.
    pub entity_count: usize,
    /// Cumulative LRU evictions for this host.
    pub evictions: u64,
}

/// Single-write-owner `HostRuntime` module exposed to TSX.
#[module]
pub struct HostRuntime;

#[module]
impl HostRuntime {
    /// Returns a tracked reactive `Accessor<HostListSnapshot>` surviving TSX hot reloads.
    pub fn hosts(cx: &mut ModuleCx) -> Signal<HostListSnapshot> {
        let _ = cx;
        core().ensure_persisted_hosts_loaded();
        try_start_engine_pump_if_needed();
        let sig = global::<HostListSnapshot>();
        sig.set(core().snapshot());
        sig
    }

    /// Registers a runtime lifecycle event listener and returns a `Stop` cleanup handle.
    pub fn on_event(#[args(event)] listener: Callback<RuntimeEventDto>, cx: &mut ModuleCx) -> Stop {
        let _ = cx;
        ensure_engine_pump();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        ENGINE_EVENT_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, listener);
        });
        Stop::new(move || {
            ENGINE_EVENT_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        })
    }

    /// Registers a listener for inbound `checkout_status_update` events across hosts.
    pub fn on_checkout_status_update(
        #[args(event)] listener: Callback<CheckoutStatusUpdateEventDto>,
        cx: &mut ModuleCx,
    ) -> Stop {
        let _ = cx;
        ensure_engine_pump();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        ENGINE_CHECKOUT_STATUS_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, listener);
        });
        Stop::new(move || {
            ENGINE_CHECKOUT_STATUS_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        })
    }

    /// Registers a listener for inbound `lyrel.fs.directory.update` events across hosts.
    pub fn on_directory_update(
        #[args(event)] listener: Callback<DirectoryWatchUpdateEventDto>,
        cx: &mut ModuleCx,
    ) -> Stop {
        let _ = cx;
        ensure_engine_pump();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        ENGINE_DIRECTORY_UPDATE_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, listener);
        });
        Stop::new(move || {
            ENGINE_DIRECTORY_UPDATE_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        })
    }

    /// Registers a listener for inbound `agent_attention_required` events across hosts.
    pub fn on_agent_attention_required(
        #[args(event)] listener: Callback<AgentAttentionEventDto>,
        cx: &mut ModuleCx,
    ) -> Stop {
        let _ = cx;
        ensure_engine_pump();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        ENGINE_AGENT_ATTENTION_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, listener);
        });
        Stop::new(move || {
            ENGINE_AGENT_ATTENTION_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        })
    }

    /// Registers a listener for inbound `terminal_attention_required` events across hosts.
    pub fn on_terminal_attention_required(
        #[args(event)] listener: Callback<TerminalAttentionEventDto>,
        cx: &mut ModuleCx,
    ) -> Stop {
        let _ = cx;
        ensure_engine_pump();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        ENGINE_TERMINAL_ATTENTION_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, listener);
        });
        Stop::new(move || {
            ENGINE_TERMINAL_ATTENTION_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        })
    }

    /// Returns a plain snapshot list of configured hosts.
    pub fn list_hosts() -> Vec<HostSummaryDto> {
        core().ensure_persisted_hosts_loaded();
        core().snapshot().hosts
    }

    /// Adds a new host configuration and updates the reactive `hosts()` signal.
    pub fn add_host(input: AddHostInputDto, cx: &mut ModuleCx) -> Result<HostSummaryDto, String> {
        let _ = cx;
        let transport = input.transport.unwrap_or(HostTransportKind::DirectWs);
        validate_transport_slot(transport.into())?;

        if input.label.trim().is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "host label must not be empty",
                false,
            ));
        }
        if input.url.trim().is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "host url must not be empty",
                false,
            ));
        }

        let host_id = match input.host_id {
            Some(id) if !id.trim().is_empty() => id.trim().to_owned(),
            _ => {
                let n = core().next_id.fetch_add(1, Ordering::Relaxed);
                format!("host_{n}")
            }
        };

        let summary = HostSummaryDto {
            host_id: host_id.clone(),
            label: input.label.trim().to_owned(),
            url: input.url.trim().to_owned(),
            transport,
            state: HostConnectionState::Disconnected,
            server_id: None,
            server_version: None,
            latency_ms: None,
            subscription_ownership: None,
            last_error: None,
            active_subscriptions: 0,
            has_saved_password: shared_secure_store()
                .has_host_password(&host_id)
                .unwrap_or(false),
            keeps_host_password: shared_secure_store().keeps_host_password(),
            server_features: None,
            voice_capabilities: None,
        };

        {
            let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
            if guard.contains_key(&host_id) {
                return Err(coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("host '{host_id}' already exists"),
                    false,
                ));
            }
            guard.insert(
                host_id.clone(),
                HostEntry {
                    summary: summary.clone(),
                    #[cfg(not(target_arch = "wasm32"))]
                    conn: None,
                    #[cfg(not(target_arch = "wasm32"))]
                    ssh_tunnel: None,
                    #[cfg(not(target_arch = "wasm32"))]
                    conn_gen: 0,
                    #[cfg(not(target_arch = "wasm32"))]
                    wants_connection: false,
                    usage_reports_subscribed: false,
                    usage_events_sub_id: None,
                    browser_host_sub_id: None,
                    subscriptions: BTreeMap::new(),
                },
            );
        }
        core().save_persisted_hosts();
        core().publish_snapshot();
        core().emit_event("hostAdded", &host_id, None);
        drain_pending_engine_dispatches();
        Ok(summary)
    }

    /// Updates an existing host's label, endpoint URL, or transport kind.
    pub fn update_host(
        host_id: String,
        patch: UpdateHostInputDto,
        cx: &mut ModuleCx,
    ) -> Result<HostSummaryDto, String> {
        let _ = cx;
        if let Some(t) = patch.transport {
            validate_transport_slot(t.into())?;
        }
        let updated = {
            let mut guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get_mut(&host_id).ok_or_else(|| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("unknown host_id '{host_id}'"),
                    false,
                )
            })?;
            if let Some(label) = patch.label {
                entry.summary.label = label.trim().to_owned();
            }
            if let Some(url) = patch.url {
                entry.summary.url = url.trim().to_owned();
            }
            if let Some(transport) = patch.transport {
                entry.summary.transport = transport;
            }
            entry.summary.clone()
        };
        core().save_persisted_hosts();
        core().publish_snapshot();
        core().emit_event("hostUpdated", &host_id, None);
        drain_pending_engine_dispatches();
        Ok(updated)
    }

    /// Removes a host: attempts online remote revocation FIRST when connected, then deletes
    /// the local keypair, saved password, and cached replica rows.
    pub async fn remove_host(
        host_id: String,
        force_offline: Option<bool>,
    ) -> Result<RemoveHostResultDto, String> {
        let force = force_offline.unwrap_or(false);
        let rt = core();
        let cache = rt.replica_cache();
        let secure_store = shared_secure_store();

        #[cfg(not(target_arch = "wasm32"))]
        let maybe_conn = {
            let guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(&host_id).and_then(|e| e.conn.clone())
        };

        // Perform the async remote credential revocation RPC BEFORE entering the
        // synchronous `shared_secure_store().remove_host(...)` call (no nested `block_on`).
        let cred_id = secure_store.persisted_credential_id(&host_id)?;
        let precomputed_revoke: Result<(), String> = if let Some(cid) = cred_id {
            #[cfg(not(target_arch = "wasm32"))]
            {
                if let Some(conn) = maybe_conn.as_ref() {
                    let c = conn.clone();
                    let join_res = client_runtime()
                        .spawn(async move {
                            c.send_rpc(
                                json!({
                                    "type": "access.credential.revoke.request",
                                    "credentialId": cid,
                                }),
                                false,
                                Duration::from_secs(5),
                            )
                            .await
                        })
                        .await;
                    match join_res {
                        Ok(Ok(_)) => Ok(()),
                        Ok(Err(err)) => Err(err),
                        Err(err) => Err(format!("revocation task join error: {err}")),
                    }
                } else {
                    Err("host is offline; cannot revoke credential remotely".to_owned())
                }
            }
            #[cfg(target_arch = "wasm32")]
            {
                let _ = cid;
                Err("host is offline; cannot revoke credential remotely".to_owned())
            }
        } else {
            Ok(())
        };

        let revoked_online =
            secure_store.remove_host(&host_id, force, |_cred_id| precomputed_revoke)?;

        #[cfg(not(target_arch = "wasm32"))]
        if let Some(conn) = maybe_conn {
            conn.close();
        }

        let removed_entry = rt
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&host_id);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(mut entry) = removed_entry
            && let Some(tunnel) = entry.ssh_tunnel.take()
        {
            client_runtime().spawn(tunnel.shutdown());
        }
        #[cfg(target_arch = "wasm32")]
        let _ = removed_entry;
        rt.clear_dir_muxes(&host_id);
        rt.close_browser_proxy_for_host(&host_id);
        rt.voice.cleanup_on_disconnect(&host_id);
        let _ = cache.delete_host(&host_id);
        rt.save_persisted_hosts();
        rt.publish_snapshot();
        rt.emit_event("hostRemoved", &host_id, None);
        drain_pending_engine_dispatches();
        Ok(RemoveHostResultDto {
            host_id,
            revoked_online,
            removed_local: true,
        })
    }

    /// Connects to a configured host (completing Ed25519 challenge-response when a keypair exists).
    pub async fn connect(
        host_id: String,
        password: Option<String>,
    ) -> Result<HostSummaryDto, String> {
        let rt = core();
        rt.ensure_persisted_hosts_loaded();
        let (url, transport) = {
            let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get_mut(&host_id).ok_or_else(|| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("unknown host_id '{host_id}'"),
                    false,
                )
            })?;
            entry.summary.state = HostConnectionState::Connecting;
            entry.summary.latency_ms = None;
            entry.summary.last_error = None;
            (entry.summary.url.clone(), entry.summary.transport)
        };
        rt.publish_snapshot();

        validate_transport_slot(transport.into())?;

        #[cfg(target_arch = "wasm32")]
        {
            let _ = transport;
            let rt_cb = Arc::clone(rt);
            match crate::wasm_transport::client::connect_host(
                &host_id,
                &url,
                password,
                None,
                move |hid, inner| {
                    let detail = serde_json::to_string(&inner).ok();
                    rt_cb.emit_event("notification", &hid, detail);
                },
            )
            .await
            {
                Ok(admitted) => {
                    let summary = {
                        let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                        let entry = guard.get_mut(&host_id).ok_or_else(|| {
                            crate::wasm_transport::client::disconnect(&host_id);
                            coded_error(
                                CODE_INVALID_ARGUMENT,
                                format!("host '{host_id}' was removed during connect"),
                                false,
                            )
                        })?;
                        entry.summary.state = HostConnectionState::Connected;
                        entry.summary.server_id = Some(admitted.server_id);
                        entry.summary.server_version = parse_server_version(&admitted.server_info);
                        entry.summary.latency_ms = None;
                        entry.summary.subscription_ownership =
                            Some(admitted.subscription_ownership);
                        entry.summary.server_features =
                            Some(parse_server_features(&admitted.server_info));
                        entry.summary.voice_capabilities =
                            parse_voice_capabilities(&admitted.server_info);
                        entry.summary.last_error = None;
                        entry.summary.clone()
                    };
                    rt.publish_snapshot();
                    rt.emit_event("connected", &host_id, None);
                    drain_pending_engine_dispatches();
                    Ok(summary)
                }
                Err(err) => {
                    if let Some(entry) = rt
                        .hosts
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get_mut(&host_id)
                    {
                        entry.summary.state = HostConnectionState::Error;
                        entry.summary.latency_ms = None;
                        entry.summary.last_error = Some(err.clone());
                    }
                    rt.publish_snapshot();
                    Err(err)
                }
            }
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            connect_host_and_store(rt, &host_id, transport, &url, password)
                .await
                .map(|(summary, _)| summary)
        }
    }

    /// Gracefully disconnects a host without deleting its saved keypair or host password.
    pub async fn disconnect(host_id: String) -> Result<HostSummaryDto, String> {
        let rt = core();
        let (summary, maybe_tunnel) = {
            let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard.get_mut(&host_id).ok_or_else(|| {
                coded_error(
                    CODE_INVALID_ARGUMENT,
                    format!("unknown host_id '{host_id}'"),
                    false,
                )
            })?;
            #[cfg(target_arch = "wasm32")]
            crate::wasm_transport::client::disconnect(&host_id);
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(conn) = entry.conn.take() {
                conn.close();
            }
            #[cfg(not(target_arch = "wasm32"))]
            let tunnel = entry.ssh_tunnel.take();
            #[cfg(target_arch = "wasm32")]
            let tunnel: Option<()> = None;
            #[cfg(not(target_arch = "wasm32"))]
            {
                entry.conn_gen = entry.conn_gen.wrapping_add(1);
                entry.wants_connection = false;
            }
            entry.summary.state = HostConnectionState::Disconnected;
            entry.summary.latency_ms = None;
            (entry.summary.clone(), tunnel)
        };
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(tunnel) = maybe_tunnel {
            client_runtime().spawn(tunnel.shutdown());
        }
        #[cfg(target_arch = "wasm32")]
        let _ = maybe_tunnel;
        rt.clear_dir_muxes(&host_id);
        rt.close_browser_proxy_for_host(&host_id);
        rt.voice.cleanup_on_disconnect(&host_id);
        rt.publish_snapshot();
        rt.emit_event("disconnected", &host_id, Some("user_disconnect".to_owned()));
        drain_pending_engine_dispatches();
        Ok(summary)
    }

    /// Triggers foreground-resume dual `5s` window probes (zero-backoff reconnect + restores
    /// all `owned_subscriptions` when confirmed dead).
    pub async fn notify_foreground_resume(
        host_id: Option<String>,
    ) -> Result<Vec<ResumeProbeResultDto>, String> {
        let rt = core();
        let target_ids: Vec<String> = match host_id {
            Some(id) => vec![id],
            None => rt
                .hosts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .keys()
                .cloned()
                .collect(),
        };

        let mut results = Vec::new();
        for id in target_ids {
            #[cfg(target_arch = "wasm32")]
            {
                results.push(ResumeProbeResultDto {
                    host_id: id,
                    outcome: "healthy".to_owned(),
                    restored_subscriptions: 0,
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let (url, transport, maybe_conn, wants_conn) = {
                    let guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                    match guard.get(&id) {
                        Some(entry) => (
                            entry.summary.url.clone(),
                            entry.summary.transport,
                            entry.conn.clone(),
                            entry.wants_connection,
                        ),
                        None => continue,
                    }
                };
                if let Some(conn) = maybe_conn {
                    if conn.is_alive() {
                        let sample = crate::transport::native_ws::current_clock_sample();
                        let outcome = match conn.check_foreground_resume(sample) {
                            ProbeOutcome::Healthy => "healthy",
                            ProbeOutcome::Pending => "pending",
                            ProbeOutcome::DiscardedSuspend { .. } => "discardedSuspend",
                            ProbeOutcome::WindowFailedWaitSecond { .. } => "pending",
                            ProbeOutcome::ConfirmedDead { .. } => {
                                // Immediate zero-backoff reconnect + restore owned_subscriptions.
                                conn.close();
                                match connect_host_and_store(rt, &id, transport, &url, None).await {
                                    Ok((_, restored)) => {
                                        results.push(ResumeProbeResultDto {
                                            host_id: id,
                                            outcome: "reconnected".to_owned(),
                                            restored_subscriptions: restored,
                                        });
                                        continue;
                                    }
                                    Err(_) => "disconnected",
                                }
                            }
                        };
                        results.push(ResumeProbeResultDto {
                            host_id: id,
                            outcome: outcome.to_owned(),
                            restored_subscriptions: 0,
                        });
                    } else {
                        // Already dead: immediate zero-backoff reconnect + restore subscriptions.
                        match connect_host_and_store(rt, &id, transport, &url, None).await {
                            Ok((_, restored)) => {
                                results.push(ResumeProbeResultDto {
                                    host_id: id,
                                    outcome: "reconnected".to_owned(),
                                    restored_subscriptions: restored,
                                });
                            }
                            Err(_) => {
                                results.push(ResumeProbeResultDto {
                                    host_id: id,
                                    outcome: "disconnected".to_owned(),
                                    restored_subscriptions: 0,
                                });
                            }
                        }
                    }
                } else if wants_conn {
                    // Unexpectedly disconnected host: zero-backoff reconnect + restore subscriptions.
                    match connect_host_and_store(rt, &id, transport, &url, None).await {
                        Ok((_, restored)) => {
                            results.push(ResumeProbeResultDto {
                                host_id: id,
                                outcome: "reconnected".to_owned(),
                                restored_subscriptions: restored,
                            });
                        }
                        Err(_) => {
                            results.push(ResumeProbeResultDto {
                                host_id: id,
                                outcome: "disconnected".to_owned(),
                                restored_subscriptions: 0,
                            });
                        }
                    }
                } else {
                    results.push(ResumeProbeResultDto {
                        host_id: id,
                        outcome: "disconnected".to_owned(),
                        restored_subscriptions: 0,
                    });
                }
            }
        }
        Ok(results)
    }

    /// Manually reconnects a host (cancels pending backoff and connects immediately).
    pub async fn reconnect(host_id: String) -> Result<HostSummaryDto, String> {
        let rt = core();
        rt.ensure_persisted_hosts_loaded();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let old_conn = {
                let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                let entry = guard.get_mut(&host_id).ok_or_else(|| {
                    coded_error(
                        CODE_INVALID_ARGUMENT,
                        format!("unknown host_id '{host_id}'"),
                        false,
                    )
                })?;
                entry.conn_gen = entry.conn_gen.wrapping_add(1);
                entry.wants_connection = true;
                entry.summary.state = HostConnectionState::Connecting;
                entry.summary.latency_ms = None;
                entry.summary.last_error = None;
                entry.conn.take()
            };
            if let Some(c) = old_conn {
                c.close();
            }
            rt.publish_snapshot();
        }
        Self::connect(host_id, None).await
    }

    /// Probes session-layer ping RTT in milliseconds and updates `latencyMs` on the host summary.
    pub async fn probe_latency(host_id: String) -> Result<u32, String> {
        let rt = core();
        rt.ensure_persisted_hosts_loaded();
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (rt, host_id);
            Err(feature_unavailable_error(
                "HostRuntime.probeLatency",
                "RTT probe is unavailable in wasm32 native stub",
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let conn = rt.get_conn(&host_id)?;
            let started = std::time::Instant::now();
            let sent_at = current_wall_ms();
            let req = json!({ "type": "ping", "clientSentAt": sent_at });
            client_runtime()
                .spawn(async move { conn.send_rpc(req, true, Duration::from_secs(3)).await })
                .await
                .map_err(|err| format!("probe task join error: {err}"))??;
            let rtt_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
            {
                let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.get_mut(&host_id)
                    && entry.summary.state == HostConnectionState::Connected
                {
                    entry.summary.latency_ms = Some(rtt_ms);
                }
            }
            rt.publish_snapshot();
            Ok(rtt_ms)
        }
    }

    /// Returns a pure `HostApi` (`LyrelApi`) capability handle bound to `host_id`.
    pub fn get_api(host_id: String) -> Result<HostApi, String> {
        core().ensure_persisted_hosts_loaded();
        let exists = core()
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&host_id);
        if !exists {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                format!("unknown host_id '{host_id}'"),
                false,
            ));
        }
        Ok(HostApi::new(host_id))
    }

    /// Computes a deterministic merged cross-Host workspace label projection preserving
    /// independent colors per host.
    pub fn merged_workspace_labels() -> Result<Vec<MergedWorkspaceLabelDto>, String> {
        let host_ids: Vec<String> = core()
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        let merged = core().replica_cache().merged_workspace_labels(&host_ids)?;
        Ok(merged
            .into_iter()
            .map(|l| MergedWorkspaceLabelDto {
                key: l.key,
                host_id: l.host_id,
                name: l.name,
                color: l.color,
            })
            .collect())
    }

    /// Returns `ReplicaCache` usage metrics for one host.
    pub fn cache_stats(host_id: String) -> Result<CacheStatsDto, String> {
        let s = core().replica_cache().host_stats(&host_id)?;
        Ok(CacheStatsDto {
            used_bytes: s.used_bytes,
            soft_cap_bytes: s.soft_cap_bytes,
            entity_count: s.entity_count,
            evictions: s.evictions,
        })
    }

    /// Advertises `keeps_host_password: true` by default.
    pub fn keeps_host_password() -> bool {
        shared_secure_store().keeps_host_password()
    }

    /// Validates whether a candidate transport slot is active on this platform.
    pub fn check_transport_slot(transport: HostTransportKind) -> Result<bool, String> {
        validate_transport_slot(transport.into()).map(|()| true)
    }

    /// Returns negotiated server feature flags for `host_id`.
    ///
    /// Missing flags default to `false`; callers should apply `COMPAT(usageSetting)` fallback
    /// when `usage_setting` is `false`.
    pub fn host_server_features(host_id: String) -> Result<HostServerFeaturesDto, String> {
        let guard = core().hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get(&host_id).ok_or_else(|| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                format!("unknown host_id '{host_id}'"),
                false,
            )
        })?;
        Ok(entry.summary.server_features.clone().unwrap_or_default())
    }

    /// Parses any supported **Pairing invitation** link (`#offer=`, `#connect=`, `relay://`,
    /// `tcp://`, `lyrel://`, `paseo://`) into a typed DTO enforcing `security=protected`.
    pub fn parse_pairing_link(raw: String) -> Result<ParsedPairingLinkDto, String> {
        parse_pairing_link_dto(&raw)
    }

    /// One-click pairing connect: parses `link` (mandating `security=protected` for offers and
    /// relay links), connects via `Relay` or `DirectWs`, pins/enrolls credentials only after
    /// admission, and never deletes existing admitted keys or host passwords on rejection.
    pub async fn pair_and_connect(
        host_id: Option<String>,
        label: String,
        link: String,
    ) -> Result<PairAndConnectResultDto, String> {
        let trimmed_label = label.trim().to_owned();
        if trimmed_label.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "host label must not be empty",
                false,
            ));
        }

        let parsed = parse_pairing_link_dto(&link)?;
        let transport = if parsed.recommended_transport == "relay" {
            HostTransportKind::Relay
        } else {
            HostTransportKind::DirectWs
        };
        validate_transport_slot(transport.into())?;

        #[cfg(target_arch = "wasm32")]
        {
            let _ = (host_id, trimmed_label, parsed, transport);
            Err(feature_unavailable_error(
                "HostRuntime.pairAndConnect",
                "WebSocket runtime transport is not compiled for wasm32 native stub",
            ))
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            let rt = core();
            let resolved_id = match host_id {
                Some(id) if !id.trim().is_empty() => id.trim().to_owned(),
                _ => {
                    let n = rt.next_id.fetch_add(1, Ordering::Relaxed);
                    format!("host_{n}")
                }
            };

            let had_existing_entry = {
                let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = guard.get_mut(&resolved_id) {
                    entry.summary.state = HostConnectionState::Connecting;
                    entry.summary.last_error = None;
                    true
                } else {
                    guard.insert(
                        resolved_id.clone(),
                        HostEntry {
                            summary: HostSummaryDto {
                                host_id: resolved_id.clone(),
                                label: trimmed_label.clone(),
                                url: parsed.connect_url.clone(),
                                transport,
                                state: HostConnectionState::Connecting,
                                server_id: None,
                                server_version: None,
                                latency_ms: None,
                                subscription_ownership: None,
                                last_error: None,
                                active_subscriptions: 0,
                                has_saved_password: shared_secure_store()
                                    .has_host_password(&resolved_id)
                                    .unwrap_or(false),
                                keeps_host_password: shared_secure_store().keeps_host_password(),
                                server_features: None,
                                voice_capabilities: None,
                            },
                            conn: None,
                            ssh_tunnel: None,
                            conn_gen: 0,
                            wants_connection: false,
                            usage_reports_subscribed: false,
                            usage_events_sub_id: None,
                            browser_host_sub_id: None,
                            subscriptions: BTreeMap::new(),
                        },
                    );
                    false
                }
            };
            rt.publish_snapshot();

            match connect_host_and_store_with_invite(
                rt,
                &resolved_id,
                transport,
                &parsed.connect_url,
                parsed.password.clone(),
                parsed.invite.clone(),
            )
            .await
            {
                Ok((summary, _)) => {
                    // Only update stored label/url/transport after successful admission.
                    let final_label = {
                        let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(entry) = guard.get_mut(&resolved_id) {
                            entry.summary.label = trimmed_label.clone();
                            entry.summary.url = parsed.connect_url.clone();
                            entry.summary.transport = transport;
                            entry.summary.label.clone()
                        } else {
                            trimmed_label.clone()
                        }
                    };
                    rt.save_persisted_hosts();
                    rt.publish_snapshot();
                    Ok(build_pair_and_connect_result(
                        &summary.host_id,
                        &final_label,
                        &parsed,
                        "connected",
                        summary.server_id,
                        summary.subscription_ownership,
                    ))
                }
                Err(err) => {
                    // Never delete existing admitted keys, passwords, or pre-existing hosts on failure.
                    if !had_existing_entry {
                        let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
                        guard.remove(&resolved_id);
                    }
                    rt.publish_snapshot();
                    Err(err)
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn connect_host_and_store(
    rt: &Arc<RuntimeCore>,
    host_id: &str,
    transport: HostTransportKind,
    url: &str,
    password: Option<String>,
) -> Result<(HostSummaryDto, u32), String> {
    connect_host_and_store_with_invite(rt, host_id, transport, url, password, None).await
}

#[cfg(not(target_arch = "wasm32"))]
async fn connect_host_and_store_with_invite(
    rt: &Arc<RuntimeCore>,
    host_id: &str,
    transport: HostTransportKind,
    url: &str,
    password: Option<String>,
    invite: Option<String>,
) -> Result<(HostSummaryDto, u32), String> {
    let secure_store = shared_secure_store();
    let effective_pw = password.or_else(|| secure_store.load_host_password(host_id).ok().flatten());
    let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel::<ConnectionEvent>();
    let host_id_owned = host_id.to_owned();
    let url_owned = url.to_owned();
    let client_id = format!("lyrel-nsh-{host_id}");

    let connect_res: Result<(WsConnectionHandle, _, Option<SshTunnelHandle>), String> =
        match transport {
            HostTransportKind::LocalIpc => {
                let auth_resp =
                    crate::transport::send_local_ipc_json(url, &json!({ "type": "owner_auth" }))?;
                let listen = auth_resp
                    .get("listen")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "local IPC owner_auth missing listen address".to_owned())?;
                let ws_url = format!("ws://{listen}/ws");
                client_runtime()
                    .spawn(async move {
                        connect_direct_ws(
                            &host_id_owned,
                            &ws_url,
                            &client_id,
                            effective_pw,
                            &secure_store,
                            event_tx,
                        )
                        .await
                        .map(|(c, i)| (c, i, None))
                    })
                    .await
                    .map_err(|err| format!("connection task join error: {err}"))?
            }
            HostTransportKind::DirectWs => client_runtime()
                .spawn(async move {
                    connect_direct_ws_with_invite(
                        &host_id_owned,
                        &url_owned,
                        &client_id,
                        effective_pw,
                        invite,
                        &secure_store,
                        event_tx,
                    )
                    .await
                    .map(|(c, i)| (c, i, None))
                })
                .await
                .map_err(|err| format!("connection task join error: {err}"))?,
            HostTransportKind::Relay => client_runtime()
                .spawn(async move {
                    connect_relay_ws(
                        &host_id_owned,
                        &url_owned,
                        &client_id,
                        effective_pw,
                        &secure_store,
                        event_tx,
                    )
                    .await
                    .map(|(c, i)| (c, i, None))
                })
                .await
                .map_err(|err| format!("connection task join error: {err}"))?,
            HostTransportKind::SshTunnel => {
                let spec = SshTunnelSpec::parse(url)?;
                let ssh_bin = std::path::PathBuf::from("ssh");
                client_runtime()
                    .spawn(async move {
                        let tunnel = start_ssh_tunnel_with_backoff(
                            &ssh_bin,
                            &spec,
                            SshBackoffConfig::default(),
                        )
                        .await?;
                        let local_ws = tunnel.local_ws_url();
                        match connect_direct_ws(
                            &host_id_owned,
                            &local_ws,
                            &client_id,
                            effective_pw,
                            &secure_store,
                            event_tx,
                        )
                        .await
                        {
                            Ok((conn, info)) => Ok((conn, info, Some(tunnel))),
                            Err(err) => {
                                let diag = tunnel.redacted_stderr();
                                tunnel.shutdown().await;
                                if diag.is_empty() {
                                    Err(err)
                                } else {
                                    Err(format!("{err} (ssh stderr: {diag})"))
                                }
                            }
                        }
                    })
                    .await
                    .map_err(|err| format!("connection task join error: {err}"))?
            }
            HostTransportKind::ConnectedHost => {
                let target = parse_connected_host_target(url)?;
                let parent_conn = rt.get_conn(&target.parent_host_id)?;
                client_runtime()
                    .spawn(async move {
                        connect_routed_host(
                            &host_id_owned,
                            &parent_conn,
                            &target.target_server_id,
                            &client_id,
                            effective_pw,
                            &secure_store,
                            event_tx,
                        )
                        .await
                        .map(|(c, i)| (c, i, None))
                    })
                    .await
                    .map_err(|err| format!("connection task join error: {err}"))?
            }
        };

    let (conn, info, ssh_tunnel) = match connect_res {
        Ok(triple) => triple,
        Err(err) => {
            if let Some(entry) = rt
                .hosts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(host_id)
            {
                entry.summary.state = HostConnectionState::Error;
                entry.summary.latency_ms = None;
                entry.summary.last_error = Some(err.clone());
            }
            rt.publish_snapshot();
            return Err(err);
        }
    };

    finish_connected_host(rt, host_id, conn, info, ssh_tunnel, event_rx).await
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type BoxConnectFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<(HostSummaryDto, u32), String>> + Send + 'a>,
>;

pub(crate) async fn send_host_rpc(
    host_id: &str,
    message: Value,
    idempotent: bool,
    timeout_ms: u64,
) -> Result<Value, String> {
    #[cfg(target_arch = "wasm32")]
    {
        crate::wasm_transport::client::send_rpc(host_id, message, idempotent, timeout_ms).await
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let conn = core().get_conn(host_id)?;
        client_runtime()
            .spawn(async move {
                conn.send_rpc(message, idempotent, Duration::from_millis(timeout_ms))
                    .await
            })
            .await
            .map_err(|err| format!("RPC task join error: {err}"))?
    }
}

pub(crate) fn send_host_notification(host_id: &str, message: Value) -> Result<(), String> {
    #[cfg(target_arch = "wasm32")]
    {
        crate::wasm_transport::client::send_notification(host_id, message)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let conn = core().get_conn(host_id)?;
        conn.send_session_notification(message)
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn derive_tunnel_ws_url(host_url: &str, tunnel_path: &str) -> Result<String, String> {
    let trimmed = host_url.trim();
    let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("ws://") {
        ("ws://", r)
    } else if let Some(r) = trimmed.strip_prefix("wss://") {
        ("wss://", r)
    } else {
        return Err(coded_error(
            "unsupported_capability",
            format!(
                "remote browser SOCKS5 proxy requires a ws:// or wss:// host URL (got '{scheme_hint}')",
                scheme_hint = trimmed.split(':').next().unwrap_or("unknown")
            ),
            false,
        ));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "host URL is missing authority for tunnel WebSocket",
            false,
        ));
    }
    let path = if tunnel_path.starts_with('/') {
        tunnel_path.to_owned()
    } else {
        format!("/{tunnel_path}")
    };
    Ok(format!("{scheme}{authority}{path}"))
}

pub(crate) fn parse_server_version(server_info: &Value) -> Option<String> {
    server_info
        .get("version")
        .or_else(|| server_info.get("serverVersion"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(crate) fn record_host_latency(host_id: &str, rtt_ms: u32) {
    let rt = core();
    let updated = {
        let mut guard = rt.hosts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(host_id)
            && entry.summary.state == HostConnectionState::Connected
        {
            entry.summary.latency_ms = Some(rtt_ms);
            true
        } else {
            false
        }
    };
    if updated {
        rt.publish_snapshot();
    }
}

pub(crate) fn current_wall_ms() -> u64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }
    #[cfg(target_arch = "wasm32")]
    {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_api::host_id_from;
    use crate::runtime::engine_dispatch::merge_payload_preserving_reserved;
    #[cfg(not(target_arch = "wasm32"))]
    use crate::runtime::host_registry::{
        PersistedClientHostRecord, PersistedClientHostsFile, is_non_retryable_auth_error,
        persisted_str_to_transport, transport_to_persisted_str,
    };

    #[test]
    fn parse_server_version_reads_version_or_server_version() {
        assert_eq!(
            parse_server_version(&json!({ "version": "0.23.1" })).as_deref(),
            Some("0.23.1")
        );
        assert_eq!(
            parse_server_version(&json!({ "serverVersion": " 0.1.0 " })).as_deref(),
            Some("0.1.0")
        );
        assert_eq!(parse_server_version(&json!({ "version": "   " })), None);
        assert_eq!(parse_server_version(&json!({})), None);
    }

    #[test]
    fn merge_payload_preserves_reserved_keys() {
        let mut msg = json!({
            "type": "send_agent_message_request",
            "agentId": "agt_real",
            "urgency": "steer",
            "text": "",
        });
        let caller = json!({
            "type": "evil_override",
            "agentId": "agt_other",
            "sourceAgentId": "src_other",
            "permissionId": "perm_other",
            "urgency": "interrupt",
            "text": "hello world",
            "clientMessageId": "cm_1",
        });
        merge_payload_preserving_reserved(&mut msg, caller, &["type", "agentId", "urgency"]);
        assert_eq!(msg["type"], "send_agent_message_request");
        assert_eq!(msg["agentId"], "agt_real");
        assert_eq!(msg["urgency"], "steer");
        assert_eq!(msg["text"], "hello world");
        assert_eq!(msg["clientMessageId"], "cm_1");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn runtime_core_rebinds_replica_cache_and_browser_profiles_per_data_dir() {
        let rt = RuntimeCore::new();

        // Replica cache: None falls back to in-memory and stays pointer-stable.
        let mem_1 = rt.replica_cache_for_dir(None);
        let mem_2 = rt.replica_cache_for_dir(None);
        assert!(Arc::ptr_eq(&mem_1, &mem_2));

        let dir_a = tempfile::tempdir().expect("tempdir a");
        let dir_b = tempfile::tempdir().expect("tempdir b");

        let rc_a1 = rt.replica_cache_for_dir(Some(dir_a.path()));
        let rc_a2 = rt.replica_cache_for_dir(Some(dir_a.path()));
        assert!(Arc::ptr_eq(&rc_a1, &rc_a2));
        rc_a1
            .commit_network_snapshot(
                "h1",
                "projects",
                "g1",
                1,
                &[("pa".to_owned(), json!({ "id": "pa" }))],
                &[],
            )
            .unwrap();
        drop(rc_a1);
        drop(rc_a2);

        let rc_b = rt.replica_cache_for_dir(Some(dir_b.path()));
        assert_eq!(rc_b.load_scope_on_demand("h1", "projects").unwrap(), None);

        // Browser profiles: isolates per data_dir and rebinds cleanly on change.
        let bp_a1 = rt
            .browser_profile_store_for_dir(Some(dir_a.path()))
            .unwrap();
        let bp_a2 = rt
            .browser_profile_store_for_dir(Some(dir_a.path()))
            .unwrap();
        assert!(Arc::ptr_eq(&bp_a1, &bp_a2));
        bp_a1.create("route_1", "work", Some("Work")).unwrap();
        assert_eq!(bp_a1.list("route_1").unwrap().len(), 2);
        drop(bp_a1);
        drop(bp_a2);

        let bp_b = rt
            .browser_profile_store_for_dir(Some(dir_b.path()))
            .unwrap();
        assert_eq!(bp_b.list("route_1").unwrap().len(), 1);
        bp_b.create("route_1", "personal", Some("Personal"))
            .unwrap();

        // Removing dir_a must not impact dir_b handles.
        drop(dir_a);
        assert_eq!(bp_b.list("route_1").unwrap().len(), 2);
        assert_eq!(rc_b.load_scope_on_demand("h1", "projects").unwrap(), None);

        let dir_c = tempfile::tempdir().expect("tempdir c");
        let bp_c = rt
            .browser_profile_store_for_dir(Some(dir_c.path()))
            .unwrap();
        assert_eq!(bp_c.list("route_1").unwrap().len(), 1);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn non_retryable_auth_error_classification_and_persisted_host_roundtrip() {
        assert!(is_non_retryable_auth_error(
            r#"AUTH_REJECTED: {"code":"AUTH_REJECTED","message":"hello rejected (incorrect_password)"}"#
        ));
        assert!(is_non_retryable_auth_error("close 4003 record auth failed"));
        assert!(is_non_retryable_auth_error("device_revoked by owner"));
        assert!(!is_non_retryable_auth_error(
            "connection refused (os error 111)"
        ));
        assert!(!is_non_retryable_auth_error("socket closed during read"));

        for t in [
            HostTransportKind::LocalIpc,
            HostTransportKind::DirectWs,
            HostTransportKind::Relay,
            HostTransportKind::SshTunnel,
            HostTransportKind::ConnectedHost,
        ] {
            assert_eq!(persisted_str_to_transport(transport_to_persisted_str(t)), t);
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let file = PersistedClientHostsFile {
            version: 1,
            hosts: vec![PersistedClientHostRecord {
                host_id: "h_ssh".to_owned(),
                label: "Build Box".to_owned(),
                url: "ssh://dev@buildbox:22?remotePort=6789".to_owned(),
                transport: transport_to_persisted_str(HostTransportKind::SshTunnel).to_owned(),
                server_id: Some("srv_build".to_owned()),
            }],
        };
        let path = dir.path().join("client_hosts.json");
        std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
        let loaded: PersistedClientHostsFile =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(loaded.hosts.len(), 1);
        assert_eq!(
            persisted_str_to_transport(&loaded.hosts[0].transport),
            HostTransportKind::SshTunnel
        );
    }

    #[test]
    fn host_id_from_returns_err_instead_of_panicking_when_disposed() {
        let inst = Instance::new(HostApi {
            host_id: "h_test".to_owned(),
        });
        assert_eq!(host_id_from(&inst).as_deref(), Ok("h_test"));
        inst.dispose();
        let err = host_id_from(&inst).expect_err("disposed HostApi must return Err");
        assert!(err.contains("HostApi is disposed"), "unexpected err: {err}");
    }
}
