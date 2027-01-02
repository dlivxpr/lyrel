//! `AcpSession` live runtime state machine and `AgentSession` implementation.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::ndjson_transport::*;
use super::terminal_manager::*;
use super::vendor_quirks::*;
use super::vendor_specs::*;
use crate::agents::{
    AgentCapabilityFlags, AgentPersistenceHandle, AgentPromptInput, AgentProviderError,
    AgentRunResult, AgentSession, AgentSessionConfig, AgentSlashCommand, AgentStatus,
    AgentStreamEvent, BoxFuture, LaunchWrap, OutOfBandCommandResult, PermissionOptionKind,
    PermissionRequest, PermissionResponse, RewindResult, RewindScope, SteerOptions, SteerResult,
    TaskTrackItem,
};

pub(super) struct AcpSessionInner {
    pub(super) status: AgentStatus,
    pub(super) active_turn_id: Option<String>,
    pub(super) active_turn_cancel: Option<CancellationToken>,
    pub(super) current_model: Option<String>,
    pub(super) known_model_ids: Vec<String>,
    pub(super) current_mode: Option<String>,
    pub(super) current_thinking: Option<String>,
    pub(super) synthetic_full_access_active: bool,
    pub(super) config_options: Vec<AcpConfigOption>,
    pub(super) slash_commands: Vec<AgentSlashCommand>,
    pub(super) pending_permissions: HashMap<String, Value>,
    pub(super) running_deferred_tools: HashSet<String>,
    pub(super) assistant_buffer: String,
    pub(super) user_buffer: String,
    pub(super) reasoning_buffer: String,
    pub(super) current_message_id: Option<String>,
    pub(super) collecting_replay: bool,
    pub(super) replay_items: Vec<Value>,
    pub(super) closed: bool,
}

/// Live ACP session driving a single spawned ndjson stdio agent process.
pub struct AcpSession {
    spec: AcpProviderSpec,
    session_id: String,
    open_method: String,
    pub(super) config: AgentSessionConfig,
    capabilities: AgentCapabilityFlags,
    transport: Arc<NdjsonRpcTransport>,
    terminals: Arc<AcpTerminalManager>,
    inner: Arc<Mutex<AcpSessionInner>>,
    events_tx: broadcast::Sender<AgentStreamEvent>,
    running_tools_notify: Arc<Notify>,
    pump_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl AcpSession {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        spec: AcpProviderSpec,
        session_id: String,
        open_method: String,
        config: AgentSessionConfig,
        capabilities: AgentCapabilityFlags,
        transport: Arc<NdjsonRpcTransport>,
        initial_config_options: Vec<AcpConfigOption>,
        known_model_ids: Vec<String>,
        initial_model: Option<String>,
        initial_mode: Option<String>,
        buffered_replay: Vec<IncomingRpcMessage>,
        mut incoming_rx: mpsc::UnboundedReceiver<IncomingRpcMessage>,
    ) -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(1_024);
        let terminals = Arc::new(AcpTerminalManager::default());
        let synthetic_full_access_active = spec.synthetic_full_access_native_mode.is_some()
            && initial_mode.as_deref() == Some("full-access");
        let collecting_replay = !buffered_replay.is_empty();
        let inner = Arc::new(Mutex::new(AcpSessionInner {
            status: AgentStatus::Idle,
            active_turn_id: None,
            active_turn_cancel: None,
            current_model: initial_model,
            known_model_ids,
            current_mode: initial_mode,
            current_thinking: config.thinking.clone(),
            synthetic_full_access_active,
            config_options: initial_config_options,
            slash_commands: Vec::new(),
            pending_permissions: HashMap::new(),
            running_deferred_tools: HashSet::new(),
            assistant_buffer: String::new(),
            user_buffer: String::new(),
            reasoning_buffer: String::new(),
            current_message_id: None,
            collecting_replay,
            replay_items: Vec::new(),
            closed: false,
        }));

        let session = Arc::new(Self {
            spec,
            session_id,
            open_method,
            config,
            capabilities,
            transport,
            terminals,
            inner,
            events_tx,
            running_tools_notify: Arc::new(Notify::new()),
            pump_handle: Mutex::new(None),
        });

        for msg in buffered_replay {
            if let IncomingRpcMessage::Notification { method, params } = msg {
                session.handle_notification(&method, &params);
            }
        }
        {
            let mut guard = session.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.collecting_replay = false;
            guard.assistant_buffer.clear();
            guard.user_buffer.clear();
            guard.reasoning_buffer.clear();
            guard.current_message_id = None;
        }

