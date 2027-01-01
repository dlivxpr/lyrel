//! `AgentManager`: per-session dual serial lanes, SQLite persistence (`agents` &
//! `agent_provider_sessions`), `resumeOnStartup` governance, 1h idle runtime reaper respecting
//! `can_stop_runtime()`, Background agent visibility, Subagent `child_session` ownership,
//! centralized `ToolPolicy`, Rewind, Fork, Queue/Steer/Interrupt, and live event broadcast.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat, Utc};
use lyrel_protocol::session::sync::AgentQueueMeta;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::sync::{Mutex as AsyncMutex, Semaphore, broadcast};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent_queue::{AgentMessageQueueStore, EnqueueMessageInput, QueueError, QueuedMessage};
use crate::agent_timeline::{
    AgentTimelineBackend, ChildScopeDescriptor, ForkCursorBoundary, SqliteTimelineBackend,
    TimelineAppendInput, TimelineError, TimelineFetchDirection, TimelineFetchOptions,
    TimelineFetchPage, TimelineRetirement, TimelineRow, TimelineScope, select_fork_context_rows,
};
use crate::agent_types::{
    AgentPersistenceHandle, AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession,
    AgentSessionConfig, AgentStatus, AgentStreamEvent, OutOfBandCommandResult, PermissionRequest,
    PermissionResponse, RewindResult, RewindScope, SteerOptions, SteerResult, TaskTrackItem,
    ToolPolicy, ToolPolicyDecision, ToolPolicyError, convert_legacy_options, normalize_provider_id,
};
use crate::daemon_config::ProviderPreferenceEntry;
use crate::database::{DaemonDatabase, DatabaseError};
use crate::directory_sync::{BackgroundVisibility, DirectorySyncService, SyncCollectionService};
use crate::heartbeat::{HeartbeatRecord, HeartbeatStore};
use crate::plugins::hooks::{
    PluginHookDispatcher, PluginHookError, ResolvedPluginAgentTool,
    ensure_provider_supports_launch_wrap,
};
use crate::provider_snapshots::{ProviderSnapshotManager, builtin_provider_manifest};
use crate::schedules::{DEFAULT_TICK_INTERVAL, ScheduleClock, SystemScheduleClock};
use crate::tool_catalog::{ToolCatalogTokenRegistry, ToolFilter};
use lyrel_plugin_sdk::extensions::AgentToolResult;
use lyrel_plugin_sdk::hooks::PluginHookName;

/// Default `resumeOnStartup` setting (`false`).
pub const DEFAULT_RESUME_ON_STARTUP: bool = false;
/// Maximum concurrent session resumes during startup.
pub const RESUME_ON_STARTUP_CONCURRENCY: usize = 4;
/// Yield interval between startup resume batches (`30s`).
pub const RESUME_ON_STARTUP_YIELD: Duration = Duration::from_secs(30);
/// Default idle runtime reaper threshold (`1 hour`).
pub const IDLE_RUNTIME_REAPER_TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// Configuration options for [`AgentManager`].
#[derive(Debug, Clone)]
pub struct AgentManagerConfig {
    pub resume_on_startup: bool,
    pub resume_concurrency: usize,
    pub resume_yield: Duration,
    pub idle_reaper_timeout: Duration,
    pub owner_daemon_id: String,
    pub owner_execution_id: String,
}

impl Default for AgentManagerConfig {
    fn default() -> Self {
        Self {
            resume_on_startup: DEFAULT_RESUME_ON_STARTUP,
            resume_concurrency: RESUME_ON_STARTUP_CONCURRENCY,
            resume_yield: RESUME_ON_STARTUP_YIELD,
            idle_reaper_timeout: IDLE_RUNTIME_REAPER_TIMEOUT,
            owner_daemon_id: "local".to_owned(),
            owner_execution_id: Uuid::new_v4().to_string(),
        }
    }
}

/// Persisted agent record stored in the `agents` SQLite table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRecord {
    pub id: String,
    pub provider: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub status: AgentStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_options: BTreeMap<String, Value>,
    #[serde(default)]
    pub tool_policy: ToolPolicy,
    pub internal: bool,
    pub background: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from_agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_boundary_seq: Option<u64>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_user_message_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_required: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<TaskTrackItem>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_handoff: Option<String>,
}

/// Request parameters for creating a new agent session.
#[derive(Debug, Clone)]
pub struct CreateAgentInput {
    pub id: Option<String>,
    pub provider: String,
    pub cwd: String,
    pub workspace_id: Option<String>,
    pub title: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub thinking: Option<String>,
    pub provider_options: BTreeMap<String, Value>,
    pub tool_policy: ToolPolicy,
    pub background: bool,
    pub internal: bool,
    pub parent_agent_id: Option<String>,
}

/// Request parameters for importing an existing external provider session.
#[derive(Debug, Clone)]
pub struct ImportAgentInput {
    pub id: Option<String>,
    pub provider: String,
    pub session_id: String,
    pub cwd: String,
    pub workspace_id: Option<String>,
    pub title: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub thinking: Option<String>,
    pub labels: BTreeMap<String, String>,
}

/// Request parameters for forking an existing agent session.
#[derive(Debug, Clone)]
pub struct ForkAgentInput {
    pub source_agent_id: String,
    /// When `None` and `boundary_message_id` is `None`, performs a mid-run fork.
    pub boundary_seq: Option<u64>,
    pub boundary_epoch: Option<String>,
    pub boundary_message_id: Option<String>,
    pub title: Option<String>,
    pub background: bool,
}

/// Request parameters for switching an existing agent session to another provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchAgentProviderInput {
    pub to_provider: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub mode_id: Option<String>,
    #[serde(default)]
    pub thinking_option_id: Option<String>,
    #[serde(default)]
    pub provider_options: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    pub interrupt_running: bool,
    #[serde(default)]
    pub clear_pending_permissions: bool,
}

/// Outcome of a compound `agent.provider.switch.request` that includes a prompt (`text`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SwitchProviderAndSendOutcome {
    Started {
        agent: Box<AgentRecord>,
        turn_id: String,
    },
    Queued {
        agent: Box<AgentRecord>,
        item: Box<QueuedMessage>,
    },
}

/// Bundled configuration patch applied in order (`model -> mode -> thinking -> options`)
/// via [`AgentManager::apply_agent_config`].
#[derive(Debug, Clone, Default)]
pub struct AgentConfigPatch {
    /// `None` = leave unchanged; `Some(None)` = clear model preference; `Some(Some(id))` = set model.
    pub model: Option<Option<String>>,
    /// `Some(mode_id)` = set mode.
    pub mode: Option<String>,
    /// `None` = leave unchanged; `Some(None)` = clear thinking; `Some(Some(id))` = set thinking.
    pub thinking: Option<Option<String>>,
    /// Provider-native option patch (`Value::Null` removes keys).
    pub options: Option<BTreeMap<String, Value>>,
    /// Optional expected current provider guard (`stale_provider_session` on mismatch).
    pub expected_provider: Option<String>,
}

/// Outcome of sending a message to an agent session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SendMessageOutcome {
    OutOfBand(OutOfBandCommandResult),
    Started { turn_id: String },
    Steered(SteerResult),
    Queued { item: Box<QueuedMessage> },
}

/// Outcome of interrupting/stopping an agent session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InterruptOutcome {
    pub agent_id: String,
    pub queue_held: bool,
    pub retracted_steer_texts: Vec<String>,
}

/// Live events fanned out by [`AgentManager`] to WebSocket transport subscribers.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AgentManagerEvent {
    AgentUpdated {
        agent: Box<AgentRecord>,
    },
    AgentStatus {
        agent_id: String,
        status: AgentStatus,
    },
    AgentStream {
        agent_id: String,
        payload: Value,
    },
    PermissionRequested {
        agent_id: String,
        request: Box<PermissionRequest>,
    },
    PermissionResolved {
        agent_id: String,
        permission_id: String,
        option_id: Option<String>,
        cancelled: bool,
        auto_denied_for_steer: bool,
        message: Option<String>,
    },
    TimelineRewind {
        agent_id: String,
        retirement: TimelineRetirement,
        scope: RewindScope,
    },
    SubagentUpdated {
        agent_id: String,
        subagent_id: String,
        title: Option<String>,
        retired: bool,
    },
    QueueUpdated {
        agent_id: String,
        held: bool,
    },
}

