//! `PiAgentSession` live RPC session and `AgentSession` implementation.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, Notify, broadcast};
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::extensions::*;
use super::provider::*;
use super::stream_events::*;
use crate::agents::{
    AgentPersistenceHandle, AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession,
    AgentStatus, AgentStreamEvent, BoxFuture, LaunchWrap, OutOfBandCommandResult, PermissionOption,
    PermissionResponse, RewindResult, RewindScope, SteerOptions, SteerResult, ToolCallDetail,
};
use crate::providers::jsonl_rpc::{JsonlRpcEvent, JsonlRpcProcess};

#[derive(Debug, Clone)]
pub(super) struct PendingUiRequest {
    pub(super) method: String,
    pub(super) is_question: bool,
    pub(super) options: Vec<PermissionOption>,
}

pub(super) struct ActivePiTool {
    pub(super) name: String,
    pub(super) title: String,
    pub(super) args: Value,
    pub(super) detail: ToolCallDetail,
}

pub(super) struct PiSessionState {
    pub(super) status: AgentStatus,
    pub(super) active_turn_id: Option<String>,
    pub(super) active_turn_gen: Option<u64>,
    pub(super) model: Option<String>,
    pub(super) thinking: Option<String>,
    pub(super) session_file: Option<String>,
    pub(super) detected_mcp: PiMcpDetection,
    pub(super) model_image_caps: HashMap<String, bool>,
    pub(super) model_providers: HashMap<String, String>,
    pub(super) pending_ui: HashMap<String, PendingUiRequest>,
    pub(super) streaming_thinking: HashMap<u64, String>,
    pub(super) streaming_text: HashMap<u64, String>,
    pub(super) active_tools: HashMap<String, ActivePiTool>,
}

/// Live Pi agent session backed by [`JsonlRpcProcess`].
pub struct PiAgentSession {
    session_id: String,
    session_nonce: String,
    launch_wrap: Option<LaunchWrap>,
    proc: Arc<JsonlRpcProcess>,
    events: broadcast::Sender<AgentStreamEvent>,
    state: Arc<Mutex<PiSessionState>>,
    turn_seq: AtomicU64,
    turn_gen: AtomicU64,
    turn_abort_notify: Arc<Notify>,
    closed: AtomicBool,
    generated_extension: Option<PathBuf>,
    images_dir: PathBuf,
    event_pump: Mutex<Option<JoinHandle<()>>>,
    turn_lock: AsyncMutex<()>,
}