        let weak_self = Arc::downgrade(&session);
        let handle = tokio::spawn(async move {
            while let Some(msg) = incoming_rx.recv().await {
                let Some(sess) = weak_self.upgrade() else {
                    break;
                };
                match msg {
                    IncomingRpcMessage::Notification { method, params } => {
                        sess.handle_notification(&method, &params);
                    }
                    IncomingRpcMessage::Request { id, method, params } => {
                        sess.handle_server_request(id, &method, params).await;
                    }
                    IncomingRpcMessage::LineOverflow { extracted_id } => {
                        sess.emit(AgentStreamEvent::TimelineItem {
                            item: json!({
                                "type": "error",
                                "code": "rpc_line_too_large",
                                "message": format!(
                                    "ACP stream line exceeded {} bytes (id={:?})",
                                    sess.spec.max_line_bytes, extracted_id
                                ),
                            }),
                            turn_id: sess.active_turn_id(),
                            turn_trigger: false,
                            client_message_id: None,
                            identity: None,
                        });
                    }
                    IncomingRpcMessage::Closed => {
                        let mut guard = sess.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if !guard.closed {
                            guard.status = AgentStatus::Closed;
                            guard.closed = true;
                            drop(guard);
                            sess.emit(AgentStreamEvent::StatusChanged {
                                status: AgentStatus::Closed,
                            });
                        }
                        break;
                    }
                }
            }
        });
        *session
            .pump_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(handle);
        session
    }

    /// Returns which ACP RPC opened this session (`"session/new"`, `"session/load"`, or `"session/resume"`).
    pub fn open_method(&self) -> &str {
        &self.open_method
    }

    /// Returns the OS PID of the backing child process, if still available.
    pub fn pid(&self) -> Option<u32> {
        self.transport.pid()
    }

    /// Returns the `ManagedProcessLedger` record ID registered for this session process.
    pub fn ledger_record_id(&self) -> Option<String> {
        self.transport.ledger_record_id()
    }

    /// Returns the currently known dynamic ACP config options.
    pub fn config_options(&self) -> Vec<AcpConfigOption> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config_options
            .clone()
    }

    /// Returns the currently known slash commands (including vendor notifications like Kiro).
    pub fn slash_commands(&self) -> Vec<AgentSlashCommand> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .slash_commands
            .clone()
    }

    /// Returns the currently selected model ID.
    pub fn current_model(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .current_model
            .clone()
    }

    /// Returns the currently selected mode ID (preserving full URI mode IDs verbatim).
    pub fn current_mode(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .current_mode
            .clone()
    }

    fn emit(&self, event: AgentStreamEvent) {
        let _ = self.events_tx.send(event);
    }

    fn handle_notification(&self, method: &str, params: &Value) {
        if method == "session/update" {
            let update = params.get("update").unwrap_or(params);
            let kind = update
                .get("sessionUpdate")
                .or_else(|| update.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match kind {
                "user_message_chunk" => {
                    let text = extract_content_text(update.get("content").unwrap_or(update));
                    if text.is_empty() {
                        return;
                    }
                    let (replay, turn_id, accumulated) = {
                        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        guard.assistant_buffer.clear();
                        guard.current_message_id = None;
                        guard.user_buffer.push_str(&text);
                        (
                            guard.collecting_replay,
                            guard.active_turn_id.clone(),
                            guard.user_buffer.clone(),
                        )
                    };
                    let item = json!({
                        "type": "user_message",
                        "text": accumulated,
                        "delta": text,
                    });
                    if replay {
                        self.inner
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .replay_items
                            .push(item);
                    } else {
                        self.emit(AgentStreamEvent::TimelineItem {
                            item,
                            turn_id,
                            turn_trigger: false,
                            client_message_id: None,
                            identity: None,
                        });
                    }
                }
                "agent_message_chunk" => {
                    let text = extract_content_text(update.get("content").unwrap_or(update));
                    if text.is_empty() {
                        return;
                    }
                    let (replay, msg_id, turn_id, accumulated) = {
                        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        guard.user_buffer.clear();
                        guard.assistant_buffer.push_str(&text);
                        let mid = guard
                            .current_message_id
                            .get_or_insert_with(|| format!("amsg_{}", Uuid::new_v4().simple()))
                            .clone();
                        (
                            guard.collecting_replay,
                            mid,
                            guard.active_turn_id.clone(),
                            guard.assistant_buffer.clone(),
                        )
                    };
                    let item = json!({
                        "type": "assistant_message",
                        "messageId": msg_id,
                        "text": accumulated,
                        "delta": text,
                    });
                    if replay {
                        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(last) = guard.replay_items.last_mut()
                            && last.get("messageId").and_then(Value::as_str)
                                == Some(msg_id.as_str())
                        {
                            *last = item;
                        } else {
                            guard.replay_items.push(item);
                        }
                    } else {
                        self.emit(AgentStreamEvent::TimelineItem {
                            item,
                            turn_id,
                            turn_trigger: false,
                            client_message_id: None,
                            identity: Some(msg_id),
                        });
                    }
                }
                "agent_thought_chunk" => {
                    let text = extract_content_text(update.get("content").unwrap_or(update));
                    if text.is_empty() {
                        return;
                    }
                    let (replay, turn_id, accumulated) = {
                        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        guard.reasoning_buffer.push_str(&text);
                        (
                            guard.collecting_replay,
                            guard.active_turn_id.clone(),
                            guard.reasoning_buffer.clone(),
                        )
                    };
                    let item = json!({
                        "type": "reasoning",
                        "text": accumulated,
                        "delta": text,
                    });
                    if replay {
                        self.inner
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .replay_items
                            .push(item);
                    } else {
                        self.emit(AgentStreamEvent::TimelineItem {
                            item,
                            turn_id,
                            turn_trigger: false,
                            client_message_id: None,
                            identity: None,
                        });
                    }
                }
                "tool_call" | "tool_call_update" => {
                    let call_id = update
                        .get("toolCallId")
                        .or_else(|| update.get("callId"))
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_owned();
                    if self.spec.ignore_relayed_subagent_tool_calls
                        && is_relayed_subagent_tool_call_id(&call_id)
                    {
                        return;
                    }
                    let title = update
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or(&call_id)
                        .to_owned();
                    let status = update
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("running")
                        .to_owned();
                    let tool_name = update.get("kind").and_then(Value::as_str).unwrap_or("tool");
                    let detail = map_acp_tool_detail(update);

                    if self.spec.defer_turn_on_running_tools {
                        let is_running =
                            matches!(status.as_str(), "running" | "pending" | "in_progress");
                        let raw_input = update.get("rawInput").unwrap_or(&Value::Null);
                        let keeps_open = should_defer_turn_for_tool(tool_name, raw_input);
                        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if is_running && keeps_open {
                            guard.running_deferred_tools.insert(call_id.clone());
                        } else {
                            guard.running_deferred_tools.remove(&call_id);
                            if guard.running_deferred_tools.is_empty() {
                                self.running_tools_notify.notify_waiters();
                            }
                        }
                    }

                    let replay = self
                        .inner
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .collecting_replay;
                    let turn_id = self.active_turn_id();
                    let item = json!({
                        "type": "tool_call",
                        "callId": call_id,
                        "name": tool_name,
                        "title": title,
                        "status": status,
                        "detail": detail,
                    });
                    if replay {
                        self.inner
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .replay_items
                            .push(item);
                    } else {
                        self.emit(AgentStreamEvent::TimelineItem {
                            item,
                            turn_id,
                            turn_trigger: false,
                            client_message_id: None,
                            identity: Some(call_id),
                        });
                    }
                }
                "plan" => {
                    let items: Vec<TaskTrackItem> = update
                        .get("entries")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .enumerate()
                                .map(|(idx, e)| TaskTrackItem {
                                    id: e
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .map(ToOwned::to_owned)
                                        .unwrap_or_else(|| format!("task_{idx}")),
                                    title: e
                                        .get("content")
                                        .or_else(|| e.get("title"))
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned(),
                                    status: e
                                        .get("status")
                                        .and_then(Value::as_str)
                                        .unwrap_or("pending")
                                        .to_owned(),
                                    detail: e
                                        .get("priority")
                                        .and_then(Value::as_str)
                                        .map(ToOwned::to_owned),
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    self.emit(AgentStreamEvent::TasksUpdated { items });
                }
                "available_commands_update" => {
                    if let Some(arr) = update.get("availableCommands") {
                        let parsed = parse_slash_commands(arr);
                        self.inner
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .slash_commands = parsed;
                    }
                }
                "current_mode_update" => {
                    if let Some(mode_id) = update
                        .get("currentModeId")
                        .or_else(|| update.get("modeId"))
                        .and_then(Value::as_str)
                    {
                        self.inner
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .current_mode = Some(mode_id.to_owned());
                    }
                }
                "config_option_update" => {
                    if let Some(arr) = update.get("configOptions") {
                        let parsed = parse_config_options(arr);
                        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        for opt in &parsed {
                            if opt.is_model()
                                && let Some(ref val) = opt.current_value
                            {
                                guard.current_model = Some(val.clone());
                            } else if opt.is_mode()
                                && let Some(ref val) = opt.current_value
                            {
                                guard.current_mode = Some(val.clone());
                            } else if opt.is_thought_level() {
                                guard.current_thinking = opt.current_value.clone();
                            }
                        }
                        guard.config_options = parsed;
                    }
                }
                "usage_update" => {
                    let input_tokens = update
                        .get("inputTokens")
                        .or_else(|| update.get("used"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let output_tokens = update
                        .get("outputTokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    self.emit(AgentStreamEvent::UsageUpdated {
                        input_tokens,
                        output_tokens,
                    });
                }
                _ => {}
            }
        } else if self.spec.extra_commands_notification.as_deref() == Some(method) {
            let raw_cmds = params.get("commands").unwrap_or(params);
            let parsed = parse_slash_commands(raw_cmds);
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .slash_commands = parsed;
        }
    }

    async fn handle_server_request(&self, id: Value, method: &str, params: Value) {
        match method {
            "session/request_permission" => {
                let raw_options = params
                    .get("options")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                // Strictly preserve wire order verbatim.
                let options = parse_permission_options(raw_options);
                let tool_call = params.get("toolCall").unwrap_or(&Value::Null);
                let tool_name = tool_call
                    .get("title")
                    .or_else(|| tool_call.get("kind"))
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_owned();
                let permission_id = tool_call
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("perm_{}", Uuid::new_v4().simple()));

                let synthetic_full = self
                    .inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .synthetic_full_access_active;
                if synthetic_full
                    && let Some(allow_opt) = options
                        .iter()
                        .find(|o| o.kind == PermissionOptionKind::AllowAlways)
                        .or_else(|| options.iter().find(|o| o.kind.is_allow()))
                {
                    let _ = self
                        .transport
                        .respond_result(
                            id,
                            json!({
                                "outcome": {
                                    "outcome": "selected",
                                    "optionId": allow_opt.option_id,
                                }
                            }),
                        )
                        .await;
                    return;
                }

                match evaluate_acp_permission(&self.config.tool_policy, &tool_name, &options) {
                    AcpPermissionDecision::AutoAllow { option_id } => {
                        let _ = self
                            .transport
                            .respond_result(
                                id,
                                json!({
                                    "outcome": {
                                        "outcome": "selected",
                                        "optionId": option_id,
                                    }
                                }),
                            )
                            .await;
                    }
                    AcpPermissionDecision::AutoReject { option_id, .. } => {
                        let outcome = match option_id {
                            Some(oid) => json!({ "outcome": "selected", "optionId": oid }),
                            None => json!({ "outcome": "cancelled" }),
                        };
                        let _ = self
                            .transport
                            .respond_result(id, json!({ "outcome": outcome }))
                            .await;
                    }
                    AcpPermissionDecision::PromptUser => {
                        self.inner
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .pending_permissions
                            .insert(permission_id.clone(), id);
                        let req = PermissionRequest {
                            permission_id,
                            agent_id: self.config.agent_id.clone(),
                            turn_id: self.active_turn_id(),
                            tool_name: tool_name.clone(),
                            title: tool_call
                                .get("title")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned),
                            description: tool_call
                                .get("description")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned),
                            input: tool_call
                                .get("rawInput")
                                .cloned()
                                .unwrap_or_else(|| tool_call.clone()),
                            options,
                            is_question: false,
                            questions: Vec::new(),
                        };
                        self.emit(AgentStreamEvent::PermissionRequested { request: req });
                    }
                }
            }
            "terminal/create" => match self.terminals.create(&params, &self.config.cwd).await {
                Ok(res) => {
                    let _ = self.transport.respond_result(id, res).await;
                }
                Err(msg) => {
                    let _ = self.transport.respond_error(id, -32001, &msg).await;
                }
            },
            "terminal/output" => match self.terminals.output(&params).await {
                Ok(res) => {
                    let _ = self.transport.respond_result(id, res).await;
                }
                Err(msg) => {
                    let _ = self.transport.respond_error(id, -32001, &msg).await;
                }
            },
            "terminal/wait_for_exit" => match self.terminals.wait_for_exit(&params).await {
                Ok(res) => {
                    let _ = self.transport.respond_result(id, res).await;
                }
                Err(msg) => {
                    let _ = self.transport.respond_error(id, -32001, &msg).await;
                }
            },
            "terminal/kill" => match self.terminals.kill(&params).await {
                Ok(res) => {
                    let _ = self.transport.respond_result(id, res).await;
                }
                Err(msg) => {
                    let _ = self.transport.respond_error(id, -32001, &msg).await;
                }
            },
            "terminal/release" => match self.terminals.release(&params).await {
                Ok(res) => {
                    let _ = self.transport.respond_result(id, res).await;
                }
                Err(msg) => {
                    let _ = self.transport.respond_error(id, -32001, &msg).await;
                }
            },
            other => {
                let _ = self
                    .transport
                    .respond_error(id, -32601, &format!("unsupported client method: {other}"))
                    .await;
            }
        }
    }

    async fn set_config_option_value(
        &self,
        config_id: &str,
        value: Value,
    ) -> Result<Value, AgentProviderError> {
        let cancel = CancellationToken::new();
        let resp = self
            .transport
            .request(
                "session/set_config_option",
                json!({
                    "sessionId": self.session_id,
                    "configId": config_id,
                    "value": value,
                }),
                Some(self.spec.request_timeout),
                cancel,
            )
            .await?;
        if let Some(arr) = resp.get("configOptions") {
            let parsed = parse_config_options(arr);
            if !parsed.is_empty() {
                self.inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .config_options = parsed;
            }
        }
        Ok(resp)
    }

    fn config_option_id(&self, predicate: impl Fn(&AcpConfigOption) -> bool) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config_options
            .iter()
            .find(|o| predicate(o))
            .map(|o| o.id.clone())
    }
}