/// Errors returned by [`AgentManager`].
#[derive(Debug, Error)]
pub enum AgentManagerError {
    #[error("Agent '{0}' not found")]
    NotFound(String),
    #[error(transparent)]
    Provider(#[from] AgentProviderError),
    #[error(transparent)]
    ToolPolicy(#[from] ToolPolicyError),
    #[error(transparent)]
    Timeline(#[from] TimelineError),
    #[error(transparent)]
    Queue(#[from] QueueError),
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error("Agent serialization error: {0}")]
    Serialization(String),
    #[error(transparent)]
    Hook(#[from] PluginHookError),
}

impl AgentManagerError {
    pub fn code(&self) -> &str {
        match self {
            Self::NotFound(_) => "agent_not_found",
            Self::Provider(e) => e.code(),
            Self::ToolPolicy(e) => e.code(),
            Self::Timeline(e) => e.code(),
            Self::Queue(e) => e.code(),
            Self::Database(_) => "agent_database_error",
            Self::Serialization(_) => "agent_serialization_error",
            Self::Hook(e) => e.code(),
        }
    }
}

/// Per-session dual serial lanes ensuring lifecycle mutations and foreground run swaps never race.
struct SessionLanes {
    /// Serializes `open`, `reopen`, `set_model`, `set_mode`, `set_thinking`, `apply_options`,
    /// `close`, `archive`.
    lifecycle: Arc<AsyncMutex<()>>,
    /// Serializes foreground run slot replacements. Released while waiting for turn start or
    /// completion so `Stop`/Interrupt can always preempt immediately.
    foreground: Arc<AsyncMutex<()>>,
}

impl SessionLanes {
    fn new() -> Self {
        Self {
            lifecycle: Arc::new(AsyncMutex::new(())),
            foreground: Arc::new(AsyncMutex::new(())),
        }
    }
}

struct LiveRuntime {
    session: Arc<dyn AgentSession>,
    last_activity: Instant,
    active_run_id: u64,
    active_run_cancel: Option<CancellationToken>,
    _pump_task: tokio::task::JoinHandle<()>,
}

/// Central daemon manager coordinating agent lifecycle, timelines, queues, snapshots,
/// heartbeats, subagents, policies, and dual serial lanes.
pub struct AgentManager {
    config: AgentManagerConfig,
    db: Arc<DaemonDatabase>,
    snapshots: Arc<ProviderSnapshotManager>,
    timeline: Arc<dyn AgentTimelineBackend>,
    queues: Arc<AgentMessageQueueStore>,
    heartbeats: Arc<HeartbeatStore>,
    directory_sync: Arc<DirectorySyncService>,
    agent_archive_sync: Arc<Mutex<SyncCollectionService>>,
    agent_queue_sync: Arc<Mutex<SyncCollectionService<AgentQueueMeta>>>,
    held_by_agent: Mutex<HashMap<String, bool>>,
    lanes: Mutex<HashMap<String, Arc<SessionLanes>>>,
    runtimes: Mutex<HashMap<String, LiveRuntime>>,
    pending_permissions: Arc<Mutex<HashMap<String, HashMap<String, PermissionRequest>>>>,
    mcp_tokens: Arc<ToolCatalogTokenRegistry>,
    mcp_endpoint_url: Mutex<Option<String>>,
    plugin_hooks: std::sync::RwLock<Option<Arc<PluginHookDispatcher>>>,
    plugin_agent_tools: Mutex<HashMap<String, Vec<ResolvedPluginAgentTool>>>,
    next_run_id: Mutex<u64>,
    events_tx: broadcast::Sender<AgentManagerEvent>,
    heartbeat_scheduler_started: AtomicBool,
    heartbeat_clock: std::sync::RwLock<Arc<dyn ScheduleClock>>,
    heartbeat_tick_interval: std::sync::RwLock<Duration>,
}

impl AgentManager {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: AgentManagerConfig,
        db: Arc<DaemonDatabase>,
        snapshots: Arc<ProviderSnapshotManager>,
        queues: Arc<AgentMessageQueueStore>,
        heartbeats: Arc<HeartbeatStore>,
        directory_sync: Arc<DirectorySyncService>,
        agent_archive_sync: Arc<Mutex<SyncCollectionService>>,
        agent_queue_sync: Arc<Mutex<SyncCollectionService<AgentQueueMeta>>>,
    ) -> Arc<Self> {
        let timeline: Arc<dyn AgentTimelineBackend> =
            Arc::new(SqliteTimelineBackend::new(Arc::clone(&db)));
        Self::with_timeline_backend(
            config,
            db,
            snapshots,
            timeline,
            queues,
            heartbeats,
            directory_sync,
            agent_archive_sync,
            agent_queue_sync,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_timeline_backend(
        config: AgentManagerConfig,
        db: Arc<DaemonDatabase>,
        snapshots: Arc<ProviderSnapshotManager>,
        timeline: Arc<dyn AgentTimelineBackend>,
        queues: Arc<AgentMessageQueueStore>,
        heartbeats: Arc<HeartbeatStore>,
        directory_sync: Arc<DirectorySyncService>,
        agent_archive_sync: Arc<Mutex<SyncCollectionService>>,
        agent_queue_sync: Arc<Mutex<SyncCollectionService<AgentQueueMeta>>>,
    ) -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(4_096);
        let mut initial_held = HashMap::new();
        if let Ok(all_queued) = queues.list_all() {
            for item in all_queued {
                if item.held {
                    initial_held.insert(item.recipient_id, true);
                }
            }
        }
        Arc::new(Self {
            config,
            db,
            snapshots,
            timeline,
            queues,
            heartbeats,
            directory_sync,
            agent_archive_sync,
            agent_queue_sync,
            held_by_agent: Mutex::new(initial_held),
            lanes: Mutex::new(HashMap::new()),
            runtimes: Mutex::new(HashMap::new()),
            pending_permissions: Arc::new(Mutex::new(HashMap::new())),
            mcp_tokens: Arc::new(ToolCatalogTokenRegistry::new()),
            mcp_endpoint_url: Mutex::new(None),
            plugin_hooks: std::sync::RwLock::new(None),
            plugin_agent_tools: Mutex::new(HashMap::new()),
            next_run_id: Mutex::new(1),
            events_tx,
            heartbeat_scheduler_started: AtomicBool::new(false),
            heartbeat_clock: std::sync::RwLock::new(Arc::new(SystemScheduleClock)),
            heartbeat_tick_interval: std::sync::RwLock::new(DEFAULT_TICK_INTERVAL),
        })
    }

    /// Attaches the plugin lifecycle hook dispatcher for `agent.*` hooks.
    pub fn set_plugin_hooks(&self, hooks: Arc<PluginHookDispatcher>) {
        *self.plugin_hooks.write().unwrap_or_else(|e| e.into_inner()) = Some(hooks);
    }

    fn plugin_hooks(&self) -> Option<Arc<PluginHookDispatcher>> {
        self.plugin_hooks
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns all plugin-provided `AgentTool`s resolved for `agent_id`.
    pub fn list_plugin_tools_for_agent(&self, agent_id: &str) -> Vec<ResolvedPluginAgentTool> {
        let bound = self
            .plugin_agent_tools
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .cloned()
            .unwrap_or_default();
        if !bound.is_empty() {
            return bound;
        }
        self.plugin_hooks()
            .map(|h| h.resolve_open_agent_tools(&[]).unwrap_or_default())
            .unwrap_or_default()
    }

    /// Executes a plugin-provided `AgentTool` for `agent_id` via `__lyrel.agent_tool.<name>`.
    pub async fn invoke_plugin_tool_for_agent(
        &self,
        agent_id: &str,
        tool_name: &str,
        input: Value,
    ) -> Result<AgentToolResult, AgentManagerError> {
        let hooks = self.plugin_hooks().ok_or_else(|| {
            AgentManagerError::Provider(AgentProviderError::Other {
                code: "plugin_hooks_unavailable",
                message: "Plugin runtime is not attached".to_owned(),
            })
        })?;
        let tools = self.list_plugin_tools_for_agent(agent_id);
        let matched = tools.into_iter().find(|t| t.descriptor.name == tool_name);
        let plugin_id = matched.as_ref().and_then(|t| t.plugin_id.as_deref());
        hooks
            .invoke_agent_tool(plugin_id, agent_id, tool_name, input)
            .await
            .map_err(Into::into)
    }

    /// Exposes the per-agent MCP token registry shared with `/_internal/mcp/agents`.
    pub fn mcp_tokens(&self) -> &Arc<ToolCatalogTokenRegistry> {
        &self.mcp_tokens
    }

    /// Sets the loopback `/_internal/mcp/agents` URL injected into non-native provider sessions.
    pub fn set_mcp_endpoint_url(&self, url: impl Into<String>) {
        *self
            .mcp_endpoint_url
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(url.into());
    }

    /// Returns the configured loopback `/_internal/mcp/agents` URL, if any.
    pub fn mcp_endpoint_url(&self) -> Option<String> {
        self.mcp_endpoint_url
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn effective_legacy_options_provider(&self, provider_id: &str) -> String {
        self.snapshots
            .get_provider(provider_id)
            .and_then(|p| p.parent_provider_id().map(ToOwned::to_owned))
            .unwrap_or_else(|| provider_id.to_owned())
    }

    fn resolved_provider_preferences(&self, provider_id: &str) -> ProviderPreferenceEntry {
        let prefs = self.snapshots.preferences();
        let parent_id = self
            .snapshots
            .get_provider(provider_id)
            .and_then(|p| p.parent_provider_id().map(ToOwned::to_owned));

        let mut merged = ProviderPreferenceEntry::default();
        let lookup = |id: &str| -> Option<&ProviderPreferenceEntry> {
            let canonical = normalize_provider_id(id);
            prefs
                .overrides
                .get(canonical)
                .or_else(|| prefs.overrides.get(id))
        };

        let merge_entry = |acc: &mut ProviderPreferenceEntry, entry: &ProviderPreferenceEntry| {
            if entry.enabled.is_some() {
                acc.enabled = entry.enabled;
            }
            if let Some(ref m) = entry.default_model
                && !m.trim().is_empty()
            {
                acc.default_model = Some(m.trim().to_owned());
            }
            if let Some(ref m) = entry.default_mode
                && !m.trim().is_empty()
            {
                acc.default_mode = Some(m.trim().to_owned());
            }
            if let Some(ref t) = entry.default_thinking
                && !t.trim().is_empty()
            {
                acc.default_thinking = Some(t.trim().to_owned());
            }
            for (k, v) in &entry.provider_options {
                if v.is_null() {
                    acc.provider_options.remove(k);
                } else {
                    acc.provider_options.insert(k.clone(), v.clone());
                }
            }
            for (k, v) in &entry.custom_env {
                acc.custom_env.insert(k.clone(), v.clone());
            }
            acc.custom_args.extend(entry.custom_args.iter().cloned());
        };

        if let Some(ref pid) = parent_id
            && let Some(parent_entry) = lookup(pid)
        {
            merge_entry(&mut merged, parent_entry);
        }
        if let Some(target_entry) = lookup(provider_id) {
            merge_entry(&mut merged, target_entry);
        }
        merged
    }

    fn default_mode_for_provider_with_prefs(
        &self,
        provider_id: &str,
        prefs_default_mode: Option<&str>,
    ) -> Option<String> {
        if let Some(pref_mode) = prefs_default_mode.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(pref_mode.to_owned());
        }
        let client = self.snapshots.get_provider(provider_id);
        let parent_id = client
            .as_ref()
            .and_then(|p| p.parent_provider_id().map(ToOwned::to_owned));
        let manifest = builtin_provider_manifest(provider_id)
            .or_else(|| parent_id.as_deref().and_then(builtin_provider_manifest));
        manifest
            .and_then(|mf| mf.default_mode_id.map(ToOwned::to_owned))
            .or_else(|| {
                client.and_then(|p| {
                    p.default_mode_id()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                })
            })
    }

    pub fn config(&self) -> &AgentManagerConfig {
        &self.config
    }

    pub fn timeline(&self) -> &Arc<dyn AgentTimelineBackend> {
        &self.timeline
    }

    /// Appends a timeline item directly to `agent_id`'s root scope and broadcasts it via `AgentStream`.
    ///
    /// Used by Realtime Voice to keep user transcriptions and assistant replies bidirectionally
    /// synchronized with the target **Agent session** Timeline.
    pub fn append_timeline_item(
        &self,
        agent_id: &str,
        provider: &str,
        item: Value,
        turn_id: Option<String>,
        turn_trigger: bool,
        client_message_id: Option<String>,
    ) -> Result<TimelineRow, AgentManagerError> {
        let row = self.timeline.append(
            &TimelineScope::root(agent_id),
            TimelineAppendInput {
                provider: provider.to_owned(),
                item,
                turn_id,
                turn_trigger,
                identity: None,
                client_message_id,
                timestamp: now_iso(),
            },
        )?;
        self.emit(AgentManagerEvent::AgentStream {
            agent_id: agent_id.to_owned(),
            payload: json!({
                "kind": "timeline_item",
                "row": row,
            }),
        });
        Ok(row)
    }

    pub fn queues(&self) -> &Arc<AgentMessageQueueStore> {
        &self.queues
    }

    pub fn heartbeats(&self) -> &Arc<HeartbeatStore> {
        &self.heartbeats
    }

    pub fn snapshots(&self) -> &Arc<ProviderSnapshotManager> {
        &self.snapshots
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AgentManagerEvent> {
        self.events_tx.subscribe()
    }

    fn emit(&self, event: AgentManagerEvent) {
        let _ = self.events_tx.send(event);
    }

    fn session_lanes(&self, agent_id: &str) -> Arc<SessionLanes> {
        let mut guard = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entry(agent_id.to_owned())
            .or_insert_with(|| Arc::new(SessionLanes::new()))
            .clone()
    }

    /// Serializes lifecycle & config mutations (`open`/`reopen`/`setModel`/`setMode`/
    /// `setThinking`/`applyOptions`/`close`/`archive`) on this session's lifecycle lane.
    pub async fn enqueue_lifecycle_mutation<T, F, Fut>(&self, agent_id: &str, op: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        let lanes = self.session_lanes(agent_id);
        let _guard = lanes.lifecycle.lock().await;
        op().await
    }

    /// Serializes foreground run slot swaps and **RELEASES** the foreground lane immediately
    /// after installing the run handle so `Stop`/Interrupt can always preempt while the turn
    /// is starting or running.
    pub async fn replace_run_in_foreground_lane(
        self: &Arc<Self>,
        agent_id: &str,
        mut prompt: AgentPromptInput,
    ) -> Result<String, AgentManagerError> {
        let mut consumed_handoff_record: Option<AgentRecord> = None;
        if let Some(mut rec) = self.get_agent(agent_id)?
            && let Some(handoff) = rec.pending_handoff.take()
        {
            let already_has_history = prompt
                .attachments
                .iter()
                .any(|att| att.get("contextKind").and_then(Value::as_str) == Some("chat_history"));
            if !already_has_history {
                prompt.attachments.insert(
                    0,
                    json!({
                        "type": "text",
                        "mimeType": "text/plain",
                        "contextKind": "chat_history",
                        "title": "Chat history",
                        "text": handoff,
                    }),
                );
            }
            consumed_handoff_record = Some(rec);
        }

        let lanes = self.session_lanes(agent_id);
        let (session, run_id, run_cancel, turn_id_hint) = {
            // Hold foreground lane ONLY for swapping the active run slot.
            let _fg_guard = lanes.foreground.lock().await;
            let session = self.ensure_runtime_session(agent_id).await?;
            let run_id = {
                let mut next = self.next_run_id.lock().unwrap_or_else(|e| e.into_inner());
                let cur = *next;
                *next += 1;
                cur
            };
            let run_cancel = CancellationToken::new();
            {
                let mut rts = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(rt) = rts.get_mut(agent_id) {
                    rt.active_run_id = run_id;
                    rt.active_run_cancel = Some(run_cancel.clone());
                    rt.last_activity = Instant::now();
                }
            }
            if let Some(rec) = consumed_handoff_record {
                let _ = self.save_agent_record(&rec);
            }
            let hint = format!("turn_pending_{run_id}");
            (session, run_id, run_cancel, hint)
            // `_fg_guard` DROPPED here before awaiting provider turn start/completion!
        };

        // Mark agent running optimistically and spawn turn driver outside the foreground lane.
        self.update_status(agent_id, AgentStatus::Running)?;
        let hooks_for_turn = self.plugin_hooks();
        if let Some(ref hooks) = hooks_for_turn {
            hooks.emit_fire_and_forget(
                PluginHookName::AgentTurnBefore,
                json!({
                    "agentId": agent_id,
                    "turnId": turn_id_hint,
                    "runId": run_id,
                    "text": prompt.text,
                }),
            );
        }
        let provider_for_task = self
            .get_agent(agent_id)?
            .map(|r| r.provider)
            .unwrap_or_else(|| "daemon".to_owned());
        let this = Arc::clone(self);
        let aid = agent_id.to_owned();
        let prompt_for_task = prompt.clone();
        tokio::spawn(async move {
            if run_cancel.is_cancelled() {
                let _ = this.update_status(&aid, AgentStatus::Idle);
                return;
            }
            let session_for_run = Arc::clone(&session);
            let res: Result<AgentRunResult, AgentProviderError> = tokio::select! {
                biased;
                _ = run_cancel.cancelled() => {
                    // `interrupt_agent` already invoked `session.interrupt().await` once; do not
                    // call it a second time here.
                    Ok(AgentRunResult {
                        turn_id: format!("turn_cancelled_{run_id}"),
                        status: AgentStatus::Idle,
                        interrupted: true,
                        retracted_steer_texts: Vec::new(),
                        error: None,
                    })
                }
                out = session.send_prompt(prompt_for_task) => out,
            };
            let is_current = this
                .runtimes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&aid)
                .map(|rt| {
                    if rt.active_run_id == run_id {
                        rt.active_run_cancel = None;
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if !is_current {
                return;
            }
            match res {
                Ok(run) => {
                    if let Some(ref hooks) = hooks_for_turn {
                        hooks.emit_fire_and_forget(
                            PluginHookName::AgentTurnAfter,
                            json!({
                                "agentId": aid,
                                "turnId": run.turn_id,
                                "status": run.status.as_str(),
                                "interrupted": run.interrupted,
                            }),
                        );
                    }
                    if run.status == AgentStatus::Closed {
                        this.handle_unexpected_runtime_exit(
                            &aid,
                            &provider_for_task,
                            Some(&session_for_run),
                        );
                        return;
                    }
                    let _ = this.update_status(&aid, run.status);
                    if !run.interrupted && run.status == AgentStatus::Idle {
                        let _ = this.drain_next_if_idle(&aid).await;
                    }
                }
                Err(err) => {
                    if let Some(ref hooks) = hooks_for_turn {
                        hooks.emit_fire_and_forget(
                            PluginHookName::AgentTurnAfter,
                            json!({
                                "agentId": aid,
                                "status": "error",
                                "error": err.to_string(),
                            }),
                        );
                    }
                    let _ = this.append_timeline_item(
                        &aid,
                        &provider_for_task,
                        json!({
                            "type": "error",
                            "code": err.code(),
                            "message": err.to_string(),
                        }),
                        None,
                        false,
                        None,
                    );
                    if session_for_run.status() == AgentStatus::Closed {
                        this.detach_dead_runtime(&aid, &session_for_run);
                    }
                    let _ = this.update_status(&aid, AgentStatus::Error);
                }
            }
        });

        Ok(turn_id_hint)
    }

    /// Creates a new agent session, validating `ToolPolicy`, normalizing legacy options
    /// (`fast_mode` -> `service_tier`), and inheriting restricted subagent policy when
    /// `parent_agent_id` is set.
    pub async fn create_agent(
        self: &Arc<Self>,
        input: CreateAgentInput,
    ) -> Result<AgentRecord, AgentManagerError> {
        let legacy_provider = self.effective_legacy_options_provider(&input.provider);
        let prefs = self.resolved_provider_preferences(&input.provider);
        let mut raw_options = prefs.provider_options;
        raw_options.extend(input.provider_options);
        raw_options.retain(|_, v| !v.is_null());
        let normalized_options = convert_legacy_options(&legacy_provider, &raw_options)?;
        let mut effective_model = input
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or(prefs.default_model);
        let mut effective_mode = input
            .mode
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                self.default_mode_for_provider_with_prefs(
                    &input.provider,
                    prefs.default_mode.as_deref(),
                )
            });
        let mut effective_thinking = input
            .thinking
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or(prefs.default_thinking);
        let effective_policy = if let Some(ref parent_id) = input.parent_agent_id {
            let parent = self
                .get_agent(parent_id)?
                .ok_or_else(|| AgentManagerError::NotFound(parent_id.clone()))?;
            parent.tool_policy.derive_for_subagent()?
        } else {
            input.tool_policy.validate()?;
            input.tool_policy
        };

        let id = input
            .id
            .unwrap_or_else(|| format!("agt_{}", Uuid::new_v4().simple()));
        let mut effective_title = input.title;
        let mut effective_labels = BTreeMap::new();
        if let Some(hooks) = self.plugin_hooks() {
            let outcome = hooks
                .run_blocking(
                    PluginHookName::AgentCreateBefore,
                    json!({
                        "agentId": id,
                        "provider": input.provider,
                        "cwd": input.cwd,
                        "workspaceId": input.workspace_id,
                        "title": effective_title,
                        "model": effective_model,
                        "mode": effective_mode,
                        "thinking": effective_thinking,
                        "background": input.background,
                        "internal": input.internal,
                    }),
                    None,
                )
                .await?;
            if let Some(patch) = outcome.patch.as_ref().and_then(Value::as_object) {
                if let Some(t) = patch.get("title").and_then(Value::as_str) {
                    effective_title = Some(t.to_owned());
                }
                if let Some(m) = patch.get("model").and_then(Value::as_str) {
                    effective_model = Some(m.to_owned());
                }
                if let Some(m) = patch.get("mode").and_then(Value::as_str) {
                    effective_mode = Some(m.to_owned());
                }
                if let Some(th) = patch.get("thinking").and_then(Value::as_str) {
                    effective_thinking = Some(th.to_owned());
                }
                if let Some(lbls) = patch.get("labels").and_then(Value::as_object) {
                    for (k, v) in lbls {
                        if let Some(s) = v.as_str() {
                            effective_labels.insert(k.clone(), s.to_owned());
                        }
                    }
                }
            }
        }
        let now = now_iso();
        let record = AgentRecord {
            id: id.clone(),
            provider: input.provider.clone(),
            cwd: input.cwd.clone(),
            workspace_id: input.workspace_id,
            title: effective_title,
            status: AgentStatus::Initializing,
            model: effective_model,
            mode: effective_mode,
            thinking: effective_thinking,
            provider_options: normalized_options,
            tool_policy: effective_policy,
            internal: input.internal,
            background: input.background,
            parent_agent_id: input.parent_agent_id,
            forked_from_agent_id: None,
            fork_boundary_seq: None,
            created_at: now.clone(),
            updated_at: now.clone(),
            last_activity_at: Some(now),
            last_user_message_at: None,
            archived_at: None,
            attention_required: None,
            tasks: Vec::new(),
            labels: effective_labels,
            pending_handoff: None,
        };
        self.save_agent_record(&record)?;

        let created = self
            .enqueue_lifecycle_mutation(&id, || async {
                let session = self.start_provider_session(&record, None).await?;
                self.install_runtime(&record.id, session);
                let mut updated = record.clone();
                updated.status = AgentStatus::Idle;
                updated.updated_at = now_iso();
                self.save_agent_record(&updated)?;
                self.emit(AgentManagerEvent::AgentUpdated {
                    agent: Box::new(updated.clone()),
                });
                self.emit(AgentManagerEvent::AgentStatus {
                    agent_id: updated.id.clone(),
                    status: AgentStatus::Idle,
                });
                Ok::<_, AgentManagerError>(updated)
            })
            .await?;

        self.sync_agent_directory_entry(&created);
        if let Some(hooks) = self.plugin_hooks() {
            hooks.emit_fire_and_forget(
                PluginHookName::AgentCreateAfter,
                json!({
                    "agentId": created.id,
                    "provider": created.provider,
                    "cwd": created.cwd,
                    "workspaceId": created.workspace_id,
                    "title": created.title,
                }),
            );
        }
        Ok(created)
    }

    /// Lists agents applying fixed Background agent visibility rules.
    /// Hidden background agents are excluded from default discovery unless `include_background` is true.
    pub fn list_agents(
        &self,
        include_background: bool,
        include_internal: bool,
    ) -> Result<Vec<AgentRecord>, AgentManagerError> {
        Ok(self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT record_json FROM agents WHERE archived_at IS NULL ORDER BY updated_at DESC",
            )?;
            let items: Vec<AgentRecord> = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .filter_map(|r| r.ok())
                .filter_map(|s| serde_json::from_str::<AgentRecord>(&s).ok())
                .filter(|a| include_background || !a.background)
                .filter(|a| include_internal || !a.internal)
                .collect();
            Ok(items)
        })?)
    }

    /// Lists archived agents.
    pub fn list_archived(
        &self,
        limit: usize,
        include_background: bool,
    ) -> Result<Vec<AgentRecord>, AgentManagerError> {
        Self::query_archived_in_db(&self.db, Some(limit), include_background)
    }

    /// Lists all persisted archived agents from `db` without a head limit.
    pub fn list_all_archived_in_db(
        db: &DaemonDatabase,
    ) -> Result<Vec<AgentRecord>, AgentManagerError> {
        Self::query_archived_in_db(db, None, true)
    }

    fn query_archived_in_db(
        db: &DaemonDatabase,
        limit: Option<usize>,
        include_background: bool,
    ) -> Result<Vec<AgentRecord>, AgentManagerError> {
        Ok(db.read(|conn| {
            let sql = if limit.is_some() {
                "SELECT record_json FROM agents
                 WHERE archived_at IS NOT NULL
                 ORDER BY archived_at DESC, id ASC
                 LIMIT ?1"
            } else {
                "SELECT record_json FROM agents
                 WHERE archived_at IS NOT NULL
                 ORDER BY archived_at DESC, id ASC"
            };
            let mut stmt = conn.prepare(sql)?;
            let mut items = Vec::new();
            if let Some(limit) = limit {
                let mut rows = stmt.query(params![limit as i64])?;
                while let Some(row) = rows.next()? {
                    if let Ok(raw) = row.get::<_, String>(0)
                        && let Ok(record) = serde_json::from_str::<AgentRecord>(&raw)
                        && (include_background || !record.background)
                    {
                        items.push(record);
                    }
                }
            } else {
                let mut rows = stmt.query([])?;
                while let Some(row) = rows.next()? {
                    if let Ok(raw) = row.get::<_, String>(0)
                        && let Ok(record) = serde_json::from_str::<AgentRecord>(&raw)
                        && (include_background || !record.background)
                    {
                        items.push(record);
                    }
                }
            }
            Ok(items)
        })?)
    }

    /// Fetches a single agent by ID (always addressable even if `background == true`).
    pub fn get_agent(&self, agent_id: &str) -> Result<Option<AgentRecord>, AgentManagerError> {
        let aid = agent_id.to_owned();
        Ok(self.db.read(|conn| {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT record_json FROM agents WHERE id = ?1",
                    params![aid],
                    |r| r.get(0),
                )
                .ok();
            Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
        })?)
    }

    /// Returns active runtime status if live, or persisted status otherwise.
    pub fn runtime_status(&self, agent_id: &str) -> Option<AgentStatus> {
        self.runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .map(|rt| rt.session.status())
    }

    /// Sends a prompt or slash command to an agent session.
    /// - Out-of-band commands (e.g. `/mock handled-command`) return immediately without starting a turn.
    /// - If idle, starts a foreground turn releasing the lane before waiting for turn start.
    /// - If busy and `urgency == Some("steer")`, steers the active turn (never clearing queue!).
    /// - Otherwise persists the message into the SQLite queue (cap `100`).
    pub async fn send_message(
        self: &Arc<Self>,
        agent_id: &str,
        mut prompt: AgentPromptInput,
        urgency: Option<&str>,
    ) -> Result<SendMessageOutcome, AgentManagerError> {
        let record = self
            .get_agent(agent_id)?
            .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
        if record.status == AgentStatus::Closed {
            return Err(AgentManagerError::Provider(AgentProviderError::Other {
                code: "session_closed",
                message: "Agent session is closed".to_owned(),
            }));
        }

        if let Some(hooks) = self.plugin_hooks() {
            let outcome = hooks
                .run_blocking(
                    PluginHookName::AgentMessageBefore,
                    json!({
                        "agentId": agent_id,
                        "provider": record.provider,
                        "text": prompt.text,
                        "urgency": urgency,
                        "clientMessageId": prompt.client_message_id,
                    }),
                    None,
                )
                .await?;
            if let Some(patched_text) = outcome
                .patch
                .as_ref()
                .and_then(|p| p.get("text"))
                .and_then(Value::as_str)
            {
                prompt.text = patched_text.to_owned();
            }
        }

        // Handle out-of-band slash commands without starting a turn.
        let session = self.ensure_runtime_session(agent_id).await?;
        if let Some(oob) = session.try_handle_out_of_band(&prompt.text).await {
            return Ok(SendMessageOutcome::OutOfBand(oob));
        }

        // Advance `last_user_message_at` ONLY for human-submitted prompts (never automation,
        // heartbeat, or inter-agent messages); always refresh `last_activity_at` / `updated_at`.
        let mut updated = record.clone();
        let now = now_iso();
        if is_human_prompt(&prompt) {
            updated.last_user_message_at = Some(now.clone());
        }
        updated.last_activity_at = Some(now.clone());
        updated.updated_at = now;
        self.save_agent_record(&updated)?;

        let has_active_foreground_run = self
            .runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .is_some_and(|rt| rt.active_run_cancel.is_some());
        let is_running = session.status() == AgentStatus::Running && has_active_foreground_run;
        if is_running && urgency == Some("steer") {
            let expected_turn = session.active_turn_id();
            let res = session
                .steer_active_turn(
                    prompt.clone(),
                    SteerOptions {
                        expected_turn_id: expected_turn,
                        client_message_id: prompt.client_message_id,
                    },
                )
                .await;
            return Ok(SendMessageOutcome::Steered(res));
        }

        if is_running && urgency != Some("interrupt") {
            let queued = self.queues.enqueue(EnqueueMessageInput {
                recipient_id: agent_id.to_owned(),
                id: prompt.client_message_id.clone(),
                text: prompt.text,
                attachments: prompt.attachments,
                source: prompt
                    .source_agent_id
                    .as_ref()
                    .map(|sid| json!({ "agentId": sid })),
                urgency: None,
                author: prompt.author,
            })?;
            if self.is_agent_held(agent_id) {
                self.queues.set_held(agent_id, true)?;
            }
            self.push_queue_sync(agent_id, Some(&queued), None);
            return Ok(SendMessageOutcome::Queued {
                item: Box::new(queued),
            });
        }

        if is_running && urgency == Some("interrupt") {
            let _ = self.interrupt_agent(agent_id).await?;
        }

        let turn_id = self
            .replace_run_in_foreground_lane(agent_id, prompt)
            .await?;
        Ok(SendMessageOutcome::Started { turn_id })
    }

    /// Steers the currently active turn without clearing the message queue.
    pub async fn steer_active_turn(
        self: &Arc<Self>,
        agent_id: &str,
        prompt: AgentPromptInput,
        options: SteerOptions,
    ) -> Result<SteerResult, AgentManagerError> {
        let session = self.ensure_runtime_session(agent_id).await?;
        Ok(session.steer_active_turn(prompt, options).await)
    }

    /// Stops/interrupts the active turn immediately (never blocked by the foreground lane!),
    /// sets the session's message queue to `held = true` without clearing it, and returns
    /// any retracted unread steer texts for composer refill.
    pub async fn interrupt_agent(
        &self,
        agent_id: &str,
    ) -> Result<InterruptOutcome, AgentManagerError> {
        let record = self
            .get_agent(agent_id)?
            .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;

        // Set queue held = true for this agent only (never clear items or clobber other agents!).
        self.queues.set_held(agent_id, true)?;
        self.set_agent_held_state(agent_id, true);
        self.emit(AgentManagerEvent::QueueUpdated {
            agent_id: agent_id.to_owned(),
            held: true,
        });

        let (session_opt, run_cancel_opt) = {
            let mut guard = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(rt) = guard.get_mut(agent_id) {
                let cancel = rt.active_run_cancel.take();
                if cancel.is_some() {
                    // Advance active_run_id so the cancelled foreground task exits cleanly
                    // without racing an immediate follow-up send_message.
                    rt.active_run_id = rt.active_run_id.wrapping_add(1);
                }
                (Some(Arc::clone(&rt.session)), cancel)
            } else {
                (None, None)
            }
        };

        if let Some(cancel) = run_cancel_opt {
            cancel.cancel();
        }

        // Clear any unanswered permission prompts so the aborted turn does not leave
        // stale approval cards or block subsequent switches.
        self.clear_pending_permissions_for_agent(agent_id, "Interrupted by user");

        let retracted = if let Some(session) = session_opt {
            session.interrupt().await
        } else {
            Vec::new()
        };

        if matches!(
            record.status,
            AgentStatus::Running | AgentStatus::Initializing
        ) {
            let _ = self.update_status(agent_id, AgentStatus::Idle);
        }

        Ok(InterruptOutcome {
            agent_id: agent_id.to_owned(),
            queue_held: true,
            retracted_steer_texts: retracted,
        })
    }

    /// Replies to a pending permission or multi-step question prompt.
    pub async fn respond_permission(
        &self,
        agent_id: &str,
        mut response: PermissionResponse,
    ) -> Result<(), AgentManagerError> {
        let session_opt = self
            .runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .map(|rt| Arc::clone(&rt.session));
        let Some(session) = session_opt else {
            return Err(AgentManagerError::NotFound(agent_id.to_owned()));
        };
        if let Some(hooks) = self.plugin_hooks() {
            let outcome = hooks
                .run_blocking(
                    PluginHookName::AgentPermissionBefore,
                    json!({
                        "agentId": agent_id,
                        "permissionId": response.permission_id,
                        "optionId": response.option_id,
                        "cancelled": response.cancelled,
                    }),
                    None,
                )
                .await?;
            if let Some(patch) = outcome.patch.as_ref() {
                if let Some(opt) = patch.get("optionId").and_then(Value::as_str) {
                    response.option_id = Some(opt.to_owned());
                }
                if let Some(cancelled) = patch.get("cancelled").and_then(Value::as_bool) {
                    response.cancelled = cancelled;
                }
            }
        }
        let permission_id = response.permission_id.clone();
        let option_id = response.option_id.clone();
        let cancelled = response.cancelled;
        let message = response.message.clone();
        session.respond_permission(response).await?;
        let removed_locally = {
            let mut guard = self
                .pending_permissions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard
                .get_mut(agent_id)
                .and_then(|map| map.remove(&permission_id))
                .is_some()
        };
        if removed_locally {
            self.emit(AgentManagerEvent::PermissionResolved {
                agent_id: agent_id.to_owned(),
                permission_id: permission_id.clone(),
                option_id: option_id.clone(),
                cancelled,
                auto_denied_for_steer: false,
                message,
            });
        }
        if let Some(hooks) = self.plugin_hooks() {
            hooks.emit_fire_and_forget(
                PluginHookName::AgentPermissionAfter,
                json!({
                    "agentId": agent_id,
                    "permissionId": permission_id,
                    "optionId": option_id,
                    "cancelled": cancelled,
                }),
            );
        }
        Ok(())
    }

    /// Lists pending permission requests for an agent.
    pub fn pending_permissions(&self, agent_id: &str) -> Vec<PermissionRequest> {
        self.pending_permissions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Serializes model updates through the session's lifecycle lane.
    pub async fn set_model(
        self: &Arc<Self>,
        agent_id: &str,
        model: String,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.set_model_checked(agent_id, Some(model), None).await
    }

    /// Serializes model updates with optional `expected_provider` stale-session guard.
    pub async fn set_model_checked(
        self: &Arc<Self>,
        agent_id: &str,
        model: Option<String>,
        expected_provider: Option<&str>,
    ) -> Result<AgentRecord, AgentManagerError> {
        let normalized = model.map(|m| m.trim().to_owned()).filter(|m| !m.is_empty());
        self.apply_agent_config(
            agent_id,
            AgentConfigPatch {
                model: Some(normalized),
                expected_provider: expected_provider.map(ToOwned::to_owned),
                ..Default::default()
            },
        )
        .await
    }

    /// Serializes mode updates through the session's lifecycle lane.
    pub async fn set_mode(
        self: &Arc<Self>,
        agent_id: &str,
        mode: String,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.set_mode_checked(agent_id, mode, None).await
    }

    /// Serializes mode updates with optional `expected_provider` stale-session guard.
    pub async fn set_mode_checked(
        self: &Arc<Self>,
        agent_id: &str,
        mode: String,
        expected_provider: Option<&str>,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.apply_agent_config(
            agent_id,
            AgentConfigPatch {
                mode: Some(mode),
                expected_provider: expected_provider.map(ToOwned::to_owned),
                ..Default::default()
            },
        )
        .await
    }

    /// Serializes thinking-option updates through the session's lifecycle lane.
    pub async fn set_thinking(
        self: &Arc<Self>,
        agent_id: &str,
        thinking: Option<String>,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.set_thinking_checked(agent_id, thinking, None).await
    }

    /// Serializes thinking-option updates with optional `expected_provider` stale-session guard.
    pub async fn set_thinking_checked(
        self: &Arc<Self>,
        agent_id: &str,
        thinking: Option<String>,
        expected_provider: Option<&str>,
    ) -> Result<AgentRecord, AgentManagerError> {
        let normalized = thinking
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        self.apply_agent_config(
            agent_id,
            AgentConfigPatch {
                thinking: Some(normalized),
                expected_provider: expected_provider.map(ToOwned::to_owned),
                ..Default::default()
            },
        )
        .await
    }

    /// Normalizes legacy options (`fast_mode` -> `service_tier`) and applies them on the
    /// session's lifecycle lane.
    pub async fn apply_options(
        self: &Arc<Self>,
        agent_id: &str,
        options: BTreeMap<String, Value>,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.apply_options_checked(agent_id, options, None).await
    }

    /// Normalizes and applies provider options with optional `expected_provider` stale-session guard.
    pub async fn apply_options_checked(
        self: &Arc<Self>,
        agent_id: &str,
        options: BTreeMap<String, Value>,
        expected_provider: Option<&str>,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.apply_agent_config(
            agent_id,
            AgentConfigPatch {
                options: Some(options),
                expected_provider: expected_provider.map(ToOwned::to_owned),
                ..Default::default()
            },
        )
        .await
    }

    /// Applies bundled configuration (`model -> mode -> thinking -> options`) atomically/ordered
    /// on the session's lifecycle lane, guarding `expected_provider` and supporting dormant sessions.
    pub async fn apply_agent_config(
        self: &Arc<Self>,
        agent_id: &str,
        patch: AgentConfigPatch,
    ) -> Result<AgentRecord, AgentManagerError> {
        if let Some(ref mode) = patch.mode
            && mode.trim().is_empty()
        {
            return Err(AgentManagerError::Provider(AgentProviderError::Other {
                code: "invalid_message",
                message: "Mode ID cannot be empty".to_owned(),
            }));
        }
        self.enqueue_lifecycle_mutation(agent_id, || async {
            let mut record = self
                .get_agent(agent_id)?
                .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
            if record.archived_at.is_some() {
                return Err(AgentManagerError::Provider(AgentProviderError::Other {
                    code: "agent_archived",
                    message: format!("Agent is archived: {agent_id}"),
                }));
            }
            if let Some(ref expected) = patch.expected_provider {
                let expected_canonical = self
                    .snapshots
                    .get_provider(expected)
                    .map(|p| p.provider_id().to_owned())
                    .unwrap_or_else(|| crate::agent_types::normalize_provider_id(expected).to_owned());
                if expected_canonical != record.provider && expected.trim() != record.provider {
                    return Err(AgentManagerError::Provider(AgentProviderError::Other {
                        code: "stale_provider_session",
                        message: format!(
                            "Cannot update settings for provider '{}' because agent '{agent_id}' is now using '{}'",
                            expected.trim(),
                            record.provider
                        ),
                    }));
                }
            }

            let legacy_provider = self.effective_legacy_options_provider(&record.provider);
            let normalized_options = match patch.options {
                Some(ref raw_opts) => Some(convert_legacy_options(&legacy_provider, raw_opts)?),
                None => None,
            };

            let live = self.live_session(agent_id);
            let mut mutated = false;
            let mut primary_error: Option<AgentManagerError> = None;

            if let Some(model_patch) = patch.model {
                if let Some(ref session) = live
                    && let Some(ref m) = model_patch
                    && let Err(err) = session.set_model(m.clone()).await
                {
                    primary_error = Some(err.into());
                }
                if primary_error.is_none() {
                    record.model = model_patch;
                    mutated = true;
                }
            }

            if primary_error.is_none()
                && let Some(mode_id) = patch.mode
            {
                let trimmed_mode = mode_id.trim().to_owned();
                if let Some(ref session) = live
                    && let Err(err) = session.set_mode(trimmed_mode.clone()).await
                {
                    primary_error = Some(err.into());
                }
                if primary_error.is_none() {
                    record.mode = Some(trimmed_mode);
                    mutated = true;
                }
            }

            if primary_error.is_none()
                && let Some(thinking_patch) = patch.thinking
            {
                if let Some(ref session) = live
                    && let Err(err) = session.set_thinking(thinking_patch.clone()).await
                {
                    primary_error = Some(err.into());
                }
                if primary_error.is_none() {
                    record.thinking = thinking_patch;
                    mutated = true;
                }
            }

            if primary_error.is_none()
                && let Some(opts) = normalized_options
                && !opts.is_empty()
            {
                if let Some(ref session) = live
                    && let Err(err) = session.apply_options(opts.clone()).await
                {
                    primary_error = Some(err.into());
                }
                if primary_error.is_none() {
                    for (k, v) in opts {
                        if v.is_null() {
                            record.provider_options.remove(&k);
                        } else {
                            record.provider_options.insert(k, v);
                        }
                    }
                    mutated = true;
                }
            }

            if mutated {
                record.updated_at = now_iso();
                self.save_agent_record(&record)?;
                self.emit(AgentManagerEvent::AgentUpdated {
                    agent: Box::new(record.clone()),
                });
            }

            if let Some(err) = primary_error {
                return Err(err);
            }
            Ok(record)
        })
        .await
    }

    /// Switches an existing agent session to another provider on the lifecycle lane:
    /// - Validates target provider availability/enablement, idle/interrupt & pending permissions.
    /// - Builds a bounded `<chat-history-summary>` handoff from recent timeline items.
    /// - Starts the new provider session before closing the old runtime (atomic rollback on failure).
    /// - Appends a durable `provider_switch` timeline marker and schedules handoff attachment
    ///   injection on the first prompt sent to the new provider session.
    pub async fn switch_agent_provider(
        self: &Arc<Self>,
        agent_id: &str,
        input: SwitchAgentProviderInput,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.enqueue_lifecycle_mutation(agent_id, || async {
            let record = self
                .get_agent(agent_id)?
                .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
            if record.archived_at.is_some() {
                return Err(AgentManagerError::Provider(AgentProviderError::Other {
                    code: "agent_archived",
                    message: format!("Agent is archived: {agent_id}"),
                }));
            }

            let target_client = self
                .snapshots
                .get_provider(&input.to_provider)
                .ok_or_else(|| AgentProviderError::Unavailable(input.to_provider.clone()))?;
            let to_provider = target_client.provider_id().to_owned();
            if to_provider == record.provider {
                return Err(AgentManagerError::Provider(AgentProviderError::Other {
                    code: "already_on_provider",
                    message: format!("Agent '{agent_id}' is already using provider '{to_provider}'"),
                }));
            }
            if !self.snapshots.effective_enabled(target_client.as_ref())
                || !target_client.is_available().await
            {
                return Err(AgentManagerError::Provider(AgentProviderError::Unavailable(
                    to_provider,
                )));
            }

            let is_running = self.has_active_run(agent_id)
                || self.runtime_status(agent_id) == Some(AgentStatus::Running);
            if is_running && !input.interrupt_running {
                return Err(AgentManagerError::Provider(AgentProviderError::Other {
                    code: "agent_busy",
                    message: format!("Cannot switch provider while agent '{agent_id}' is running"),
                }));
            }

            let pending_perms = self.pending_permissions(agent_id);
            if !pending_perms.is_empty() && !input.clear_pending_permissions {
                return Err(AgentManagerError::Provider(AgentProviderError::Other {
                    code: "pending_permissions",
                    message: format!(
                        "Cannot switch provider while agent '{agent_id}' has pending permission requests"
                    ),
                }));
            }

            if is_running && input.interrupt_running {
                let _ = self.interrupt_agent(agent_id).await?;
            }

            let legacy_provider = self.effective_legacy_options_provider(&to_provider);
            let prefs = self.resolved_provider_preferences(&to_provider);
            let mut raw_opts = prefs.provider_options;
            if let Some(ref opts) = input.provider_options {
                raw_opts.extend(opts.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
            let mut normalized_opts = convert_legacy_options(&legacy_provider, &raw_opts)?;
            normalized_opts.retain(|_, v| !v.is_null());

            let next_model = input
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or(prefs.default_model);
            let next_mode = input
                .mode_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| {
                    self.default_mode_for_provider_with_prefs(
                        &to_provider,
                        prefs.default_mode.as_deref(),
                    )
                });
            let next_thinking = input
                .thinking_option_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or(prefs.default_thinking);

            let mut target_record = record.clone();
            target_record.provider = to_provider.clone();
            target_record.model = next_model.clone();
            target_record.mode = next_mode;
            target_record.thinking = next_thinking;
            target_record.provider_options = normalized_opts;

            let (handoff_text, handoff_summary) =
                self.build_provider_switch_handoff(&record, &to_provider)?;
            let from_provider = record.provider.clone();
            let from_model = record.model.clone();
            let from_session_id = self
                .load_current_persistence_handle(agent_id)?
                .map(|h| h.session_id);

            // Create the new session BEFORE tearing down the old live runtime so a failure
            // keeps the existing session, persistence handle, and MCP token intact.
            let target_session = self
                .start_provider_session_inner(&target_record, None, false, false)
                .await?;

            if input.clear_pending_permissions && !pending_perms.is_empty() {
                let cleared = {
                    let mut guard = self
                        .pending_permissions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    guard
                        .remove(agent_id)
                        .map(|m| m.into_keys().collect::<Vec<_>>())
                        .unwrap_or_default()
                };
                for pid in cleared {
                    self.emit(AgentManagerEvent::PermissionResolved {
                        agent_id: agent_id.to_owned(),
                        permission_id: pid,
                        option_id: None,
                        cancelled: true,
                        auto_denied_for_steer: false,
                        message: Some("Cleared due to provider switch".to_owned()),
                    });
                }
            }

            self.stop_runtime(agent_id).await;
            let target_paseo_tools = target_record
                .provider_options
                .get("paseoTools")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if target_client.supports_native_paseo_tools() || !target_paseo_tools {
                self.mcp_tokens.revoke_agent(agent_id);
            } else {
                self.mcp_tokens.commit_staged_agent(agent_id);
            }
            let target_persistence = target_session.describe_persistence();
            if let Some(ref persisted) = target_persistence {
                let _ = self.save_persistence_handle(agent_id, persisted);
            }
            let to_session_id = target_persistence
                .as_ref()
                .map(|p| p.session_id.clone())
                .or_else(|| Some(target_session.session_id().to_owned()));

            let marker_item = json!({
                "type": "provider_switch",
                "fromProvider": from_provider,
                "toProvider": to_provider,
                "fromModel": from_model,
                "toModel": next_model,
                "fromSessionId": from_session_id,
                "toSessionId": to_session_id,
                "context": handoff_summary,
            });
            self.append_timeline_item(agent_id, &to_provider, marker_item, None, false, None)?;

            let now = now_iso();
            target_record.status = AgentStatus::Idle;
            target_record.pending_handoff = handoff_text;
            target_record.updated_at = now.clone();
            target_record.last_activity_at = Some(now);
            self.save_agent_record(&target_record)?;

            self.install_runtime(agent_id, target_session);
            self.emit(AgentManagerEvent::AgentUpdated {
                agent: Box::new(target_record.clone()),
            });
            self.emit(AgentManagerEvent::AgentStatus {
                agent_id: agent_id.to_owned(),
                status: AgentStatus::Idle,
            });
            self.sync_agent_directory_entry(&target_record);

            Ok(target_record)
        })
        .await
    }

    /// Executes an append-only Rewind (`{ seq, retire_from_seq }`) without deleting rows.
    pub async fn rewind_agent(
        self: &Arc<Self>,
        agent_id: &str,
        retire_from_seq: u64,
        scope: RewindScope,
    ) -> Result<(RewindResult, TimelineRetirement), AgentManagerError> {
        let session = self.ensure_runtime_session(agent_id).await?;
        let provider_res = session.rewind(retire_from_seq, scope).await?;
        if let Some(persisted) = session.describe_persistence() {
            let _ = self.save_persistence_handle(agent_id, &persisted);
        }
        let retirement = self
            .timeline
            .rewind(&TimelineScope::root(agent_id), retire_from_seq)?;
        self.emit(AgentManagerEvent::TimelineRewind {
            agent_id: agent_id.to_owned(),
            retirement,
            scope,
        });
        Ok((provider_res, retirement))
    }

    /// Forks an agent session using `select_fork_context_rows`:
    /// - Completed-turn fork supplies `boundary_seq` (or `boundary_message_id`).
    /// - Mid-run fork omits both boundary fields.
    /// - Drops `plugin` cards; resets cross-boundary running `tool_call` items to
    ///   `{ status: "running", error: null }`.
    pub async fn fork_agent(
        self: &Arc<Self>,
        input: ForkAgentInput,
    ) -> Result<AgentRecord, AgentManagerError> {
        let source = self
            .get_agent(&input.source_agent_id)?
            .ok_or_else(|| AgentManagerError::NotFound(input.source_agent_id.clone()))?;
        let root_scope = TimelineScope::root(&source.id);
        let timeline_epoch = self.timeline.epoch(&root_scope)?;
        let rows = self.timeline.all_rows(&root_scope)?;
        let cursor_boundary = input.boundary_seq.map(|seq| ForkCursorBoundary {
            timeline_epoch: timeline_epoch.clone(),
            cursor_epoch: input
                .boundary_epoch
                .clone()
                .unwrap_or_else(|| timeline_epoch.clone()),
            cursor_seq: seq,
        });
        let selection = select_fork_context_rows(
            &rows,
            cursor_boundary.as_ref(),
            input.boundary_message_id.as_deref(),
        )?;

        let mut forked = self
            .create_agent(CreateAgentInput {
                id: None,
                provider: source.provider,
                cwd: source.cwd,
                workspace_id: source.workspace_id,
                title: input
                    .title
                    .or_else(|| source.title.map(|t| format!("{t} (Fork)"))),
                model: source.model,
                mode: source.mode,
                thinking: source.thinking,
                provider_options: source.provider_options,
                tool_policy: source.tool_policy,
                background: input.background,
                internal: source.internal,
                parent_agent_id: None,
            })
            .await?;

        forked.forked_from_agent_id = Some(source.id);
        forked.fork_boundary_seq = selection.boundary_seq;
        self.save_agent_record(&forked)?;

        let fork_scope = TimelineScope::root(&forked.id);
        for item in selection.items {
            self.timeline.append(
                &fork_scope,
                TimelineAppendInput {
                    provider: forked.provider.clone(),
                    item,
                    turn_id: None,
                    turn_trigger: false,
                    identity: None,
                    client_message_id: None,
                    timestamp: now_iso(),
                },
            )?;
        }
        Ok(forked)
    }

    /// Archives an agent session through its lifecycle lane and closes any live runtime.
    pub async fn archive_agent(
        self: &Arc<Self>,
        agent_id: &str,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.enqueue_lifecycle_mutation(agent_id, || async {
            let mut record = self
                .get_agent(agent_id)?
                .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
            self.stop_runtime(agent_id).await;
            self.mcp_tokens.revoke_agent(agent_id);
            self.plugin_agent_tools
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(agent_id);
            let _ = self.heartbeats.disable_for_agent(agent_id);
            let now = now_iso();
            record.archived_at = Some(now.clone());
            record.status = AgentStatus::Closed;
            record.updated_at = now;
            self.save_agent_record(&record)?;
            if let Ok(val) = serde_json::to_value(&record)
                && let Ok(mut archive) = self.agent_archive_sync.lock()
            {
                archive.replace(val);
            }
            self.emit(AgentManagerEvent::AgentUpdated {
                agent: Box::new(record.clone()),
            });
            if let Some(hooks) = self.plugin_hooks() {
                hooks.emit_fire_and_forget(
                    PluginHookName::AgentArchiveAfter,
                    json!({
                        "agentId": record.id,
                        "provider": record.provider,
                        "workspaceId": record.workspace_id,
                    }),
                );
            }
            Ok(record)
        })
        .await
    }

    /// Restores an archived agent session.
    pub async fn unarchive_agent(
        self: &Arc<Self>,
        agent_id: &str,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.enqueue_lifecycle_mutation(agent_id, || async {
            let mut record = self
                .get_agent(agent_id)?
                .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
            record.archived_at = None;
            record.status = AgentStatus::Idle;
            record.updated_at = now_iso();
            self.save_agent_record(&record)?;
            if let Ok(mut archive) = self.agent_archive_sync.lock() {
                archive.remove_with_update(agent_id, None);
            }
            self.emit(AgentManagerEvent::AgentUpdated {
                agent: Box::new(record.clone()),
            });
            Ok(record)
        })
        .await
    }

    /// Returns the set of `(canonical_provider, session_id_or_handle)` pairs already owned
    /// by non-archived Lyrel agents so import listing can deduplicate and count them.
    pub fn imported_provider_handles(
        &self,
    ) -> Result<HashSet<(String, String)>, AgentManagerError> {
        Ok(self.db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT a.provider, ps.session_id, a.id
                 FROM agents a
                 LEFT JOIN agent_provider_sessions ps
                   ON ps.agent_id = a.id
                 WHERE a.archived_at IS NULL",
            )?;
            let mut handles = HashSet::new();
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let provider: String = row.get(0)?;
                let canon_provider = normalize_provider_id(&provider).to_owned();
                let agent_id: String = row.get(2)?;
                handles.insert((canon_provider.clone(), agent_id));
                if let Ok(Some(sid)) = row.get::<_, Option<String>>(1)
                    && !sid.trim().is_empty()
                {
                    handles.insert((canon_provider, sid));
                }
            }
            Ok(handles)
        })?)
    }

