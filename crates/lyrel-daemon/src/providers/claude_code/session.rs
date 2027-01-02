//! `ClaudeCodeSession` live stdio control session and `AgentSession` implementation.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{Mutex as AsyncMutex, Notify, broadcast, oneshot};
use uuid::Uuid;

use super::provider::*;
use super::stream_events::*;
use crate::agents::{
    AgentPersistenceHandle, AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession,
    AgentSessionConfig, AgentStatus, AgentStreamEvent, BoxFuture, LaunchWrap, PermissionResponse,
    RewindResult, RewindScope, SteerOptions, SteerResult,
};

pub(super) struct TurnWaiter {
    pub(super) tx: oneshot::Sender<AgentRunResult>,
}

pub(super) struct ClaudeSessionState {
    pub(super) status: AgentStatus,
    pub(super) session_id: String,
    pub(super) active_turn_id: Option<String>,
    /// Strictly true only between `system/init` and `result`.
    pub(super) in_main_turn: bool,
    /// Active background tasks / subagents tracked via `command_lifecycle`.
    pub(super) active_background_tasks: BTreeSet<String>,
    /// Queued unread **Steer** texts retracted before interrupting.
    pub(super) unread_steers: VecDeque<String>,
    /// Live-applied options (`fast_mode`, `ultracode`, etc.).
    pub(super) options: BTreeMap<String, Value>,
    pub(super) pending_permissions: HashMap<String, String>,
    pub(super) pending_controls: HashMap<String, oneshot::Sender<Result<Value, String>>>,
    pub(super) turn_waiter: Option<TurnWaiter>,
    pub(super) ai_title: Option<String>,
    pub(super) last_command_lifecycle: Option<String>,
}

/// Live pure-Rust session driving `claude` CLI over `stream-json` stdio.
pub struct ClaudeCodeSession {
    agent_id: String,
    stdin: Arc<AsyncMutex<Option<ChildStdin>>>,
    child: Arc<AsyncMutex<Option<Child>>>,
    state: Arc<Mutex<ClaudeSessionState>>,
    events_tx: broadcast::Sender<AgentStreamEvent>,
    launch_wrap: Option<LaunchWrap>,
    exit_wait: Duration,
    closed: AtomicBool,
    next_turn_seq: AtomicU64,
    session_nonce: String,
    closed_notify: Arc<Notify>,
    _reader_task: tokio::task::JoinHandle<()>,
}

