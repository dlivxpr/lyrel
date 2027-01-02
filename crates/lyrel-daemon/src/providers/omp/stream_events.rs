//! OMP RPC stream event translation, tool registration, and catalog parsing helpers.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use super::provider::*;
use super::session::*;
use crate::agents::{
    AgentModeDefinition, AgentModelDefinition, AgentProviderError, AgentSessionConfig,
    AgentSlashCommand, AgentStatus, AgentStreamEvent, AgentThinkingOption, PermissionOption,
    PermissionOptionKind, PermissionRequest, ProviderControlDefinition,
};
use crate::mcp_tools::{AgentMcpBinding, LyrelToolCatalog, ToolCallError};
use crate::providers::jsonl_rpc::{JsonlRpcError, JsonlRpcEvent, JsonlRpcProcess};

pub(super) async fn handle_omp_event(
    state: &Arc<Mutex<OmpSessionState>>,
    events: &broadcast::Sender<AgentStreamEvent>,
    proc: &Arc<JsonlRpcProcess>,
    catalog: &Arc<LyrelToolCatalog>,
    binding: &AgentMcpBinding,
    msg: &Value,
) {
    let mtype = msg.get("type").and_then(Value::as_str).unwrap_or_default();
    match mtype {
        "host_tool_call" => {
            let call_id = msg
                .get("id")
                .and_then(|v| {
                    v.as_str()
                        .map(ToOwned::to_owned)
                        .or_else(|| Some(v.to_string()))
                })
                .unwrap_or_default();
            let tool_name = msg
                .get("name")
                .or_else(|| msg.get("toolName"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let args = msg
                .get("arguments")
                .or_else(|| msg.get("input"))
                .cloned()
                .unwrap_or_else(|| json!({}));

            let reply = match catalog.invoke(binding, tool_name, args) {
                Ok(data) => json!({
                    "type": "host_tool_result",
                    "id": call_id,
                    "ok": true,
                    "result": data,
                }),
                Err(err) => {
                    let code = err.code();
                    let message = err.message();
                    let denied = matches!(err, ToolCallError::Denied { .. });
                    json!({
                        "type": "host_tool_result",
                        "id": call_id,
                        "ok": false,
                        "denied": denied,
                        "error": { "code": code, "message": message },
                    })
                }
            };
            let _ = proc.send_notification(reply).await;
        }
        "child_session"
        | "child_session_started"
        | "child_session_event"
        | "child_session_ended" => {
            let Some(subagent_id) = msg
                .get("childSessionId")
                .or_else(|| msg.get("subagentId"))
                .or_else(|| msg.get("sessionId"))
                .or_else(|| msg.get("id"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
            else {
                return;
            };
            let title_opt = msg
                .get("title")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let retired = mtype == "child_session_ended"
                || msg
                    .get("retired")
                    .or_else(|| msg.get("completed"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                || matches!(
                    msg.get("status").and_then(Value::as_str),
                    Some("completed" | "failed" | "cancelled" | "retired")
                );

            let (title, turn_id) = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                let entry = st
                    .child_sessions
                    .entry(subagent_id.clone())
                    .or_insert_with(|| title_opt.clone());
                if title_opt.is_some() {
                    *entry = title_opt.clone();
                }
                let t = entry.clone();
                if retired {
                    st.child_sessions.remove(&subagent_id);
                }
                (t, st.active_turn_id.clone())
            };

            let item = msg.get("item").cloned().unwrap_or_else(|| msg.clone());
            let _ = events.send(AgentStreamEvent::SubagentTimelineItem {
                subagent_id,
                title,
                item,
                turn_id,
                retired,
            });
        }
        "async_job_started" | "background_job_started" => {
            if let Some(job_id) = msg
                .get("jobId")
                .or_else(|| msg.get("job_id"))
                .or_else(|| msg.get("id"))
                .and_then(Value::as_str)
            {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.pending_jobs.insert(job_id.to_owned());
                st.is_settled = false;
            }
        }
        "async_job_completed"
        | "async_job_failed"
        | "async_job_cancelled"
        | "background_job_done" => {
            if let Some(job_id) = msg
                .get("jobId")
                .or_else(|| msg.get("job_id"))
                .or_else(|| msg.get("id"))
                .and_then(Value::as_str)
            {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.pending_jobs.remove(job_id);
                if st.pending_jobs.is_empty() && st.status != AgentStatus::Running {
                    st.is_settled = true;
                }
            }
        }
        "settled" | "agent_settled" => {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.is_settled = st.pending_jobs.is_empty();
        }
        "extension_ui_request" | "permission_request" => {
            let method = msg
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if mtype == "extension_ui_request" {
                match method {
                    "notify" => {
                        if let Some(message) = msg
                            .get("message")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                        {
                            let turn_id = state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .active_turn_id
                                .clone();
                            let _ = events.send(AgentStreamEvent::TimelineItem {
                                item: json!({
                                    "type": "extension_ui_notice",
                                    "method": "notify",
                                    "title": msg.get("title"),
                                    "message": message,
                                    "notifyType": msg.get("notifyType"),
                                }),
                                turn_id,
                                turn_trigger: false,
                                client_message_id: None,
                                identity: msg
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .map(|id| format!("omp-ui:{id}")),
                            });
                        }
                        return;
                    }
                    "setStatus" | "cancel" => {
                        return;
                    }
                    "setWidget" | "setTitle" | "setEditorText" | "set_editor_text" => {
                        if let Some(req_id) = msg.get("id").and_then(Value::as_str) {
                            let _ = proc
                                .send_notification(json!({
                                    "type": "extension_ui_response",
                                    "id": req_id,
                                    "cancelled": true,
                                }))
                                .await;
                        }
                        return;
                    }
                    _ => {}
                }
            }
            let Some(req_id) = msg.get("id").and_then(Value::as_str) else {
                return;
            };
            let (agent_id, turn_id) = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.pending_permissions.insert(req_id.to_owned());
                (st.session_id.clone(), st.active_turn_id.clone())
            };
            let _ = events.send(AgentStreamEvent::PermissionRequested {
                request: PermissionRequest {
                    permission_id: req_id.to_owned(),
                    agent_id,
                    turn_id,
                    tool_name: msg
                        .get("toolName")
                        .and_then(Value::as_str)
                        .unwrap_or("omp:permission")
                        .to_owned(),
                    title: msg
                        .get("title")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    description: msg
                        .get("message")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    input: msg.clone(),
                    options: vec![
                        PermissionOption {
                            option_id: "allow".to_owned(),
                            label: "Allow".to_owned(),
                            kind: PermissionOptionKind::AllowOnce,
                            description: None,
                        },
                        PermissionOption {
                            option_id: "deny".to_owned(),
                            label: "Deny".to_owned(),
                            kind: PermissionOptionKind::RejectOnce,
                            description: None,
                        },
                    ],
                    is_question: false,
                    questions: Vec::new(),
                },
            });
        }
        "message_update" => {
            let Some(ev) = msg
                .get("assistantMessageEvent")
                .or_else(|| msg.get("event"))
            else {
                return;
            };
            let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or_default();
            let content_idx = ev.get("contentIndex").and_then(Value::as_u64).unwrap_or(0);
            match ev_type {
                "thinking_start" | "thinking_delta" | "thinking_end" => {
                    let (turn_id, full_text) = {
                        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                        let tid = st.active_turn_id.clone();
                        let entry = st.streaming_thinking.entry(content_idx).or_default();
                        if ev_type == "thinking_delta" {
                            if let Some(delta) = ev.get("delta").and_then(Value::as_str) {
                                entry.push_str(delta);
                            }
                        } else if ev_type == "thinking_end"
                            && let Some(content) = ev.get("content").and_then(Value::as_str)
                        {
                            *entry = content.to_owned();
                        }
                        (tid, entry.clone())
                    };
                    if full_text.is_empty() {
                        return;
                    }
                    let turn_key = turn_id.as_deref().unwrap_or("turn");
                    let identity = Some(format!("omp-thinking:{turn_key}:{content_idx}"));
                    let _ = events.send(AgentStreamEvent::TimelineItem {
                        item: json!({
                            "type": "reasoning",
                            "text": full_text,
                            "contentIndex": content_idx,
                        }),
                        turn_id,
                        turn_trigger: false,
                        client_message_id: None,
                        identity,
                    });
                }
                "text_start" | "text_delta" | "text_end" => {
                    let (turn_id, full_text) = {
                        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                        let tid = st.active_turn_id.clone();
                        let entry = st.streaming_text.entry(content_idx).or_default();
                        if ev_type == "text_delta" {
                            if let Some(delta) = ev.get("delta").and_then(Value::as_str) {
                                entry.push_str(delta);
                            }
                        } else if ev_type == "text_end"
                            && let Some(content) = ev.get("content").and_then(Value::as_str)
                        {
                            *entry = content.to_owned();
                        }
                        (tid, entry.clone())
                    };
                    if full_text.is_empty() {
                        return;
                    }
                    let turn_key = turn_id.as_deref().unwrap_or("turn");
                    let msg_id = msg
                        .get("message")
                        .and_then(|m| m.get("responseId"))
                        .and_then(Value::as_str)
                        .map(|r| format!("{r}:{content_idx}"))
                        .unwrap_or_else(|| format!("omp-msg:{turn_key}:{content_idx}"));
                    let identity = Some(format!("omp-text:{turn_key}:{content_idx}"));
                    let _ = events.send(AgentStreamEvent::TimelineItem {
                        item: json!({
                            "type": "assistant_message",
                            "text": full_text,
                            "messageId": msg_id,
                        }),
                        turn_id,
                        turn_trigger: false,
                        client_message_id: None,
                        identity,
                    });
                }
                _ => {}
            }
        }
        "tool_execution_start" => {
            let tool_name = msg
                .get("toolName")
                .or_else(|| msg.get("tool_name"))
                .and_then(Value::as_str)
                .unwrap_or("tool");
            let tool_call_id = msg
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or(tool_name)
                .to_owned();
            let args = msg.get("args").cloned().unwrap_or(Value::Null);
            let title = tool_name.to_owned();
            let turn_id = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.active_tools.insert(
                    tool_call_id.clone(),
                    ActiveOmpTool {
                        name: tool_name.to_owned(),
                        title: title.clone(),
                        args: args.clone(),
                    },
                );
                st.active_turn_id.clone()
            };
            let _ = events.send(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "tool_call",
                    "callId": tool_call_id,
                    "toolCallId": tool_call_id,
                    "name": tool_name,
                    "toolName": tool_name,
                    "title": title,
                    "status": "running",
                    "input": args,
                }),
                turn_id,
                turn_trigger: false,
                client_message_id: None,
                identity: Some(format!("omp-tool:{tool_call_id}")),
            });
        }
        "tool_execution_end" => {
            let tool_call_id = msg
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_owned();
            let is_error = msg.get("isError").and_then(Value::as_bool).unwrap_or(false);
            let result_val = msg.get("result").cloned().unwrap_or(Value::Null);
            let (turn_id, prior) = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                let prev = st.active_tools.remove(&tool_call_id);
                (st.active_turn_id.clone(), prev)
            };
            let tool_name = prior
                .as_ref()
                .map(|p| p.name.clone())
                .or_else(|| {
                    msg.get("toolName")
                        .or_else(|| msg.get("tool_name"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| "tool".to_owned());
            let title = prior
                .as_ref()
                .map(|p| p.title.clone())
                .unwrap_or_else(|| tool_name.clone());
            let args = prior
                .as_ref()
                .map(|p| p.args.clone())
                .unwrap_or(Value::Null);
            let status = if is_error { "failed" } else { "completed" };
            let _ = events.send(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "tool_call",
                    "callId": tool_call_id,
                    "toolCallId": tool_call_id,
                    "name": tool_name,
                    "toolName": tool_name,
                    "title": title,
                    "status": status,
                    "input": args,
                    "output": result_val,
                }),
                turn_id,
                turn_trigger: false,
                client_message_id: None,
                identity: Some(format!("omp-tool:{tool_call_id}")),
            });
        }
        "message_end" | "usage" | "turn_completed" => {
            if let Some((input_tokens, output_tokens)) = extract_omp_usage(msg) {
                let _ = events.send(AgentStreamEvent::UsageUpdated {
                    input_tokens,
                    output_tokens,
                });
            }
        }
        "agent_end" => {
            let (_, msg_error) = extract_omp_agent_end_outcome(msg);
            let has_err = msg_error.is_some() || msg.get("error").is_some_and(|v| !v.is_null());
            let explicitly_settled = msg
                .get("isSettled")
                .or_else(|| msg.get("is_settled"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            if st.active_turn_gen.is_none() {
                st.active_turn_id = None;
                st.status = if has_err {
                    AgentStatus::Error
                } else {
                    AgentStatus::Idle
                };
                st.is_settled = explicitly_settled && st.pending_jobs.is_empty();
            }
            st.active_tools.clear();
            st.streaming_text.clear();
            st.streaming_thinking.clear();
        }
        _ => {}
    }
}

/// Canonical OMP permission modes matching Paseo `OMP_MODES`.
pub(super) fn omp_modes() -> Vec<AgentModeDefinition> {
    vec![
        AgentModeDefinition {
            id: "full".to_owned(),
            label: "Full Access".to_owned(),
            description: Some(
                "Launches OMP with yolo approval mode so tools run without prompts.".to_owned(),
            ),
            ..Default::default()
        },
        AgentModeDefinition {
            id: "write".to_owned(),
            label: "Write Approval".to_owned(),
            description: Some(
                "Launches OMP with write approval mode — reads are free, writes require approval."
                    .to_owned(),
            ),
            ..Default::default()
        },
        AgentModeDefinition {
            id: "ask".to_owned(),
            label: "Always Ask".to_owned(),
            description: Some(
                "Launches OMP with always-ask approval mode for write and exec tools.".to_owned(),
            ),
            ..Default::default()
        },
    ]
}

pub(super) fn resolve_omp_approval_mode(mode: Option<&str>) -> (&'static str, &'static str) {
    match mode {
        Some("write") => ("write", "write"),
        Some("ask") | Some("plan") => ("ask", "always-ask"),
        _ => ("full", "yolo"),
    }
}

pub(super) async fn register_omp_host_tools(
    proc: &Arc<JsonlRpcProcess>,
    host_tools: &[Value],
) -> Result<(), AgentProviderError> {
    if let Err(err) = proc
        .request(json!({
            "type": "register_host_tools",
            "tools": host_tools,
        }))
        .await
    {
        let msg = err.to_string();
        if msg.contains("Unknown command") || msg.contains("unknown") {
            proc.request(json!({
                "type": "set_host_tools",
                "tools": host_tools,
            }))
            .await
            .map_err(map_rpc_error)?;
        } else {
            return Err(map_rpc_error(err));
        }
    }
    Ok(())
}

pub(super) fn spawn_omp_event_pump(
    proc: &Arc<JsonlRpcProcess>,
    pump_state: Arc<Mutex<OmpSessionState>>,
    pump_events: broadcast::Sender<AgentStreamEvent>,
    tool_catalog: Arc<LyrelToolCatalog>,
    binding: AgentMcpBinding,
) -> JoinHandle<()> {
    let mut rx = proc.subscribe();
    let pump_proc = Arc::clone(proc);
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(JsonlRpcEvent::Message(msg)) => {
                    handle_omp_event(
                        &pump_state,
                        &pump_events,
                        &pump_proc,
                        &tool_catalog,
                        &binding,
                        &msg,
                    )
                    .await;
                }
                Ok(JsonlRpcEvent::Exited { .. }) | Err(broadcast::error::RecvError::Closed) => {
                    let mut guard = pump_state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.status = AgentStatus::Closed;
                    guard.active_turn_id = None;
                    guard.active_turn_gen = None;
                    guard.pending_permissions.clear();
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
    })
}