    /// Imports an existing provider session handle as a persisted Lyrel agent record,
    /// resuming the session and replaying native provider history into `self.timeline`.
    pub async fn import_agent(
        self: &Arc<Self>,
        input: ImportAgentInput,
    ) -> Result<AgentRecord, AgentManagerError> {
        let raw_provider = input.provider.trim().to_owned();
        let session_id = input.session_id.trim().to_owned();
        if raw_provider.is_empty() || session_id.is_empty() {
            return Err(AgentManagerError::Provider(AgentProviderError::Other {
                code: "invalid_message",
                message: "provider and sessionId are required to import an agent".to_owned(),
            }));
        }
        let provider_id = self
            .snapshots
            .get_provider(&raw_provider)
            .map(|p| p.provider_id().to_owned())
            .unwrap_or_else(|| normalize_provider_id(&raw_provider).to_owned());

        let existing_handles = self.imported_provider_handles()?;
        if existing_handles.contains(&(
            normalize_provider_id(&provider_id).to_owned(),
            session_id.clone(),
        )) {
            return Err(AgentManagerError::Provider(AgentProviderError::Other {
                code: "already_imported",
                message: format!("Provider session is already imported: {session_id}"),
            }));
        }

        let id = input
            .id
            .unwrap_or_else(|| format!("agent_{}", Uuid::new_v4().simple()));
        let now = now_iso();
        let record = AgentRecord {
            id: id.clone(),
            provider: provider_id.clone(),
            cwd: input.cwd,
            workspace_id: input.workspace_id,
            title: input.title,
            status: AgentStatus::Initializing,
            model: input.model,
            mode: input.mode,
            thinking: input.thinking,
            provider_options: BTreeMap::new(),
            tool_policy: ToolPolicy::default(),
            internal: false,
            background: false,
            parent_agent_id: None,
            forked_from_agent_id: None,
            fork_boundary_seq: None,
            created_at: now.clone(),
            updated_at: now.clone(),
            last_activity_at: Some(now),
            last_user_message_at: None,
            archived_at: None,
            attention_required: None,
            tasks: Vec::new(),
            labels: input.labels,
            pending_handoff: None,
        };
        self.save_agent_record(&record)?;
        let is_file_handle = session_id.ends_with(".jsonl") || Path::new(&session_id).is_file();
        let mut handle_meta = BTreeMap::new();
        if is_file_handle {
            handle_meta.insert("sessionFile".to_owned(), Value::String(session_id.clone()));
        }
        let handle = AgentPersistenceHandle {
            provider: provider_id.clone(),
            session_id: session_id.clone(),
            is_session_id: !is_file_handle,
            metadata: handle_meta,
        };
        self.save_persistence_handle(&id, &handle)?;

        let imported = self
            .enqueue_lifecycle_mutation(&id, || async {
                let session = match self.start_provider_session(&record, Some(handle)).await {
                    Ok(s) => s,
                    Err(err) => {
                        let del_id = id.clone();
                        let _ = self.db.write(move |tx| {
                            tx.execute(
                                "DELETE FROM agent_provider_sessions WHERE agent_id = ?1",
                                params![del_id],
                            )?;
                            tx.execute("DELETE FROM agents WHERE id = ?1", params![del_id])?;
                            Ok(())
                        });
                        return Err(err);
                    }
                };
                let canonical_handle = session.describe_persistence();
                if let Some(ref ch) = canonical_handle {
                    let _ = self.save_persistence_handle(&record.id, ch);
                }
                let session_replay_items = session.initial_replay_items();
                let replayed_meta = self.replay_native_history_on_import(
                    &record,
                    &session_id,
                    canonical_handle.as_ref(),
                    &session_replay_items,
                );
                self.install_runtime(&record.id, session);
                let mut updated = record.clone();
                if updated.model.is_none() {
                    updated.model = replayed_meta.model;
                }
                if updated.thinking.is_none() {
                    updated.thinking = replayed_meta.thinking;
                }
                if updated.title.is_none() {
                    updated.title = replayed_meta.title;
                }
                updated.status = AgentStatus::Idle;
                updated.updated_at = now_iso();
                self.save_agent_record(&updated)?;
                self.emit(AgentManagerEvent::AgentUpdated {
                    agent: Box::new(updated.clone()),
                });
                self.emit(AgentManagerEvent::AgentStatus {
                    agent_id: updated.id.clone(),
                    status: AgentStatus::Idle,
                });
                Ok::<_, AgentManagerError>(updated)
            })
            .await?;

        self.sync_agent_directory_entry(&imported);
        Ok(imported)
    }