impl ClaudeCodeSession {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn start(
        config: AgentSessionConfig,
        resume_handle: Option<AgentPersistenceHandle>,
        mcp_mode: ClaudeMcpInjectionMode,
        exit_wait: Duration,
        child: Child,
        stdin: ChildStdin,
        stdout: tokio::process::ChildStdout,
    ) -> Result<Arc<Self>, AgentProviderError> {
        let initial_sid = resume_handle
            .as_ref()
            .map(|h| h.session_id.clone())
            .unwrap_or_default();
        let (events_tx, _) = broadcast::channel(1_024);
        let state = Arc::new(Mutex::new(ClaudeSessionState {
            status: AgentStatus::Idle,
            session_id: initial_sid,
            active_turn_id: None,
            in_main_turn: false,
            active_background_tasks: BTreeSet::new(),
            unread_steers: VecDeque::new(),
            options: config.provider_options.clone(),
            pending_permissions: HashMap::new(),
            pending_controls: HashMap::new(),
            turn_waiter: None,
            ai_title: None,
            last_command_lifecycle: None,
        }));
        let stdin_arc = Arc::new(AsyncMutex::new(Some(stdin)));
        let child_arc = Arc::new(AsyncMutex::new(Some(child)));
        let closed_notify = Arc::new(Notify::new());

        let reader_state = Arc::clone(&state);
        let reader_tx = events_tx.clone();
        let reader_agent_id = config.agent_id.clone();
        let reader_closed = Arc::clone(&closed_notify);
        let reader_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                handle_claude_stdout_message(&reader_agent_id, &reader_state, &reader_tx, val);
            }
            // EOF: settle any pending waiters cleanly.
            let (waiter, controls) = {
                let mut st = reader_state.lock().unwrap_or_else(|e| e.into_inner());
                st.in_main_turn = false;
                st.active_turn_id = None;
                st.status = AgentStatus::Closed;
                let w = st.turn_waiter.take();
                let c: Vec<_> = st.pending_controls.drain().map(|(_, tx)| tx).collect();
                (w, c)
            };
            for tx in controls {
                let _ = tx.send(Err("claude process exited".to_owned()));
            }
            if let Some(w) = waiter {
                let _ = w.tx.send(AgentRunResult {
                    turn_id: String::new(),
                    status: AgentStatus::Closed,
                    interrupted: false,
                    retracted_steer_texts: Vec::new(),
                    error: Some("claude process exited".to_owned()),
                });
            }
            let _ = reader_tx.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Closed,
            });
            reader_closed.notify_waiters();
        });

        let session = Arc::new(Self {
            agent_id: config.agent_id.clone(),
            stdin: stdin_arc,
            child: child_arc,
            state,
            events_tx,
            launch_wrap: config.launch_wrap.clone(),
            exit_wait,
            closed: AtomicBool::new(false),
            next_turn_seq: AtomicU64::new(1),
            session_nonce: Uuid::new_v4().simple().to_string()[..8].to_owned(),
            closed_notify,
            _reader_task: reader_task,
        });

        // Send stdin control initialize (with MCP servers when supported by CLI version).
        let mut init_req = json!({ "subtype": "initialize" });
        if mcp_mode == ClaudeMcpInjectionMode::ControlInitialize
            && let Some(ref endpoint) = config.mcp_endpoint
        {
            init_req["mcpServers"] = build_claude_mcp_servers_value(endpoint);
        }
        let _ = session
            .send_control_request(init_req, Duration::from_secs(10))
            .await;

        Ok(session)
    }

    /// Returns the latest auto-generated `ai-title`, if emitted.
    pub fn ai_title(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ai_title
            .clone()
    }

    /// Returns currently tracked live options (`fast_mode`, `ultracode`, etc.).
    pub fn live_options(&self) -> BTreeMap<String, Value> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .options
            .clone()
    }

    async fn write_json_line(&self, value: &Value) -> Result<(), AgentProviderError> {
        let mut guard = self.stdin.lock().await;
        let Some(writer) = guard.as_mut() else {
            return Err(AgentProviderError::Other {
                code: "claude_stdin_closed",
                message: "claude session stdin is closed".to_owned(),
            });
        };
        let encoded = format!("{value}\n");
        writer
            .write_all(encoded.as_bytes())
            .await
            .map_err(|e| AgentProviderError::Other {
                code: "claude_write_failed",
                message: e.to_string(),
            })?;
        writer.flush().await.map_err(|e| AgentProviderError::Other {
            code: "claude_flush_failed",
            message: e.to_string(),
        })
    }

    async fn send_control_request(
        &self,
        request: Value,
        timeout: Duration,
    ) -> Result<Value, AgentProviderError> {
        let request_id = format!("ctrl-{}", Uuid::new_v4().simple());
        let (tx, rx) = oneshot::channel();
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_controls
            .insert(request_id.clone(), tx);
        let frame = json!({
            "type": "control_request",
            "request_id": request_id,
            "request": request,
        });
        if let Err(err) = self.write_json_line(&frame).await {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_controls
                .remove(&request_id);
            return Err(err);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(val))) => Ok(val),
            Ok(Ok(Err(msg))) => Err(AgentProviderError::Other {
                code: "claude_control_error",
                message: msg,
            }),
            Ok(Err(_)) => Err(AgentProviderError::Other {
                code: "claude_control_closed",
                message: "claude control response channel dropped".to_owned(),
            }),
            Err(_) => {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_controls
                    .remove(&request_id);
                Err(AgentProviderError::Other {
                    code: "claude_control_timeout",
                    message: format!(
                        "claude control request timed out after {}ms",
                        timeout.as_millis()
                    ),
                })
            }
        }
    }
}