impl AgentSession for AcpSession {
    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn status(&self) -> AgentStatus {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).status
    }

    fn active_turn_id(&self) -> Option<String> {
        self.inner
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
            let turn_id = format!("turn_{}", Uuid::new_v4().simple());
            let cancel = CancellationToken::new();
            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if guard.closed {
                    return Err(AgentProviderError::Other {
                        code: "session_closed",
                        message: "ACP session is closed".to_owned(),
                    });
                }
                guard.status = AgentStatus::Running;
                guard.active_turn_id = Some(turn_id.clone());
                guard.active_turn_cancel = Some(cancel.clone());
                guard.assistant_buffer.clear();
                guard.reasoning_buffer.clear();
                guard.running_deferred_tools.clear();
                guard.current_message_id = None;
            }

            self.emit(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Running,
            });
            self.emit(AgentStreamEvent::TurnStarted {
                turn_id: turn_id.clone(),
            });
            self.emit(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "user_message",
                    "text": prompt.text,
                    "messageId": format!("umsg_{turn_id}"),
                    "clientMessageId": prompt.client_message_id,
                    "author": prompt.author,
                }),
                turn_id: Some(turn_id.clone()),
                turn_trigger: true,
                client_message_id: prompt.client_message_id.clone(),
                identity: None,
            });

            let mut content_blocks = vec![json!({
                "type": "text",
                "text": prompt.text,
            })];
            for att in &prompt.attachments {
                content_blocks.push(att.clone());
            }

            let rpc_res = self
                .transport
                .request(
                    "session/prompt",
                    json!({
                        "sessionId": self.session_id,
                        "prompt": content_blocks,
                    }),
                    None,
                    cancel.clone(),
                )
                .await;

            // Antigravity `deferTurnOnRunningTools`: wait for background/running non-daemon
            // tools to finish after `session/prompt` returns `end_turn`, unless interrupted.
            if self.spec.defer_turn_on_running_tools
                && let Ok(ref resp) = rpc_res
                && resp.get("stopReason").and_then(Value::as_str) == Some("end_turn")
            {
                loop {
                    let has_running = !self
                        .inner
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .running_deferred_tools
                        .is_empty();
                    if !has_running || cancel.is_cancelled() {
                        break;
                    }
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        _ = self.running_tools_notify.notified() => {}
                    }
                }
            }

            let last_assistant_text = self
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .assistant_buffer
                .clone();

            let (status, interrupted, error_msg) = match rpc_res {
                Ok(resp) => {
                    let stop_reason = resp
                        .get("stopReason")
                        .and_then(Value::as_str)
                        .unwrap_or("end_turn");
                    let was_cancelled = stop_reason == "cancelled";
                    if let Some(usage) = resp.get("usage") {
                        self.emit(AgentStreamEvent::UsageUpdated {
                            input_tokens: usage
                                .get("inputTokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            output_tokens: usage
                                .get("outputTokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                        });
                    }
                    if let Some(err) =
                        parse_acp_turn_error(&resp, &last_assistant_text, self.spec.ssh_auth_hint)
                    {
                        (AgentStatus::Error, false, Some(err))
                    } else {
                        (AgentStatus::Idle, was_cancelled, None)
                    }
                }
                Err(AgentProviderError::Cancelled) => (AgentStatus::Idle, true, None),
                Err(err) => {
                    let msg = if self.spec.ssh_auth_hint
                        && is_ssh_session()
                        && is_auth_error_text(&err.to_string())
                    {
                        format!(
                            "{} (SSH session detected: sign in locally or forward Antigravity auth)",
                            err
                        )
                    } else {
                        err.to_string()
                    };
                    (AgentStatus::Error, false, Some(msg))
                }
            };

            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if !guard.closed {
                    guard.status = status;
                }
                guard.active_turn_id = None;
                guard.active_turn_cancel = None;
                guard.running_deferred_tools.clear();
            }
            self.emit(AgentStreamEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                interrupted,
                retracted_steer_texts: Vec::new(),
                error: error_msg.clone(),
            });
            self.emit(AgentStreamEvent::StatusChanged { status });

            Ok(AgentRunResult {
                turn_id,
                status,
                interrupted,
                retracted_steer_texts: Vec::new(),
                error: error_msg,
            })
        })
    }

    fn steer_active_turn(
        &self,
        prompt: AgentPromptInput,
        _options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult> {
        Box::pin(async move {
            if !self.spec.steer_pending_prompt {
                return SteerResult::Unavailable {
                    reason: "ACP protocol does not support mid-turn steer".to_owned(),
                };
            }
            let Some(turn_id) = self.active_turn_id() else {
                return SteerResult::Unavailable {
                    reason: "no active turn".to_owned(),
                };
            };
            let mut content_blocks = vec![json!({
                "type": "text",
                "text": prompt.text,
            })];
            for att in &prompt.attachments {
                content_blocks.push(att.clone());
            }
            match self
                .transport
                .notify(
                    "session/prompt",
                    json!({
                        "sessionId": self.session_id,
                        "prompt": content_blocks,
                    }),
                )
                .await
            {
                Ok(()) => SteerResult::Accepted {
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
            let _ = self
                .transport
                .notify(
                    "session/cancel",
                    json!({
                        "sessionId": self.session_id,
                    }),
                )
                .await;
            let cancel = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if guard.status == AgentStatus::Running {
                    guard.status = AgentStatus::Idle;
                }
                guard.active_turn_cancel.take()
            };
            if let Some(cancel) = cancel {
                cancel.cancel();
            }
            Vec::new()
        })
    }

    fn respond_permission(
        &self,
        response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let rpc_id = self
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_permissions
                .remove(&response.permission_id)
                .ok_or_else(|| {
                    AgentProviderError::PermissionNotFound(response.permission_id.clone())
                })?;

            let outcome = if response.cancelled {
                json!({ "outcome": "cancelled" })
            } else if let Some(ref oid) = response.option_id {
                json!({ "outcome": "selected", "optionId": oid })
            } else {
                json!({ "outcome": "cancelled" })
            };

            self.transport
                .respond_result(rpc_id, json!({ "outcome": outcome }))
                .await?;
            self.emit(AgentStreamEvent::PermissionResolved {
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
            for (key, value) in options {
                if self.spec.auto_allow_mode_id.is_some()
                    && (key == "allow-all" || key == "allowAll")
                    && value.as_bool() == Some(true)
                {
                    if let Some(ref mode_id) = self.spec.auto_allow_mode_id {
                        self.set_mode(mode_id.clone()).await?;
                    }
                    continue;
                }
                if self.spec.supports_fast_option && key == "fast" {
                    self.set_config_option_value("fast", value).await?;
                    continue;
                }
                if key == "model"
                    && let Some(m) = value.as_str()
                {
                    self.set_model(m.to_owned()).await?;
                    continue;
                }
                if key == "mode"
                    && let Some(m) = value.as_str()
                {
                    self.set_mode(m.to_owned()).await?;
                    continue;
                }
                if (key == "thought_level" || key == "thinking")
                    && let Some(t) = value.as_str()
                {
                    self.set_thinking(Some(t.to_owned())).await?;
                    continue;
                }
                self.set_config_option_value(&key, value).await?;
            }
            Ok(())
        })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            // Antigravity compat: split `<model>-<effort>` when literal model ID isn't known.
            let (effective_model, split_effort) = if self.spec.split_legacy_model_effort {
                let known = &self
                    .inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .known_model_ids;
                split_antigravity_legacy_model_effort(&model, known)
            } else {
                (model.clone(), None)
            };

            let cancel = CancellationToken::new();
            let model_cfg_id = self.config_option_id(AcpConfigOption::is_model);
            if let Some(cfg_id) = model_cfg_id {
                self.set_config_option_value(&cfg_id, Value::String(effective_model.clone()))
                    .await?;
            } else {
                let res = self
                    .transport
                    .request(
                        "session/set_model",
                        json!({
                            "sessionId": self.session_id,
                            "modelId": effective_model,
                        }),
                        Some(self.spec.request_timeout),
                        cancel.clone(),
                    )
                    .await;
                if res.is_err() {
                    // Fallback to config option for agents that accept `model` dynamically.
                    self.set_config_option_value("model", Value::String(effective_model.clone()))
                        .await?;
                }
            }
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .current_model = Some(effective_model);
            if let Some(effort) = split_effort {
                let _ = self.set_thinking(Some(effort)).await;
            }
            Ok(())
        })
    }

    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            // Preserve full URI mode IDs verbatim (e.g. Copilot URI mode IDs).
            let cancel = CancellationToken::new();
            let (wire_mode, synthetic_full) =
                match self.spec.synthetic_full_access_native_mode.as_deref() {
                    Some(native) if mode == "full-access" => (native.to_owned(), true),
                    _ => (mode.clone(), false),
                };
            if let Some(cfg_id) = self.config_option_id(AcpConfigOption::is_mode) {
                self.set_config_option_value(&cfg_id, Value::String(wire_mode))
                    .await?;
            } else {
                self.transport
                    .request(
                        "session/set_mode",
                        json!({
                            "sessionId": self.session_id,
                            "modeId": wire_mode,
                        }),
                        Some(self.spec.request_timeout),
                        cancel,
                    )
                    .await?;
            }
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.current_mode = Some(mode);
            guard.synthetic_full_access_active = synthetic_full;
            Ok(())
        })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            if let Some(ref level) = thinking {
                let thought_cfg_id = self
                    .config_option_id(AcpConfigOption::is_thought_level)
                    .unwrap_or_else(|| "thought_level".to_owned());
                self.set_config_option_value(&thought_cfg_id, Value::String(level.clone()))
                    .await?;
            }
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .current_thinking = thinking;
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
                reason: "ACP protocol does not support rewind".to_owned(),
            })
        })
    }

    fn describe_persistence(&self) -> Option<AgentPersistenceHandle> {
        if !self.capabilities.supports_session_persistence {
            return None;
        }
        Some(AgentPersistenceHandle {
            provider: self.spec.provider_id.clone(),
            session_id: self.session_id.clone(),
            is_session_id: true,
            metadata: BTreeMap::new(),
        })
    }

    fn can_stop_runtime(&self) -> bool {
        self.status() != AgentStatus::Running
    }

    fn events(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.events_tx.subscribe()
    }

    fn launch_wrap(&self) -> Option<&LaunchWrap> {
        self.config
            .launch_wrap
            .as_ref()
            .or(self.spec.launch_wrap.as_ref())
    }

    fn initial_replay_items(&self) -> Vec<Value> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replay_items
            .clone()
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.closed = true;
                guard.status = AgentStatus::Closed;
                if let Some(c) = guard.active_turn_cancel.take() {
                    c.cancel();
                }
            }
            self.terminals.close_all().await;
            self.transport.close().await;
            if let Some(handle) = self
                .pump_handle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                handle.abort();
            }
            self.emit(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Closed,
            });
        })
    }
}

// ── Wire parsing helpers ─────────────────────────────────────────────────────
