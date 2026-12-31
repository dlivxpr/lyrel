//! OpenCode live session runtime:
//! - Disables long-running error-prone `session.wait`
//! - Reconciles turn completion via HTTP/SSE event stream + persisted message log reconciliation
//! - Maintains a cumulative cross-stop cancel settlement gate (`CancelSettlementGate`)

use std::collections::{BTreeMap, HashMap};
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

/// Builds an OpenCode v2 `ModelRef` JSON object `{ providerID, id, variant? }`.
pub(crate) fn build_v2_model_ref(model: &str, variant: Option<&str>) -> Option<Value> {
    let (provider_id, model_id) = model.split_once('/')?;
    if provider_id.is_empty() || model_id.is_empty() {
        return None;
    }
    let mut obj = serde_json::Map::new();
    obj.insert(
        "providerID".to_owned(),
        Value::String(provider_id.to_owned()),
    );
    obj.insert("id".to_owned(), Value::String(model_id.to_owned()));
    if let Some(v) = variant
        && !v.is_empty()
        && v != "default"
    {
        obj.insert("variant".to_owned(), Value::String(v.to_owned()));
    }
    Some(Value::Object(obj))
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
    cwd: String,
    service: ResolvedOpenCodeService,
    service_manager: Arc<OpenCodeServiceManager>,
    bridge: Option<Arc<OpenCodeLoopbackBridge>>,
    state: Mutex<SessionState>,
    initial_replay_items: Mutex<Vec<Value>>,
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
        cwd: String,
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
            cwd,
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
            initial_replay_items: Mutex::new(Vec::new()),
            events_tx,
            cancel_gate: CancelSettlementGate::new(),
            request_timeout: Duration::from_secs(15),
            reconcile_timeout: Duration::from_secs(5),
        }
    }

    pub(crate) fn set_initial_replay_items(&mut self, items: Vec<Value>) {
        *self
            .initial_replay_items
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = items;
    }

    /// Exposes the cumulative cross-stop cancel settlement gate for inspection/tests.
    pub fn cancel_gate(&self) -> &CancelSettlementGate {
        &self.cancel_gate
    }

    /// Returns the resolved service source (`ExplicitUrl`, `ExternalLocalV2`, or `Managed`).
    pub fn service_source(&self) -> &ResolvedOpenCodeService {
        &self.service
    }

    fn auth_header(&self) -> Option<String> {
        self.service_manager
            .auth_header_for(self.service.source.url())
    }

    fn api_prefix(&self) -> String {
        self.service_manager
            .api_prefix_for(self.service.source.url())
    }

    fn sse_path(&self) -> String {
        let prefix = self.api_prefix();
        if prefix == "/api" {
            "/api/event".to_owned()
        } else {
            match self.service.policy.runtime_kind {
                OpenCodeRuntimeKind::V2 => "/global/event".to_owned(),
                OpenCodeRuntimeKind::V1 => "/event".to_owned(),
            }
        }
    }

    fn auto_accept_enabled(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .options
            .get("auto_accept")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    async fn reconcile_message_log(&self, cancel: &CancellationToken) -> Option<ReconciledLog> {
        let prefix = self.api_prefix();
        let auth = self.auth_header();
        let mut headers = Vec::new();
        if let Some(ref a) = auth {
            headers.push(("Authorization", a.as_str()));
        }
        let url = join_url(
            self.service.source.url(),
            &format!("{prefix}/session/{}/message", self.session_id),
        );
        let resp = get_http(&url, &headers, self.reconcile_timeout, cancel)
            .await
            .ok()?;
        if !resp.is_success() {
            return None;
        }
        let payload = resp.json().ok()?;
        Some(parse_reconciled_log(&payload))
    }

    async fn send_permission_reply(
        &self,
        permission_id: &str,
        reply: &str,
        message: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<crate::providers::opencode::http_client::HttpResponse, AgentProviderError> {
        let prefix = self.api_prefix();
        let auth = self.auth_header();
        let mut headers = Vec::new();
        if let Some(ref a) = auth {
            headers.push(("Authorization", a.as_str()));
        }
        let path = match self.service.policy.runtime_kind {
            OpenCodeRuntimeKind::V2 => {
                format!("{prefix}/permission/{permission_id}/reply")
            }
            OpenCodeRuntimeKind::V1 => {
                format!("{prefix}/session/{}/permissions/{permission_id}", self.session_id)
            }
        };
        let url = join_url(self.service.source.url(), &path);
        post_json(
            &url,
            &json!({ "response": reply, "reply": reply, "message": message }),
            &headers,
            self.request_timeout,
            cancel,
        )
        .await
        .map_err(|err| AgentProviderError::Other {
            code: "opencode_permission_reply_failed",
            message: err.to_string(),
        })
    }

    async fn submit_prompt_async(
        &self,
        prompt: &AgentPromptInput,
        cancel: &CancellationToken,
    ) -> Result<(), AgentProviderError> {
        let prefix = self.api_prefix();
        let auth = self.auth_header();
        let mut headers = Vec::new();
        if let Some(ref a) = auth {
            headers.push(("Authorization", a.as_str()));
        }
        let (model, mode, thinking) = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                guard.model.clone(),
                guard.mode.clone(),
                guard.thinking.clone(),
            )
        };
        let mut body = json!({
            "text": prompt.text,
            "parts": [{ "type": "text", "text": prompt.text }],
        });
        if let Some(obj) = body.as_object_mut() {
            if prefix == "/api" {
                if !self.cwd.is_empty() {
                    obj.insert(
                        "location".to_owned(),
                        json!({ "directory": self.cwd }),
                    );
                }
                if let Some(m) = model {
                    if let Some(mref) = build_v2_model_ref(&m, thinking.as_deref()) {
                        obj.insert("model".to_owned(), mref);
                    } else {
                        obj.insert("model".to_owned(), Value::String(m));
                    }
                }
            } else {
                if let Some(m) = model {
                    if let Some((pid, mid)) = m.split_once('/') {
                        obj.insert(
                            "model".to_owned(),
                            json!({ "providerID": pid, "modelID": mid }),
                        );
                    } else {
                        obj.insert("model".to_owned(), Value::String(m));
                    }
                }
                if let Some(t) = thinking {
                    obj.insert("variant".to_owned(), Value::String(t));
                }
            }
            if let Some(md) = mode {
                obj.insert("agent".to_owned(), Value::String(md));
            }
            if let Some(ref cid) = prompt.client_message_id {
                obj.insert("messageID".to_owned(), Value::String(cid.clone()));
            }
        }

        // Never call session.wait; always submit asynchronously and reconcile via SSE + message log.
        let candidate_paths: Vec<String> = if prefix == "/api" {
            vec![
                format!("/api/session/{}/prompt", self.session_id),
                format!("/api/session/{}/prompt_async", self.session_id),
                format!("/api/session/{}/message", self.session_id),
            ]
        } else {
            match self.service.policy.runtime_kind {
                OpenCodeRuntimeKind::V2 => vec![
                    format!("/session/{}/prompt_async", self.session_id),
                    format!("/session/{}/message", self.session_id),
                    format!("/api/session/{}/prompt", self.session_id),
                ],
                OpenCodeRuntimeKind::V1 => vec![format!("/session/{}/message", self.session_id)],
            }
        };

        let mut last_status = 404u16;
        for path in candidate_paths {
            let url = join_url(self.service.source.url(), &path);
            let resp = post_json(&url, &body, &headers, self.request_timeout, cancel)
                .await
                .map_err(|err| AgentProviderError::Other {
                    code: "opencode_prompt_failed",
                    message: format!("Failed to submit prompt to OpenCode: {err}"),
                })?;
            if resp.is_success() {
                if path.starts_with("/api/") && prefix != "/api" {
                    self.service_manager.set_url_metadata(
                        self.service.source.url(),
                        None,
                        Some("/api".to_owned()),
                    );
                }
                return Ok(());
            }
            last_status = resp.status;
            if resp.status != 404 {
                return Err(AgentProviderError::Other {
                    code: "opencode_prompt_failed",
                    message: format!("OpenCode prompt endpoint returned HTTP {}", resp.status),
                });
            }
        }
        Err(AgentProviderError::Other {
            code: "opencode_prompt_failed",
            message: format!("OpenCode prompt endpoint returned HTTP {last_status}"),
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
        .or_else(|| payload.get("data").and_then(Value::as_array))
        .or_else(|| payload.get("messages").and_then(Value::as_array));
    let Some(list) = messages else {
        return ReconciledLog::default();
    };
    let mut out = ReconciledLog::default();
    for msg in list {
        let info = msg.get("info").unwrap_or(msg);
        let msg_type = info.get("type").and_then(Value::as_str).unwrap_or("");
        if msg_type == "idle" {
            out.is_terminal = true;
            if let Some(err) = info.get("error").filter(|v| !v.is_null()) {
                let err_msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .or_else(|| err.as_str())
                    .unwrap_or("OpenCode turn error");
                out.error = Some(err_msg.to_owned());
            }
            continue;
        }
        let role = info.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "assistant" || msg_type == "assistant" {
            if let Some(parts) = msg
                .get("parts")
                .or_else(|| msg.get("content"))
                .and_then(Value::as_array)
            {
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
                let (_, err_msg) = extract_v2_error(err);
                out.error = Some(err_msg);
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

fn extract_v2_error(err: &Value) -> (Option<String>, String) {
    if let Some(s) = err.as_str() {
        let msg = if s.trim().is_empty() {
            "OpenCode execution failed".to_owned()
        } else {
            s.to_owned()
        };
        return (None, msg);
    }
    let code = err
        .get("status")
        .and_then(Value::as_u64)
        .map(|s| s.to_string())
        .or_else(|| {
            err.get("type")
                .or_else(|| err.get("code"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        });
    let message = err
        .get("message")
        .or_else(|| err.get("detail"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            code.as_deref()
                .map(|c| format!("OpenCode error ({c})"))
                .unwrap_or_else(|| "OpenCode execution failed".to_owned())
        });
    (code, message)
}

fn extract_v2_tokens(tokens: &Value) -> Option<(u64, u64)> {
    let input = tokens
        .get("input")
        .or_else(|| tokens.get("inputTokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(
            tokens
                .get("cache")
                .and_then(|c| c.get("read"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
        );
    let output = tokens
        .get("output")
        .or_else(|| tokens.get("outputTokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(tokens.get("reasoning").and_then(Value::as_u64).unwrap_or(0));
    (input > 0 || output > 0).then_some((input, output))
}

fn unwrap_sse_event<'a>(
    payload: &'a Value,
    event_name: Option<&'a str>,
) -> (Option<&'a str>, &'a Value) {
    // OpenCode v2 /global/event wraps payloads as { directory, payload: { type, properties } }.
    if let Some(inner) = payload.get("payload").filter(|p| p.is_object()) {
        let ty = inner
            .get("type")
            .and_then(Value::as_str)
            .or_else(|| payload.get("type").and_then(Value::as_str))
            .or(event_name);
        return (ty, inner);
    }
    // OpenCode v2.7.0 /api/event wraps payloads as { id, created, type, location, data: { ... } }.
    if let Some(data) = payload.get("data").filter(|d| d.is_object()) {
        let ty = payload
            .get("type")
            .and_then(Value::as_str)
            .or_else(|| data.get("type").and_then(Value::as_str))
            .or(event_name);
        return (ty, data);
    }
    let ty = payload.get("type").and_then(Value::as_str).or(event_name);
    (ty, payload)
}

fn event_matches_session(inner: &Value, session_id: &str) -> bool {
    let props = inner.get("properties").unwrap_or(inner);
    let sid = props
        .get("sessionID")
        .or_else(|| props.get("sessionId"))
        .or_else(|| {
            props
                .get("info")
                .and_then(|i| i.get("sessionID").or_else(|| i.get("sessionId")))
        })
        .or_else(|| {
            props
                .get("part")
                .and_then(|p| p.get("sessionID").or_else(|| p.get("sessionId")))
        })
        .or_else(|| {
            props
                .get("form")
                .and_then(|f| f.get("sessionID").or_else(|| f.get("sessionId")))
        })
        .or_else(|| {
            props
                .get("message")
                .and_then(|m| m.get("sessionID").or_else(|| m.get("sessionId")))
        })
        .or_else(|| {
            props
                .get("request")
                .and_then(|r| r.get("sessionID").or_else(|| r.get("sessionId")))
        })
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
            let sse_rel = self.sse_path();
            let sse_url = join_url(self.service.source.url(), &sse_rel);
            let auth = self.auth_header();
            let mut sse_headers = Vec::new();
            if let Some(ref a) = auth {
                sse_headers.push(("Authorization", a.as_str()));
            }
            let mut sse =
                match SseStream::connect(&sse_url, &sse_headers, self.request_timeout, &turn_cancel)
                    .await
                {
                    Ok(s) => Some(s),
                    Err(_) if sse_rel == "/global/event" => {
                        let fb = join_url(self.service.source.url(), "/event");
                        SseStream::connect(&fb, &sse_headers, self.request_timeout, &turn_cancel)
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
            let mut text_buffers: HashMap<String, String> = HashMap::new();
            let mut reasoning_buffers: HashMap<String, String> = HashMap::new();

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
                                "server.connected"
                                | "session.execution.started"
                                | "session.step.started" => {}
                                "session.execution.completed"
                                | "session.execution.succeeded" => {
                                    saw_terminal_sse = true;
                                    break;
                                }
                                "session.execution.failed" => {
                                    saw_terminal_sse = true;
                                    let (err_code, err_msg) = props
                                        .get("error")
                                        .filter(|e| !e.is_null())
                                        .map(extract_v2_error)
                                        .unwrap_or_else(|| {
                                            (None, "OpenCode execution failed".to_owned())
                                        });
                                    let _ = self.events_tx.send(AgentStreamEvent::TimelineItem {
                                        item: json!({
                                            "type": "error",
                                            "code": err_code,
                                            "message": err_msg,
                                        }),
                                        turn_id: Some(turn_id.clone()),
                                        turn_trigger: false,
                                        client_message_id: None,
                                        identity: Some(format!("oc-err-{turn_id}")),
                                    });
                                    turn_error = Some(err_msg);
                                    break;
                                }
                                "session.execution.interrupted" => {
                                    let reason = props.get("reason").and_then(Value::as_str);
                                    if reason != Some("shutdown") {
                                        saw_terminal_sse = true;
                                        interrupted = true;
                                        break;
                                    }
                                }
                                "session.step.completed" | "session.step.ended" => {
                                    if let Some(tokens) = props.get("tokens")
                                        && let Some((input_tokens, output_tokens)) =
                                            extract_v2_tokens(tokens)
                                    {
                                        let _ = self.events_tx.send(
                                            AgentStreamEvent::UsageUpdated {
                                                input_tokens,
                                                output_tokens,
                                            },
                                        );
                                    }
                                }
                                "session.step.failed" => {
                                    if let Some(tokens) = props.get("tokens")
                                        && let Some((input_tokens, output_tokens)) =
                                            extract_v2_tokens(tokens)
                                    {
                                        let _ = self.events_tx.send(
                                            AgentStreamEvent::UsageUpdated {
                                                input_tokens,
                                                output_tokens,
                                            },
                                        );
                                    }
                                    if let Some(err) =
                                        props.get("error").filter(|e| !e.is_null())
                                    {
                                        let (err_code, err_msg) = extract_v2_error(err);
                                        let _ = self.events_tx.send(
                                            AgentStreamEvent::TimelineItem {
                                                item: json!({
                                                    "type": "error",
                                                    "code": err_code,
                                                    "message": err_msg,
                                                }),
                                                turn_id: Some(turn_id.clone()),
                                                turn_trigger: false,
                                                client_message_id: None,
                                                identity: Some(format!("oc-err-{turn_id}")),
                                            },
                                        );
                                        turn_error = Some(err_msg);
                                    }
                                }
                                "session.text.started" => {
                                    let msg_id = props
                                        .get("assistantMessageID")
                                        .or_else(|| props.get("messageID"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("msg");
                                    let ordinal = props
                                        .get("ordinal")
                                        .and_then(Value::as_u64)
                                        .unwrap_or(0);
                                    text_buffers.insert(format!("{msg_id}:{ordinal}"), String::new());
                                }
                                "session.reasoning.started" => {
                                    let msg_id = props
                                        .get("assistantMessageID")
                                        .or_else(|| props.get("messageID"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("msg");
                                    let ordinal = props
                                        .get("ordinal")
                                        .and_then(Value::as_u64)
                                        .unwrap_or(0);
                                    reasoning_buffers
                                        .insert(format!("{msg_id}:{ordinal}"), String::new());
                                }
                                "session.text.delta" => {
                                    if let Some(delta) = props.get("delta").and_then(Value::as_str)
                                        && !delta.is_empty()
                                    {
                                        let msg_id = props
                                            .get("assistantMessageID")
                                            .or_else(|| props.get("messageID"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("msg");
                                        let ordinal = props
                                            .get("ordinal")
                                            .and_then(Value::as_u64)
                                            .unwrap_or(0);
                                        let key = format!("{msg_id}:{ordinal}");
                                        let buf = text_buffers.entry(key.clone()).or_default();
                                        buf.push_str(delta);
                                        saw_assistant_text = true;
                                        let _ = self.events_tx.send(
                                            AgentStreamEvent::TimelineItem {
                                                item: json!({
                                                    "type": "assistant_message",
                                                    "messageId": msg_id,
                                                    "text": buf.clone(),
                                                }),
                                                turn_id: Some(turn_id.clone()),
                                                turn_trigger: false,
                                                client_message_id: None,
                                                identity: Some(format!("oc-text:{key}")),
                                            },
                                        );
                                    }
                                }
                                "session.reasoning.delta" => {
                                    if let Some(delta) = props.get("delta").and_then(Value::as_str)
                                        && !delta.is_empty()
                                    {
                                        let msg_id = props
                                            .get("assistantMessageID")
                                            .or_else(|| props.get("messageID"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("msg");
                                        let ordinal = props
                                            .get("ordinal")
                                            .and_then(Value::as_u64)
                                            .unwrap_or(0);
                                        let key = format!("{msg_id}:{ordinal}");
                                        let buf = reasoning_buffers.entry(key.clone()).or_default();
                                        buf.push_str(delta);
                                        let _ = self.events_tx.send(
                                            AgentStreamEvent::TimelineItem {
                                                item: json!({
                                                    "type": "reasoning",
                                                    "text": buf.clone(),
                                                }),
                                                turn_id: Some(turn_id.clone()),
                                                turn_trigger: false,
                                                client_message_id: None,
                                                identity: Some(format!("oc-reason:{key}")),
                                            },
                                        );
                                    }
                                }
                                "message.part.delta" => {
                                    if let Some(delta) = props.get("delta").and_then(Value::as_str)
                                        && !delta.is_empty()
                                    {
                                        let msg_id = props
                                            .get("assistantMessageID")
                                            .or_else(|| props.get("messageID"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("msg");
                                        let part_id = props
                                            .get("partID")
                                            .or_else(|| props.get("id"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("0");
                                        let field = props
                                            .get("field")
                                            .and_then(Value::as_str)
                                            .unwrap_or("text");
                                        let key = format!("{msg_id}:{part_id}");
                                        if field == "reasoning" {
                                            let buf =
                                                reasoning_buffers.entry(key.clone()).or_default();
                                            buf.push_str(delta);
                                            let _ = self.events_tx.send(
                                                AgentStreamEvent::TimelineItem {
                                                    item: json!({
                                                        "type": "reasoning",
                                                        "text": buf.clone(),
                                                    }),
                                                    turn_id: Some(turn_id.clone()),
                                                    turn_trigger: false,
                                                    client_message_id: None,
                                                    identity: Some(format!("oc-reason:{key}")),
                                                },
                                            );
                                        } else {
                                            let buf = text_buffers.entry(key.clone()).or_default();
                                            buf.push_str(delta);
                                            saw_assistant_text = true;
                                            let _ = self.events_tx.send(
                                                AgentStreamEvent::TimelineItem {
                                                    item: json!({
                                                        "type": "assistant_message",
                                                        "messageId": msg_id,
                                                        "text": buf.clone(),
                                                    }),
                                                    turn_id: Some(turn_id.clone()),
                                                    turn_trigger: false,
                                                    client_message_id: None,
                                                    identity: Some(format!("oc-text:{key}")),
                                                },
                                            );
                                        }
                                    }
                                }
                                "message.updated" => {
                                    let info = props.get("info").unwrap_or(props);
                                    if let Some(tokens) = info.get("tokens")
                                        && let Some((input_tokens, output_tokens)) =
                                            extract_v2_tokens(tokens)
                                    {
                                        let _ = self.events_tx.send(
                                            AgentStreamEvent::UsageUpdated {
                                                input_tokens,
                                                output_tokens,
                                            },
                                        );
                                    }
                                    if let Some(err) = info.get("error").filter(|e| !e.is_null()) {
                                        let (err_code, err_msg) = extract_v2_error(err);
                                        let _ = self.events_tx.send(
                                            AgentStreamEvent::TimelineItem {
                                                item: json!({
                                                    "type": "error",
                                                    "code": err_code,
                                                    "message": err_msg,
                                                }),
                                                turn_id: Some(turn_id.clone()),
                                                turn_trigger: false,
                                                client_message_id: None,
                                                identity: Some(format!("oc-err-{turn_id}")),
                                            },
                                        );
                                        turn_error = Some(err_msg);
                                    }
                                }
                                "message.part.updated"
                                | "message.part.added"
                                | "message.part.created" => {
                                    let part = props.get("part").unwrap_or(props);
                                    let part_type = part
                                        .get("type")
                                        .and_then(Value::as_str)
                                        .unwrap_or("text");
                                    let identity = part
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .map(ToOwned::to_owned);
                                    match part_type {
                                        "reasoning" => {
                                            if let Some(text) =
                                                part.get("text").and_then(Value::as_str)
                                            {
                                                let _ = self.events_tx.send(
                                                    AgentStreamEvent::TimelineItem {
                                                        item: json!({
                                                            "type": "reasoning",
                                                            "text": text,
                                                        }),
                                                        turn_id: Some(turn_id.clone()),
                                                        turn_trigger: false,
                                                        client_message_id: None,
                                                        identity,
                                                    },
                                                );
                                            }
                                        }
                                        "tool" => {
                                            let call_id = part
                                                .get("callID")
                                                .or_else(|| part.get("id"))
                                                .and_then(Value::as_str)
                                                .unwrap_or("tool")
                                                .to_owned();
                                            let tool_name = part
                                                .get("tool")
                                                .or_else(|| part.get("name"))
                                                .and_then(Value::as_str)
                                                .unwrap_or("tool")
                                                .to_owned();
                                            let state_obj =
                                                part.get("state").unwrap_or(&Value::Null);
                                            let status = state_obj
                                                .get("status")
                                                .and_then(Value::as_str)
                                                .unwrap_or("running");
                                            let _ = self.events_tx.send(
                                                AgentStreamEvent::TimelineItem {
                                                    item: json!({
                                                        "type": "tool_call",
                                                        "callId": call_id,
                                                        "name": tool_name,
                                                        "status": status,
                                                        "input": state_obj.get("input").cloned().unwrap_or(Value::Null),
                                                        "output": state_obj.get("output").cloned().unwrap_or(Value::Null),
                                                        "error": state_obj.get("error").cloned().unwrap_or(Value::Null),
                                                    }),
                                                    turn_id: Some(turn_id.clone()),
                                                    turn_trigger: false,
                                                    client_message_id: None,
                                                    identity: Some(format!("oc-tool:{call_id}")),
                                                },
                                            );
                                        }
                                        "step-finish" => {
                                            if let Some(tokens) = part.get("tokens")
                                                && let Some((input_tokens, output_tokens)) =
                                                    extract_v2_tokens(tokens)
                                            {
                                                let _ = self.events_tx.send(
                                                    AgentStreamEvent::UsageUpdated {
                                                        input_tokens,
                                                        output_tokens,
                                                    },
                                                );
                                            }
                                        }
                                        _ => {
                                            if let Some(text) =
                                                part.get("text").and_then(Value::as_str)
                                            {
                                                saw_assistant_text = true;
                                                let _ = self.events_tx.send(
                                                    AgentStreamEvent::TimelineItem {
                                                        item: json!({
                                                            "type": "assistant_message",
                                                            "text": text,
                                                        }),
                                                        turn_id: Some(turn_id.clone()),
                                                        turn_trigger: false,
                                                        client_message_id: None,
                                                        identity,
                                                    },
                                                );
                                            }
                                        }
                                    }
                                }
                                "permission.updated" | "permission.asked" => {
                                    let perm_id = props
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .unwrap_or("perm-unknown")
                                        .to_owned();
                                    if self.auto_accept_enabled() {
                                        let auto_cancel = CancellationToken::new();
                                        let _ = self
                                            .send_permission_reply(
                                                &perm_id,
                                                "once",
                                                None,
                                                &auto_cancel,
                                            )
                                            .await;
                                        let _ = self.events_tx.send(
                                            AgentStreamEvent::PermissionResolved {
                                                permission_id: perm_id,
                                                option_id: Some("once".to_owned()),
                                                cancelled: false,
                                                auto_denied_for_steer: false,
                                                message: None,
                                            },
                                        );
                                        continue;
                                    }
                                    let tool_name = props
                                        .get("tool")
                                        .or_else(|| props.get("permission"))
                                        .or_else(|| props.get("action"))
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
                                                description: props
                                                    .get("message")
                                                    .and_then(Value::as_str)
                                                    .map(ToOwned::to_owned),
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
                                    if matches!(status, Some("error") | Some("failed")) {
                                        saw_terminal_sse = true;
                                        if let Some(err) =
                                            props.get("error").filter(|e| !e.is_null())
                                        {
                                            let (err_code, err_msg) = extract_v2_error(err);
                                            let _ = self.events_tx.send(
                                                AgentStreamEvent::TimelineItem {
                                                    item: json!({
                                                        "type": "error",
                                                        "code": err_code,
                                                        "message": err_msg,
                                                    }),
                                                    turn_id: Some(turn_id.clone()),
                                                    turn_trigger: false,
                                                    client_message_id: None,
                                                    identity: Some(format!("oc-err-{turn_id}")),
                                                },
                                            );
                                            turn_error = Some(err_msg);
                                        } else if turn_error.is_none() {
                                            turn_error =
                                                Some("OpenCode session failed".to_owned());
                                        }
                                        break;
                                    }
                                }
                                "session.idle" => {
                                    saw_terminal_sse = true;
                                    break;
                                }
                                "session.error" => {
                                    saw_terminal_sse = true;
                                    let (err_code, err_msg) = props
                                        .get("error")
                                        .filter(|e| !e.is_null())
                                        .map(extract_v2_error)
                                        .unwrap_or_else(|| {
                                            (None, "OpenCode session error".to_owned())
                                        });
                                    let _ = self.events_tx.send(AgentStreamEvent::TimelineItem {
                                        item: json!({
                                            "type": "error",
                                            "code": err_code,
                                            "message": err_msg,
                                        }),
                                        turn_id: Some(turn_id.clone()),
                                        turn_trigger: false,
                                        client_message_id: None,
                                        identity: Some(format!("oc-err-{turn_id}")),
                                    });
                                    turn_error = Some(err_msg);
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
            let turn_cancel = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.status = AgentStatus::Idle;
                guard.active_turn_id = None;
                guard.active_turn_cancel.take()
            };
            if let Some(tok) = turn_cancel {
                tok.cancel();
            }

            let cancel = CancellationToken::new();
            let prefix = self.api_prefix();
            let auth = self.auth_header();
            let mut headers = Vec::new();
            if let Some(ref a) = auth {
                headers.push(("Authorization", a.as_str()));
            }
            let candidates = if prefix == "/api" {
                vec![
                    format!("/api/session/{}/interrupt", self.session_id),
                    format!("/api/session/{}/abort", self.session_id),
                ]
            } else {
                vec![
                    format!("{prefix}/session/{}/abort", self.session_id),
                    format!("{prefix}/session/{}/interrupt", self.session_id),
                ]
            };
            let mut abort_ok = false;
            for path in candidates {
                let url = join_url(self.service.source.url(), &path);
                if let Ok(resp) =
                    post_json(&url, &json!({}), &headers, self.request_timeout, &cancel).await
                {
                    if resp.is_success() {
                        abort_ok = true;
                        break;
                    }
                    if resp.status != 404 {
                        break;
                    }
                }
            }

            // Reconcile persisted message log with bounded retries before settling cancel epoch.
            for attempt in 0..10 {
                if let Some(log) = self.reconcile_message_log(&cancel).await
                    && (log.is_terminal || attempt >= 2)
                {
                    if abort_ok && (log.is_terminal || prefix == "/api") {
                        self.cancel_gate.settle_up_to(epoch);
                    }
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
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
            let resp = self
                .send_permission_reply(
                    &response.permission_id,
                    reply,
                    response.message.as_deref(),
                    &cancel,
                )
                .await?;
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
        Box::pin(async move {
            if let Some(raw_auto) = options.get("auto_accept")
                && !raw_auto.is_null()
                && !raw_auto.is_boolean()
            {
                return Err(AgentProviderError::Other {
                    code: "provider_options_invalid",
                    message: "OpenCode option 'auto_accept' must be a boolean".to_owned(),
                });
            }
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(m) = options.get("model").and_then(Value::as_str) {
                guard.model = Some(m.to_owned());
            }
            if let Some(md) = options.get("mode").and_then(Value::as_str) {
                guard.mode = Some(md.to_owned());
            }
            if let Some(t) = options
                .get("thinking")
                .or_else(|| options.get("variant"))
                .and_then(Value::as_str)
            {
                guard.thinking = Some(t.to_owned());
            }
            guard.options.extend(options);
            Ok(())
        })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let thinking = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.model = Some(model.clone());
                guard.thinking.clone()
            };
            if self.api_prefix() == "/api"
                && let Some(mref) = build_v2_model_ref(&model, thinking.as_deref())
            {
                let url = join_url(
                    self.service.source.url(),
                    &format!("/api/session/{}/model", self.session_id),
                );
                let auth = self.auth_header();
                let mut headers = Vec::new();
                if let Some(ref a) = auth {
                    headers.push(("Authorization", a.as_str()));
                }
                let cancel = CancellationToken::new();
                if let Ok(resp) = post_json(
                    &url,
                    &json!({ "model": mref }),
                    &headers,
                    self.request_timeout,
                    &cancel,
                )
                .await
                    && !resp.is_success()
                    && resp.status != 404
                {
                    return Err(AgentProviderError::Other {
                        code: "opencode_set_model_failed",
                        message: format!("OpenCode /model returned HTTP {}", resp.status),
                    });
                }
            }
            Ok(())
        })
    }

    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).mode = Some(mode.clone());
            if self.api_prefix() == "/api" {
                let url = join_url(
                    self.service.source.url(),
                    &format!("/api/session/{}/agent", self.session_id),
                );
                let auth = self.auth_header();
                let mut headers = Vec::new();
                if let Some(ref a) = auth {
                    headers.push(("Authorization", a.as_str()));
                }
                let cancel = CancellationToken::new();
                if let Ok(resp) = post_json(
                    &url,
                    &json!({ "agent": mode }),
                    &headers,
                    self.request_timeout,
                    &cancel,
                )
                .await
                    && !resp.is_success()
                    && resp.status != 404
                {
                    return Err(AgentProviderError::Other {
                        code: "opencode_set_mode_failed",
                        message: format!("OpenCode /agent returned HTTP {}", resp.status),
                    });
                }
            }
            Ok(())
        })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let model = {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.thinking = thinking.clone();
                guard.model.clone()
            };
            if self.api_prefix() == "/api"
                && let Some(ref m) = model
                && let Some(mref) = build_v2_model_ref(m, thinking.as_deref())
            {
                let url = join_url(
                    self.service.source.url(),
                    &format!("/api/session/{}/model", self.session_id),
                );
                let auth = self.auth_header();
                let mut headers = Vec::new();
                if let Some(ref a) = auth {
                    headers.push(("Authorization", a.as_str()));
                }
                let cancel = CancellationToken::new();
                if let Ok(resp) = post_json(
                    &url,
                    &json!({ "model": mref }),
                    &headers,
                    self.request_timeout,
                    &cancel,
                )
                .await
                    && !resp.is_success()
                    && resp.status != 404
                {
                    return Err(AgentProviderError::Other {
                        code: "opencode_set_thinking_failed",
                        message: format!("OpenCode /model returned HTTP {}", resp.status),
                    });
                }
            }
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

    fn initial_replay_items(&self) -> Vec<Value> {
        self.initial_replay_items
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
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

pub(crate) fn parse_opencode_replay_items(payload: &Value) -> Vec<Value> {
    let messages = payload
        .as_array()
        .or_else(|| payload.get("data").and_then(Value::as_array))
        .or_else(|| payload.get("messages").and_then(Value::as_array));
    let Some(list) = messages else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for msg in list {
        let info = msg.get("info").unwrap_or(msg);
        let role = info
            .get("role")
            .or_else(|| info.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if role == "user" {
            let text = msg
                .get("parts")
                .and_then(Value::as_array)
                .map(|parts| {
                    parts
                        .iter()
                        .filter_map(|p| p.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .or_else(|| msg.get("text").and_then(Value::as_str).map(ToOwned::to_owned))
                .unwrap_or_default();
            if !text.trim().is_empty() {
                items.push(json!({
                    "type": "user_message",
                    "text": text,
                }));
            }
        } else if role == "assistant" {
            if let Some(parts) = msg.get("parts").and_then(Value::as_array) {
                for part in parts {
                    match part.get("type").and_then(Value::as_str).unwrap_or("text") {
                        "reasoning" => {
                            if let Some(text) = part.get("text").and_then(Value::as_str)
                                && !text.trim().is_empty()
                            {
                                items.push(json!({
                                    "type": "reasoning",
                                    "text": text,
                                }));
                            }
                        }
                        "tool" => {
                            let call_id = part
                                .get("callID")
                                .or_else(|| part.get("id"))
                                .and_then(Value::as_str)
                                .unwrap_or("tool");
                            let name = part
                                .get("tool")
                                .and_then(Value::as_str)
                                .unwrap_or("tool");
                            let state = part.get("state").unwrap_or(&Value::Null);
                            items.push(json!({
                                "type": "tool_call",
                                "callId": call_id,
                                "name": name,
                                "status": state.get("status").and_then(Value::as_str).unwrap_or("completed"),
                                "input": state.get("input").cloned().unwrap_or(Value::Null),
                                "output": state.get("output").cloned().unwrap_or(Value::Null),
                            }));
                        }
                        _ => {
                            if let Some(text) = part.get("text").and_then(Value::as_str)
                                && !text.trim().is_empty()
                            {
                                items.push(json!({
                                    "type": "assistant_message",
                                    "text": text,
                                }));
                            }
                        }
                    }
                }
            } else if let Some(text) = msg.get("text").and_then(Value::as_str)
                && !text.trim().is_empty()
            {
                items.push(json!({
                    "type": "assistant_message",
                    "text": text,
                }));
            }
        }
    }
    items
}