    /// Reloads/reattaches an agent's live provider runtime from persisted state.
    pub async fn refresh_agent(
        self: &Arc<Self>,
        agent_id: &str,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.enqueue_lifecycle_mutation(agent_id, || async {
            let mut record = self
                .get_agent(agent_id)?
                .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
            self.stop_runtime(agent_id).await;
            let handle = self.load_current_persistence_handle(agent_id)?;
            let session = self.start_provider_session(&record, handle).await?;
            self.install_runtime(agent_id, session);
            record.status = AgentStatus::Idle;
            record.updated_at = now_iso();
            self.save_agent_record(&record)?;
            self.emit(AgentManagerEvent::AgentUpdated {
                agent: Box::new(record.clone()),
            });
            self.emit(AgentManagerEvent::AgentStatus {
                agent_id: record.id.clone(),
                status: AgentStatus::Idle,
            });
            Ok(record)
        })
        .await
    }

    /// Updates mutable agent metadata (`title` and/or `labels`) and persists the record.
    pub async fn update_agent_metadata(
        self: &Arc<Self>,
        agent_id: &str,
        title: Option<String>,
        labels: Option<BTreeMap<String, String>>,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.enqueue_lifecycle_mutation(agent_id, || async {
            let mut record = self
                .get_agent(agent_id)?
                .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
            if let Some(new_title) = title {
                record.title = if new_title.is_empty() {
                    None
                } else {
                    Some(new_title)
                };
            }
            if let Some(new_labels) = labels {
                for (k, v) in new_labels {
                    if !k.is_empty() {
                        record.labels.insert(k, v);
                    }
                }
            }
            record.updated_at = now_iso();
            self.save_agent_record(&record)?;
            self.emit(AgentManagerEvent::AgentUpdated {
                agent: Box::new(record.clone()),
            });
            Ok(record)
        })
        .await
    }

    /// Permanently deletes an agent session record and stops any live runtime.
    pub async fn delete_agent(self: &Arc<Self>, agent_id: &str) -> Result<bool, AgentManagerError> {
        self.enqueue_lifecycle_mutation(agent_id, || async {
            let exists = self.get_agent(agent_id)?.is_some();
            if !exists {
                return Err(AgentManagerError::NotFound(agent_id.to_owned()));
            }
            self.stop_runtime(agent_id).await;
            self.mcp_tokens.revoke_agent(agent_id);
            self.plugin_agent_tools
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(agent_id);
            let _ = self.heartbeats.delete_for_agent(agent_id);
            let aid = agent_id.to_owned();
            let deleted = self.db.write(move |tx| {
                let count = tx.execute("DELETE FROM agents WHERE id = ?1", params![aid])?;
                Ok(count > 0)
            })?;
            if let Ok(mut archive) = self.agent_archive_sync.lock() {
                archive.remove_with_update(agent_id, None);
            }
            Ok(deleted)
        })
        .await
    }