impl AgentSession for ClaudeCodeSession {
    fn session_id(&self) -> &str {
        &self.agent_id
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

    fn try_handle_out_of_band(
        &self,
        _text: &str,
    ) -> BoxFuture<'_, Option<crate::agents::OutOfBandCommandResult>> {
        Box::pin(async move { None })
    }

    fn send_prompt(
        &self,
        prompt: AgentPromptInput,
    ) -> BoxFuture<'_, Result<AgentRunResult, AgentProviderError>> {
        Box::pin(async move {
            let turn_seq = self.next_turn_seq.fetch_add(1, Ordering::Relaxed);
            let pending_turn_id = format!("turn-{}-{turn_seq}", self.session_nonce);
            let (tx, rx) = oneshot::channel();
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.active_turn_id = Some(pending_turn_id.clone());
                st.status = AgentStatus::Running;
                st.turn_waiter = Some(TurnWaiter { tx });
            }
            let frame = json!({
                "type": "user",
                "message": {
                    "role": "user",
                    "content": prompt.text,
                },
                "session_id": self.state.lock().unwrap_or_else(|e| e.into_inner()).session_id,
            });
            if let Err(err) = self.write_json_line(&frame).await {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.turn_waiter = None;
                st.status = AgentStatus::Error;
                return Err(err);
            }
            rx.await.map_err(|_| AgentProviderError::Other {
                code: "claude_turn_channel_closed",
                message: "claude turn completion channel closed".to_owned(),
            })
        })
    }

    fn steer_active_turn(
        &self,
        prompt: AgentPromptInput,
        _options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult> {
        Box::pin(async move {
            let (in_main_turn, turn_id, sid) = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.in_main_turn {
                    return SteerResult::Unavailable {
                        reason: "Claude Code is not currently inside a main turn".to_owned(),
                    };
                }
                st.unread_steers.push_back(prompt.text.clone());
                (
                    st.in_main_turn,
                    st.active_turn_id.clone().unwrap_or_default(),
                    st.session_id.clone(),
                )
            };
            if !in_main_turn {
                return SteerResult::Unavailable {
                    reason: "No active main turn".to_owned(),
                };
            }
            let frame = json!({
                "type": "user",
                "message": { "role": "user", "content": prompt.text },
                "session_id": sid,
                "steer": true,
            });
            match self.write_json_line(&frame).await {
                Ok(()) => SteerResult::Accepted {
                    turn_id,
                    denied_blocking_permission: false,
                },
                Err(err) => {
                    self.state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .unread_steers
                        .pop_back();
                    SteerResult::Failed {
                        reason: err.to_string(),
                    }
                }
            }
        })
    }

    fn interrupt(&self) -> BoxFuture<'_, Vec<String>> {
        Box::pin(async move {
            // 1. Retract queued unread Steer texts BEFORE sending interrupt.
            let (retracted, should_send_interrupt) = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let retracted: Vec<String> = st.unread_steers.drain(..).collect();
                // 2. Allow interrupt ONLY during main turn (`system/init` ↔ `result`).
                (retracted, st.in_main_turn)
            };
            if should_send_interrupt {
                let _ = self
                    .send_control_request(json!({ "subtype": "interrupt" }), Duration::from_secs(5))
                    .await;
            }
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.status == AgentStatus::Running {
                    st.status = AgentStatus::Idle;
                }
            }
            retracted
        })
    }

    fn respond_permission(
        &self,
        response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let control_req_id = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_permissions
                .remove(&response.permission_id)
                .ok_or_else(|| {
                    AgentProviderError::PermissionNotFound(response.permission_id.clone())
                })?;

            let allow = !response.cancelled
                && (response
                    .option_id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("allow"))
                    || !response.answers.is_empty());
            let mut inner = if allow {
                json!({ "behavior": "allow" })
            } else {
                json!({
                    "behavior": "deny",
                    "message": response.message.clone().unwrap_or_else(|| "Denied by user".to_owned()),
                })
            };
            if !response.answers.is_empty() {
                let mut map = serde_json::Map::new();
                for ans in &response.answers {
                    if !ans.skipped {
                        if let Some(ref v) = ans.value {
                            map.insert(ans.id.clone(), Value::String(v.clone()));
                        } else if !ans.values.is_empty() {
                            map.insert(ans.id.clone(), json!(ans.values));
                        }
                    }
                }
                inner["updatedInput"] = json!({ "answers": map });
            }
            let frame = json!({
                "type": "control_response",
                "response": {
                    "subtype": "success",
                    "request_id": control_req_id,
                    "response": inner,
                }
            });
            self.write_json_line(&frame).await?;
            let _ = self.events_tx.send(AgentStreamEvent::PermissionResolved {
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
            let mut live_patch = serde_json::Map::new();
            for (k, v) in &options {
                if matches!(k.as_str(), "fast_mode" | "ultracode") {
                    live_patch.insert(k.clone(), v.clone());
                } else {
                    return Err(AgentProviderError::Other {
                        code: "option_not_live_applicable",
                        message: format!(
                            "Claude Code option '{k}' does not support live apply (only fast_mode and ultracode)"
                        ),
                    });
                }
            }
            if !live_patch.is_empty() {
                self.send_control_request(
                    json!({
                        "subtype": "apply_options",
                        "options": Value::Object(live_patch.clone()),
                    }),
                    Duration::from_secs(5),
                )
                .await?;
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                for (k, v) in live_patch {
                    st.options.insert(k, v);
                }
            }
            Ok(())
        })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.send_control_request(
                json!({ "subtype": "set_model", "model": model }),
                Duration::from_secs(5),
            )
            .await?;
            Ok(())
        })
    }

    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.send_control_request(
                json!({ "subtype": "set_permission_mode", "mode": mode }),
                Duration::from_secs(5),
            )
            .await?;
            Ok(())
        })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.send_control_request(
                json!({ "subtype": "set_thinking", "thinking": thinking }),
                Duration::from_secs(5),
            )
            .await?;
            Ok(())
        })
    }

    fn rewind(
        &self,
        _target_seq: u64,
        _scope: RewindScope,
    ) -> BoxFuture<'_, Result<RewindResult, AgentProviderError>> {
        Box::pin(async move {
            Ok(RewindResult::NotApplied {
                reason: "Claude Code stream-json adapter does not support native rewind".to_owned(),
            })
        })
    }

    fn describe_persistence(&self) -> Option<AgentPersistenceHandle> {
        let sid = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session_id
            .clone();
        if sid.is_empty() {
            return None;
        }
        Some(AgentPersistenceHandle {
            provider: CLAUDE_PROVIDER_ID.to_owned(),
            session_id: sid,
            is_session_id: true,
            metadata: BTreeMap::new(),
        })
    }

    fn can_stop_runtime(&self) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        !st.in_main_turn
            && st.status != AgentStatus::Running
            && st.active_background_tasks.is_empty()
            && st.pending_permissions.is_empty()
            && st.unread_steers.is_empty()
    }

    fn events(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.events_tx.subscribe()
    }

    fn launch_wrap(&self) -> Option<&LaunchWrap> {
        self.launch_wrap.as_ref()
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if self.closed.swap(true, Ordering::AcqRel) {
                return;
            }
            // Close stdin first for graceful exit without SIGKILL.
            let _ = self.stdin.lock().await.take();
            if let Some(child) = self.child.lock().await.take() {
                let _ = wait_clean_exit_no_kill(child, self.exit_wait).await;
            }
            self.closed_notify.notify_waiters();
        })
    }
}

// ── ~/.claude/projects/ JSONL 1 MiB Chunked Importer ────────────────────────