impl PiAgentSession {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        session_id: String,
        session_file: Option<String>,
        model: Option<String>,
        thinking: Option<String>,
        launch_wrap: Option<LaunchWrap>,
        proc: Arc<JsonlRpcProcess>,
        registry: PiExtensionRegistry,
        detected_mcp: PiMcpDetection,
        model_image_caps: HashMap<String, bool>,
        model_providers: HashMap<String, String>,
        generated_extension: Option<PathBuf>,
        images_dir: PathBuf,
    ) -> Self {
        let (events, _) = broadcast::channel(512);
        let state = Arc::new(Mutex::new(PiSessionState {
            status: AgentStatus::Idle,
            active_turn_id: None,
            active_turn_gen: None,
            model,
            thinking,
            session_file,
            detected_mcp,
            model_image_caps,
            model_providers,
            pending_ui: HashMap::new(),
            streaming_thinking: HashMap::new(),
            streaming_text: HashMap::new(),
            active_tools: HashMap::new(),
        }));

        let mut rx = proc.subscribe();
        let pump_events = events.clone();
        let pump_state = Arc::clone(&state);
        let pump_session_id = session_id.clone();

        let event_pump = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(JsonlRpcEvent::Message(msg)) => {
                        handle_pi_event(
                            &pump_session_id,
                            &registry,
                            &pump_state,
                            &pump_events,
                            &msg,
                        );
                    }
                    Ok(JsonlRpcEvent::Exited { .. }) | Err(broadcast::error::RecvError::Closed) => {
                        let mut guard = pump_state.lock().unwrap_or_else(|e| e.into_inner());
                        guard.status = AgentStatus::Closed;
                        guard.active_turn_id = None;
                        guard.active_turn_gen = None;
                        guard.pending_ui.clear();
                        drop(guard);
                        let _ = pump_events.send(AgentStreamEvent::StatusChanged {
                            status: AgentStatus::Closed,
                        });
                        break;
                    }
                    Ok(JsonlRpcEvent::ParseError { .. } | JsonlRpcEvent::LineTooLong { .. })
                    | Err(broadcast::error::RecvError::Lagged(_)) => {}
                }
            }
        });

        let session_nonce = Uuid::new_v4().simple().to_string()[..8].to_owned();
        Self {
            session_id,
            session_nonce,
            launch_wrap,
            proc,
            events,
            state,
            turn_seq: AtomicU64::new(1),
            turn_gen: AtomicU64::new(1),
            turn_abort_notify: Arc::new(Notify::new()),
            closed: AtomicBool::new(false),
            generated_extension,
            images_dir,
            event_pump: Mutex::new(Some(event_pump)),
            turn_lock: AsyncMutex::new(()),
        }
    }

    /// Returns the MCP integration detected via `get_commands` during session initialization.
    pub fn detected_mcp(&self) -> PiMcpDetection {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .detected_mcp
            .clone()
    }

    fn current_model_supports_images(&self) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .model
            .as_deref()
            .and_then(|m| guard.model_image_caps.get(m).copied())
            .unwrap_or(false)
    }
}

