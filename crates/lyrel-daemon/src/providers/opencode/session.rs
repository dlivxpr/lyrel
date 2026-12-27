//! OpenCode live session runtime:
//! - Disables long-running error-prone `session.wait`
//! - Reconciles turn completion via HTTP/SSE event stream + persisted message log reconciliation
//! - Maintains a cumulative cross-stop cancel settlement gate (`CancelSettlementGate`)

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent_types::{
    AgentPersistenceHandle, AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession,
    AgentStatus, AgentStreamEvent, BoxFuture, OutOfBandCommandResult, PermissionOption,
    PermissionOptionKind, PermissionRequest, PermissionResponse, RewindResult, RewindScope,
    SteerOptions, SteerResult,
};
use crate::providers::opencode::bridge::OpenCodeLoopbackBridge;
use crate::providers::opencode::http_client::{SseStream, get_http, join_url, post_json};
use crate::providers::opencode::service::{OpenCodeServiceManager, ResolvedOpenCodeService};
use crate::providers::opencode::version::OpenCodeRuntimeKind;

/// Cumulative cross-stop cancel settlement gate.
///
/// Each `interrupt()` increments `requested_epoch`. Completing or reconciling an earlier stop
/// MUST NOT mark newer stops settled: the gate stays unsettled until `settled_epoch` advances
/// cumulatively to `requested_epoch`.
#[derive(Clone, Default)]
pub struct CancelSettlementGate {
    state: Arc<Mutex<CancelGateState>>,
    notify: Arc<Notify>,
}

#[derive(Debug, Default, Clone, Copy)]
struct CancelGateState {
    requested_epoch: u64,
    settled_epoch: u64,
}

impl CancelSettlementGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a new stop/cancel request and returns its monotonically increasing epoch.
    pub fn request_cancel(&self) -> u64 {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.requested_epoch += 1;
        guard.requested_epoch
    }

    /// Marks stops up to `epoch` settled without regressing or exceeding `requested_epoch`.
    /// Returns `true` when ALL cumulative requested stops have settled.
    pub fn settle_up_to(&self, epoch: u64) -> bool {
        let settled_all = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let clamped = epoch.min(guard.requested_epoch);
            if clamped > guard.settled_epoch {
                guard.settled_epoch = clamped;
            }
            guard.settled_epoch >= guard.requested_epoch
        };
        if settled_all {
            self.notify.notify_waiters();
        }
        settled_all
    }

    /// Returns `true` when no stop/cancel requests remain unsettled.
    pub fn is_settled(&self) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.settled_epoch >= guard.requested_epoch
    }

    /// Returns the number of cumulative stop epochs still awaiting settlement.
    pub fn pending_stops(&self) -> u64 {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.requested_epoch.saturating_sub(guard.settled_epoch)
    }

    /// Highest cancel epoch requested so far.
    pub fn requested_epoch(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .requested_epoch
    }

    /// Highest cancel epoch confirmed settled so far.
    pub fn settled_epoch(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .settled_epoch
    }

    /// Waits up to `timeout` for all cumulative requested stops to settle.
    pub async fn wait_settled(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let notified = self.notify.notified();
            if self.is_settled() {
                return true;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return self.is_settled();
            }
            if tokio::time::timeout(remaining, notified).await.is_err() {
                return self.is_settled();
            }
        }
    }
}

struct SessionState {
    status: AgentStatus,
    active_turn_id: Option<String>,
    active_turn_cancel: Option<CancellationToken>,
    model: Option<String>,
    mode: Option<String>,
    thinking: Option<String>,
    options: BTreeMap<String, Value>,
    released: bool,
}

/// Live OpenCode v1/v2 session backed by HTTP/SSE + persisted message log reconciliation.
pub struct OpenCodeSession {
    agent_id: String,
    session_id: String,
    service: ResolvedOpenCodeService,
    service_manager: Arc<OpenCodeServiceManager>,
    bridge: Option<Arc<OpenCodeLoopbackBridge>>,
    state: Mutex<SessionState>,
    events_tx: broadcast::Sender<AgentStreamEvent>,
    cancel_gate: CancelSettlementGate,
    request_timeout: Duration,
    reconcile_timeout: Duration,
}