pub(crate) fn extract_custom_env_and_args(
    provider_options: &BTreeMap<String, Value>,
) -> (BTreeMap<String, String>, Vec<String>) {
    let mut env = BTreeMap::new();
    if let Some(obj) = provider_options
        .get("customEnv")
        .or_else(|| provider_options.get("custom_env"))
        .and_then(Value::as_object)
    {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                env.insert(k.clone(), s.to_owned());
            } else if !v.is_null() {
                env.insert(k.clone(), v.to_string());
            }
        }
    }
    let mut args = Vec::new();
    if let Some(arr) = provider_options
        .get("customArgs")
        .or_else(|| provider_options.get("custom_args"))
        .and_then(Value::as_array)
    {
        for item in arr {
            if let Some(s) = item.as_str() {
                args.push(s.to_owned());
            }
        }
    }
    (env, args)
}

pub(crate) fn merge_session_custom_env_and_args(
    config: &AgentSessionConfig,
) -> (BTreeMap<String, String>, Vec<String>) {
    let (mut env, mut args) = extract_custom_env_and_args(&config.provider_options);
    env.extend(
        config
            .custom_env
            .iter()
            .map(|(k, v)| (k.clone(), v.clone())),
    );
    args.extend(config.custom_args.iter().cloned());
    (env, args)
}

