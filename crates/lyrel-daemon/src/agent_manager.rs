//! `AgentManager`: per-session dual serial lanes, SQLite persistence (`agents` &
//! `agent_provider_sessions`), `resumeOnStartup` governance, 1h idle runtime reaper respecting
//! `can_stop_runtime()`, Background agent visibility, Subagent `child_session` ownership,
//! centralized `ToolPolicy`, Rewind, Fork, Queue/Steer/Interrupt, and live event broadcast.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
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
    TimelineAppendInput, TimelineError, TimelineFetchOptions, TimelineFetchPage,
    TimelineRetirement, TimelineRow, TimelineScope, select_fork_context_rows,
};
use crate::agent_types::{
    AgentPersistenceHandle, AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession,
    AgentSessionConfig, AgentStatus, AgentStreamEvent, OutOfBandCommandResult, PermissionRequest,
    PermissionResponse, RewindResult, RewindScope, SteerOptions, SteerResult, TaskTrackItem,
    ToolPolicy, ToolPolicyDecision, ToolPolicyError, convert_legacy_options,
};
use crate::database::{DaemonDatabase, DatabaseError};
use crate::directory_sync::{BackgroundVisibility, DirectorySyncService, SyncCollectionService};
use crate::heartbeat::HeartbeatStore;
use crate::plugins::hooks::{
    PluginHookDispatcher, PluginHookError, ensure_provider_supports_launch_wrap,
};
use crate::provider_snapshots::ProviderSnapshotManager;
use crate::tool_catalog::{ToolCatalogTokenRegistry, ToolFilter};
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
    next_run_id: Mutex<u64>,
    events_tx: broadcast::Sender<AgentManagerEvent>,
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
            next_run_id: Mutex::new(1),
            events_tx,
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
        prompt: AgentPromptInput,
    ) -> Result<String, AgentManagerError> {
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
        let this = Arc::clone(self);
        let aid = agent_id.to_owned();
        let prompt_for_task = prompt.clone();
        tokio::spawn(async move {
            if run_cancel.is_cancelled() {
                let _ = this.update_status(&aid, AgentStatus::Idle);
                return;
            }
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
                    let _ = this.timeline.append(
                        &TimelineScope::root(&aid),
                        TimelineAppendInput {
                            provider: "daemon".to_owned(),
                            item: json!({
                                "type": "error",
                                "message": err.to_string(),
                            }),
                            turn_id: None,
                            turn_trigger: false,
                            identity: None,
                            client_message_id: None,
                            timestamp: now_iso(),
                        },
                    );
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
        let normalized_options = convert_legacy_options(&legacy_provider, &input.provider_options)?;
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
        if let Some(hooks) = self.plugin_hooks() {
            hooks
                .run_blocking(
                    PluginHookName::AgentCreateBefore,
                    json!({
                        "agentId": id,
                        "provider": input.provider,
                        "cwd": input.cwd,
                        "workspaceId": input.workspace_id,
                        "title": input.title,
                        "model": input.model,
                        "mode": input.mode,
                        "background": input.background,
                        "internal": input.internal,
                    }),
                    None,
                )
                .await?;
        }
        let now = now_iso();
        let record = AgentRecord {
            id: id.clone(),
            provider: input.provider.clone(),
            cwd: input.cwd.clone(),
            workspace_id: input.workspace_id,
            title: input.title,
            status: AgentStatus::Initializing,
            model: input.model,
            mode: input.mode,
            thinking: input.thinking,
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
            labels: BTreeMap::new(),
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
        prompt: AgentPromptInput,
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
            hooks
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
        let _ = self
            .get_agent(agent_id)?
            .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;

        // Set queue held = true for this agent only (never clear items or clobber other agents!).
        self.queues.set_held(agent_id, true)?;
        self.set_agent_held_state(agent_id, true);
        self.emit(AgentManagerEvent::QueueUpdated {
            agent_id: agent_id.to_owned(),
            held: true,
        });

        let (session_opt, run_cancel_opt) = self
            .runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(agent_id)
            .map(|rt| (Arc::clone(&rt.session), rt.active_run_cancel.clone()))
            .unzip();

        if let Some(Some(cancel)) = run_cancel_opt {
            cancel.cancel();
        }

        let retracted = if let Some(session) = session_opt {
            session.interrupt().await
        } else {
            Vec::new()
        };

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
        response: PermissionResponse,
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
            hooks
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
        }
        let permission_id = response.permission_id.clone();
        let option_id = response.option_id.clone();
        let cancelled = response.cancelled;
        session.respond_permission(response).await?;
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
        self.enqueue_lifecycle_mutation(agent_id, || async {
            let mut record = self
                .get_agent(agent_id)?
                .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
            if let Some(session) = self.live_session(agent_id) {
                session.set_model(model.clone()).await?;
            }
            record.model = Some(model);
            record.updated_at = now_iso();
            self.save_agent_record(&record)?;
            self.emit(AgentManagerEvent::AgentUpdated {
                agent: Box::new(record.clone()),
            });
            Ok(record)
        })
        .await
    }

    /// Serializes mode updates through the session's lifecycle lane.
    pub async fn set_mode(
        self: &Arc<Self>,
        agent_id: &str,
        mode: String,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.enqueue_lifecycle_mutation(agent_id, || async {
            let mut record = self
                .get_agent(agent_id)?
                .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
            if let Some(session) = self.live_session(agent_id) {
                session.set_mode(mode.clone()).await?;
            }
            record.mode = Some(mode);
            record.updated_at = now_iso();
            self.save_agent_record(&record)?;
            self.emit(AgentManagerEvent::AgentUpdated {
                agent: Box::new(record.clone()),
            });
            Ok(record)
        })
        .await
    }

    /// Serializes thinking-option updates through the session's lifecycle lane.
    pub async fn set_thinking(
        self: &Arc<Self>,
        agent_id: &str,
        thinking: Option<String>,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.enqueue_lifecycle_mutation(agent_id, || async {
            let mut record = self
                .get_agent(agent_id)?
                .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
            if let Some(session) = self.live_session(agent_id) {
                session.set_thinking(thinking.clone()).await?;
            }
            record.thinking = thinking;
            record.updated_at = now_iso();
            self.save_agent_record(&record)?;
            self.emit(AgentManagerEvent::AgentUpdated {
                agent: Box::new(record.clone()),
            });
            Ok(record)
        })
        .await
    }

    /// Normalizes legacy options (`fast_mode` -> `service_tier`) and applies them on the
    /// session's lifecycle lane.
    pub async fn apply_options(
        self: &Arc<Self>,
        agent_id: &str,
        options: BTreeMap<String, Value>,
    ) -> Result<AgentRecord, AgentManagerError> {
        self.enqueue_lifecycle_mutation(agent_id, || async {
            let mut record = self
                .get_agent(agent_id)?
                .ok_or_else(|| AgentManagerError::NotFound(agent_id.to_owned()))?;
            let legacy_provider = self.effective_legacy_options_provider(&record.provider);
            let normalized = convert_legacy_options(&legacy_provider, &options)?;
            if let Some(session) = self.live_session(agent_id) {
                session.apply_options(normalized.clone()).await?;
            }
            record.provider_options.extend(normalized);
            record.updated_at = now_iso();
            self.save_agent_record(&record)?;
            self.emit(AgentManagerEvent::AgentUpdated {
                agent: Box::new(record.clone()),
            });
            Ok(record)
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

    /// Imports an existing provider session handle as a persisted Lyrel agent record.
    pub async fn import_agent(
        self: &Arc<Self>,
        input: ImportAgentInput,
    ) -> Result<AgentRecord, AgentManagerError> {
        let provider_id = input.provider.trim().to_owned();
        let session_id = input.session_id.trim().to_owned();
        if provider_id.is_empty() || session_id.is_empty() {
            return Err(AgentManagerError::Provider(AgentProviderError::Other {
                code: "invalid_message",
                message: "provider and sessionId are required to import an agent".to_owned(),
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
        };
        self.save_agent_record(&record)?;
        let handle = AgentPersistenceHandle {
            provider: provider_id,
            session_id,
            is_session_id: true,
            metadata: BTreeMap::new(),
        };
        self.save_persistence_handle(&id, &handle)?;

        let imported = self
            .enqueue_lifecycle_mutation(&id, || async {
                let session = match self.start_provider_session(&record, Some(handle)).await {
                    Ok(s) => s,
                    Err(err) => {
                        let del_id = id.clone();
                        let _ = self.db.write(move |tx| {
                            tx.execute("DELETE FROM agents WHERE id = ?1", params![del_id])?;
                            Ok(())
                        });
                        return Err(err);
                    }
                };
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

    /// If `agent_id` is NOT `held` and NOT currently running, atomically pops the next
    /// queued item and starts it in the foreground lane.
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
            let Some(next) = self.queues.pop_next_if_unheld(agent_id)? else {
                return Ok(None);
            };
            self.push_queue_sync(agent_id, None, Some(&next.id));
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

    /// Triggers an in-session Heartbeat reminder and injects its prompt into the owning session.
    pub async fn trigger_heartbeat(
        self: &Arc<Self>,
        agent_id: &str,
        heartbeat_id: &str,
    ) -> Result<SendMessageOutcome, AgentManagerError> {
        let hb = self
            .heartbeats
            .mark_triggered(agent_id, heartbeat_id)
            .map_err(|e| {
                AgentManagerError::Provider(AgentProviderError::Other {
                    code: e.code(),
                    message: e.to_string(),
                })
            })?;
        self.send_message(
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
        .await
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

    async fn start_provider_session(
        &self,
        record: &AgentRecord,
        handle: Option<AgentPersistenceHandle>,
    ) -> Result<Arc<dyn AgentSession>, AgentManagerError> {
        let provider = self
            .snapshots
            .get_provider(&record.provider)
            .ok_or_else(|| AgentProviderError::Unavailable(record.provider.clone()))?;
        let mcp_endpoint = if provider.supports_native_paseo_tools() {
            // Native-tool providers MUST skip HTTP MCP injection and per-agent token issuance.
            self.mcp_tokens.revoke_agent(&record.id);
            None
        } else {
            let endpoint_url = self.mcp_endpoint_url();
            let paseo_tools = record
                .provider_options
                .get("paseoTools")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            endpoint_url.and_then(|url| {
                self.mcp_tokens.issue_for_agent(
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
        let (launch_wrap, open_patch) = if let Some(hooks) = self.plugin_hooks() {
            let outcome = hooks
                .run_blocking(
                    PluginHookName::AgentOpenBefore,
                    json!({
                        "agentId": record.id,
                        "provider": record.provider,
                        "cwd": record.cwd,
                        "workspaceId": record.workspace_id,
                        "model": record.model,
                        "mode": record.mode,
                        "resuming": handle.is_some(),
                    }),
                    base_wrap,
                )
                .await?;
            ensure_provider_supports_launch_wrap(
                provider.provider_id(),
                provider.capabilities().supports_launch_wrap,
                &outcome.wrap,
            )?;
            let has_patch = !outcome.open_patch.env.is_empty()
                || !outcome.open_patch.tools.is_empty()
                || !outcome.open_patch.mcp_servers.is_empty()
                || outcome.open_patch.append_system_prompt.is_some();
            (outcome.wrap, has_patch.then_some(outcome.open_patch))
        } else {
            (base_wrap, None)
        };
        let config = AgentSessionConfig {
            agent_id: record.id.clone(),
            provider: record.provider.clone(),
            cwd: record.cwd.clone(),
            model: record.model.clone(),
            mode: record.mode.clone(),
            thinking: record.thinking.clone(),
            provider_options: record.provider_options.clone(),
            tool_policy: record.tool_policy.clone(),
            background: record.background,
            internal: record.internal,
            launch_wrap,
            credentials_dir: provider.credentials_dir().map(ToOwned::to_owned),
            mcp_endpoint,
            open_patch,
        };
        let session = match handle {
            Some(h) => provider.resume_session(h, config).await?,
            None => provider.create_session(config).await?,
        };
        if let Some(persisted) = session.describe_persistence() {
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

        let pump = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => this.handle_stream_event(&aid, &provider, ev),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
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
                let _ = self.update_status(agent_id, status);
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