impl OpenCodeSession {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        agent_id: String,
        session_id: String,
        service: ResolvedOpenCodeService,
        service_manager: Arc<OpenCodeServiceManager>,
        bridge: Option<Arc<OpenCodeLoopbackBridge>>,
        model: Option<String>,
        mode: Option<String>,
        thinking: Option<String>,
        options: BTreeMap<String, Value>,
    ) -> Self {
        let (events_tx, _) = broadcast::channel(256);
        Self {
            agent_id,
            session_id,
            service,
            service_manager,
            bridge,
            state: Mutex::new(SessionState {
                status: AgentStatus::Idle,
                active_turn_id: None,
                active_turn_cancel: None,
                model,
                mode,
                thinking,
                options,
                released: false,
            }),
            events_tx,
            cancel_gate: CancelSettlementGate::new(),
            request_timeout: Duration::from_secs(15),
            reconcile_timeout: Duration::from_secs(5),
        }
    }

    /// Exposes the cumulative cross-stop cancel settlement gate for inspection/tests.
    pub fn cancel_gate(&self) -> &CancelSettlementGate {
        &self.cancel_gate
    }

    /// Returns the resolved service source (`ExplicitUrl`, `ExternalLocalV2`, or `Managed`).
    pub fn service_source(&self) -> &ResolvedOpenCodeService {
        &self.service
    }

    fn sse_path(&self) -> &'static str {
        match self.service.policy.runtime_kind {
            OpenCodeRuntimeKind::V2 => "/global/event",
            OpenCodeRuntimeKind::V1 => "/event",
        }
    }

    async fn reconcile_message_log(&self, cancel: &CancellationToken) -> Option<ReconciledLog> {
        let url = join_url(
            self.service.source.url(),
            &format!("/session/{}/message", self.session_id),
        );
        let resp = get_http(&url, &[], self.reconcile_timeout, cancel)
            .await
            .ok()?;
        if !resp.is_success() {
            return None;
        }
        let payload = resp.json().ok()?;
        Some(parse_reconciled_log(&payload))
    }

    async fn submit_prompt_async(
        &self,
        prompt: &AgentPromptInput,
        cancel: &CancellationToken,
    ) -> Result<(), AgentProviderError> {
        let (model, mode, thinking) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                guard.model.clone(),
                guard.mode.clone(),
                guard.thinking.clone(),
            )
        };
        let mut body = json!({
            "parts": [{ "type": "text", "text": prompt.text }],
        });
        if let Some(obj) = body.as_object_mut() {
            if let Some(m) = model {
                obj.insert("model".to_owned(), Value::String(m));
            }
            if let Some(md) = mode {
                obj.insert("agent".to_owned(), Value::String(md));
            }
            if let Some(t) = thinking {
                obj.insert("variant".to_owned(), Value::String(t));
            }
            if let Some(ref cid) = prompt.client_message_id {
                obj.insert("messageID".to_owned(), Value::String(cid.clone()));
            }
        }

        // Never call session.wait; always submit asynchronously and reconcile via SSE + message log.
        let primary_path = match self.service.policy.runtime_kind {
            OpenCodeRuntimeKind::V2 => format!("/session/{}/prompt_async", self.session_id),
            OpenCodeRuntimeKind::V1 => format!("/session/{}/message", self.session_id),
        };
        let primary_url = join_url(self.service.source.url(), &primary_path);
        let resp = post_json(&primary_url, &body, &[], self.request_timeout, cancel)
            .await
            .map_err(|err| AgentProviderError::Other {
                code: "opencode_prompt_failed",
                message: format!("Failed to submit prompt to OpenCode: {err}"),
            })?;
        if resp.is_success() {
            return Ok(());
        }
        // If a v2 server only exposes /message, fall back without ever calling /wait.
        if self.service.policy.runtime_kind == OpenCodeRuntimeKind::V2 && resp.status == 404 {
            let fallback_url = join_url(
                self.service.source.url(),
                &format!("/session/{}/message", self.session_id),
            );
            let fb = post_json(&fallback_url, &body, &[], self.request_timeout, cancel)
                .await
                .map_err(|err| AgentProviderError::Other {
                    code: "opencode_prompt_failed",
                    message: format!("Failed to submit prompt to OpenCode fallback: {err}"),
                })?;
            if fb.is_success() {
                return Ok(());
            }
            return Err(AgentProviderError::Other {
                code: "opencode_prompt_failed",
                message: format!("OpenCode prompt endpoint returned HTTP {}", fb.status),
            });
        }
        Err(AgentProviderError::Other {
            code: "opencode_prompt_failed",
            message: format!("OpenCode prompt endpoint returned HTTP {}", resp.status),
        })
    }
}

