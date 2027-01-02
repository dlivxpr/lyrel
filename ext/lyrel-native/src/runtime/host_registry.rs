//! Process-global RuntimeCore, host entry state, client-hosts.json persistence, and data_dir store rebinding.

use std::collections::{BTreeMap, HashMap, VecDeque};
#[cfg(not(target_arch = "wasm32"))]
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[cfg(not(target_arch = "wasm32"))]
use serde::{Deserialize, Serialize};
#[cfg(not(target_arch = "wasm32"))]
use serde_json::Value;

#[cfg(not(target_arch = "wasm32"))]
use crate::browser_profiles::BrowserProfileStore;
#[cfg(not(target_arch = "wasm32"))]
use crate::browser_proxy::RemoteBrowserProxyPool;
#[cfg(not(target_arch = "wasm32"))]
use crate::diff_assembler::DiffStreamEventDto;
use crate::diff_assembler::DirSubscriptionMux;
#[cfg(not(target_arch = "wasm32"))]
use crate::dto::automation::{ScriptOutputUpdateDto, ScriptStatusUpdateDto, WorkflowRunSummaryDto};
#[cfg(not(target_arch = "wasm32"))]
use crate::dto::browser::BrowserAutomationEventDto;
#[cfg(not(target_arch = "wasm32"))]
use crate::dto::fs_transfer::{
    AgentAttentionEventDto, DirectoryWatchUpdateEventDto, TerminalAttentionEventDto,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::dto::git_forge::CheckoutStatusUpdateEventDto;
#[cfg(not(target_arch = "wasm32"))]
use crate::dto::speech_voice::VoiceSpeechEventDto;
#[cfg(not(target_arch = "wasm32"))]
use crate::error::connection_lost_error;
#[cfg(not(target_arch = "wasm32"))]
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};
use crate::keep_awake::shared_keep_awake;
use crate::plugin_bridge::PluginBridge;
#[cfg(not(target_arch = "wasm32"))]
use crate::plugin_bridge::PluginBridgeEvent;
use crate::replica_cache::ReplicaCache;
#[cfg(not(target_arch = "wasm32"))]
use crate::runtime::engine_dispatch::engine_now_ms;
use crate::runtime::engine_dispatch::{PendingEngineDispatch, enqueue_dispatch_all};
#[cfg(not(target_arch = "wasm32"))]
use crate::runtime::{HostConnectionState, HostTransportKind};
use crate::runtime::{HostListSnapshot, HostSummaryDto, RuntimeEventDto};
use crate::secure_store::shared_secure_store;
#[cfg(not(target_arch = "wasm32"))]
use crate::ssh_tunnel::SshTunnelHandle;
#[cfg(not(target_arch = "wasm32"))]
use crate::terminal_bridge::TerminalStreamEventDto;
use crate::timeline_reducer::TimelineReducerCore;
#[cfg(not(target_arch = "wasm32"))]
use crate::transport::native_ws::{WsConnectionHandle, client_runtime};
use crate::voice_bridge::VoiceBridge;

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) struct OwnedSubscriptionRecord {
    pub(crate) sub_key: u64,
    pub(crate) kind: String, // "directory" | "timeline"
    pub(crate) target: String,
}

pub(crate) struct HostEntry {
    pub(crate) summary: HostSummaryDto,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) conn: Option<WsConnectionHandle>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) ssh_tunnel: Option<SshTunnelHandle>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) conn_gen: u64,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) wants_connection: bool,
    pub(crate) usage_reports_subscribed: bool,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) usage_events_sub_id: Option<String>,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) browser_host_sub_id: Option<String>,
    pub(crate) subscriptions: BTreeMap<u64, OwnedSubscriptionRecord>,
}