    /// Closes a live session cleanly on its lifecycle lane.
    pub async fn close_agent(self: &Arc<Self>, agent_id: &str) -> Result<(), AgentManagerError> {
        self.enqueue_lifecycle_mutation(agent_id, || async {
            self.stop_runtime(agent_id).await;
            self.mcp_tokens.revoke_agent(agent_id);
            self.plugin_agent_tools
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(agent_id);
            let _ = self.heartbeats.disable_for_agent(agent_id);
            if let Some(mut record) = self.get_agent(agent_id)? {
                record.status = AgentStatus::Closed;
                record.updated_at = now_iso();
                self.save_agent_record(&record)?;
                self.emit(AgentManagerEvent::AgentStatus {
                    agent_id: agent_id.to_owned(),
                    status: AgentStatus::Closed,
                });
            }
            if let Some(hooks) = self.plugin_hooks() {
                hooks.emit_fire_and_forget(
                    PluginHookName::AgentCloseAfter,
                    json!({
                        "agentId": agent_id,
                    }),
                );
            }
            Ok(())
        })
        .await
    }

    /// Reaps live runtimes idle longer than `self.config.idle_reaper_timeout` (default `1h`),
    /// strictly respecting `session.can_stop_runtime()` veto!
    /// Returns IDs of agents whose runtimes were stopped.
    pub async fn reap_idle_runtimes(&self, now: Instant) -> Vec<String> {
        let candidates: Vec<String> = {
            let rts = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            rts.iter()
                .filter(|(_, rt)| {
                    rt.session.status() != AgentStatus::Running
                        && now.duration_since(rt.last_activity) >= self.config.idle_reaper_timeout
                        && rt.session.can_stop_runtime()
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        let mut stopped = Vec::new();
        for id in candidates {
            self.stop_runtime(&id).await;
            stopped.push(id);
        }
        stopped
    }

    /// Resumes persisted active sessions when `config.resume_on_startup == true`
    /// (bounded by `resume_concurrency = 4`). Default is `false` (no-op returning `0`).
    pub async fn resume_on_startup(self: &Arc<Self>) -> Result<usize, AgentManagerError> {
        if !self.config.resume_on_startup {
            return Ok(0);
        }
        let active = self.list_agents(true, true)?;
        let sem = Arc::new(Semaphore::new(self.config.resume_concurrency.max(1)));
        let mut handles = Vec::new();
        for agent in active {
            let this = Arc::clone(self);
            let permit_sem = Arc::clone(&sem);
            handles.push(tokio::spawn(async move {
                let _permit = permit_sem.acquire_owned().await.ok()?;
                this.ensure_runtime_session(&agent.id).await.ok()?;
                Some(agent.id)
            }));
        }
        let mut resumed = 0usize;
        for h in handles {
            if let Ok(Some(_)) = h.await {
                resumed += 1;
            }
        }
        Ok(resumed)
    }

    /// Fetches a paginated timeline view for `agent_id`.
    pub fn fetch_timeline(
        &self,
        agent_id: &str,
        options: &TimelineFetchOptions,
    ) -> Result<TimelineFetchPage, AgentManagerError> {
        Ok(self
            .timeline
            .fetch_page(&TimelineScope::root(agent_id), options)?)
    }

    /// Lists `child_session` subagent scopes belonging to `agent_id`.
    pub fn list_subagents(
        &self,
        agent_id: &str,
    ) -> Result<Vec<ChildScopeDescriptor>, AgentManagerError> {
        Ok(self.timeline.list_child_scopes(agent_id)?)
    }

    /// Fetches a paginated timeline view for a read-only `child_session` subagent scope.
    pub fn fetch_subagent_timeline(
        &self,
        agent_id: &str,
        subagent_id: &str,
        options: &TimelineFetchOptions,
    ) -> Result<TimelineFetchPage, AgentManagerError> {
        Ok(self
            .timeline
            .fetch_page(&TimelineScope::child(agent_id, subagent_id), options)?)
    }

    /// Lists queued messages for `agent_id`.
    pub fn list_queue(&self, agent_id: &str) -> Result<Vec<QueuedMessage>, AgentManagerError> {
        Ok(self.queues.list(agent_id)?)
    }

    /// Withdraws a queued message and updates `agent_queue_sync`.
    pub fn withdraw_queue_item(
        &self,
        agent_id: &str,
        item_id: &str,
    ) -> Result<bool, AgentManagerError> {
        let removed = self.queues.withdraw(agent_id, item_id)?;
        if removed {
            self.push_queue_sync(agent_id, None, Some(item_id));
        }
        Ok(removed)
    }

    /// Promotes a queued message to next position and updates `agent_queue_sync`.
    pub fn promote_queue_item(
        &self,
        agent_id: &str,
        item_id: &str,
    ) -> Result<QueuedMessage, AgentManagerError> {
        let promoted = self.queues.promote(agent_id, item_id)?;
        let agent_held = self.is_agent_held(agent_id);
        if agent_held {
            // Keep the agent's held barrier intact until the user explicitly resumes.
            self.queues.set_held(agent_id, true)?;
        }
        self.push_queue_sync(agent_id, Some(&promoted), None);
        Ok(promoted)
    }

    /// Updates a queued message's text in place while preserving `id`, `seq`, and `held`.
    pub fn edit_queue_item(
        &self,
        agent_id: &str,
        item_id: &str,
        text: String,
    ) -> Result<QueuedMessage, AgentManagerError> {
        let edited = self.queues.edit_text(agent_id, item_id, text)?;
        self.push_queue_sync(agent_id, Some(&edited), None);
        Ok(edited)
    }

    /// Moves a queued message `"up"` or `"down"` by swapping `seq` while preserving `held`.
    pub fn reorder_queue_item(
        &self,
        agent_id: &str,
        item_id: &str,
        direction: &str,
    ) -> Result<Vec<QueuedMessage>, AgentManagerError> {
        let items = self.queues.reorder(agent_id, item_id, direction)?;
        if let Ok(mut qsync) = self.agent_queue_sync.lock() {
            for item in &items {
                qsync.replace(AgentMessageQueueStore::to_sync_value(item));
            }
        }
        let held = self.is_agent_held(agent_id) || items.iter().any(|m| m.held);
        self.emit(AgentManagerEvent::QueueUpdated {
            agent_id: agent_id.to_owned(),
            held,
        });
        Ok(items)
    }

    /// Resumes a `held` queue by clearing `held = false` on all queued items for `agent_id`.
    pub fn resume_queue(&self, agent_id: &str) -> Result<Vec<QueuedMessage>, AgentManagerError> {
        self.queues.set_held(agent_id, false)?;
        let items = self.queues.list(agent_id)?;
        if let Ok(mut qsync) = self.agent_queue_sync.lock() {
            for item in &items {
                qsync.replace(AgentMessageQueueStore::to_sync_value(item));
            }
        }
        self.set_agent_held_state(agent_id, false);
        self.emit(AgentManagerEvent::QueueUpdated {
            agent_id: agent_id.to_owned(),
            held: false,
        });
        Ok(items)
    }

    /// Enqueues a compound provider switch + prompt onto `agent_id`'s persistent message queue.
    pub fn enqueue_provider_switch_prompt(
        &self,
        agent_id: &str,
        switch_input: SwitchAgentProviderInput,
        prompt: AgentPromptInput,
    ) -> Result<QueuedMessage, AgentManagerError> {
        let record = self
            .get_agent(agent_id)?
            .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
        if record.archived_at.is_some() {
            return Err(AgentManagerError::Provider(AgentProviderError::Other {
                code: "agent_archived",
                message: format!("Agent is archived: {agent_id}"),
            }));
        }
        let switch_json = serde_json::to_string(&switch_input)
            .map_err(|e| QueueError::Serialization(e.to_string()))?;
        let queued = self.queues.enqueue(EnqueueMessageInput {
            recipient_id: agent_id.to_owned(),
            id: prompt.client_message_id.clone(),
            text: prompt.text,
            attachments: prompt.attachments,
            source: prompt
                .source_agent_id
                .as_ref()
                .map(|sid| json!({ "agentId": sid })),
            urgency: None,
            author: prompt.author,
        })?;
        let id_json = serde_json::to_string(&queued.id)
            .map_err(|e| QueueError::Serialization(e.to_string()))?;
        let rid = agent_id.to_owned();
        self.db.write(move |tx| {
            tx.execute(
                "UPDATE agent_message_queue_items
                 SET provider_switch_json = ?1
                 WHERE recipient_id = ?2 AND id_json = ?3",
                params![switch_json, rid, id_json],
            )?;
            Ok(())
        })?;
        if self.is_agent_held(agent_id) {
            self.queues.set_held(agent_id, true)?;
        }
        self.push_queue_sync(agent_id, Some(&queued), None);
        Ok(queued)
    }

    /// Executes or queues a compound `switch_agent_provider` + `send_message` request.
    pub async fn switch_provider_and_send(
        self: &Arc<Self>,
        agent_id: &str,
        switch_input: SwitchAgentProviderInput,
        prompt: AgentPromptInput,
        active_turn_behavior: Option<&str>,
    ) -> Result<SwitchProviderAndSendOutcome, AgentManagerError> {
        let record = self
            .get_agent(agent_id)?
            .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
        if record.archived_at.is_some() {
            return Err(AgentManagerError::Provider(AgentProviderError::Other {
                code: "agent_archived",
                message: format!("Agent is archived: {agent_id}"),
            }));
        }

        let is_running = self.has_active_run(agent_id)
            || self.runtime_status(agent_id) == Some(AgentStatus::Running);
        let has_waiting_queue = !self.queues.list(agent_id)?.is_empty();
        let should_queue = match active_turn_behavior {
            Some("queue") => is_running || has_waiting_queue || self.is_agent_held(agent_id),
            Some("interrupt") => false,
            _ => has_waiting_queue,
        };

        if should_queue {
            let queued = self.enqueue_provider_switch_prompt(agent_id, switch_input, prompt)?;
            return Ok(SwitchProviderAndSendOutcome::Queued {
                agent: Box::new(record),
                item: Box::new(queued),
            });
        }

        let updated_agent = match self
            .switch_agent_provider(agent_id, switch_input.clone())
            .await
        {
            Ok(agent) => agent,
            Err(AgentManagerError::Provider(AgentProviderError::Other {
                code: "already_on_provider",
                ..
            })) => {
                let patch = AgentConfigPatch {
                    model: switch_input
                        .model
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| Some(s.to_owned())),
                    mode: switch_input
                        .mode_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned),
                    thinking: switch_input
                        .thinking_option_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| Some(s.to_owned())),
                    options: switch_input.provider_options.clone(),
                    expected_provider: Some(switch_input.to_provider.clone()),
                };
                if patch.model.is_some()
                    || patch.mode.is_some()
                    || patch.thinking.is_some()
                    || patch.options.is_some()
                {
                    self.apply_agent_config(agent_id, patch).await?
                } else {
                    record
                }
            }
            Err(err) => return Err(err),
        };

        let mut updated = updated_agent.clone();
        let now = now_iso();
        if is_human_prompt(&prompt) {
            updated.last_user_message_at = Some(now.clone());
        }
        updated.last_activity_at = Some(now.clone());
        updated.updated_at = now;
        self.save_agent_record(&updated)?;

        let turn_id = self
            .replace_run_in_foreground_lane(agent_id, prompt)
            .await?;
        Ok(SwitchProviderAndSendOutcome::Started {
            agent: Box::new(updated),
            turn_id,
        })
    }