pub(super) fn extract_omp_custom_env_and_args(
    config: &AgentSessionConfig,
) -> (BTreeMap<String, String>, Vec<String>) {
    merge_session_custom_env_and_args(config)
}

pub(super) const OMP_THINKING_OPTIONS: [(&str, &str, bool); 9] = [
    ("auto", "Auto", false),
    ("off", "Off", false),
    ("minimal", "Minimal", false),
    ("low", "Low", false),
    ("medium", "Medium", true),
    ("high", "High", false),
    ("xhigh", "XHigh", false),
    ("max", "Max", false),
    ("persistent", "Persistent", false),
];

pub(super) fn resolve_omp_thinking_options(
    item: &Value,
) -> (Vec<AgentThinkingOption>, Option<String>) {
    let reasoning = item
        .get("reasoning")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !reasoning {
        return (Vec::new(), None);
    }
    let efforts: HashSet<String> = item
        .get("thinking")
        .and_then(|t| t.get("efforts"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let filtered: Vec<(&str, &str, bool)> = OMP_THINKING_OPTIONS
        .iter()
        .copied()
        .filter(|(id, _, _)| efforts.contains(*id))
        .collect();
    if filtered.is_empty() {
        let fallback = OMP_THINKING_OPTIONS
            .iter()
            .filter(|(id, _, _)| *id != "persistent")
            .map(|(id, label, is_def)| AgentThinkingOption {
                id: (*id).to_owned(),
                label: (*label).to_owned(),
                is_default: is_def.then_some(true),
            })
            .collect();
        return (fallback, Some("medium".to_owned()));
    }
    let reported_default = item
        .get("thinking")
        .and_then(|t| t.get("defaultLevel"))
        .and_then(Value::as_str);
    let default_id = reported_default
        .filter(|d| filtered.iter().any(|(id, _, _)| id == d))
        .unwrap_or(filtered[0].0)
        .to_owned();
    let mut options = Vec::with_capacity(filtered.len() + 1);
    let (auto_id, auto_label, _) = OMP_THINKING_OPTIONS[0];
    options.push(AgentThinkingOption {
        id: auto_id.to_owned(),
        label: auto_label.to_owned(),
        is_default: (default_id == auto_id).then_some(true),
    });
    for (id, label, _) in filtered {
        if id == "auto" {
            continue;
        }
        options.push(AgentThinkingOption {
            id: id.to_owned(),
            label: label.to_owned(),
            is_default: (default_id == id).then_some(true),
        });
    }
    (options, Some(default_id))
}

pub(super) fn parse_omp_controls(resp: &Value) -> Vec<ProviderControlDefinition> {
    let data = resp.get("data").unwrap_or(resp);
    let enabled = data.get("fastModeEnabled").and_then(Value::as_bool);
    let active = data.get("fastModeActive").and_then(Value::as_bool);
    let (Some(enabled), Some(_active)) = (enabled, active) else {
        return Vec::new();
    };
    vec![ProviderControlDefinition {
        key: "fast_mode".to_owned(),
        label: "Fast".to_owned(),
        control_type: "toggle".to_owned(),
        default_value: Some(Value::Bool(enabled)),
        choices: Vec::new(),
        icon: Some("zap".to_owned()),
        tooltip: None,
        desktop_trigger: Some("icon".to_owned()),
    }]
}

pub(super) fn parse_omp_models(resp: &Value) -> Vec<AgentModelDefinition> {
    let data = resp.get("data").unwrap_or(resp);
    let arr = data
        .get("models")
        .and_then(Value::as_array)
        .or_else(|| data.as_array());
    let Some(arr) = arr else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let raw_id = item.get("id").and_then(Value::as_str)?;
            let upstream = item
                .get("provider")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let full_id = match upstream {
                Some(p) if !raw_id.contains('/') => format!("{p}/{raw_id}"),
                _ => raw_id.to_owned(),
            };
            let label = item
                .get("name")
                .or_else(|| item.get("label"))
                .and_then(Value::as_str)
                .unwrap_or(raw_id);
            let description = item
                .get("description")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| upstream.map(|_| full_id.clone()));
            let mut metadata = BTreeMap::new();
            if let Some(p) = upstream {
                metadata.insert("provider".to_owned(), Value::String(p.to_owned()));
                metadata.insert("modelId".to_owned(), Value::String(raw_id.to_owned()));
            }
            if let Some(ctx) = item
                .get("contextWindow")
                .or_else(|| item.get("context_window"))
            {
                metadata.insert("contextWindow".to_owned(), ctx.clone());
            }
            if let Some(max_tok) = item.get("maxTokens").or_else(|| item.get("max_tokens")) {
                metadata.insert("maxTokens".to_owned(), max_tok.clone());
            }
            let (thinking_options, default_thinking_option_id) = resolve_omp_thinking_options(item);
            Some(AgentModelDefinition {
                provider: OMP_PROVIDER_ID.to_owned(),
                id: full_id,
                aliases: Vec::new(),
                label: label.to_owned(),
                description,
                is_default: item.get("isDefault").and_then(Value::as_bool),
                is_selectable: Some(true),
                thinking_options,
                default_thinking_option_id,
                metadata,
            })
        })
        .collect()
}