pub(crate) struct RuntimeCore {
    pub(crate) hosts: Mutex<BTreeMap<String, HostEntry>>,
    pub(crate) mailboxes: Mutex<HashMap<u64, VecDeque<PendingEngineDispatch>>>,
    pub(crate) timeline_reducers: Mutex<HashMap<(String, String), TimelineReducerCore>>,
    pub(crate) timeline_reducer_refs: Mutex<HashMap<(String, String), usize>>,
    pub(crate) diff_mux: Mutex<DirSubscriptionMux>,
    pub(crate) fs_mux: Mutex<DirSubscriptionMux>,
    pub(crate) voice: VoiceBridge,
    pub(crate) plugins: PluginBridge,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) browser_profiles: Mutex<Option<(PathBuf, Arc<BrowserProfileStore>)>>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) browser_proxy_pool: RemoteBrowserProxyPool,
    pub(crate) next_id: AtomicU64,
    pub(crate) revision: AtomicU64,
    pub(crate) _pump_guard: AtomicBool,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) cache_slot: Mutex<Option<(Option<PathBuf>, Arc<ReplicaCache>)>>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) loaded_hosts_dir: Mutex<Option<PathBuf>>,
    #[cfg(target_arch = "wasm32")]
    pub(crate) cache: Arc<ReplicaCache>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PersistedClientHostRecord {
    pub(crate) host_id: String,
    pub(crate) label: String,
    pub(crate) url: String,
    pub(crate) transport: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) server_id: Option<String>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PersistedClientHostsFile {
    pub(crate) version: u32,
    pub(crate) hosts: Vec<PersistedClientHostRecord>,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn transport_to_persisted_str(transport: HostTransportKind) -> &'static str {
    match transport {
        HostTransportKind::LocalIpc => "localIpc",
        HostTransportKind::DirectWs => "directWs",
        HostTransportKind::Relay => "relay",
        HostTransportKind::SshTunnel => "sshTunnel",
        HostTransportKind::ConnectedHost => "connectedHost",
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn persisted_str_to_transport(raw: &str) -> HostTransportKind {
    match raw {
        "localIpc" => HostTransportKind::LocalIpc,
        "relay" => HostTransportKind::Relay,
        "sshTunnel" => HostTransportKind::SshTunnel,
        "connectedHost" => HostTransportKind::ConnectedHost,
        _ => HostTransportKind::DirectWs,
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn is_non_retryable_auth_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    [
        "auth_rejected",
        "hello rejected",
        "password_required",
        "incorrect_password",
        "invite_required",
        "invite_expired",
        "invite_used",
        "invalid_invite",
        "device_revoked",
        "access_revoked",
        "daemon_pin_mismatch",
        "pin_mismatch",
        "4002",
        "4003",
        "1008",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

impl RuntimeCore {
    pub(crate) fn new() -> Self {
        Self {
            hosts: Mutex::new(BTreeMap::new()),
            mailboxes: Mutex::new(HashMap::new()),
            timeline_reducers: Mutex::new(HashMap::new()),
            timeline_reducer_refs: Mutex::new(HashMap::new()),
            diff_mux: Mutex::new(DirSubscriptionMux::new()),
            fs_mux: Mutex::new(DirSubscriptionMux::new()),
            voice: VoiceBridge::with_shared_keep_awake(shared_keep_awake()),
            plugins: PluginBridge::new(),
            #[cfg(not(target_arch = "wasm32"))]
            browser_profiles: Mutex::new(None),
            #[cfg(not(target_arch = "wasm32"))]
            browser_proxy_pool: RemoteBrowserProxyPool::new(),
            next_id: AtomicU64::new(1),
            revision: AtomicU64::new(1),
            _pump_guard: AtomicBool::new(false),
            #[cfg(not(target_arch = "wasm32"))]
            cache_slot: Mutex::new(None),
            #[cfg(not(target_arch = "wasm32"))]
            loaded_hosts_dir: Mutex::new(None),
            #[cfg(target_arch = "wasm32")]
            cache: Arc::new(ReplicaCache::open_default()),
        }
    }

    pub(crate) fn ensure_persisted_hosts_loaded(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(dir) = nsh_core::data_dir() else {
                return;
            };
            {
                let mut loaded = self
                    .loaded_hosts_dir
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if loaded.as_ref() == Some(&dir) {
                    return;
                }
                *loaded = Some(dir.clone());
            }
            let path = dir.join("client_hosts.json");
            let Ok(raw) = std::fs::read_to_string(&path) else {
                return;
            };
            let Ok(parsed) = serde_json::from_str::<PersistedClientHostsFile>(&raw) else {
                return;
            };
            let store = shared_secure_store();
            let mut changed = false;
            {
                let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
                for rec in parsed.hosts {
                    if rec.host_id.trim().is_empty() || guard.contains_key(&rec.host_id) {
                        continue;
                    }
                    let transport = persisted_str_to_transport(&rec.transport);
                    let host_id = rec.host_id.trim().to_owned();
                    let summary = HostSummaryDto {
                        host_id: host_id.clone(),
                        label: rec.label,
                        url: rec.url,
                        transport,
                        state: HostConnectionState::Disconnected,
                        server_id: rec.server_id,
                        server_version: None,
                        latency_ms: None,
                        subscription_ownership: None,
                        last_error: None,
                        active_subscriptions: 0,
                        has_saved_password: store.has_host_password(&host_id).unwrap_or(false),
                        keeps_host_password: store.keeps_host_password(),
                        server_features: None,
                        voice_capabilities: None,
                    };
                    guard.insert(
                        host_id,
                        HostEntry {
                            summary,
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
                    changed = true;
                }
            }
            if changed {
                self.publish_snapshot();
            }
        }
    }

    pub(crate) fn save_persisted_hosts(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(dir) = nsh_core::data_dir() else {
                return;
            };
            let records: Vec<PersistedClientHostRecord> = {
                let guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .values()
                    .map(|entry| PersistedClientHostRecord {
                        host_id: entry.summary.host_id.clone(),
                        label: entry.summary.label.clone(),
                        url: entry.summary.url.clone(),
                        transport: transport_to_persisted_str(entry.summary.transport).to_owned(),
                        server_id: entry.summary.server_id.clone(),
                    })
                    .collect()
            };
            let payload = PersistedClientHostsFile {
                version: 1,
                hosts: records,
            };
            if let Ok(json) = serde_json::to_string_pretty(&payload) {
                let _ = std::fs::create_dir_all(&dir);
                let target = dir.join("client_hosts.json");
                let tmp = dir.join(format!("client_hosts.json.tmp.{}", std::process::id()));
                if std::fs::write(&tmp, json.as_bytes()).is_ok() {
                    let _ = std::fs::rename(&tmp, &target);
                }
            }
        }
    }

    pub(crate) fn replica_cache(&self) -> Arc<ReplicaCache> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.replica_cache_for_dir(nsh_core::data_dir().as_deref())
        }
        #[cfg(target_arch = "wasm32")]
        {
            Arc::clone(&self.cache)
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn replica_cache_for_dir(&self, data_dir: Option<&Path>) -> Arc<ReplicaCache> {
        let mut guard = self.cache_slot.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached_dir, cache)) = guard.as_ref()
            && cached_dir.as_deref() == data_dir
        {
            return Arc::clone(cache);
        }
        let opened = Arc::new(ReplicaCache::open_for_data_dir(data_dir));
        *guard = Some((data_dir.map(Path::to_path_buf), Arc::clone(&opened)));
        opened
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn browser_profile_store(&self) -> Result<Arc<BrowserProfileStore>, String> {
        self.browser_profile_store_for_dir(nsh_core::data_dir().as_deref())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn browser_profile_store_for_dir(
        &self,
        data_dir: Option<&Path>,
    ) -> Result<Arc<BrowserProfileStore>, String> {
        let base_dir = data_dir
            .map(|d| d.join("browser-profiles"))
            .unwrap_or_else(|| std::env::temp_dir().join("lyrel-browser-profiles"));
        let mut guard = self
            .browser_profiles
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((cached_dir, store)) = guard.as_ref()
            && cached_dir == &base_dir
        {
            return Ok(Arc::clone(store));
        }
        let opened = Arc::new(
            BrowserProfileStore::open(&base_dir)
                .map_err(|err| coded_error(err.code.as_str(), err.message, false))?,
        );
        *guard = Some((base_dir, Arc::clone(&opened)));
        Ok(opened)
    }

    pub(crate) fn close_browser_proxy_for_host(&self, host_id: &str) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let pool = self.browser_proxy_pool.clone();
            let hid = host_id.to_owned();
            client_runtime().spawn(async move {
                pool.close_host(&hid).await;
            });
        }
        #[cfg(target_arch = "wasm32")]
        let _ = host_id;
    }

    pub(crate) fn clear_dir_muxes(&self, host_id: &str) {
        self.diff_mux
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear_host(host_id);
        self.fs_mux
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear_host(host_id);
    }

    pub(crate) fn server_id_for_host(&self, host_id: &str) -> String {
        self.hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(host_id)
            .and_then(|e| e.summary.server_id.clone())
            .unwrap_or_else(|| host_id.to_owned())
    }

    pub(crate) fn snapshot(&self) -> HostListSnapshot {
        let hosts = self
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|e| {
                let mut s = e.summary.clone();
                s.active_subscriptions = e.subscriptions.len() as u32;
                s.has_saved_password = shared_secure_store()
                    .has_host_password(&s.host_id)
                    .unwrap_or(false);
                s
            })
            .collect();
        HostListSnapshot {
            revision: self.revision.load(Ordering::Acquire),
            hosts,
        }
    }

    pub(crate) fn publish_snapshot(&self) {
        self.revision.fetch_add(1, Ordering::AcqRel);
        enqueue_dispatch_all(PendingEngineDispatch::SnapshotDirty);
    }

    pub(crate) fn emit_event(&self, kind: &str, host_id: &str, detail: Option<String>) {
        let evt = RuntimeEventDto {
            kind: kind.to_owned(),
            host_id: host_id.to_owned(),
            detail,
        };
        enqueue_dispatch_all(PendingEngineDispatch::RuntimeEvent(evt));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn notify_subscribers(&self, host_id: &str, payload: Value) {
        // Ingest once into the single Rust-owned TimelineReducer (coalesced 16–32ms)
        // before fanning out raw notifications to per-engine-thread mailboxes.
        if let Some(agent_id) = payload
            .get("payload")
            .and_then(|p| p.get("agentId"))
            .and_then(Value::as_str)
        {
            let now_ms = engine_now_ms();
            let mut reducers = self
                .timeline_reducers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(reducer) = reducers.get_mut(&(host_id.to_owned(), agent_id.to_owned())) {
                reducer.ingest_notification(&payload, now_ms);
            }
        }
        enqueue_dispatch_all(PendingEngineDispatch::SubscriptionNotification {
            host_id: host_id.to_owned(),
            payload,
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn emit_terminal_stream(&self, ev: TerminalStreamEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::TerminalStream(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn emit_diff_stream(&self, ev: DiffStreamEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::DiffStream(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn emit_browser_automation_request(&self, ev: BrowserAutomationEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::BrowserAutomationRequest(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn emit_script_status_update(&self, ev: ScriptStatusUpdateDto) {
        enqueue_dispatch_all(PendingEngineDispatch::ScriptStatusUpdate(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn emit_script_output_update(&self, ev: ScriptOutputUpdateDto) {
        enqueue_dispatch_all(PendingEngineDispatch::ScriptOutputUpdate(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn emit_workflow_run_update(&self, host_id: &str, run: WorkflowRunSummaryDto) {
        enqueue_dispatch_all(PendingEngineDispatch::WorkflowRunUpdate {
            host_id: host_id.to_owned(),
            run,
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn emit_voice_speech_event(&self, ev: VoiceSpeechEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::VoiceSpeechEvent(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn emit_checkout_status_update(&self, ev: CheckoutStatusUpdateEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::CheckoutStatusUpdate(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn emit_directory_update(&self, ev: DirectoryWatchUpdateEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::DirectoryUpdate(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn emit_agent_attention(&self, ev: AgentAttentionEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::AgentAttention(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn emit_terminal_attention(&self, ev: TerminalAttentionEventDto) {
        enqueue_dispatch_all(PendingEngineDispatch::TerminalAttention(ev));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn emit_plugin_bridge_event(&self, host_id: &str, event: PluginBridgeEvent) {
        match event {
            PluginBridgeEvent::RpcEvent(ev) => {
                self.emit_event("pluginRpcEvent", host_id, serde_json::to_string(&ev).ok());
                enqueue_dispatch_all(PendingEngineDispatch::PluginRpcEvent(ev));
            }
            PluginBridgeEvent::RpcClosed(ev) => {
                self.emit_event("pluginRpcClosed", host_id, serde_json::to_string(&ev).ok());
                enqueue_dispatch_all(PendingEngineDispatch::PluginRpcClosed(ev));
            }
            PluginBridgeEvent::Notification(ev) => {
                self.emit_event(
                    "pluginNotification",
                    host_id,
                    serde_json::to_string(&ev).ok(),
                );
            }
            PluginBridgeEvent::AuthSourcesUpdate(ev) => {
                self.emit_event(
                    "authenticationSourcesUpdate",
                    host_id,
                    serde_json::to_string(&ev).ok(),
                );
                enqueue_dispatch_all(PendingEngineDispatch::AuthSourcesUpdate(ev));
            }
            PluginBridgeEvent::AuthAttemptUpdate(ev) => {
                self.emit_event(
                    "authenticationAttemptUpdate",
                    host_id,
                    serde_json::to_string(&ev).ok(),
                );
                enqueue_dispatch_all(PendingEngineDispatch::AuthAttemptUpdate(ev));
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn get_conn(&self, host_id: &str) -> Result<WsConnectionHandle, String> {
        let guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get(host_id).ok_or_else(|| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                format!("unknown host_id '{host_id}'"),
                false,
            )
        })?;
        if let Some(conn) = &entry.conn {
            Ok(conn.clone())
        } else {
            let sid = entry.summary.server_id.as_deref().unwrap_or(host_id);
            Err(connection_lost_error(sid, None, "host is not connected"))
        }
    }
}

pub(crate) fn core() -> &'static Arc<RuntimeCore> {
    static CORE: OnceLock<Arc<RuntimeCore>> = OnceLock::new();
    CORE.get_or_init(|| Arc::new(RuntimeCore::new()))
}
