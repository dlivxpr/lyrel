//! `CodexSession` live app-server session and `AgentSession` implementation.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{Mutex as AsyncMutex, broadcast, oneshot};

use super::provider::*;
use super::stream_events::*;
use crate::agents::{
    AgentPersistenceHandle, AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession,
    AgentSessionConfig, AgentStatus, AgentStreamEvent, BoxFuture, LaunchWrap,
    OutOfBandCommandResult, PermissionResponse, RewindResult, RewindScope, SteerOptions,
    SteerResult,
};
use crate::managed_processes::ManagedProcessLedger;

pub(super) struct TurnWaiter {
    pub(super) tx: oneshot::Sender<AgentRunResult>,
}

pub(super) struct CodexSessionState {
    pub(super) status: AgentStatus,
    pub(super) thread_id: String,
    /// Strictly `false` until the first turn begins (or when resumed from an existing thread).
    pub(super) has_started_turn: bool,
    pub(super) active_turn_id: Option<String>,
    /// Tracks an active open `contextCompaction` item ID so `interrupt()` closes it cleanly.
    pub(super) dangling_compaction_item_id: Option<String>,
    pub(super) options: BTreeMap<String, Value>,
    pub(super) model: Option<String>,
    pub(super) mode: Option<String>,
    pub(super) thinking: Option<String>,
    pub(super) pending_requests:
        HashMap<String, oneshot::Sender<Result<Value, AgentProviderError>>>,
    pub(super) pending_permissions: HashMap<String, (Value, String)>,
    pub(super) turn_waiter: Option<TurnWaiter>,
    pub(super) turn_history_ids: Vec<String>,
}

/// Live pure-Rust session driving `codex app-server` over line-delimited JSON-RPC stdio.
pub struct CodexSession {
    agent_id: String,
    stdin: Arc<AsyncMutex<Option<ChildStdin>>>,
    child: Arc<AsyncMutex<Option<Child>>>,
    ledger: Arc<ManagedProcessLedger>,
    ledger_id: Mutex<Option<String>>,
    state: Arc<Mutex<CodexSessionState>>,
    events_tx: broadcast::Sender<AgentStreamEvent>,
    launch_wrap: Option<LaunchWrap>,
    graceful_timeout: Duration,
    force_timeout: Duration,
    request_timeout: Duration,
    next_rpc_id: AtomicU64,
    closed: AtomicBool,
    _reader_task: tokio::task::JoinHandle<()>,
}