    fn peek_next_provider_switch(
        &self,
        agent_id: &str,
    ) -> Result<Option<(String, SwitchAgentProviderInput)>, AgentManagerError> {
        let rid = agent_id.to_owned();
        let row_opt: Option<(String, Option<String>)> = self.db.read(move |conn| {
            match conn.query_row(
                "SELECT id_json, provider_switch_json
                 FROM agent_message_queue_items
                 WHERE recipient_id = ?1
                 ORDER BY seq ASC
                 LIMIT 1",
                params![rid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            ) {
                Ok(row) => Ok(Some(row)),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(err) => Err(err.into()),
            }
        })?;
        let Some((id_json, Some(sw_json))) = row_opt else {
            return Ok(None);
        };
        let item_id = serde_json::from_str::<String>(&id_json).unwrap_or(id_json);
        let parsed = serde_json::from_str::<SwitchAgentProviderInput>(&sw_json).ok();
        Ok(parsed.map(|sw| (item_id, sw)))
    }

    /// If `agent_id` is NOT `held` and NOT currently running, atomically pops the next
    /// queued item and starts it in the foreground lane (executing any attached `provider_switch`).
    pub fn drain_next_if_idle<'a>(
        self: &'a Arc<Self>,
        agent_id: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<Option<String>, AgentManagerError>> + Send + 'a,
        >,
    > {
        Box::pin(async move {
            if self.is_agent_held(agent_id) {
                return Ok(None);
            }
            if self.runtime_status(agent_id) == Some(AgentStatus::Running) {
                return Ok(None);
            }
            let pending_switch = self.peek_next_provider_switch(agent_id)?;
            let Some(next) = self.queues.pop_next_if_unheld(agent_id)? else {
                return Ok(None);
            };
            self.push_queue_sync(agent_id, None, Some(&next.id));
            if let Some((expected_id, sw)) = pending_switch
                && expected_id == next.id
            {
                match self.switch_agent_provider(agent_id, sw.clone()).await {
                    Ok(_) => {}
                    Err(AgentManagerError::Provider(AgentProviderError::Other {
                        code: "already_on_provider",
                        ..
                    })) => {
                        let patch = AgentConfigPatch {
                            model: sw
                                .model
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(|s| Some(s.to_owned())),
                            mode: sw
                                .mode_id
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToOwned::to_owned),
                            thinking: sw
                                .thinking_option_id
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(|s| Some(s.to_owned())),
                            options: sw.provider_options.clone(),
                            expected_provider: Some(sw.to_provider.clone()),
                        };
                        if patch.model.is_some()
                            || patch.mode.is_some()
                            || patch.thinking.is_some()
                            || patch.options.is_some()
                        {
                            self.apply_agent_config(agent_id, patch).await?;
                        }
                    }
                    Err(err) => {
                        self.queues.set_held(agent_id, true)?;
                        self.set_agent_held_state(agent_id, true);
                        return Err(err);
                    }
                }
            }
            let source_agent_id = next
                .source
                .as_ref()
                .and_then(|v| v.get("agentId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let prompt = AgentPromptInput {
                text: next.text,
                client_message_id: Some(next.id),
                attachments: next.attachments,
                source_agent_id,
                author: next.author,
            };
            let turn_id = self
                .replace_run_in_foreground_lane(agent_id, prompt)
                .await?;
            Ok(Some(turn_id))
        })
    }

    /// Returns whether `agent_id`'s queue is currently held.
    pub fn is_agent_held(&self, agent_id: &str) -> bool {
        if self
            .held_by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .copied()
            .unwrap_or(false)
        {
            return true;
        }
        self.queues
            .list(agent_id)
            .map(|items| items.iter().any(|m| m.held))
            .unwrap_or(false)
    }

    /// Overrides the clock source used by the background heartbeat scheduler (tests only).
    pub fn set_heartbeat_clock_for_test(&self, clock: Arc<dyn ScheduleClock>) {
        *self
            .heartbeat_clock
            .write()
            .unwrap_or_else(|e| e.into_inner()) = clock;
    }

    /// Overrides the tick interval used by the background heartbeat scheduler (tests only).
    pub fn set_heartbeat_tick_interval_for_test(&self, interval: Duration) {
        *self
            .heartbeat_tick_interval
            .write()
            .unwrap_or_else(|e| e.into_inner()) = interval;
    }

    pub fn heartbeat_now(&self) -> DateTime<Utc> {
        self.heartbeat_clock
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .now()
    }

    fn current_heartbeat_tick_interval(&self) -> Duration {
        *self
            .heartbeat_tick_interval
            .read()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Triggers an in-session Heartbeat reminder and injects its prompt into the owning session.
    pub async fn trigger_heartbeat(
        self: &Arc<Self>,
        agent_id: &str,
        heartbeat_id: &str,
    ) -> Result<SendMessageOutcome, AgentManagerError> {
        let record = self
            .get_agent(agent_id)?
            .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
        if record.archived_at.is_some() || record.status == AgentStatus::Closed {
            return Err(AgentManagerError::Provider(AgentProviderError::Other {
                code: "session_closed",
                message: "Agent session is closed or archived".to_owned(),
            }));
        }
        let hb = self
            .heartbeats
            .mark_triggered_at(agent_id, heartbeat_id, self.heartbeat_now())
            .map_err(|e| {
                AgentManagerError::Provider(AgentProviderError::Other {
                    code: e.code(),
                    message: e.to_string(),
                })
            })?;
        let outcome = self
            .send_message(
                agent_id,
                AgentPromptInput {
                    text: format!("[heartbeat] {}", hb.prompt),
                    client_message_id: Some(format!("hb_{}_{}", hb.id, hb.trigger_count)),
                    attachments: Vec::new(),
                    source_agent_id: None,
                    author: Some(json!({ "kind": "heartbeat", "heartbeatId": hb.id })),
                },
                None,
            )
            .await?;
        self.emit(AgentManagerEvent::AgentStream {
            agent_id: agent_id.to_owned(),
            payload: json!({
                "kind": "heartbeat_triggered",
                "heartbeatId": hb.id,
                "prompt": hb.prompt,
                "triggerCount": hb.trigger_count,
                "lastTriggeredAt": hb.last_triggered_at,
                "nextTriggerAt": hb.next_trigger_at,
            }),
        });
        Ok(outcome)
    }

    /// Evaluates all enabled heartbeats at `now`, disables heartbeats whose target agent
    /// is missing/archived/closed, and dispatches any due cron slots atomically.
    pub async fn tick_heartbeats_once(
        self: &Arc<Self>,
        now: DateTime<Utc>,
    ) -> Result<Vec<HeartbeatRecord>, AgentManagerError> {
        let all = self.heartbeats.list_all().map_err(|e| {
            AgentManagerError::Provider(AgentProviderError::Other {
                code: e.code(),
                message: e.to_string(),
            })
        })?;
        let mut fired = Vec::new();
        let mut disabled_agents = HashSet::new();

        for mut hb in all {
            if !hb.enabled || disabled_agents.contains(&hb.agent_id) {
                continue;
            }
            let agent_alive = match self.get_agent(&hb.agent_id) {
                Ok(Some(rec)) => rec.archived_at.is_none() && rec.status != AgentStatus::Closed,
                Ok(None) => false,
                Err(_) => continue,
            };
            if !agent_alive {
                let _ = self.heartbeats.disable_for_agent(&hb.agent_id);
                disabled_agents.insert(hb.agent_id);
                continue;
            }
            if hb.next_trigger_at.is_none()
                && let Ok(updated) = self.heartbeats.ensure_next_trigger_at(&hb.agent_id, &hb.id, now)
            {
                hb = updated;
            }
            let is_due = hb
                .next_trigger_at
                .as_deref()
                .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
                .is_some_and(|dt| dt.with_timezone(&Utc) <= now);
            if !is_due {
                continue;
            }
            let Ok(Some(claimed)) = self.heartbeats.claim_due(&hb.agent_id, &hb.id, now) else {
                continue;
            };
            let send_res = self
                .send_message(
                    &claimed.agent_id,
                    AgentPromptInput {
                        text: format!("[heartbeat] {}", claimed.prompt),
                        client_message_id: Some(format!(
                            "hb_{}_{}",
                            claimed.id, claimed.trigger_count
                        )),
                        attachments: Vec::new(),
                        source_agent_id: None,
                        author: Some(json!({ "kind": "heartbeat", "heartbeatId": claimed.id })),
                    },
                    None,
                )
                .await;
            match send_res {
                Ok(_) => {
                    self.emit(AgentManagerEvent::AgentStream {
                        agent_id: claimed.agent_id.clone(),
                        payload: json!({
                            "kind": "heartbeat_triggered",
                            "heartbeatId": claimed.id,
                            "prompt": claimed.prompt,
                            "triggerCount": claimed.trigger_count,
                            "lastTriggeredAt": claimed.last_triggered_at,
                            "nextTriggerAt": claimed.next_trigger_at,
                        }),
                    });
                    fired.push(claimed);
                }
                Err(err) => {
                    let _ = self.heartbeats.record_error(
                        &claimed.agent_id,
                        &claimed.id,
                        err.to_string(),
                    );
                }
            }
        }
        Ok(fired)
    }

    /// Starts the idempotent background heartbeat scheduler loop bound to `shutdown`.
    pub fn start_heartbeat_scheduler(self: &Arc<Self>, shutdown: CancellationToken) {
        if self
            .heartbeat_scheduler_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.heartbeat_scheduler_started
                .store(false, Ordering::Release);
            return;
        };
        let manager = Arc::clone(self);
        handle.spawn(async move {
            let interval = manager.current_heartbeat_tick_interval();
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    _ = ticker.tick() => {
                        let now = manager.heartbeat_now();
                        let _ = manager.tick_heartbeats_once(now).await;
                    }
                }
            }
        });
    }

    /// Reconciles post-restart unsettled deliveries (`dispatching` queue items -> `unknown`).
    pub fn reconcile_after_restart(&self) -> Result<Vec<QueuedMessage>, AgentManagerError> {
        Ok(self.queues.reconcile_unsettled_after_restart()?)
    }

    /// Helper for tests to age an idle runtime's last_activity timestamp.
    pub fn set_runtime_last_activity_for_test(&self, agent_id: &str, when: Instant) {
        if let Some(rt) = self
            .runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(agent_id)
        {
            rt.last_activity = when;
        }
    }

    // ── Internals ────────────────────────────────────────────────────────────

    fn live_session(&self, agent_id: &str) -> Option<Arc<dyn AgentSession>> {
        self.runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .map(|rt| Arc::clone(&rt.session))
    }

    async fn ensure_runtime_session(
        self: &Arc<Self>,
        agent_id: &str,
    ) -> Result<Arc<dyn AgentSession>, AgentManagerError> {
        if let Some(session) = self.live_session(agent_id) {
            return Ok(session);
        }
        let record = self
            .get_agent(agent_id)?
            .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
        let handle = self.load_current_persistence_handle(agent_id)?;
        let session = self.start_provider_session(&record, handle).await?;
        self.install_runtime(agent_id, Arc::clone(&session));
        Ok(session)
    }

    fn has_active_run(&self, agent_id: &str) -> bool {
        self.runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .is_some_and(|rt| rt.active_run_cancel.is_some())
    }

    fn build_provider_switch_handoff(
        &self,
        record: &AgentRecord,
        to_provider: &str,
    ) -> Result<(Option<String>, Value), AgentManagerError> {
        const HANDOFF_TAIL_LIMIT: usize = 80;
        const MAX_HANDOFF_CONTEXT_CHARS: usize = 16_000;
        const OMITTED_MARKER: &str = "[Earlier chat history omitted]\n";

        let page = self.timeline.fetch_page(
            &TimelineScope::root(&record.id),
            &TimelineFetchOptions {
                direction: TimelineFetchDirection::Tail,
                cursor: None,
                limit: Some(HANDOFF_TAIL_LIMIT),
                whole_turns: false,
                supports_rewind_operations: true,
            },
        )?;

        let mut curated: Vec<String> = Vec::new();
        let mut has_non_switch_row = false;
        for row in &page.rows {
            let item_type = row.item.get("type").and_then(Value::as_str).unwrap_or("");
            match item_type {
                "user_message" => {
                    let text = row
                        .item
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    if !text.is_empty() {
                        has_non_switch_row = true;
                        curated.push(format!("[User] {text}"));
                    }
                }
                "assistant_message" => {
                    let text = row
                        .item
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    if !text.is_empty() {
                        has_non_switch_row = true;
                        curated.push(format!("[Assistant] {text}"));
                    }
                }
                "tool_call" => {
                    let title = row
                        .item
                        .get("title")
                        .or_else(|| row.item.get("name"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("tool");
                    let status = row
                        .item
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    has_non_switch_row = true;
                    curated.push(format!("[Tool] {title} ({status})"));
                }
                "provider_switch" => {
                    let fp = row
                        .item
                        .get("fromProvider")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let tp = row
                        .item
                        .get("toProvider")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if !fp.is_empty() && !tp.is_empty() {
                        curated.push(format!("[Switched provider: {fp} -> {tp}]"));
                    }
                }
                _ => {}
            }
        }

        if (!has_non_switch_row || curated.is_empty()) && !page.has_older {
            return Ok((
                None,
                json!({
                    "includedItems": 0,
                    "truncated": false,
                    "charCount": 0,
                    "budgetChars": MAX_HANDOFF_CONTEXT_CHARS,
                }),
            ));
        }

        let mut header_lines = vec![format!(
            "Chat history from this Lyrel conversation before switching from {} to {}.",
            record.provider, to_provider
        )];
        if let Some(ref title) = record.title {
            let trimmed = title.trim();
            if !trimmed.is_empty() {
                let capped: String = trimmed.chars().take(1_000).collect();
                header_lines.push(format!("Conversation: {capped}"));
            }
        }
        let cwd_trimmed = record.cwd.trim();
        if !cwd_trimmed.is_empty() {
            let capped: String = cwd_trimmed.chars().take(1_000).collect();
            header_lines.push(format!("Directory: {capped}"));
        }
        let prefix_header = format!("<chat-history-summary>\n{}\n\n", header_lines.join("\n"));
        let suffix_footer = "\n</chat-history-summary>";
        let body_budget = MAX_HANDOFF_CONTEXT_CHARS
            .saturating_sub(prefix_header.chars().count() + suffix_footer.chars().count());

        let has_older = page.has_older;
        let full_joined = curated.join("\n");
        let full_prefix = if has_older { OMITTED_MARKER } else { "" };
        let (body, included_items, char_budget_truncated) =
            if full_prefix.chars().count() + full_joined.chars().count() <= body_budget {
                (format!("{full_prefix}{full_joined}"), curated.len(), false)
            } else {
                let mut selected: Vec<String> = Vec::new();
                let mut remaining = body_budget.saturating_sub(OMITTED_MARKER.chars().count());
                for entry in curated.iter().rev() {
                    let entry_chars = entry.chars().count();
                    let sep_cost = usize::from(!selected.is_empty());
                    if entry_chars + sep_cost > remaining {
                        if selected.is_empty() && remaining > 0 {
                            let truncated: String = entry.chars().take(remaining).collect();
                            selected.push(truncated);
                        }
                        break;
                    }
                    selected.push(entry.clone());
                    remaining = remaining.saturating_sub(entry_chars + sep_cost);
                }
                selected.reverse();
                let count = selected.len();
                (
                    format!("{OMITTED_MARKER}{}", selected.join("\n")),
                    count,
                    true,
                )
            };

        let wrapped = format!("{prefix_header}{body}{suffix_footer}");
        let char_count = wrapped.chars().count();
        let mut omitted_reasons: Vec<&str> = Vec::new();
        if has_older {
            omitted_reasons.push("tail_window_limit");
        }
        if char_budget_truncated {
            omitted_reasons.push("char_budget");
        }
        let mut summary = json!({
            "includedItems": included_items,
            "truncated": !omitted_reasons.is_empty(),
            "charCount": char_count,
            "budgetChars": MAX_HANDOFF_CONTEXT_CHARS,
        });
        if !omitted_reasons.is_empty() {
            summary["omittedReasons"] = json!(omitted_reasons);
        }
        Ok((Some(wrapped), summary))
    }

    async fn start_provider_session(
        &self,
        record: &AgentRecord,
        handle: Option<AgentPersistenceHandle>,
    ) -> Result<Arc<dyn AgentSession>, AgentManagerError> {
        self.start_provider_session_inner(record, handle, true, true)
            .await
    }

    async fn start_provider_session_inner(
        &self,
        record: &AgentRecord,
        handle: Option<AgentPersistenceHandle>,
        commit_mcp_immediately: bool,
        persist_handle: bool,
    ) -> Result<Arc<dyn AgentSession>, AgentManagerError> {
        let provider = self
            .snapshots
            .get_provider(&record.provider)
            .ok_or_else(|| AgentProviderError::Unavailable(record.provider.clone()))?;
        let prefs = self.resolved_provider_preferences(&record.provider);
        let legacy_provider = self.effective_legacy_options_provider(&record.provider);
        let mut raw_options = prefs.provider_options;
        raw_options.extend(
            record
                .provider_options
                .iter()
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        raw_options.retain(|_, v| !v.is_null());
        let effective_options =
            convert_legacy_options(&legacy_provider, &raw_options).unwrap_or(raw_options);
        let effective_model = record
            .model
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or(prefs.default_model);
        let effective_mode = record
            .mode
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.default_mode_for_provider_with_prefs(
                    &record.provider,
                    prefs.default_mode.as_deref(),
                )
            });
        let effective_thinking = record
            .thinking
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or(prefs.default_thinking);

        let paseo_tools = effective_options
            .get("paseoTools")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        // Always stage any candidate MCP token BEFORE awaiting hooks / create_session so a
        // failed switch (or failed create/resume) never clobbers or revokes an existing session's token.
        let mcp_endpoint = if provider.supports_native_paseo_tools() {
            self.mcp_tokens.discard_staged_agent(&record.id);
            None
        } else {
            let endpoint_url = self.mcp_endpoint_url();
            endpoint_url.and_then(|url| {
                self.mcp_tokens.issue_staged_for_agent(
                    &record.id,
                    false,
                    ToolFilter {
                        paseo_tools,
                        internal: record.internal,
                        allowed_groups: None,
                    },
                    record.tool_policy.clone(),
                    &url,
                )
            })
        };
        let base_wrap = provider.launch_wrap();
        let hook_res = if let Some(hooks) = self.plugin_hooks() {
            let mut outcome = match hooks
                .run_blocking(
                    PluginHookName::AgentOpenBefore,
                    json!({
                        "agentId": record.id,
                        "provider": record.provider,
                        "cwd": record.cwd,
                        "workspaceId": record.workspace_id,
                        "model": effective_model,
                        "mode": effective_mode,
                        "labels": record.labels,
                        "reason": if handle.is_some() { "resume" } else { "create" },
                        "resuming": handle.is_some(),
                    }),
                    base_wrap,
                )
                .await
            {
                Ok(out) => out,
                Err(err) => {
                    self.mcp_tokens.discard_staged_agent(&record.id);
                    return Err(err.into());
                }
            };
            if let Err(err) = ensure_provider_supports_launch_wrap(
                provider.provider_id(),
                provider.capabilities().supports_launch_wrap,
                &outcome.wrap,
            ) {
                self.mcp_tokens.discard_staged_agent(&record.id);
                return Err(err.into());
            }
            let resolved_tools = match hooks.resolve_open_agent_tools(&outcome.open_patch.tools) {
                Ok(t) => t,
                Err(err) => {
                    self.mcp_tokens.discard_staged_agent(&record.id);
                    return Err(err.into());
                }
            };
            if !resolved_tools.is_empty() {
                outcome.open_patch.tools = resolved_tools
                    .iter()
                    .filter_map(|tool| {
                        let mut val = serde_json::to_value(&tool.descriptor).ok()?;
                        if let Some(ref pid) = tool.plugin_id
                            && let Some(obj) = val.as_object_mut()
                        {
                            obj.insert("pluginId".to_owned(), Value::String(pid.clone()));
                        }
                        Some(val)
                    })
                    .collect();
                self.plugin_agent_tools
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(record.id.clone(), resolved_tools);
            } else {
                self.plugin_agent_tools
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&record.id);
            }
            let has_patch = !outcome.open_patch.env.is_empty()
                || !outcome.open_patch.tools.is_empty()
                || !outcome.open_patch.mcp_servers.is_empty()
                || outcome.open_patch.append_system_prompt.is_some();
            (outcome.wrap, has_patch.then_some(outcome.open_patch))
        } else {
            (base_wrap, None)
        };
        let (launch_wrap, open_patch) = hook_res;
        let config = AgentSessionConfig {
            agent_id: record.id.clone(),
            provider: record.provider.clone(),
            cwd: record.cwd.clone(),
            model: effective_model,
            mode: effective_mode,
            thinking: effective_thinking,
            provider_options: effective_options,
            tool_policy: record.tool_policy.clone(),
            background: record.background,
            internal: record.internal,
            launch_wrap,
            credentials_dir: provider.credentials_dir().map(ToOwned::to_owned),
            custom_env: prefs.custom_env,
            custom_args: prefs.custom_args,
            mcp_endpoint,
            open_patch,
        };
        let session_res = match handle {
            Some(h) => provider.resume_session(h, config).await,
            None => provider.create_session(config).await,
        };
        let session = match session_res {
            Ok(s) => s,
            Err(err) => {
                self.mcp_tokens.discard_staged_agent(&record.id);
                return Err(err.into());
            }
        };
        if commit_mcp_immediately {
            if provider.supports_native_paseo_tools() || !paseo_tools {
                self.mcp_tokens.revoke_agent(&record.id);
            } else {
                self.mcp_tokens.commit_staged_agent(&record.id);
            }
        }
        if persist_handle && let Some(persisted) = session.describe_persistence() {
            let _ = self.save_persistence_handle(&record.id, &persisted);
        }
        Ok(session)
    }

    fn install_runtime(self: &Arc<Self>, agent_id: &str, session: Arc<dyn AgentSession>) {
        let mut rx = session.events();
        let this = Arc::clone(self);
        let aid = agent_id.to_owned();
        let provider = self
            .get_agent(agent_id)
            .ok()
            .flatten()
            .map(|r| r.provider)
            .unwrap_or_else(|| "mock".to_owned());
        let session_for_pump = Arc::clone(&session);

        let pump = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => this.handle_stream_event(&aid, &provider, ev),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {
                        this.handle_unexpected_runtime_exit(
                            &aid,
                            &provider,
                            Some(&session_for_pump),
                        );
                        break;
                    }
                }
            }
        });

        let mut rts = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = rts.insert(
            agent_id.to_owned(),
            LiveRuntime {
                session,
                last_activity: Instant::now(),
                active_run_id: 0,
                active_run_cancel: None,
                _pump_task: pump,
            },
        ) {
            old._pump_task.abort();
        }
    }

    fn detach_dead_runtime(&self, agent_id: &str, expected: &Arc<dyn AgentSession>) {
        let removed = {
            let mut rts = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            if rts
                .get(agent_id)
                .is_some_and(|rt| Arc::ptr_eq(&rt.session, expected))
            {
                rts.remove(agent_id)
            } else {
                None
            }
        };
        if let Some(rt) = removed {
            rt._pump_task.abort();
            self.mcp_tokens.revoke_agent(agent_id);
            self.plugin_agent_tools
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(agent_id);
        }
    }

    fn clear_pending_permissions_for_agent(&self, agent_id: &str, reason: &str) {
        let cleared: Vec<String> = {
            let mut guard = self
                .pending_permissions
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard
                .remove(agent_id)
                .map(|m| m.into_keys().collect())
                .unwrap_or_default()
        };
        for pid in cleared {
            self.emit(AgentManagerEvent::PermissionResolved {
                agent_id: agent_id.to_owned(),
                permission_id: pid,
                option_id: None,
                cancelled: true,
                auto_denied_for_steer: false,
                message: Some(reason.to_owned()),
            });
        }
    }

    fn handle_unexpected_runtime_exit(
        &self,
        agent_id: &str,
        provider: &str,
        expected_session: Option<&Arc<dyn AgentSession>>,
    ) {
        let removed = {
            let mut rts = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            let matches = rts
                .get(agent_id)
                .is_some_and(|rt| expected_session.is_none_or(|exp| Arc::ptr_eq(&rt.session, exp)));
            if matches { rts.remove(agent_id) } else { None }
        };
        let Some(rt) = removed else {
            return;
        };
        let had_active_run = rt.active_run_cancel.is_some();
        if let Some(cancel) = rt.active_run_cancel {
            cancel.cancel();
        }
        rt._pump_task.abort();
        if let Some(persisted) = rt.session.describe_persistence() {
            let _ = self.save_persistence_handle(agent_id, &persisted);
        }
        self.mcp_tokens.revoke_agent(agent_id);
        self.plugin_agent_tools
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(agent_id);
        self.clear_pending_permissions_for_agent(agent_id, "Provider process exited unexpectedly");

        if let Ok(Some(record)) = self.get_agent(agent_id)
            && record.archived_at.is_none()
            && record.status != AgentStatus::Closed
        {
            let err_msg = format!(
                "Provider '{provider}' process exited unexpectedly. Send a message to retry."
            );
            let _ = self.append_timeline_item(
                agent_id,
                provider,
                json!({
                    "type": "error",
                    "code": "process_exited",
                    "message": err_msg,
                }),
                None,
                false,
                None,
            );
            if had_active_run {
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({
                        "kind": "turn_completed",
                        "turnId": Value::Null,
                        "interrupted": false,
                        "retractedSteerTexts": [],
                        "error": err_msg,
                    }),
                });
            }
            let _ = self.update_status(agent_id, AgentStatus::Error);
        }
    }

    fn replay_native_history_on_import(
        &self,
        record: &AgentRecord,
        requested_handle: &str,
        canonical: Option<&AgentPersistenceHandle>,
        session_replay_items: &[Value],
    ) -> ReplayedImportMetadata {
        let scope = TimelineScope::root(&record.id);
        if self
            .timeline
            .all_rows(&scope)
            .is_ok_and(|rows| !rows.is_empty())
        {
            return ReplayedImportMetadata::default();
        }

        if !session_replay_items.is_empty() {
            return self.replay_session_initial_items(
                &record.id,
                &record.provider,
                session_replay_items,
            );
        }

        let canonical_provider = normalize_provider_id(&record.provider);
        let candidate_file = canonical
            .and_then(|c| c.metadata.get("sessionFile").and_then(Value::as_str))
            .map(PathBuf::from)
            .or_else(|| {
                let p = PathBuf::from(requested_handle);
                p.is_file().then_some(p)
            });

        match canonical_provider {
            "pi" => {
                if let Some(path) = candidate_file
                    && let Ok(sess) = crate::providers::pi::import_pi_session_jsonl(&path)
                {
                    return self.replay_pi_or_omp_entries(
                        &record.id,
                        &record.provider,
                        &sess.entries,
                        sess.model,
                        sess.thinking,
                        None,
                    );
                }
            }
            "omp" => {
                if let Some(path) = candidate_file
                    && let Some(dir) = path.parent()
                    && let Ok(sessions) = crate::providers::omp::import_omp_session_dir(dir)
                {
                    let target_str = path.to_string_lossy();
                    if let Some(sess) = sessions
                        .into_iter()
                        .find(|s| s.path == target_str || s.session_id == requested_handle)
                    {
                        return self.replay_pi_or_omp_entries(
                            &record.id,
                            &record.provider,
                            &sess.entries,
                            None,
                            None,
                            sess.timestamp,
                        );
                    }
                }
            }
            "claude" => {
                let direct = candidate_file.and_then(|p| {
                    crate::providers::claude_code::import_claude_project_jsonl(&p).ok()
                });
                let found = direct.or_else(|| {
                    let home = std::env::var_os("HOME").map(PathBuf::from)?;
                    let projects_dir = home.join(".claude").join("projects");
                    crate::providers::claude_code::import_claude_projects_dir(&projects_dir)
                        .ok()?
                        .into_iter()
                        .find(|s| s.session_id == requested_handle)
                });
                if let Some(sess) = found {
                    let mut first_prompt: Option<String> = None;
                    let mut turn_idx = 0usize;
                    let mut current_turn_id: Option<String> = None;
                    for (idx, msg) in sess.messages.iter().enumerate() {
                        let text = msg.text.trim();
                        if text.is_empty() {
                            continue;
                        }
                        if msg.role == "user" {
                            turn_idx += 1;
                            current_turn_id = Some(format!("imported_turn_{turn_idx}"));
                            if first_prompt.is_none() {
                                first_prompt = Some(text.chars().take(80).collect());
                            }
                            let _ = self.timeline.append(
                                &scope,
                                TimelineAppendInput {
                                    provider: record.provider.clone(),
                                    item: json!({
                                        "type": "user_message",
                                        "messageId": format!("imp_u_{idx}"),
                                        "text": text,
                                    }),
                                    turn_id: current_turn_id.clone(),
                                    turn_trigger: true,
                                    identity: None,
                                    client_message_id: None,
                                    timestamp: msg.timestamp.clone().unwrap_or_else(now_iso),
                                },
                            );
                        } else {
                            let _ = self.timeline.append(
                                &scope,
                                TimelineAppendInput {
                                    provider: record.provider.clone(),
                                    item: json!({
                                        "type": "assistant_message",
                                        "messageId": format!("imp_a_{idx}"),
                                        "text": text,
                                    }),
                                    turn_id: current_turn_id.clone(),
                                    turn_trigger: false,
                                    identity: None,
                                    client_message_id: None,
                                    timestamp: msg.timestamp.clone().unwrap_or_else(now_iso),
                                },
                            );
                        }
                    }
                    return ReplayedImportMetadata {
                        model: None,
                        thinking: None,
                        title: sess.ai_title.or(first_prompt),
                    };
                }
            }
            "codex" => {
                let cred_dir = self
                    .snapshots
                    .get_provider(&record.provider)
                    .and_then(|p| p.credentials_dir().map(PathBuf::from));
                let found = candidate_file
                    .and_then(|path| {
                        crate::providers::codex::import_codex_rollout_jsonl(&path).ok()
                    })
                    .or_else(|| {
                        crate::providers::codex::find_codex_rollout_by_thread_id(
                            requested_handle,
                            cred_dir.as_deref(),
                        )
                    });
                if let Some(sess) = found {
                    let mut first_prompt: Option<String> = None;
                    let mut turn_idx = 0usize;
                    let mut current_turn_id: Option<String> = None;
                    for (idx, item) in sess.items.iter().enumerate() {
                        let text = item.text.trim();
                        if text.is_empty() {
                            continue;
                        }
                        if item.kind == "tool_call" {
                            let call_id = format!("imp_tc_{idx}");
                            let _ = self.timeline.append(
                                &scope,
                                TimelineAppendInput {
                                    provider: record.provider.clone(),
                                    item: json!({
                                        "type": "tool_call",
                                        "callId": call_id,
                                        "name": text,
                                        "status": "completed",
                                    }),
                                    turn_id: current_turn_id.clone(),
                                    turn_trigger: false,
                                    identity: Some(call_id),
                                    client_message_id: None,
                                    timestamp: now_iso(),
                                },
                            );
                        } else if item.kind == "turn_aborted" {
                            let _ = self.timeline.append(
                                &scope,
                                TimelineAppendInput {
                                    provider: record.provider.clone(),
                                    item: json!({
                                        "type": "error",
                                        "code": "turn_aborted",
                                        "message": text,
                                    }),
                                    turn_id: current_turn_id.clone(),
                                    turn_trigger: false,
                                    identity: None,
                                    client_message_id: None,
                                    timestamp: now_iso(),
                                },
                            );
                        } else if item.role.as_deref() == Some("user") {
                            turn_idx += 1;
                            current_turn_id = Some(format!("imported_turn_{turn_idx}"));
                            if first_prompt.is_none() {
                                first_prompt = Some(text.chars().take(80).collect());
                            }
                            let _ = self.timeline.append(
                                &scope,
                                TimelineAppendInput {
                                    provider: record.provider.clone(),
                                    item: json!({
                                        "type": "user_message",
                                        "messageId": format!("imp_u_{idx}"),
                                        "text": text,
                                    }),
                                    turn_id: current_turn_id.clone(),
                                    turn_trigger: true,
                                    identity: None,
                                    client_message_id: None,
                                    timestamp: now_iso(),
                                },
                            );
                        } else {
                            let _ = self.timeline.append(
                                &scope,
                                TimelineAppendInput {
                                    provider: record.provider.clone(),
                                    item: json!({
                                        "type": "assistant_message",
                                        "messageId": format!("imp_a_{idx}"),
                                        "text": text,
                                    }),
                                    turn_id: current_turn_id.clone(),
                                    turn_trigger: false,
                                    identity: None,
                                    client_message_id: None,
                                    timestamp: now_iso(),
                                },
                            );
                        }
                    }
                    return ReplayedImportMetadata {
                        model: None,
                        thinking: None,
                        title: first_prompt,
                    };
                }
            }
            _ => {}
        }

        ReplayedImportMetadata::default()
    }

    fn replay_session_initial_items(
        &self,
        agent_id: &str,
        provider: &str,
        raw_items: &[Value],
    ) -> ReplayedImportMetadata {
        let scope = TimelineScope::root(agent_id);
        let mut coalesced: Vec<Value> = Vec::with_capacity(raw_items.len());
        let mut last_was_delta_chunk = false;

        for raw in raw_items {
            let item_type = raw.get("type").and_then(Value::as_str).unwrap_or("");
            let has_delta = raw.get("delta").is_some();
            if (item_type == "user_message" || item_type == "reasoning") && has_delta {
                let new_text = raw.get("text").and_then(Value::as_str).unwrap_or("");
                if last_was_delta_chunk
                    && let Some(prev) = coalesced.last_mut()
                    && prev.get("type").and_then(Value::as_str) == Some(item_type)
                {
                    let prev_text = prev.get("text").and_then(Value::as_str).unwrap_or("");
                    if new_text.starts_with(prev_text)
                        && let Some(obj) = prev.as_object_mut()
                    {
                        obj.insert("text".to_owned(), Value::String(new_text.to_owned()));
                        continue;
                    }
                }
                let mut clean = raw.clone();
                if let Some(obj) = clean.as_object_mut() {
                    obj.remove("delta");
                }
                coalesced.push(clean);
                last_was_delta_chunk = true;
                continue;
            }

            let mut clean = raw.clone();
            if let Some(obj) = clean.as_object_mut() {
                obj.remove("delta");
            }
            coalesced.push(clean);
            last_was_delta_chunk = false;
        }

        let mut turn_idx = 0usize;
        let mut current_turn_id: Option<String> = None;
        let mut first_prompt: Option<String> = None;

        for (idx, mut item) in coalesced.into_iter().enumerate() {
            let item_type = item
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if item_type.is_empty() {
                continue;
            }
            let ts = item
                .get("timestamp")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(now_iso);

            match item_type.as_str() {
                "user_message" => {
                    let text = item
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    if text.is_empty() {
                        continue;
                    }
                    turn_idx += 1;
                    current_turn_id = Some(format!("imported_turn_{turn_idx}"));
                    if first_prompt.is_none() {
                        first_prompt = Some(text.chars().take(80).collect());
                    }
                    let msg_id = item
                        .get("messageId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| format!("imp_u_{idx}"));
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("messageId".to_owned(), Value::String(msg_id.clone()));
                    }
                    let _ = self.timeline.append(
                        &scope,
                        TimelineAppendInput {
                            provider: provider.to_owned(),
                            item,
                            turn_id: current_turn_id.clone(),
                            turn_trigger: true,
                            identity: Some(msg_id),
                            client_message_id: None,
                            timestamp: ts,
                        },
                    );
                }
                "assistant_message" => {
                    let text = item
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    if text.is_empty() {
                        continue;
                    }
                    let msg_id = item
                        .get("messageId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| format!("imp_a_{idx}"));
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("messageId".to_owned(), Value::String(msg_id.clone()));
                    }
                    let _ = self.timeline.append(
                        &scope,
                        TimelineAppendInput {
                            provider: provider.to_owned(),
                            item,
                            turn_id: current_turn_id.clone(),
                            turn_trigger: false,
                            identity: Some(msg_id),
                            client_message_id: None,
                            timestamp: ts,
                        },
                    );
                }
                "reasoning" => {
                    let text = item
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    if text.is_empty() {
                        continue;
                    }
                    let msg_id = item
                        .get("messageId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| format!("imp_r_{idx}"));
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("messageId".to_owned(), Value::String(msg_id.clone()));
                    }
                    let _ = self.timeline.append(
                        &scope,
                        TimelineAppendInput {
                            provider: provider.to_owned(),
                            item,
                            turn_id: current_turn_id.clone(),
                            turn_trigger: false,
                            identity: Some(msg_id),
                            client_message_id: None,
                            timestamp: ts,
                        },
                    );
                }
                "tool_call" => {
                    let call_id = item
                        .get("callId")
                        .or_else(|| item.get("call_id"))
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| format!("imp_tc_{idx}"));
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("callId".to_owned(), Value::String(call_id.clone()));
                    }
                    let _ = self.timeline.append(
                        &scope,
                        TimelineAppendInput {
                            provider: provider.to_owned(),
                            item,
                            turn_id: current_turn_id.clone(),
                            turn_trigger: false,
                            identity: Some(call_id),
                            client_message_id: None,
                            timestamp: ts,
                        },
                    );
                }
                "provider_switch" | "compaction" => {
                    let _ = self.timeline.append(
                        &scope,
                        TimelineAppendInput {
                            provider: provider.to_owned(),
                            item,
                            turn_id: None,
                            turn_trigger: false,
                            identity: None,
                            client_message_id: None,
                            timestamp: ts,
                        },
                    );
                }
                _ => {
                    let _ = self.timeline.append(
                        &scope,
                        TimelineAppendInput {
                            provider: provider.to_owned(),
                            item,
                            turn_id: current_turn_id.clone(),
                            turn_trigger: false,
                            identity: None,
                            client_message_id: None,
                            timestamp: ts,
                        },
                    );
                }
            }
        }

        ReplayedImportMetadata {
            model: None,
            thinking: None,
            title: first_prompt,
        }
    }

    fn replay_pi_or_omp_entries(
        &self,
        agent_id: &str,
        provider: &str,
        entries: &[Value],
        model: Option<String>,
        thinking: Option<String>,
        default_ts: Option<String>,
    ) -> ReplayedImportMetadata {
        let scope = TimelineScope::root(agent_id);
        let fallback_ts = default_ts.unwrap_or_else(now_iso);
        let mut turn_idx = 0usize;
        let mut current_turn_id: Option<String> = None;
        let mut first_prompt: Option<String> = None;

        for (idx, entry) in entries.iter().enumerate() {
            let entry_type = entry.get("type").and_then(Value::as_str).unwrap_or("");
            let ts = entry
                .get("timestamp")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| fallback_ts.clone());

            if entry_type == "provider_switch" {
                let _ = self.timeline.append(
                    &scope,
                    TimelineAppendInput {
                        provider: provider.to_owned(),
                        item: entry.clone(),
                        turn_id: None,
                        turn_trigger: false,
                        identity: None,
                        client_message_id: None,
                        timestamp: ts,
                    },
                );
                continue;
            }
            if entry_type != "message" {
                continue;
            }
            let msg = entry.get("message").unwrap_or(entry);
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
            let content = msg.get("content");

            match role {
                "user" => {
                    let text = extract_history_text_content(content);
                    if text.trim().is_empty() {
                        continue;
                    }
                    turn_idx += 1;
                    current_turn_id = Some(format!("imported_turn_{turn_idx}"));
                    if first_prompt.is_none() {
                        first_prompt = Some(text.trim().chars().take(80).collect());
                    }
                    let msg_id = entry
                        .get("id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| format!("imp_u_{idx}"));
                    let _ = self.timeline.append(
                        &scope,
                        TimelineAppendInput {
                            provider: provider.to_owned(),
                            item: json!({
                                "type": "user_message",
                                "messageId": msg_id,
                                "text": text,
                            }),
                            turn_id: current_turn_id.clone(),
                            turn_trigger: true,
                            identity: None,
                            client_message_id: None,
                            timestamp: ts,
                        },
                    );
                }
                "assistant" => {
                    if let Some(s) = content.and_then(Value::as_str) {
                        if !s.trim().is_empty() {
                            let _ = self.timeline.append(
                                &scope,
                                TimelineAppendInput {
                                    provider: provider.to_owned(),
                                    item: json!({
                                        "type": "assistant_message",
                                        "messageId": format!("imp_a_{idx}"),
                                        "text": s,
                                    }),
                                    turn_id: current_turn_id.clone(),
                                    turn_trigger: false,
                                    identity: None,
                                    client_message_id: None,
                                    timestamp: ts,
                                },
                            );
                        }
                    } else if let Some(blocks) = content.and_then(Value::as_array) {
                        for (bidx, block) in blocks.iter().enumerate() {
                            let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                            match btype {
                                "thinking" => {
                                    let t_text = block
                                        .get("thinking")
                                        .or_else(|| block.get("text"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("");
                                    if !t_text.trim().is_empty() {
                                        let _ = self.timeline.append(
                                            &scope,
                                            TimelineAppendInput {
                                                provider: provider.to_owned(),
                                                item: json!({
                                                    "type": "reasoning",
                                                    "messageId": format!("imp_r_{idx}_{bidx}"),
                                                    "text": t_text,
                                                }),
                                                turn_id: current_turn_id.clone(),
                                                turn_trigger: false,
                                                identity: None,
                                                client_message_id: None,
                                                timestamp: ts.clone(),
                                            },
                                        );
                                    }
                                }
                                "toolCall" | "tool_use" => {
                                    let call_id = block
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .map(ToOwned::to_owned)
                                        .unwrap_or_else(|| format!("imp_tc_{idx}_{bidx}"));
                                    let tool_name =
                                        block.get("name").and_then(Value::as_str).unwrap_or("tool");
                                    let args = block
                                        .get("arguments")
                                        .or_else(|| block.get("input"))
                                        .cloned()
                                        .unwrap_or_else(|| json!({}));
                                    let _ = self.timeline.append(
                                        &scope,
                                        TimelineAppendInput {
                                            provider: provider.to_owned(),
                                            item: json!({
                                                "type": "tool_call",
                                                "callId": call_id,
                                                "name": tool_name,
                                                "status": "completed",
                                                "input": args,
                                            }),
                                            turn_id: current_turn_id.clone(),
                                            turn_trigger: false,
                                            identity: Some(call_id),
                                            client_message_id: None,
                                            timestamp: ts.clone(),
                                        },
                                    );
                                }
                                "text" => {
                                    let a_text =
                                        block.get("text").and_then(Value::as_str).unwrap_or("");
                                    if !a_text.trim().is_empty() {
                                        let _ = self.timeline.append(
                                            &scope,
                                            TimelineAppendInput {
                                                provider: provider.to_owned(),
                                                item: json!({
                                                    "type": "assistant_message",
                                                    "messageId": format!("imp_a_{idx}_{bidx}"),
                                                    "text": a_text,
                                                }),
                                                turn_id: current_turn_id.clone(),
                                                turn_trigger: false,
                                                identity: None,
                                                client_message_id: None,
                                                timestamp: ts.clone(),
                                            },
                                        );
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                "toolResult" | "tool_result" => {
                    let call_id = msg
                        .get("toolCallId")
                        .or_else(|| msg.get("tool_call_id"))
                        .or_else(|| msg.get("id"))
                        .and_then(Value::as_str);
                    if let Some(cid) = call_id.filter(|s| !s.is_empty()) {
                        let is_err = msg.get("isError").and_then(Value::as_bool).unwrap_or(false);
                        let out_text = extract_history_text_content(content);
                        let tool_name = msg
                            .get("toolName")
                            .or_else(|| msg.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("tool");
                        let _ = self.timeline.append(
                            &scope,
                            TimelineAppendInput {
                                provider: provider.to_owned(),
                                item: json!({
                                    "type": "tool_call",
                                    "callId": cid,
                                    "name": tool_name,
                                    "status": if is_err { "failed" } else { "completed" },
                                    "detail": {
                                        "type": "plain_text",
                                        "output": out_text,
                                    },
                                }),
                                turn_id: current_turn_id.clone(),
                                turn_trigger: false,
                                identity: Some(cid.to_owned()),
                                client_message_id: None,
                                timestamp: ts,
                            },
                        );
                    }
                }
                _ => {}
            }
        }

        ReplayedImportMetadata {
            model,
            thinking,
            title: first_prompt,
        }
    }

    async fn stop_runtime(&self, agent_id: &str) {
        let removed = self
            .runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(agent_id);
        if let Some(rt) = removed {
            rt._pump_task.abort();
            if let Some(persisted) = rt.session.describe_persistence() {
                let _ = self.save_persistence_handle(agent_id, &persisted);
            }
            rt.session.close().await;
        }
    }

    fn persist_live_session_handle(&self, agent_id: &str) {
        let session = self
            .runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .map(|rt| Arc::clone(&rt.session));
        if let Some(session) = session
            && let Some(persisted) = session.describe_persistence()
        {
            let _ = self.save_persistence_handle(agent_id, &persisted);
        }
    }

    fn handle_stream_event(
        self: &Arc<Self>,
        agent_id: &str,
        provider: &str,
        event: AgentStreamEvent,
    ) {
        if let Some(rt) = self
            .runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(agent_id)
        {
            rt.last_activity = Instant::now();
        }

        match event {
            AgentStreamEvent::StatusChanged { status } => {
                if status == AgentStatus::Closed {
                    self.handle_unexpected_runtime_exit(agent_id, provider, None);
                } else {
                    let _ = self.update_status(agent_id, status);
                }
            }
            AgentStreamEvent::TimelineItem {
                item,
                turn_id,
                turn_trigger,
                client_message_id,
                identity,
            } => {
                if let Ok(row) = self.timeline.append(
                    &TimelineScope::root(agent_id),
                    TimelineAppendInput {
                        provider: provider.to_owned(),
                        item,
                        turn_id,
                        turn_trigger,
                        identity,
                        client_message_id,
                        timestamp: now_iso(),
                    },
                ) {
                    self.emit(AgentManagerEvent::AgentStream {
                        agent_id: agent_id.to_owned(),
                        payload: json!({
                            "kind": "timeline_item",
                            "row": row,
                        }),
                    });
                }
            }
            AgentStreamEvent::SubagentTimelineItem {
                subagent_id,
                title,
                item,
                turn_id,
                retired,
            } => {
                let scope = TimelineScope::child(agent_id, &subagent_id);
                let _ = self.timeline.set_child_descriptor(
                    &scope,
                    json!({ "subagentId": subagent_id, "title": title, "readOnly": true }),
                    retired,
                );
                let _ = self.timeline.append(
                    &scope,
                    TimelineAppendInput {
                        provider: provider.to_owned(),
                        item,
                        turn_id,
                        turn_trigger: false,
                        identity: None,
                        client_message_id: None,
                        timestamp: now_iso(),
                    },
                );
                self.emit(AgentManagerEvent::SubagentUpdated {
                    agent_id: agent_id.to_owned(),
                    subagent_id,
                    title,
                    retired,
                });
            }
            AgentStreamEvent::PermissionRequested { request } => {
                if !request.is_question
                    && let Ok(Some(record)) = self.get_agent(agent_id)
                {
                    match record.tool_policy.evaluate(&request.tool_name) {
                        Ok(ToolPolicyDecision::Allow) => {
                            let mut allow_options =
                                request.options.iter().filter(|o| o.kind.is_allow());
                            let first_allow = allow_options.next();
                            let has_multiple_allow = allow_options.next().is_some();
                            if !has_multiple_allow && let Some(opt) = first_allow {
                                let option_id = Some(opt.option_id.clone());
                                if let Some(session) = self.live_session(agent_id) {
                                    let pid = request.permission_id.clone();
                                    tokio::spawn(async move {
                                        let _ = session
                                            .respond_permission(PermissionResponse {
                                                permission_id: pid,
                                                option_id,
                                                cancelled: false,
                                                message: None,
                                                answers: Vec::new(),
                                            })
                                            .await;
                                    });
                                }
                                return;
                            }
                        }
                        Ok(ToolPolicyDecision::Deny { message }) => {
                            if let Some(session) = self.live_session(agent_id) {
                                let pid = request.permission_id.clone();
                                tokio::spawn(async move {
                                    let _ = session
                                        .respond_permission(PermissionResponse {
                                            permission_id: pid,
                                            option_id: None,
                                            cancelled: true,
                                            message: Some(message),
                                            answers: Vec::new(),
                                        })
                                        .await;
                                });
                            }
                            return;
                        }
                        Ok(ToolPolicyDecision::Ask) => {}
                        Err(err) => {
                            if let Some(session) = self.live_session(agent_id) {
                                let pid = request.permission_id.clone();
                                let msg = err.to_string();
                                tokio::spawn(async move {
                                    let _ = session
                                        .respond_permission(PermissionResponse {
                                            permission_id: pid,
                                            option_id: None,
                                            cancelled: true,
                                            message: Some(msg),
                                            answers: Vec::new(),
                                        })
                                        .await;
                                });
                            }
                            return;
                        }
                    }
                }
                self.pending_permissions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .entry(agent_id.to_owned())
                    .or_default()
                    .insert(request.permission_id.clone(), request.clone());
                self.emit(AgentManagerEvent::PermissionRequested {
                    agent_id: agent_id.to_owned(),
                    request: Box::new(request),
                });
            }
            AgentStreamEvent::PermissionResolved {
                permission_id,
                option_id,
                cancelled,
                auto_denied_for_steer,
                message,
            } => {
                if let Some(map) = self
                    .pending_permissions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(agent_id)
                {
                    map.remove(&permission_id);
                }
                self.emit(AgentManagerEvent::PermissionResolved {
                    agent_id: agent_id.to_owned(),
                    permission_id,
                    option_id,
                    cancelled,
                    auto_denied_for_steer,
                    message,
                });
            }
            AgentStreamEvent::TasksUpdated { items } => {
                if let Ok(Some(mut rec)) = self.get_agent(agent_id) {
                    rec.tasks = items.clone();
                    rec.updated_at = now_iso();
                    if let Err(err) = self.save_agent_record(&rec) {
                        self.emit(AgentManagerEvent::AgentStream {
                            agent_id: agent_id.to_owned(),
                            payload: json!({
                                "kind": "error",
                                "code": err.code(),
                                "message": err.to_string(),
                            }),
                        });
                    } else {
                        self.emit(AgentManagerEvent::AgentUpdated {
                            agent: Box::new(rec),
                        });
                    }
                }
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({
                        "kind": "tasks_updated",
                        "items": items,
                    }),
                });
            }
            AgentStreamEvent::OutOfBandHandled { command, message } => {
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({
                        "kind": "out_of_band_handled",
                        "command": command,
                        "message": message,
                    }),
                });
            }
            AgentStreamEvent::HeartbeatTriggered {
                heartbeat_id,
                prompt,
            } => {
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({
                        "kind": "heartbeat_triggered",
                        "heartbeatId": heartbeat_id,
                        "prompt": prompt,
                    }),
                });
            }
            AgentStreamEvent::TurnStarted { turn_id } => {
                self.persist_live_session_handle(agent_id);
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({ "kind": "turn_started", "turnId": turn_id }),
                });
            }
            AgentStreamEvent::TurnCompleted {
                turn_id,
                interrupted,
                retracted_steer_texts,
                error,
            } => {
                self.persist_live_session_handle(agent_id);
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({
                        "kind": "turn_completed",
                        "turnId": turn_id,
                        "interrupted": interrupted,
                        "retractedSteerTexts": retracted_steer_texts,
                        "error": error,
                    }),
                });
            }
            AgentStreamEvent::UsageUpdated {
                input_tokens,
                output_tokens,
            } => {
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({
                        "kind": "usage_updated",
                        "inputTokens": input_tokens,
                        "outputTokens": output_tokens,
                    }),
                });
            }
            AgentStreamEvent::ModelChanged {
                model,
                thinking,
                mode,
            } => {
                if let Ok(Some(mut rec)) = self.get_agent(agent_id) {
                    let mut changed = false;
                    if let Some(ref m) = model
                        && rec.model.as_deref() != Some(m.as_str())
                    {
                        rec.model = Some(m.clone());
                        changed = true;
                    }
                    if let Some(ref th) = thinking
                        && rec.thinking.as_deref() != Some(th.as_str())
                    {
                        rec.thinking = Some(th.clone());
                        changed = true;
                    }
                    if let Some(ref md) = mode
                        && rec.mode.as_deref() != Some(md.as_str())
                    {
                        rec.mode = Some(md.clone());
                        changed = true;
                    }
                    if changed {
                        rec.updated_at = now_iso();
                        if self.save_agent_record(&rec).is_ok() {
                            self.emit(AgentManagerEvent::AgentUpdated {
                                agent: Box::new(rec),
                            });
                        }
                    }
                }
                self.emit(AgentManagerEvent::AgentStream {
                    agent_id: agent_id.to_owned(),
                    payload: json!({
                        "kind": "model_changed",
                        "model": model,
                        "thinking": thinking,
                        "mode": mode,
                    }),
                });
            }
        }
    }

    fn update_status(&self, agent_id: &str, status: AgentStatus) -> Result<(), AgentManagerError> {
        let Some(mut record) = self.get_agent(agent_id)? else {
            return Ok(());
        };
        if record.status != status {
            record.status = status;
            let now = now_iso();
            record.updated_at = now.clone();
            record.last_activity_at = Some(now);
            self.save_agent_record(&record)?;
            self.emit(AgentManagerEvent::AgentStatus {
                agent_id: agent_id.to_owned(),
                status,
            });
            self.emit(AgentManagerEvent::AgentUpdated {
                agent: Box::new(record),
            });
        }
        Ok(())
    }

    fn save_agent_record(&self, record: &AgentRecord) -> Result<(), AgentManagerError> {
        let json_str = serde_json::to_string(record)
            .map_err(|e| AgentManagerError::Serialization(e.to_string()))?;
        let r = record.clone();
        let owner_daemon_id = self.config.owner_daemon_id.clone();
        let owner_execution_id = self.config.owner_execution_id.clone();
        self.db.write(move |tx| {
            tx.execute(
                "INSERT INTO agents (
                   id, provider, cwd, workspace_id, title, last_status, internal, background,
                   owner_daemon_id, owner_execution_id, created_at, updated_at,
                   last_activity_at, last_user_message_at, archived_at, record_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                 ON CONFLICT (id) DO UPDATE SET
                   provider = excluded.provider,
                   cwd = excluded.cwd,
                   workspace_id = excluded.workspace_id,
                   title = excluded.title,
                   last_status = excluded.last_status,
                   internal = excluded.internal,
                   background = excluded.background,
                   updated_at = excluded.updated_at,
                   last_activity_at = excluded.last_activity_at,
                   last_user_message_at = excluded.last_user_message_at,
                   archived_at = excluded.archived_at,
                   record_json = excluded.record_json",
                params![
                    r.id,
                    r.provider,
                    r.cwd,
                    r.workspace_id,
                    r.title,
                    r.status.as_str(),
                    i64::from(r.internal),
                    i64::from(r.background),
                    owner_daemon_id,
                    owner_execution_id,
                    r.created_at,
                    r.updated_at,
                    r.last_activity_at,
                    r.last_user_message_at,
                    r.archived_at,
                    json_str,
                ],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    fn save_persistence_handle(
        &self,
        agent_id: &str,
        handle: &AgentPersistenceHandle,
    ) -> Result<(), AgentManagerError> {
        let aid = agent_id.to_owned();
        let h = handle.clone();
        self.db.write(move |tx| {
            tx.execute(
                "UPDATE agent_provider_sessions SET is_current = 0 WHERE agent_id = ?1",
                params![aid],
            )?;
            tx.execute(
                "INSERT INTO agent_provider_sessions (agent_id, provider, session_id, is_current, is_session_id)
                 VALUES (?1, ?2, ?3, 1, ?4)
                 ON CONFLICT (agent_id, provider, session_id, is_current)
                 DO UPDATE SET is_session_id = excluded.is_session_id",
                params![aid, h.provider, h.session_id, i64::from(h.is_session_id)],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    fn load_current_persistence_handle(
        &self,
        agent_id: &str,
    ) -> Result<Option<AgentPersistenceHandle>, AgentManagerError> {
        let aid = agent_id.to_owned();
        Ok(self.db.read(|conn| {
            let row: Option<(String, String, i64)> = conn
                .query_row(
                    "SELECT provider, session_id, is_session_id
                     FROM agent_provider_sessions
                     WHERE agent_id = ?1 AND is_current = 1
                     LIMIT 1",
                    params![aid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .ok();
            Ok(
                row.map(|(provider, session_id, is_sid)| AgentPersistenceHandle {
                    provider,
                    session_id,
                    is_session_id: is_sid != 0,
                    metadata: BTreeMap::new(),
                }),
            )
        })?)
    }

    fn sync_agent_directory_entry(&self, record: &AgentRecord) {
        if let Ok(all) = self.list_agents(false, false) {
            let snap: Vec<Value> = all
                .into_iter()
                .filter_map(|a| serde_json::to_value(a).ok())
                .collect();
            let _ = self.directory_sync.synchronize_agents(
                &snap,
                None,
                None,
                BackgroundVisibility::Exclude,
            );
        }
        let _ = record;
    }

    fn set_agent_held_state(&self, agent_id: &str, held: bool) {
        let any_held = {
            let mut map = self.held_by_agent.lock().unwrap_or_else(|e| e.into_inner());
            if held {
                map.insert(agent_id.to_owned(), true);
            } else {
                map.remove(agent_id);
            }
            map.values().any(|&v| v)
        };
        if let Ok(mut qsync) = self.agent_queue_sync.lock() {
            qsync.set_meta(AgentQueueMeta { held: any_held });
        }
    }

    fn push_queue_sync(
        &self,
        agent_id: &str,
        upsert: Option<&QueuedMessage>,
        remove_id: Option<&str>,
    ) {
        let held = self.is_agent_held(agent_id);
        let any_held = {
            let mut map = self.held_by_agent.lock().unwrap_or_else(|e| e.into_inner());
            if held {
                map.insert(agent_id.to_owned(), true);
            }
            map.values().any(|&v| v)
        };
        if let Ok(mut qsync) = self.agent_queue_sync.lock() {
            if let Some(item) = upsert {
                qsync.replace(AgentMessageQueueStore::to_sync_value(item));
            }
            if let Some(id) = remove_id {
                qsync.remove_with_update(id, None);
            }
            qsync.set_meta(AgentQueueMeta { held: any_held });
        }
        self.emit(AgentManagerEvent::QueueUpdated {
            agent_id: agent_id.to_owned(),
            held,
        });
    }
}

fn is_human_prompt(prompt: &AgentPromptInput) -> bool {
    if prompt.source_agent_id.is_some() {
        return false;
    }
    if let Some(kind) = prompt
        .author
        .as_ref()
        .and_then(|a| a.get("kind"))
        .and_then(Value::as_str)
    {
        return !matches!(
            kind,
            "heartbeat" | "automation" | "schedule" | "system" | "agent"
        );
    }
    true
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[derive(Default)]
struct ReplayedImportMetadata {
    model: Option<String>,
    thinking: Option<String>,
    title: Option<String>,
}

fn extract_history_text_content(content: Option<&Value>) -> String {
    let Some(val) = content else {
        return String::new();
    };
    if let Some(s) = val.as_str() {
        return s.to_owned();
    }
    if let Some(arr) = val.as_array() {
        let mut parts = Vec::new();
        for item in arr {
            if let Some(t) = item.as_str() {
                parts.push(t.to_owned());
            } else if let Some(t) = item.get("text").and_then(Value::as_str) {
                parts.push(t.to_owned());
            }
        }
        return parts.join("\n");
    }
    String::new()
}
