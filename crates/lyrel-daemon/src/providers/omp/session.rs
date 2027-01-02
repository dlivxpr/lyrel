//! `OmpAgentSession` live RPC session and `AgentSession` implementation.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, Notify, broadcast};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::history_import::*;
use super::provider::*;
use super::stream_events::*;
use crate::agents::{
    AgentPersistenceHandle, AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession,
    AgentStatus, AgentStreamEvent, BoxFuture, LaunchWrap, OutOfBandCommandResult,
    PermissionResponse, RewindResult, RewindScope, SteerOptions, SteerResult,
};
use crate::mcp_tools::{AgentMcpBinding, LyrelToolCatalog};
use crate::providers::jsonl_rpc::{GracefulSignalScope, JsonlRpcEvent, JsonlRpcProcess};

pub(super) struct OmpSpawnArgs<'a> {
    pub(super) cwd: Option<&'a str>,
    pub(super) session_file: Option<&'a str>,
    pub(super) model: Option<&'a str>,
    pub(super) mode: Option<&'a str>,
    pub(super) catalog_mode: bool,
    pub(super) launch_wrap: Option<LaunchWrap>,
    pub(super) agent_id: Option<&'a str>,
    pub(super) custom_env: &'a BTreeMap<String, String>,
    pub(super) custom_args: &'a [String],
}

pub(super) struct ActiveOmpTool {
    pub(super) name: String,
    pub(super) title: String,
    pub(super) args: Value,
}

pub(super) struct OmpSessionState {
    pub(super) session_id: String,
    pub(super) session_file: Option<String>,
    pub(super) parent_session: Option<String>,
    pub(super) status: AgentStatus,
    pub(super) active_turn_id: Option<String>,
    pub(super) active_turn_gen: Option<u64>,
    pub(super) model: Option<String>,
    pub(super) mode: Option<String>,
    pub(super) thinking: Option<String>,
    pub(super) fast_mode_enabled: Option<bool>,
    pub(super) fast_mode_supported: bool,
    pub(super) is_settled: bool,
    pub(super) pending_jobs: HashSet<String>,
    pub(super) child_sessions: HashMap<String, Option<String>>,
    pub(super) pending_permissions: HashSet<String>,
    pub(super) streaming_thinking: HashMap<u64, String>,
    pub(super) streaming_text: HashMap<u64, String>,
    pub(super) active_tools: HashMap<String, ActiveOmpTool>,
}

/// Live OMP agent session backed by [`JsonlRpcProcess`].
pub struct OmpAgentSession {
    initial_session_id: String,
    agent_id: String,
    session_nonce: String,
    cwd: String,
    internal: bool,
    launch_wrap: Option<LaunchWrap>,
    signal_scope: GracefulSignalScope,
    provider_config: OmpConfig,
    custom_env: BTreeMap<String, String>,
    custom_args: Vec<String>,
    tool_catalog: Arc<LyrelToolCatalog>,
    binding: AgentMcpBinding,
    host_tools: Vec<Value>,
    proc: Mutex<Arc<JsonlRpcProcess>>,
    events: broadcast::Sender<AgentStreamEvent>,
    state: Arc<Mutex<OmpSessionState>>,
    sessions_dir: PathBuf,
    turn_seq: AtomicU64,
    turn_gen: AtomicU64,
    turn_abort_notify: Arc<Notify>,
    closed: AtomicBool,
    event_pump: Mutex<Option<JoinHandle<()>>>,
    turn_lock: AsyncMutex<()>,
}