#[derive(Debug, Default)]
struct ReconciledLog {
    is_terminal: bool,
    assistant_text: Option<String>,
    error: Option<String>,
    interrupted: bool,
}

fn parse_reconciled_log(payload: &Value) -> ReconciledLog {
    let messages = payload
        .as_array()
        .or_else(|| payload.get("messages").and_then(Value::as_array));
    let Some(list) = messages else {
        return ReconciledLog::default();
    };
    let mut out = ReconciledLog::default();
    for msg in list {
        let info = msg.get("info").unwrap_or(msg);
        let role = info.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "assistant" {
            if let Some(parts) = msg.get("parts").and_then(Value::as_array) {
                let text: String = parts
                    .iter()
                    .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("");
                if !text.is_empty() {
                    out.assistant_text = Some(text);
                }
            } else if let Some(text) = msg.get("text").and_then(Value::as_str) {
                out.assistant_text = Some(text.to_owned());
            }

            if let Some(err) = info.get("error")
                && !err.is_null()
            {
                let err_msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .or_else(|| err.as_str())
                    .unwrap_or("OpenCode turn error");
                out.error = Some(err_msg.to_owned());
                out.is_terminal = true;
            }
            if info
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|s| matches!(s, "completed" | "idle" | "done" | "aborted" | "error"))
            {
                out.is_terminal = true;
            }
            if info
                .get("aborted")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || info
                    .get("finish")
                    .and_then(Value::as_str)
                    .is_some_and(|f| f == "aborted" || f == "cancelled")
            {
                out.interrupted = true;
                out.is_terminal = true;
            }
            if info.get("time").and_then(|t| t.get("completed")).is_some()
                && !info
                    .get("time")
                    .and_then(|t| t.get("completed"))
                    .is_some_and(Value::is_null)
            {
                out.is_terminal = true;
            }
        }
    }
    out
}

fn unwrap_sse_event<'a>(
    payload: &'a Value,
    event_name: Option<&'a str>,
) -> (Option<&'a str>, &'a Value) {
    // OpenCode v2 /global/event wraps payloads as { directory, payload: { type, properties } }.
    if let Some(inner) = payload.get("payload").filter(|p| p.is_object()) {
        let ty = inner.get("type").and_then(Value::as_str).or(event_name);
        return (ty, inner);
    }
    let ty = payload.get("type").and_then(Value::as_str).or(event_name);
    (ty, payload)
}

fn event_matches_session(inner: &Value, session_id: &str) -> bool {
    let props = inner.get("properties").unwrap_or(inner);
    let sid = props
        .get("sessionID")
        .or_else(|| props.get("sessionId"))
        .or_else(|| props.get("info").and_then(|i| i.get("sessionID")))
        .or_else(|| props.get("part").and_then(|p| p.get("sessionID")))
        .and_then(Value::as_str);
    match sid {
        Some(s) => s == session_id,
        None => true,
    }
}

impl AgentSession for OpenCodeSession {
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
            // Wait briefly for any prior cross-stop cancel gate to settle before starting a new turn.
            if !self.cancel_gate.is_settled()
                && !self.cancel_gate.wait_settled(self.reconcile_timeout).await
            {
                return Err(AgentProviderError::Other {
                    code: "opencode_cancel_pending",
                    message: "Previous interrupt has not finished settling".to_owned(),
                });
            }