impl CodexSession {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn start_raw(
        config: AgentSessionConfig,
        child: Child,
        stdin: ChildStdin,
        mut stdout: ChildStdout,
        ledger: Arc<ManagedProcessLedger>,
        ledger_id: Option<String>,
        max_line_bytes: usize,
        graceful_timeout: Duration,
        force_timeout: Duration,
        request_timeout: Duration,
    ) -> Result<Arc<Self>, AgentProviderError> {
        let (events_tx, _) = broadcast::channel(1_024);
        let state = Arc::new(Mutex::new(CodexSessionState {
            status: AgentStatus::Idle,
            thread_id: String::new(),
            has_started_turn: false,
            active_turn_id: None,
            dangling_compaction_item_id: None,
            options: config.provider_options.clone(),
            model: config.model.clone(),
            mode: config.mode.clone(),
            thinking: config.thinking.clone(),
            pending_requests: HashMap::new(),
            pending_permissions: HashMap::new(),
            turn_waiter: None,
            turn_history_ids: Vec::new(),
        }));
        let stdin_arc = Arc::new(AsyncMutex::new(Some(stdin)));
        let child_arc = Arc::new(AsyncMutex::new(Some(child)));

        let reader_state = Arc::clone(&state);
        let reader_tx = events_tx.clone();
        let reader_agent_id = config.agent_id.clone();
        let reader_task = tokio::spawn(async move {
            let mut pending = Vec::new();
            loop {
                match read_bounded_line(&mut stdout, &mut pending, max_line_bytes).await {
                    Ok(BoundedLineRead::Line(bytes)) => {
                        let line = String::from_utf8_lossy(&bytes);
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                            continue;
                        };
                        handle_codex_message(&reader_agent_id, &reader_state, &reader_tx, val);
                    }
                    Ok(BoundedLineRead::TooLarge { head, total_bytes }) => {
                        // Single-request fault isolation: fail ONLY the matching pending request
                        // and keep reading subsequent lines normally!
                        if let Some(id_key) = extract_json_rpc_id_from_prefix(&head) {
                            let waiter = reader_state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .pending_requests
                                .remove(&id_key);
                            if let Some(tx) = waiter {
                                let _ = tx.send(Err(AgentProviderError::Other {
                                    code: "line_too_large",
                                    message: format!(
                                        "Codex JSON-RPC line ({total_bytes} bytes) exceeded cap ({max_line_bytes} bytes)"
                                    ),
                                }));
                            }
                        }
                    }
                    Ok(BoundedLineRead::Eof) | Err(_) => break,
                }
            }
            // EOF: settle pending waiters cleanly.
            let (waiter, reqs) = {
                let mut st = reader_state.lock().unwrap_or_else(|e| e.into_inner());
                st.status = AgentStatus::Closed;
                st.active_turn_id = None;
                let w = st.turn_waiter.take();
                let r: Vec<_> = st.pending_requests.drain().map(|(_, tx)| tx).collect();
                (w, r)
            };
            for tx in reqs {
                let _ = tx.send(Err(AgentProviderError::Other {
                    code: "codex_process_exited",
                    message: "codex app-server exited before replying".to_owned(),
                }));
            }
            if let Some(w) = waiter {
                let _ = w.tx.send(AgentRunResult {
                    turn_id: String::new(),
                    status: AgentStatus::Closed,
                    interrupted: false,
                    retracted_steer_texts: Vec::new(),
                    error: Some("codex app-server exited".to_owned()),
                });
            }
            let _ = reader_tx.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Closed,
            });
        });

        let session = Arc::new(Self {
            agent_id: config.agent_id.clone(),
            stdin: stdin_arc,
            child: child_arc,
            ledger,
            ledger_id: Mutex::new(ledger_id),
            state,
            events_tx,
            launch_wrap: config.launch_wrap.clone(),
            graceful_timeout,
            force_timeout,
            request_timeout,
            next_rpc_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            _reader_task: reader_task,
        });

        // JSON-RPC handshake: initialize -> initialized. Clean up child + ledger on failure.
        let handshake = async {
            session
                .request(
                    "initialize",
                    json!({
                        "clientInfo": {
                            "name": "lyrel",
                            "version": env!("CARGO_PKG_VERSION"),
                        },
                        "capabilities": {
                            "experimentalApi": true,
                        }
                    }),
                )
                .await?;
            session.notify("initialized", json!({})).await?;
            Ok::<(), AgentProviderError>(())
        }
        .await;
        if let Err(err) = handshake {
            session.close().await;
            return Err(err);
        }

        Ok(session)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn start(
        config: AgentSessionConfig,
        resume_handle: Option<AgentPersistenceHandle>,
        child: Child,
        stdin: ChildStdin,
        stdout: ChildStdout,
        ledger: Arc<ManagedProcessLedger>,
        ledger_id: Option<String>,
        max_line_bytes: usize,
        graceful_timeout: Duration,
        force_timeout: Duration,
        request_timeout: Duration,
    ) -> Result<Arc<Self>, AgentProviderError> {
        let cwd = config.cwd.clone();
        let model = config.model.clone();
        let mode = config.mode.clone();
        let session = Self::start_raw(
            config,
            child,
            stdin,
            stdout,
            ledger,
            ledger_id,
            max_line_bytes,
            graceful_timeout,
            force_timeout,
            request_timeout,
        )
        .await?;

        let thread_init = async {
            if let Some(handle) = resume_handle {
                let resp = session
                    .request(
                        "thread/resume",
                        json!({
                            "threadId": handle.session_id,
                            "cwd": cwd,
                        }),
                    )
                    .await?;
                let tid = resp
                    .pointer("/thread/id")
                    .or_else(|| resp.get("threadId"))
                    .and_then(Value::as_str)
                    .unwrap_or(&handle.session_id)
                    .to_owned();
                let mut st = session.state.lock().unwrap_or_else(|e| e.into_inner());
                st.thread_id = tid;
                // Resumed thread already has persisted history.
                st.has_started_turn = true;
            } else {
                let mut params = json!({ "cwd": cwd });
                if let Some(m) = model {
                    params["model"] = Value::String(m);
                }
                if let Some(md) = mode {
                    params["approvalPolicy"] = Value::String(md);
                }
                let resp = session.request("thread/start", params).await?;
                let tid = resp
                    .pointer("/thread/id")
                    .or_else(|| resp.get("threadId"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let mut st = session.state.lock().unwrap_or_else(|e| e.into_inner());
                st.thread_id = tid;
                // CRITICAL: `describe_persistence()` MUST return `None` before the first turn!
                st.has_started_turn = false;
            }
            Ok::<(), AgentProviderError>(())
        }
        .await;
        if let Err(err) = thread_init {
            session.close().await;
            return Err(err);
        }
        Ok(session)
    }

    /// Returns the current Codex thread ID.
    pub fn thread_id(&self) -> String {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .thread_id
            .clone()
    }

    /// Returns the managed process ledger record ID for this `app-server` process, if any.
    pub fn ledger_record_id(&self) -> Option<String> {
        self.ledger_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns currently tracked live options (`service_tier`, `plan_mode`, etc.).
    pub fn live_options(&self) -> BTreeMap<String, Value> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .options
            .clone()
    }

    /// Returns true if a `contextCompaction` item is currently open and uncompleted.
    pub fn has_dangling_compaction(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .dangling_compaction_item_id
            .is_some()
    }

    /// Sends a JSON-RPC request and awaits its response (used by tests and internal methods).
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, AgentProviderError> {
        let id = self.next_rpc_id.fetch_add(1, Ordering::Relaxed);
        let id_key = id.to_string();
        let (tx, rx) = oneshot::channel();
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_requests
            .insert(id_key.clone(), tx);
        let frame = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(err) = self.write_json_line(&frame).await {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_requests
                .remove(&id_key);
            return Err(err);
        }
        match tokio::time::timeout(self.request_timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(AgentProviderError::Other {
                code: "codex_rpc_dropped",
                message: format!("codex response channel dropped for '{method}'"),
            }),
            Err(_) => {
                self.state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pending_requests
                    .remove(&id_key);
                Err(AgentProviderError::Other {
                    code: "codex_rpc_timeout",
                    message: format!(
                        "codex request '{method}' timed out after {}ms",
                        self.request_timeout.as_millis()
                    ),
                })
            }
        }
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), AgentProviderError> {
        let frame = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.write_json_line(&frame).await
    }

    async fn write_json_line(&self, frame: &Value) -> Result<(), AgentProviderError> {
        let mut guard = self.stdin.lock().await;
        let Some(writer) = guard.as_mut() else {
            return Err(AgentProviderError::Other {
                code: "codex_stdin_closed",
                message: "codex app-server stdin is closed".to_owned(),
            });
        };
        let encoded = format!("{frame}\n");
        writer
            .write_all(encoded.as_bytes())
            .await
            .map_err(|e| AgentProviderError::Other {
                code: "codex_write_failed",
                message: e.to_string(),
            })?;
        writer.flush().await.map_err(|e| AgentProviderError::Other {
            code: "codex_flush_failed",
            message: e.to_string(),
        })
    }
}

impl AgentSession for CodexSession {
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

    fn try_handle_out_of_band(&self, _text: &str) -> BoxFuture<'_, Option<OutOfBandCommandResult>> {
        Box::pin(async move { None })
    }

    fn send_prompt(
        &self,
        prompt: AgentPromptInput,
    ) -> BoxFuture<'_, Result<AgentRunResult, AgentProviderError>> {
        Box::pin(async move {
            let (thread_id, model, thinking, rx) = {
                let (tx, rx) = oneshot::channel();
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.has_started_turn = true;
                st.status = AgentStatus::Running;
                st.turn_waiter = Some(TurnWaiter { tx });
                (
                    st.thread_id.clone(),
                    st.model.clone(),
                    st.thinking.clone(),
                    rx,
                )
            };
            let mut params = json!({
                "threadId": thread_id,
                "input": [{ "type": "text", "text": prompt.text }],
            });
            if let Some(m) = model {
                params["model"] = Value::String(m);
            }
            if let Some(t) = thinking {
                params["effort"] = Value::String(t);
            }
            match self.request("turn/start", params).await {
                Ok(resp) => {
                    if let Some(tid) = resp
                        .pointer("/turn/id")
                        .or_else(|| resp.get("turnId"))
                        .and_then(Value::as_str)
                    {
                        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        st.active_turn_id = Some(tid.to_owned());
                        if !st.turn_history_ids.contains(&tid.to_owned()) {
                            st.turn_history_ids.push(tid.to_owned());
                        }
                    }
                }
                Err(err) => {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.turn_waiter = None;
                    st.status = AgentStatus::Error;
                    return Err(err);
                }
            }
            rx.await.map_err(|_| AgentProviderError::Other {
                code: "codex_turn_channel_closed",
                message: "codex turn completion channel closed".to_owned(),
            })
        })
    }

    fn steer_active_turn(
        &self,
        prompt: AgentPromptInput,
        options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult> {
        Box::pin(async move {
            let (thread_id, expected_turn_id) = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let expected = options
                    .expected_turn_id
                    .or_else(|| st.active_turn_id.clone());
                (st.thread_id.clone(), expected)
            };
            let Some(expected_turn_id) = expected_turn_id else {
                return SteerResult::Unavailable {
                    reason: "No active turn ID available for Codex turn/steer".to_owned(),
                };
            };
            let params = json!({
                "threadId": thread_id,
                "expectedTurnId": expected_turn_id,
                "input": [{ "type": "text", "text": prompt.text }],
            });
            match self.request("turn/steer", params).await {
                Ok(_) => SteerResult::Accepted {
                    turn_id: expected_turn_id,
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
            let (thread_id, turn_id, dangling_compaction) = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                (
                    st.thread_id.clone(),
                    st.active_turn_id.clone(),
                    st.dangling_compaction_item_id.take(),
                )
            };
            // Actively close any dangling `contextCompaction` item on interrupt.
            if let Some(item_id) = dangling_compaction {
                let _ = self.events_tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "context_compaction",
                        "itemId": item_id,
                        "status": "cancelled",
                    }),
                    turn_id: turn_id.clone(),
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(item_id),
                });
            }
            if !thread_id.is_empty()
                && let Some(tid) = turn_id
            {
                let _ = self
                    .request(
                        "turn/interrupt",
                        json!({ "threadId": thread_id, "turnId": tid }),
                    )
                    .await;
            }
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.status == AgentStatus::Running {
                    st.status = AgentStatus::Idle;
                }
            }
            Vec::new()
        })
    }

    fn respond_permission(
        &self,
        response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let (rpc_id, method) = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_permissions
                .remove(&response.permission_id)
                .ok_or_else(|| {
                    AgentProviderError::PermissionNotFound(response.permission_id.clone())
                })?;

            let result = if method == "item/tool/requestUserInput" {
                let mut answers = serde_json::Map::new();
                for ans in &response.answers {
                    if !ans.skipped {
                        let vals = if !ans.values.is_empty() {
                            ans.values.clone()
                        } else if let Some(ref v) = ans.value {
                            vec![v.clone()]
                        } else {
                            Vec::new()
                        };
                        answers.insert(ans.id.clone(), json!({ "answers": vals }));
                    }
                }
                json!({ "answers": answers })
            } else {
                let decision = if response.cancelled {
                    "decline"
                } else {
                    response.option_id.as_deref().unwrap_or("decline")
                };
                json!({ "decision": decision })
            };
            let frame = json!({
                "jsonrpc": "2.0",
                "id": rpc_id,
                "result": result,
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
            // ONLY `service_tier` and `plan_mode` support live apply on Codex.
            let mut patch = serde_json::Map::new();
            for (k, v) in &options {
                if matches!(k.as_str(), "service_tier" | "plan_mode") {
                    patch.insert(k.clone(), v.clone());
                } else {
                    return Err(AgentProviderError::Other {
                        code: "option_not_live_applicable",
                        message: format!(
                            "Codex option '{k}' does not support live apply (only service_tier and plan_mode)"
                        ),
                    });
                }
            }
            if !patch.is_empty() {
                let thread_id = self.thread_id();
                self.request(
                    "thread/updateConfig",
                    json!({
                        "threadId": thread_id,
                        "options": Value::Object(patch.clone()),
                    }),
                )
                .await?;
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                for (k, v) in patch {
                    st.options.insert(k, v);
                }
            }
            Ok(())
        })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).model = Some(model);
            Ok(())
        })
    }

    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).mode = Some(mode);
            Ok(())
        })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .thinking = thinking;
            Ok(())
        })
    }

    fn rewind(
        &self,
        target_seq: u64,
        scope: RewindScope,
    ) -> BoxFuture<'_, Result<RewindResult, AgentProviderError>> {
        Box::pin(async move {
            // Adapt to Codex `0.156.0` removing `thread/rollback`: use `thread/fork`.
            let (thread_id, target_turn_id) = {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let tid = target_seq
                    .checked_sub(1)
                    .and_then(|idx| st.turn_history_ids.get(idx as usize).cloned());
                (st.thread_id.clone(), tid)
            };
            if thread_id.is_empty() {
                return Ok(RewindResult::NotApplied {
                    reason: "No Codex thread active yet".to_owned(),
                });
            }
            let mut params = json!({
                "threadId": thread_id,
                "targetSeq": target_seq,
            });
            if let Some(turn_id) = target_turn_id {
                params["turnId"] = Value::String(turn_id);
            }
            match self.request("thread/fork", params).await {
                Ok(resp) => {
                    if let Some(new_tid) = resp
                        .pointer("/thread/id")
                        .or_else(|| resp.get("threadId"))
                        .and_then(Value::as_str)
                    {
                        self.state
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .thread_id = new_tid.to_owned();
                    }
                    Ok(RewindResult::AtTarget { target_seq, scope })
                }
                Err(err) => Ok(RewindResult::NotApplied {
                    reason: err.to_string(),
                }),
            }
        })
    }

    fn describe_persistence(&self) -> Option<AgentPersistenceHandle> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // CRITICAL: Must return `None` before the first turn starts/completes.
        if !st.has_started_turn || st.thread_id.is_empty() {
            return None;
        }
        Some(AgentPersistenceHandle {
            provider: CODEX_PROVIDER_ID.to_owned(),
            session_id: st.thread_id.clone(),
            is_session_id: true,
            metadata: BTreeMap::new(),
        })
    }

    fn can_stop_runtime(&self) -> bool {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.status != AgentStatus::Running
            && st.active_turn_id.is_none()
            && st.dangling_compaction_item_id.is_none()
            && st.pending_permissions.is_empty()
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
            // Close stdin first and wait up to `graceful_timeout` (2s).
            let _ = self.stdin.lock().await.take();
            if let Some(mut child) = self.child.lock().await.take() {
                match tokio::time::timeout(self.graceful_timeout, child.wait()).await {
                    Ok(Ok(_)) => {}
                    _ => {
                        // Escalate to force kill and wait up to `force_timeout` (1s).
                        let _ = child.start_kill();
                        let _ = tokio::time::timeout(self.force_timeout, child.wait()).await;
                    }
                }
            }
            if let Some(record_id) = self
                .ledger_id
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                let _ = self.ledger.remove(&record_id);
            }
        })
    }
}

// ── Rollout JSONL History Importer ──────────────────────────────────────────