impl OmpAgentSession {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        session_id: String,
        agent_id: String,
        cwd: String,
        session_file: Option<String>,
        parent_session: Option<String>,
        model: Option<String>,
        mode: Option<String>,
        thinking: Option<String>,
        fast_mode_enabled: Option<bool>,
        fast_mode_supported: bool,
        internal: bool,
        launch_wrap: Option<LaunchWrap>,
        signal_scope: GracefulSignalScope,
        proc: Arc<JsonlRpcProcess>,
        provider_config: OmpConfig,
        custom_env: BTreeMap<String, String>,
        custom_args: Vec<String>,
        tool_catalog: Arc<LyrelToolCatalog>,
        binding: AgentMcpBinding,
        host_tools: Vec<Value>,
        sessions_dir: PathBuf,
    ) -> Self {
        let (events, _) = broadcast::channel(512);
        let state = Arc::new(Mutex::new(OmpSessionState {
            session_id: session_id.clone(),
            session_file,
            parent_session,
            status: AgentStatus::Idle,
            active_turn_id: None,
            active_turn_gen: None,
            model,
            mode,
            thinking,
            fast_mode_enabled,
            fast_mode_supported,
            is_settled: true,
            pending_jobs: HashSet::new(),
            child_sessions: HashMap::new(),
            pending_permissions: HashSet::new(),
            streaming_thinking: HashMap::new(),
            streaming_text: HashMap::new(),
            active_tools: HashMap::new(),
        }));

        let event_pump = spawn_omp_event_pump(
            &proc,
            Arc::clone(&state),
            events.clone(),
            Arc::clone(&tool_catalog),
            binding.clone(),
        );

        let session_nonce = Uuid::new_v4().simple().to_string()[..8].to_owned();
        Self {
            initial_session_id: session_id,
            agent_id,
            session_nonce,
            cwd,
            internal,
            launch_wrap,
            signal_scope,
            provider_config,
            custom_env,
            custom_args,
            tool_catalog,
            binding,
            host_tools,
            proc: Mutex::new(proc),
            events,
            state,
            sessions_dir,
            turn_seq: AtomicU64::new(1),
            turn_gen: AtomicU64::new(1),
            turn_abort_notify: Arc::new(Notify::new()),
            closed: AtomicBool::new(false),
            event_pump: Mutex::new(Some(event_pump)),
            turn_lock: AsyncMutex::new(()),
        }
    }

    fn current_proc(&self) -> Arc<JsonlRpcProcess> {
        Arc::clone(&self.proc.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Returns the effective graceful signal scope enforced for this session.
    pub const fn graceful_signal_scope(&self) -> GracefulSignalScope {
        self.signal_scope
    }

    /// Returns whether OMP has reported settlement with no pending background async jobs.
    pub fn is_settled(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_settled
    }
}

impl AgentSession for OmpAgentSession {
    fn session_id(&self) -> &str {
        &self.initial_session_id
    }

    fn status(&self) -> AgentStatus {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).status
    }

    fn active_turn_id(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_turn_id
            .clone()
    }

    fn try_handle_out_of_band(&self, _text: &str) -> BoxFuture<'_, Option<OutOfBandCommandResult>> {
        Box::pin(async { None })
    }

    fn send_prompt(
        &self,
        prompt: AgentPromptInput,
    ) -> BoxFuture<'_, Result<AgentRunResult, AgentProviderError>> {
        Box::pin(async move {
            let _guard = self.turn_lock.lock().await;
            let proc = self.current_proc();
            if self.closed.load(Ordering::SeqCst) || !proc.is_alive() {
                return Err(AgentProviderError::Other {
                    code: "omp_session_closed",
                    message: "OMP session is closed".to_owned(),
                });
            }

            let turn_id = format!(
                "omp-turn-{}-{}",
                self.session_nonce,
                self.turn_seq.fetch_add(1, Ordering::Relaxed)
            );
            let my_gen = self.turn_gen.fetch_add(1, Ordering::SeqCst) + 1;
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.status = AgentStatus::Running;
                st.active_turn_id = Some(turn_id.clone());
                st.active_turn_gen = Some(my_gen);
                st.is_settled = false;
                st.streaming_thinking.clear();
                st.streaming_text.clear();
                st.active_tools.clear();
            }
            let _ = self.events.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Running,
            });
            let _ = self.events.send(AgentStreamEvent::TurnStarted {
                turn_id: turn_id.clone(),
            });
            let _ = self.events.send(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "user_message",
                    "text": prompt.text,
                    "messageId": format!("umsg_{turn_id}"),
                }),
                turn_id: Some(turn_id.clone()),
                turn_trigger: true,
                client_message_id: prompt.client_message_id.clone(),
                identity: Some(format!("omp-user:{turn_id}")),
            });

            let mut rx = proc.subscribe();
            let mut payload = json!({
                "type": "prompt",
                "message": prompt.text,
            });
            if !prompt.attachments.is_empty() {
                payload["attachments"] = Value::Array(prompt.attachments);
            }
            if let Some(cid) = prompt.client_message_id {
                payload["clientMessageId"] = Value::String(cid);
            }

            proc.send_unbounded(payload).await.map_err(map_rpc_error)?;

            let mut interrupted = false;
            let error;
            let mut explicitly_settled = true;
            loop {
                if self.turn_gen.load(Ordering::SeqCst) != my_gen {
                    interrupted = true;
                    error = None;
                    break;
                }
                tokio::select! {
                    biased;
                    _ = self.turn_abort_notify.notified() => {
                        if self.turn_gen.load(Ordering::SeqCst) != my_gen {
                            interrupted = true;
                            error = None;
                            break;
                        }
                    }
                    recv = rx.recv() => {
                        match recv {
                            Ok(JsonlRpcEvent::Message(msg)) => {
                                let mtype = msg.get("type").and_then(Value::as_str).unwrap_or_default();
                                if mtype == "agent_end" || mtype == "turn_completed" {
                                    if self.turn_gen.load(Ordering::SeqCst) != my_gen {
                                        // Stale agent_end from an already-interrupted generation.
                                        continue;
                                    }
                                    let (msg_interrupted, msg_error) = extract_omp_agent_end_outcome(&msg);
                                    interrupted = msg
                                        .get("interrupted")
                                        .or_else(|| msg.get("aborted"))
                                        .and_then(Value::as_bool)
                                        .unwrap_or(msg_interrupted);
                                    error = msg
                                        .get("error")
                                        .and_then(Value::as_str)
                                        .map(ToOwned::to_owned)
                                        .or(msg_error);
                                    if let Some(settled) = msg
                                        .get("isSettled")
                                        .or_else(|| msg.get("is_settled"))
                                        .and_then(Value::as_bool)
                                    {
                                        explicitly_settled = settled;
                                    }
                                    break;
                                }
                            }
                            Ok(JsonlRpcEvent::Exited { stderr_tail, .. }) => {
                                error = Some(if !stderr_tail.trim().is_empty() {
                                    format!("OMP process exited: {stderr_tail}")
                                } else {
                                    "OMP process exited during turn".to_owned()
                                });
                                break;
                            }
                            Err(broadcast::error::RecvError::Closed) => {
                                error = Some("OMP process exited during turn".to_owned());
                                break;
                            }
                            Ok(JsonlRpcEvent::ParseError { .. } | JsonlRpcEvent::LineTooLong { .. })
                            | Err(broadcast::error::RecvError::Lagged(_)) => {}
                        }
                    }
                }
            }

            let next_status = if error.is_some() {
                AgentStatus::Error
            } else {
                AgentStatus::Idle
            };
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.active_turn_gen == Some(my_gen) {
                    st.status = next_status;
                    st.active_turn_id = None;
                    st.active_turn_gen = None;
                    st.is_settled = explicitly_settled && st.pending_jobs.is_empty();
                }
            }
            let _ = self.events.send(AgentStreamEvent::StatusChanged {
                status: next_status,
            });
            let _ = self.events.send(AgentStreamEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                interrupted,
                retracted_steer_texts: Vec::new(),
                error: error.clone(),
            });

            Ok(AgentRunResult {
                turn_id,
                status: next_status,
                interrupted,
                retracted_steer_texts: Vec::new(),
                error,
            })
        })
    }

    fn steer_active_turn(
        &self,
        prompt: AgentPromptInput,
        _options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult> {
        Box::pin(async move {
            let Some(turn_id) = self.active_turn_id() else {
                return SteerResult::Unavailable {
                    reason: "no active turn".to_owned(),
                };
            };
            match self
                .current_proc()
                .request(json!({ "type": "steer", "message": prompt.text }))
                .await
            {
                Ok(_) => SteerResult::Accepted {
                    turn_id,
                    denied_blocking_permission: false,
                },
                Err(err) => SteerResult::Failed {
                    reason: err.to_string(),
                },
            }
        })
    }

    fn interrupt(&self) -> BoxFuture<'_, Vec<String>> {
        Box::pin(async move {
            let proc = self.current_proc();
            let _ = proc.request(json!({ "type": "abort" })).await;
            self.turn_gen.fetch_add(1, Ordering::SeqCst);
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.status == AgentStatus::Running {
                    st.status = AgentStatus::Idle;
                }
                st.active_turn_id = None;
                st.active_turn_gen = None;
                st.is_settled = st.pending_jobs.is_empty();
                st.pending_permissions.clear();
            }
            self.turn_abort_notify.notify_waiters();
            Vec::new()
        })
    }

    fn respond_permission(
        &self,
        response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let existed = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_permissions
                .remove(&response.permission_id);
            if !existed {
                return Err(AgentProviderError::PermissionNotFound(
                    response.permission_id,
                ));
            }
            let wire = if response.cancelled {
                json!({
                    "type": "extension_ui_response",
                    "id": response.permission_id,
                    "cancelled": true,
                })
            } else {
                json!({
                    "type": "extension_ui_response",
                    "id": response.permission_id,
                    "confirmed": response.option_id.as_deref() == Some("allow"),
                    "optionId": response.option_id,
                })
            };
            self.current_proc()
                .send_notification(wire)
                .await
                .map_err(map_rpc_error)?;
            let _ = self.events.send(AgentStreamEvent::PermissionResolved {
                permission_id: response.permission_id,
                option_id: response.option_id,
                cancelled: response.cancelled,
                auto_denied_for_steer: false,
                message: response.message,
            });
            Ok(())
        })
    }

    fn apply_options(
        &self,
        options: BTreeMap<String, Value>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            if let Some(raw_fast) = options.get("fast_mode") {
                if raw_fast.is_null() {
                    return Ok(());
                }
                let enabled = raw_fast
                    .as_bool()
                    .ok_or_else(|| AgentProviderError::Other {
                        code: "provider_options_invalid",
                        message: "OMP option 'fast_mode' must be a boolean".to_owned(),
                    })?;
                self.current_proc()
                    .request(json!({ "type": "set_fast_mode", "enabled": enabled }))
                    .await
                    .map_err(map_rpc_error)?;
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.fast_mode_enabled = Some(enabled);
                st.fast_mode_supported = true;
            }
            Ok(())
        })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let payload = if let Some((provider, model_id)) = model.split_once('/') {
                json!({ "type": "set_model", "provider": provider, "modelId": model_id })
            } else {
                json!({ "type": "set_model", "modelId": model })
            };
            self.current_proc()
                .request(payload)
                .await
                .map_err(map_rpc_error)?;
            self.state.lock().unwrap_or_else(|e| e.into_inner()).model = Some(model);
            Ok(())
        })
    }

    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let (canonical_mode, _) = match mode.as_str() {
                "full" | "default" | "write" | "ask" | "plan" => {
                    resolve_omp_approval_mode(Some(mode.as_str()))
                }
                other => {
                    return Err(AgentProviderError::Other {
                        code: "invalid_mode",
                        message: format!("Unsupported OMP mode '{other}'"),
                    });
                }
            };
            let _turn_guard = self.turn_lock.lock().await;
            let (already_active, running, session_file, current_model, current_thinking, fast_mode) = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                (
                    st.mode.as_deref() == Some(canonical_mode),
                    st.status == AgentStatus::Running || st.active_turn_id.is_some(),
                    if self.internal {
                        None
                    } else {
                        st.session_file.clone()
                    },
                    st.model.clone(),
                    st.thinking.clone(),
                    st.fast_mode_enabled,
                )
            };
            if already_active {
                return Ok(());
            }
            if running {
                return Err(AgentProviderError::Other {
                    code: "omp_turn_active",
                    message: "Change approval mode once the current turn ends".to_owned(),
                });
            }

            let temp_provider = OmpProvider::new(self.provider_config.clone());
            temp_provider.set_enabled(true);
            let (new_proc, _) = temp_provider
                .spawn_rpc(OmpSpawnArgs {
                    cwd: Some(&self.cwd),
                    session_file: session_file.as_deref(),
                    model: current_model.as_deref(),
                    mode: Some(canonical_mode),
                    catalog_mode: false,
                    launch_wrap: self.launch_wrap.clone(),
                    agent_id: Some(&self.agent_id),
                    custom_env: &self.custom_env,
                    custom_args: &self.custom_args,
                })
                .await?;

            if let Err(err) = register_omp_host_tools(&new_proc, &self.host_tools).await {
                new_proc.shutdown().await;
                return Err(err);
            }
            if let Some(ref level) = current_thinking {
                let _ = new_proc
                    .request(json!({ "type": "set_thinking_level", "level": level }))
                    .await;
            }
            if let Some(enabled) = fast_mode {
                let _ = new_proc
                    .request(json!({ "type": "set_fast_mode", "enabled": enabled }))
                    .await;
            }

            let new_pump = spawn_omp_event_pump(
                &new_proc,
                Arc::clone(&self.state),
                self.events.clone(),
                Arc::clone(&self.tool_catalog),
                self.binding.clone(),
            );
            let old_proc = {
                let mut guard = self.proc.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::replace(&mut *guard, new_proc)
            };
            if let Some(old_pump) = self
                .event_pump
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .replace(new_pump)
            {
                old_pump.abort();
            }
            self.turn_gen.fetch_add(1, Ordering::SeqCst);
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.mode = Some(canonical_mode.to_owned());
                st.active_tools.clear();
                st.streaming_text.clear();
                st.streaming_thinking.clear();
            }
            old_proc.shutdown().await;
            Ok(())
        })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            if let Some(ref level) = thinking {
                self.current_proc()
                    .request(json!({ "type": "set_thinking_level", "level": level }))
                    .await
                    .map_err(map_rpc_error)?;
            }
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .thinking = thinking;
            Ok(())
        })
    }

    /// Rewinds by writing a **new** session JSONL file with `"parentSession"` referencing the
    /// original file, leaving the original untouched, and switching OMP to the branched file.
    fn rewind(
        &self,
        target_seq: u64,
        scope: RewindScope,
    ) -> BoxFuture<'_, Result<RewindResult, AgentProviderError>> {
        Box::pin(async move {
            if scope != RewindScope::Conversation {
                return Ok(RewindResult::NotApplied {
                    reason: "OMP supports conversation-only parentSession branching rewind"
                        .to_owned(),
                });
            }
            let source_file = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .session_file
                .clone()
                .ok_or_else(|| {
                    AgentProviderError::RewindNotApplied(
                        "OMP session has no persisted sessionFile to branch from".to_owned(),
                    )
                })?;
            let source_path = PathBuf::from(&source_file);
            let (new_session_id, new_path) = write_branched_session_file(
                &self.sessions_dir,
                &source_path,
                target_seq,
                &self.cwd,
            )?;
            let new_path_str = new_path.to_string_lossy().into_owned();

            self.current_proc()
                .request(json!({
                    "type": "switch_session",
                    "sessionId": new_session_id,
                    "sessionFile": new_path_str,
                    "parentSession": source_file,
                }))
                .await
                .map_err(map_rpc_error)?;

            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.parent_session = Some(source_file);
                st.session_id = new_session_id;
                st.session_file = Some(new_path_str);
            }

            Ok(RewindResult::AtTarget { target_seq, scope })
        })
    }

    fn describe_persistence(&self) -> Option<AgentPersistenceHandle> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut metadata = BTreeMap::new();
        if let Some(ref file) = st.session_file {
            metadata.insert("sessionFile".to_owned(), Value::String(file.clone()));
        }
        if let Some(ref parent) = st.parent_session {
            metadata.insert("parentSession".to_owned(), Value::String(parent.clone()));
        }
        metadata.insert("supportsNativePaseoTools".to_owned(), Value::Bool(true));
        Some(AgentPersistenceHandle {
            provider: OMP_PROVIDER_ID.to_owned(),
            session_id: st.session_id.clone(),
            is_session_id: true,
            metadata,
        })
    }

    /// Vetoes idle runtime shutdown while running, unsettled, or holding pending async jobs.
    fn can_stop_runtime(&self) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.status != AgentStatus::Running && st.is_settled && st.pending_jobs.is_empty()
    }

    fn events(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.events.subscribe()
    }

    fn launch_wrap(&self) -> Option<&LaunchWrap> {
        self.launch_wrap.as_ref()
    }

    fn supports_native_paseo_tools(&self) -> bool {
        true
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if self.closed.swap(true, Ordering::SeqCst) {
                return;
            }
            self.turn_gen.fetch_add(1, Ordering::SeqCst);
            self.turn_abort_notify.notify_waiters();
            self.current_proc().shutdown().await;
            if let Some(handle) = self
                .event_pump
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                handle.abort();
            }
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.status = AgentStatus::Closed;
            st.active_turn_id = None;
            st.active_turn_gen = None;
            st.pending_permissions.clear();
            drop(st);
            let _ = self.events.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Closed,
            });
        })
    }
}