            let turn_id = Uuid::new_v4().to_string();
            let turn_cancel = CancellationToken::new();
            {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.active_turn_id = Some(turn_id.clone());
                guard.active_turn_cancel = Some(turn_cancel.clone());
                guard.status = AgentStatus::Running;
            }
            let _ = self.events_tx.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Running,
            });
            let _ = self.events_tx.send(AgentStreamEvent::TurnStarted {
                turn_id: turn_id.clone(),
            });

            // Open SSE stream BEFORE submitting prompt so fast completion events are never missed.
            let sse_url = join_url(self.service.source.url(), self.sse_path());
            let mut sse =
                match SseStream::connect(&sse_url, &[], self.request_timeout, &turn_cancel).await {
                    Ok(s) => Some(s),
                    Err(_) if self.sse_path() == "/global/event" => {
                        let fb = join_url(self.service.source.url(), "/event");
                        SseStream::connect(&fb, &[], self.request_timeout, &turn_cancel)
                            .await
                            .ok()
                    }
                    Err(_) => None,
                };

            if let Err(err) = self.submit_prompt_async(&prompt, &turn_cancel).await {
                {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.active_turn_id = None;
                    guard.active_turn_cancel = None;
                    guard.status = AgentStatus::Error;
                }
                let _ = self.events_tx.send(AgentStreamEvent::TurnCompleted {
                    turn_id: turn_id.clone(),
                    interrupted: false,
                    retracted_steer_texts: Vec::new(),
                    error: Some(err.to_string()),
                });
                return Err(err);
            }

            let mut interrupted = false;
            let mut turn_error: Option<String> = None;
            let mut saw_assistant_text = false;

            let mut saw_terminal_sse = false;
            let mut sse_dropped = false;

            if let Some(ref mut stream) = sse {
                loop {
                    match stream.next_event(&turn_cancel).await {
                        Ok(Some(ev)) => {
                            let Ok(parsed) = serde_json::from_str::<Value>(&ev.data) else {
                                continue;
                            };
                            let (ev_type, inner) = unwrap_sse_event(&parsed, ev.event.as_deref());
                            if !event_matches_session(inner, &self.session_id) {
                                continue;
                            }
                            let props = inner.get("properties").unwrap_or(inner);
                            match ev_type.unwrap_or("") {
                                "message.part.updated" => {
                                    let part = props.get("part").unwrap_or(props);
                                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                                        saw_assistant_text = true;
                                        let _ =
                                            self.events_tx.send(AgentStreamEvent::TimelineItem {
                                                item: json!({
                                                    "type": "assistant_message",
                                                    "text": text,
                                                }),
                                                turn_id: Some(turn_id.clone()),
                                                turn_trigger: false,
                                                client_message_id: None,
                                                identity: part
                                                    .get("id")
                                                    .and_then(Value::as_str)
                                                    .map(ToOwned::to_owned),
                                            });
                                    }
                                }
                                "permission.updated" | "permission.asked" => {
                                    let perm_id = props
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .unwrap_or("perm-unknown")
                                        .to_owned();
                                    let tool_name = props
                                        .get("tool")
                                        .or_else(|| props.get("permission"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("tool")
                                        .to_owned();
                                    let _ = self.events_tx.send(
                                        AgentStreamEvent::PermissionRequested {
                                            request: PermissionRequest {
                                                permission_id: perm_id,
                                                agent_id: self.agent_id.clone(),
                                                turn_id: Some(turn_id.clone()),
                                                tool_name,
                                                title: props
                                                    .get("title")
                                                    .and_then(Value::as_str)
                                                    .map(ToOwned::to_owned),
                                                description: None,
                                                input: props
                                                    .get("metadata")
                                                    .cloned()
                                                    .unwrap_or_else(|| json!({})),
                                                options: vec![
                                                    PermissionOption {
                                                        option_id: "once".to_owned(),
                                                        label: "Allow once".to_owned(),
                                                        kind: PermissionOptionKind::AllowOnce,
                                                        description: None,
                                                    },
                                                    PermissionOption {
                                                        option_id: "reject".to_owned(),
                                                        label: "Reject".to_owned(),
                                                        kind: PermissionOptionKind::RejectOnce,
                                                        description: None,
                                                    },
                                                ],
                                                is_question: false,
                                                questions: Vec::new(),
                                            },
                                        },
                                    );
                                }
                                "session.status" => {
                                    let status = props
                                        .get("status")
                                        .and_then(|s| s.get("type").or(Some(s)))
                                        .and_then(Value::as_str);
                                    if matches!(status, Some("idle") | Some("completed")) {
                                        saw_terminal_sse = true;
                                        break;
                                    }
                                }
                                "session.idle" => {
                                    saw_terminal_sse = true;
                                    break;
                                }
                                "session.error" => {
                                    saw_terminal_sse = true;
                                    turn_error = props
                                        .get("error")
                                        .and_then(|e| {
                                            e.get("message")
                                                .and_then(Value::as_str)
                                                .or_else(|| e.as_str())
                                        })
                                        .map(ToOwned::to_owned)
                                        .or_else(|| Some("OpenCode session error".to_owned()));
                                    break;
                                }
                                _ => {}
                            }
                        }
                        Ok(None) => {
                            // SSE closed: fall through to persisted message log reconciliation.
                            sse_dropped = true;
                            break;
                        }
                        Err(
                            crate::providers::opencode::http_client::HttpClientError::Cancelled,
                        ) => {
                            interrupted = true;
                            break;
                        }
                        Err(_) => {
                            // SSE error: fall through to persisted message log reconciliation.
                            sse_dropped = true;
                            break;
                        }
                    }
                }
            }

            // Always reconcile terminal state against persisted message log (no session.wait!).
            let reconcile_cancel = CancellationToken::new();
            let mut log_is_terminal = false;
            if let Some(log) = self.reconcile_message_log(&reconcile_cancel).await {
                log_is_terminal = log.is_terminal;
                if !saw_assistant_text && let Some(text) = log.assistant_text {
                    let _ = self.events_tx.send(AgentStreamEvent::TimelineItem {
                        item: json!({
                            "type": "assistant_message",
                            "text": text,
                        }),
                        turn_id: Some(turn_id.clone()),
                        turn_trigger: false,
                        client_message_id: None,
                        identity: Some(format!("reconciled-{turn_id}")),
                    });
                }
                if turn_error.is_none() {
                    turn_error = log.error;
                }
                if log.interrupted {
                    interrupted = true;
                }
            }

            if (sse_dropped || sse.is_none())
                && !saw_terminal_sse
                && !interrupted
                && turn_error.is_none()
                && !log_is_terminal
            {
                turn_error = Some(
                    "OpenCode SSE stream ended before the turn reached a terminal state".to_owned(),
                );
            }

            let final_status = if turn_error.is_some() {
                AgentStatus::Error
            } else {
                AgentStatus::Idle
            };
            {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.active_turn_id = None;
                guard.active_turn_cancel = None;
                guard.status = final_status;
            }
            let _ = self.events_tx.send(AgentStreamEvent::StatusChanged {
                status: final_status,
            });
            let _ = self.events_tx.send(AgentStreamEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                interrupted,
                retracted_steer_texts: Vec::new(),
                error: turn_error.clone(),
            });

            Ok(AgentRunResult {
                turn_id,
                status: final_status,
                interrupted,
                retracted_steer_texts: Vec::new(),
                error: turn_error,
            })
        })
    }

    fn steer_active_turn(
        &self,
        _prompt: AgentPromptInput,
        _options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult> {
        Box::pin(async {
            SteerResult::Unavailable {
                reason: "OpenCode does not support in-turn steering".to_owned(),
            }
        })
    }

    fn interrupt(&self) -> BoxFuture<'_, Vec<String>> {
        Box::pin(async move {
            let epoch = self.cancel_gate.request_cancel();
            let turn_cancel = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active_turn_cancel
                .clone();
            if let Some(tok) = turn_cancel {
                tok.cancel();
            }

            let cancel = CancellationToken::new();
            let abort_url = join_url(
                self.service.source.url(),
                &format!("/session/{}/abort", self.session_id),
            );
            let abort_ok = matches!(
                post_json(&abort_url, &json!({}), &[], self.request_timeout, &cancel).await,
                Ok(resp) if resp.is_success()
            );

            // Reconcile persisted message log before settling this cancel epoch.
            let reconciled = self.reconcile_message_log(&cancel).await;
            if abort_ok && reconciled.is_some_and(|log| log.is_terminal) {
                self.cancel_gate.settle_up_to(epoch);
            }
            Vec::new()
        })
    }

    fn respond_permission(
        &self,
        response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let cancel = CancellationToken::new();
            let reply = if response.cancelled {
                "reject"
            } else {
                response.option_id.as_deref().unwrap_or("once")
            };
            let path = match self.service.policy.runtime_kind {
                OpenCodeRuntimeKind::V2 => {
                    format!("/permission/{}/reply", response.permission_id)
                }
                OpenCodeRuntimeKind::V1 => {
                    format!(
                        "/session/{}/permissions/{}",
                        self.session_id, response.permission_id
                    )
                }
            };
            let url = join_url(self.service.source.url(), &path);
            let resp = post_json(
                &url,
                &json!({ "response": reply, "reply": reply, "message": response.message }),
                &[],
                self.request_timeout,
                &cancel,
            )
            .await
            .map_err(|err| AgentProviderError::Other {
                code: "opencode_permission_reply_failed",
                message: err.to_string(),
            })?;
            if !resp.is_success() {
                return Err(AgentProviderError::Other {
                    code: "opencode_permission_reply_failed",
                    message: format!("OpenCode permission reply returned HTTP {}", resp.status),
                });
            }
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
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.options.extend(options);
        Box::pin(async { Ok(()) })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).model = Some(model);
        Box::pin(async { Ok(()) })
    }

    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).mode = Some(mode);
        Box::pin(async { Ok(()) })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .thinking = thinking;
        Box::pin(async { Ok(()) })
    }

    fn rewind(
        &self,
        _target_seq: u64,
        _scope: RewindScope,
    ) -> BoxFuture<'_, Result<RewindResult, AgentProviderError>> {
        Box::pin(async {
            Ok(RewindResult::NotApplied {
                reason: "OpenCode adapter does not support rewind".to_owned(),
            })
        })
    }

    fn describe_persistence(&self) -> Option<AgentPersistenceHandle> {
        let mut metadata = BTreeMap::new();
        metadata.insert(
            "runtimeKind".to_owned(),
            Value::String(match self.service.policy.runtime_kind {
                OpenCodeRuntimeKind::V1 => "v1".to_owned(),
                OpenCodeRuntimeKind::V2 => "v2".to_owned(),
            }),
        );
        metadata.insert(
            "version".to_owned(),
            Value::String(self.service.policy.version.triplet()),
        );
        Some(AgentPersistenceHandle {
            provider: "opencode".to_owned(),
            session_id: self.session_id.clone(),
            is_session_id: true,
            metadata,
        })
    }

    fn can_stop_runtime(&self) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.status != AgentStatus::Running && self.cancel_gate.is_settled()
    }

    fn events(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.events_tx.subscribe()
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let should_release = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(tok) = guard.active_turn_cancel.take() {
                    tok.cancel();
                }
                guard.active_turn_id = None;
                guard.status = AgentStatus::Closed;
                let was_released = guard.released;
                guard.released = true;
                !was_released
            };
            if let Some(ref bridge) = self.bridge {
                bridge.revoke_session(&self.session_id);
            }
            let _ = self.events_tx.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Closed,
            });
            if should_release {
                // Only releases managed refcount; external/explicit services are NEVER stopped.
                self.service_manager.release_service().await;
            }
        })
    }
}