pub(super) fn parse_omp_commands(resp: &Value) -> Vec<AgentSlashCommand> {
    let data = resp.get("data").unwrap_or(resp);
    let arr = data
        .get("commands")
        .and_then(Value::as_array)
        .or_else(|| data.as_array());
    let Some(arr) = arr else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let name = item.get("name").and_then(Value::as_str)?;
            Some(AgentSlashCommand {
                name: name.to_owned(),
                description: item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                argument_hint: None,
                kind: "extension".to_owned(),
            })
        })
        .collect()
}

pub(super) fn map_rpc_error(err: JsonlRpcError) -> AgentProviderError {
    AgentProviderError::Other {
        code: err.code(),
        message: err.to_string(),
    }
}

pub(super) fn mark_omp_default_model(models: &mut [AgentModelDefinition], state_data: &Value) {
    let Some(active_model) = state_data.get("model") else {
        return;
    };
    let active_id = active_model
        .get("id")
        .or_else(|| active_model.get("modelId"))
        .and_then(Value::as_str);
    let active_provider = active_model.get("provider").and_then(Value::as_str);
    let Some(active_id) = active_id else {
        return;
    };
    let composed = active_provider.map(|p| format!("{p}/{active_id}"));
    for m in models {
        let model_id_meta = m.metadata.get("modelId").and_then(Value::as_str);
        let matches = m.id == active_id
            || composed.as_deref() == Some(m.id.as_str())
            || model_id_meta == Some(active_id);
        if matches {
            m.is_default = Some(true);
        }
    }
}