impl AgentSession for PiAgentSession {
    fn session_id(&self) -> &str {
        &self.session_id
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
            if self.closed.load(Ordering::SeqCst) || !self.proc.is_alive() {
                return Err(AgentProviderError::Other {
                    code: "pi_session_closed",
                    message: "Pi session is closed".to_owned(),
                });
            }

            let supports_images = self.current_model_supports_images();
            let prepared = prepare_pi_prompt(
                &prompt.text,
                &prompt.attachments,
                supports_images,
                &self.images_dir,
            )?;

            let turn_id = format!(
                "pi-turn-{}-{}",
                self.session_nonce,
                self.turn_seq.fetch_add(1, Ordering::Relaxed)
            );
            let my_gen = self.turn_gen.fetch_add(1, Ordering::SeqCst) + 1;
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.status = AgentStatus::Running;
                st.active_turn_id = Some(turn_id.clone());
                st.active_turn_gen = Some(my_gen);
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
                identity: Some(format!("pi-user:{turn_id}")),
            });

            let mut rx = self.proc.subscribe();
            let mut payload = json!({
                "type": "prompt",
                "message": prepared.message,
            });
            if !prepared.images.is_empty() {
                payload["images"] = Value::Array(prepared.images);
            }
            if let Some(cid) = prompt.client_message_id {
                payload["clientMessageId"] = Value::String(cid);
            }

            // Long-turn send MUST have NO timeout!
            self.proc
                .send_unbounded(payload)
                .await
                .map_err(map_rpc_error)?;

            let mut interrupted = false;
            let error;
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
                                        // Stale agent_end from an already-aborted turn generation.
                                        continue;
                                    }
                                    let (msg_interrupted, msg_error) = extract_pi_agent_end_outcome(&msg);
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
                                    break;
                                }
                            }
                            Ok(JsonlRpcEvent::Exited { stderr_tail, .. }) => {
                                error = Some(if stderr_tail_nonempty(&stderr_tail) {
                                    format!("Pi process exited: {stderr_tail}")
                                } else {
                                    "Pi process exited during turn".to_owned()
                                });
                                break;
                            }
                            Err(broadcast::error::RecvError::Closed) => {
                                error = Some("Pi process exited during turn".to_owned());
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
                .proc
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
            let mut retracted = Vec::new();
            // Contract: ALWAYS send `clear_queue` strictly BEFORE `abort`.
            if let Ok(resp) = self.proc.request(json!({ "type": "clear_queue" })).await {
                let data = resp.get("data").unwrap_or(&resp);
                for key in ["cleared", "steering", "retracted"] {
                    if let Some(arr) = data.get(key).and_then(Value::as_array) {
                        for item in arr {
                            if let Some(s) = item.as_str() {
                                retracted.push(s.to_owned());
                            } else if let Some(s) = item.get("text").and_then(Value::as_str) {
                                retracted.push(s.to_owned());
                            }
                        }
                    }
                }
            }
            let _ = self.proc.request(json!({ "type": "abort" })).await;
            self.turn_gen.fetch_add(1, Ordering::SeqCst);
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.status == AgentStatus::Running {
                    st.status = AgentStatus::Idle;
                }
                st.active_turn_id = None;
                st.active_turn_gen = None;
            }
            self.turn_abort_notify.notify_waiters();
            retracted
        })
    }

    fn respond_permission(
        &self,
        response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let pending = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_ui
                .remove(&response.permission_id)
                .ok_or_else(|| {
                    AgentProviderError::PermissionNotFound(response.permission_id.clone())
                })?;

            let wire = build_extension_ui_response(&response, &pending);
            self.proc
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
        _options: BTreeMap<String, Value>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async { Ok(()) })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let (split_provider, split_model_id) = match model.split_once('/') {
                Some((p, id)) if !p.is_empty() && !id.is_empty() => {
                    (Some(p.to_owned()), id.to_owned())
                }
                _ => (None, model.clone()),
            };
            let upstream_provider = split_provider.or_else(|| {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.model_providers.get(&model).cloned()
            });
            let mut req = json!({ "type": "set_model", "modelId": split_model_id });
            if let Some(p) = upstream_provider {
                req["provider"] = Value::String(p);
            }
            let resp = self.proc.request(req).await.map_err(map_rpc_error)?;
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.model = Some(model.clone());
            if let Some(supports) = resp
                .get("data")
                .and_then(|d| d.get("supportsImages").or_else(|| d.get("imageInput")))
                .and_then(Value::as_bool)
            {
                st.model_image_caps.insert(model, supports);
            }
            Ok(())
        })
    }

    fn set_mode(&self, _mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async { Ok(()) })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            if let Some(ref level) = thinking {
                self.proc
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

    fn rewind(
        &self,
        _target_seq: u64,
        _scope: RewindScope,
    ) -> BoxFuture<'_, Result<RewindResult, AgentProviderError>> {
        Box::pin(async {
            Ok(RewindResult::NotApplied {
                reason: "Pi RPC provider does not support rewind".to_owned(),
            })
        })
    }

    fn describe_persistence(&self) -> Option<AgentPersistenceHandle> {
        let mut metadata = BTreeMap::new();
        if let Some(ref file) = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session_file
        {
            metadata.insert("sessionFile".to_owned(), Value::String(file.clone()));
        }
        metadata.insert(
            "detectedMcp".to_owned(),
            serde_json::to_value(self.detected_mcp().mcp_kind).unwrap_or(Value::Null),
        );
        Some(AgentPersistenceHandle {
            provider: PI_PROVIDER_ID.to_owned(),
            session_id: self.session_id.clone(),
            is_session_id: true,
            metadata,
        })
    }

    fn can_stop_runtime(&self) -> bool {
        self.status() != AgentStatus::Running
    }

    fn events(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.events.subscribe()
    }

    fn launch_wrap(&self) -> Option<&LaunchWrap> {
        self.launch_wrap.as_ref()
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if self.closed.swap(true, Ordering::SeqCst) {
                return;
            }
            self.proc.shutdown().await;
            if let Some(handle) = self
                .event_pump
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                handle.abort();
            }
            if let Some(ref ext_path) = self.generated_extension {
                let _ = std::fs::remove_file(ext_path);
            }
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.status = AgentStatus::Closed;
            st.active_turn_id = None;
            st.pending_ui.clear();
            drop(st);
            let _ = self.events.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Closed,
            });
        })
    }
}
