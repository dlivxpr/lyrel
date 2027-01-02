//! `AgentManager` core struct, lifecycle CRUD, provider session spawning, startup resume,
//! plugin hook integration, and timeline read accessors.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use lyrel_plugin_sdk::extensions::AgentToolResult;
use lyrel_plugin_sdk::hooks::PluginHookName;
use lyrel_protocol::session::sync::AgentQueueMeta;
use rusqlite::params;
use serde_json::{Value, json};
use tokio::sync::{Semaphore, broadcast};
use uuid::Uuid;

use super::model::{
    AgentManagerConfig, AgentManagerError, AgentManagerEvent, AgentPersistenceHandle,
    AgentProviderError, AgentRecord, AgentSessionConfig, AgentStatus, CreateAgentInput,
    ForkAgentInput, ImportAgentInput, PermissionRequest, ToolPolicy, convert_legacy_options,
    normalize_provider_id,
};
use super::session_lanes::{LiveRuntime, SessionLanes};
use super::traits::AgentSession;
use crate::agent_queue::AgentMessageQueueStore;
use crate::agent_timeline::{
    AgentTimelineBackend, ChildScopeDescriptor, ForkCursorBoundary, SqliteTimelineBackend,
    TimelineAppendInput, TimelineFetchOptions, TimelineFetchPage, TimelineRow, TimelineScope,
    select_fork_context_rows,
};
use crate::daemon_config::ProviderPreferenceEntry;
use crate::database::DaemonDatabase;
use crate::directory_sync::{DirectorySyncService, SyncCollectionService};
use crate::heartbeat::HeartbeatStore;
use crate::mcp_tools::{ToolCatalogTokenRegistry, ToolFilter};
use crate::plugins::hooks::{
    PluginHookDispatcher, ResolvedPluginAgentTool, ensure_provider_supports_launch_wrap,
};
use crate::provider_snapshots::{ProviderSnapshotManager, builtin_provider_manifest};
use crate::schedules::{DEFAULT_TICK_INTERVAL, ScheduleClock, SystemScheduleClock};

/// Central daemon manager coordinating agent lifecycle, timelines, queues, snapshots,
/// heartbeats, subagents, policies, and dual serial lanes.
pub struct AgentManager {
    pub(super) config: AgentManagerConfig,
    pub(super) db: Arc<DaemonDatabase>,
    pub(super) snapshots: Arc<ProviderSnapshotManager>,
    pub(super) timeline: Arc<dyn AgentTimelineBackend>,
    pub(super) queues: Arc<AgentMessageQueueStore>,
    pub(super) heartbeats: Arc<HeartbeatStore>,
    pub(super) directory_sync: Arc<DirectorySyncService>,
    pub(super) agent_archive_sync: Arc<Mutex<SyncCollectionService>>,
    pub(super) agent_queue_sync: Arc<Mutex<SyncCollectionService<AgentQueueMeta>>>,
    pub(super) held_by_agent: Mutex<HashMap<String, bool>>,
    pub(super) lanes: Mutex<HashMap<String, Arc<SessionLanes>>>,
    pub(super) runtimes: Mutex<HashMap<String, LiveRuntime>>,
    pub(super) pending_permissions: Arc<Mutex<HashMap<String, HashMap<String, PermissionRequest>>>>,
    pub(super) mcp_tokens: Arc<ToolCatalogTokenRegistry>,
    pub(super) mcp_endpoint_url: Mutex<Option<String>>,
    pub(super) plugin_hooks: std::sync::RwLock<Option<Arc<PluginHookDispatcher>>>,
    pub(super) plugin_agent_tools: Mutex<HashMap<String, Vec<ResolvedPluginAgentTool>>>,
    pub(super) next_run_id: Mutex<u64>,
    pub(super) events_tx: broadcast::Sender<AgentManagerEvent>,
    pub(super) heartbeat_scheduler_started: AtomicBool,
    pub(super) heartbeat_clock: std::sync::RwLock<Arc<dyn ScheduleClock>>,
    pub(super) heartbeat_tick_interval: std::sync::RwLock<Duration>,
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

    pub(super) fn plugin_hooks(&self) -> Option<Arc<PluginHookDispatcher>> {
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

    pub(super) fn effective_legacy_options_provider(&self, provider_id: &str) -> String {
        self.snapshots
            .get_provider(provider_id)
            .and_then(|p| p.parent_provider_id().map(ToOwned::to_owned))
            .unwrap_or_else(|| provider_id.to_owned())
    }

    pub(super) fn resolved_provider_preferences(
        &self,
        provider_id: &str,
    ) -> ProviderPreferenceEntry {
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

    pub(super) fn default_mode_for_provider_with_prefs(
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

    pub(super) fn emit(&self, event: AgentManagerEvent) {
        let _ = self.events_tx.send(event);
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

    pub(super) async fn start_provider_session(
        &self,
        record: &AgentRecord,
        handle: Option<AgentPersistenceHandle>,
    ) -> Result<Arc<dyn AgentSession>, AgentManagerError> {
        self.start_provider_session_inner(record, handle, true, true)
            .await
    }

    pub(super) async fn start_provider_session_inner(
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

    pub(super) async fn stop_runtime(&self, agent_id: &str) {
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
}

pub(super) fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}