pub(super) fn extract_omp_agent_end_outcome(msg: &Value) -> (bool, Option<String>) {
    let Some(messages) = msg.get("messages").and_then(Value::as_array) else {
        return (false, None);
    };
    for m in messages.iter().rev() {
        let role = m.get("role").and_then(Value::as_str).unwrap_or_default();
        if role != "assistant" {
            continue;
        }
        let stop_reason = m
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if stop_reason == "aborted" {
            return (true, None);
        }
        if stop_reason == "error" {
            let err_msg = m
                .get("errorMessage")
                .or_else(|| m.get("error"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| Some("OMP agent error".to_owned()));
            return (false, err_msg);
        }
        return (false, None);
    }
    (false, None)
}

pub(super) fn extract_omp_usage(msg: &Value) -> Option<(u64, u64)> {
    let usage = msg
        .get("usage")
        .or_else(|| msg.get("message").and_then(|m| m.get("usage")))
        .unwrap_or(msg);
    let input = usage
        .get("input")
        .or_else(|| usage.get("inputTokens"))
        .or_else(|| usage.get("input_tokens"))
        .and_then(Value::as_u64);
    let output = usage
        .get("output")
        .or_else(|| usage.get("outputTokens"))
        .or_else(|| usage.get("output_tokens"))
        .and_then(Value::as_u64);
    match (input, output) {
        (Some(i), Some(o)) => Some((i, o)),
        (Some(i), None) => Some((i, 0)),
        (None, Some(o)) => Some((0, o)),
        (None, None) => None,
    }
}
