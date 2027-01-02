//! Pi RPC stream event translation, command/model parsing, and attachment helpers.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::extensions::*;
use super::provider::*;
use super::session::*;
use crate::agents::{
    AgentModelDefinition, AgentProviderError, AgentStreamEvent, AgentThinkingOption,
    PermissionOption, PermissionOptionKind, PermissionRequest, PermissionResponse, QuestionOption,
    QuestionPromptStep, TaskTrackItem, ToolCallDetail,
};
use crate::providers::jsonl_rpc::JsonlRpcError;

pub(super) fn handle_pi_event(
    session_id: &str,
    registry: &PiExtensionRegistry,
    state: &Arc<Mutex<PiSessionState>>,
    events: &broadcast::Sender<AgentStreamEvent>,
    msg: &Value,
) {
    let mtype = msg.get("type").and_then(Value::as_str).unwrap_or_default();
    match mtype {
        "extension_ui_request" => {
            let Some(req_id) = msg.get("id").and_then(Value::as_str) else {
                return;
            };
            let method = msg
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("confirm")
                .to_owned();
            if matches!(
                method.as_str(),
                "notify" | "setStatus" | "setTitle" | "setWidget"
            ) {
                let _ = events.send(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "extension_ui_notice",
                        "method": method,
                        "title": msg.get("title"),
                        "message": msg.get("message"),
                        "timestamp": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
                    }),
                    turn_id: state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .active_turn_id
                        .clone(),
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(format!("pi-ui:{req_id}")),
                });
                return;
            }

            let title = msg
                .get("title")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let message = msg
                .get("message")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);

            let (is_question, options, questions) = match method.as_str() {
                "confirm" => (
                    false,
                    vec![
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
                    Vec::new(),
                ),
                "select" => {
                    let q_opts: Vec<QuestionOption> = msg
                        .get("options")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    if let Some(s) = item.as_str() {
                                        Some(QuestionOption {
                                            label: s.to_owned(),
                                            description: None,
                                        })
                                    } else {
                                        item.get("label").and_then(Value::as_str).map(|l| {
                                            QuestionOption {
                                                label: l.to_owned(),
                                                description: item
                                                    .get("description")
                                                    .and_then(Value::as_str)
                                                    .map(ToOwned::to_owned),
                                            }
                                        })
                                    }
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let p_opts: Vec<PermissionOption> = q_opts
                        .iter()
                        .enumerate()
                        .map(|(idx, o)| PermissionOption {
                            option_id: format!("opt-{idx}"),
                            label: o.label.clone(),
                            kind: PermissionOptionKind::AllowOnce,
                            description: o.description.clone(),
                        })
                        .collect();
                    let q_step = QuestionPromptStep {
                        id: req_id.to_owned(),
                        question: message
                            .clone()
                            .or_else(|| title.clone())
                            .unwrap_or_else(|| "Select an option".to_owned()),
                        required: true,
                        multi_select: false,
                        options: q_opts,
                    };
                    (true, p_opts, vec![q_step])
                }
                _ => {
                    let q_step = QuestionPromptStep {
                        id: req_id.to_owned(),
                        question: message
                            .clone()
                            .or_else(|| title.clone())
                            .unwrap_or_else(|| "Provide input".to_owned()),
                        required: true,
                        multi_select: false,
                        options: Vec::new(),
                    };
                    (true, Vec::new(), vec![q_step])
                }
            };

            let turn_id = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.pending_ui.insert(
                    req_id.to_owned(),
                    PendingUiRequest {
                        method: method.clone(),
                        is_question,
                        options: options.clone(),
                    },
                );
                st.active_turn_id.clone()
            };

            let request = PermissionRequest {
                permission_id: req_id.to_owned(),
                agent_id: session_id.to_owned(),
                turn_id,
                tool_name: format!("pi:{method}"),
                title,
                description: message,
                input: msg.clone(),
                options,
                is_question,
                questions,
            };
            let _ = events.send(AgentStreamEvent::PermissionRequested { request });
        }
        "message_update" => {
            if let Some(usage) = msg.get("usage").and_then(Value::as_object) {
                let input_tokens = usage
                    .get("input")
                    .or_else(|| usage.get("inputTokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .saturating_add(usage.get("cacheRead").and_then(Value::as_u64).unwrap_or(0));
                let output_tokens = usage
                    .get("output")
                    .or_else(|| usage.get("outputTokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if input_tokens > 0 || output_tokens > 0 {
                    let _ = events.send(AgentStreamEvent::UsageUpdated {
                        input_tokens,
                        output_tokens,
                    });
                }
            }

            let Some(ev) = msg.get("assistantMessageEvent").and_then(Value::as_object) else {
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
                    let _ = events.send(AgentStreamEvent::TimelineItem {
                        item: json!({
                            "type": "reasoning",
                            "text": full_text,
                            "contentIndex": content_idx,
                        }),
                        turn_id: turn_id.clone(),
                        turn_trigger: false,
                        client_message_id: None,
                        identity: Some(format!("pi-thinking:{turn_key}:{content_idx}")),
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
                        .unwrap_or_else(|| format!("pi-msg:{turn_key}:{content_idx}"));
                    let _ = events.send(AgentStreamEvent::TimelineItem {
                        item: json!({
                            "type": "assistant_message",
                            "text": full_text,
                            "messageId": msg_id,
                        }),
                        turn_id: turn_id.clone(),
                        turn_trigger: false,
                        client_message_id: None,
                        identity: Some(format!("pi-text:{turn_key}:{content_idx}")),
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
            let detail = registry.normalize_tool_call(tool_name, &args);
            let title = tool_call_title(tool_name, &detail);
            let turn_id = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.active_tools.insert(
                    tool_call_id.clone(),
                    ActivePiTool {
                        name: tool_name.to_owned(),
                        title: title.clone(),
                        args: args.clone(),
                        detail: detail.clone(),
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
                    "detail": detail,
                }),
                turn_id,
                turn_trigger: false,
                client_message_id: None,
                identity: Some(format!("pi-tool:{tool_call_id}")),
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
            let detail = prior.map(|p| p.detail);
            let status = if is_error { "failed" } else { "completed" };
            let mut item = json!({
                "type": "tool_call",
                "callId": tool_call_id,
                "toolCallId": tool_call_id,
                "name": tool_name,
                "toolName": tool_name,
                "title": title,
                "status": status,
                "input": args,
                "output": result_val,
            });
            if let Some(d) = detail {
                item["detail"] = serde_json::to_value(d).unwrap_or(Value::Null);
            }
            if is_error {
                let err_text = extract_pi_result_text(&result_val)
                    .unwrap_or_else(|| "Tool execution failed".to_owned());
                item["error"] = Value::String(err_text);
            }
            let _ = events.send(AgentStreamEvent::TimelineItem {
                item,
                turn_id,
                turn_trigger: false,
                client_message_id: None,
                identity: Some(format!("pi-tool:{tool_call_id}")),
            });
        }
        "tasks_updated" => {
            if let Some(items) = msg
                .get("items")
                .and_then(|v| serde_json::from_value::<Vec<TaskTrackItem>>(v.clone()).ok())
            {
                let _ = events.send(AgentStreamEvent::TasksUpdated { items });
            }
        }
        "usage" => {
            let input_tokens = msg
                .get("input")
                .or_else(|| msg.get("inputTokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let output_tokens = msg
                .get("output")
                .or_else(|| msg.get("outputTokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let _ = events.send(AgentStreamEvent::UsageUpdated {
                input_tokens,
                output_tokens,
            });
        }
        _ => {}
    }
}

pub(super) fn build_extension_ui_response(
    response: &PermissionResponse,
    pending: &PendingUiRequest,
) -> Value {
    if response.cancelled {
        return json!({
            "type": "extension_ui_response",
            "id": response.permission_id,
            "cancelled": true,
        });
    }
    match pending.method.as_str() {
        "confirm" => {
            let confirmed = response
                .option_id
                .as_deref()
                .and_then(|id| pending.options.iter().find(|o| o.option_id == id))
                .is_some_and(|o| o.kind.is_allow());
            json!({
                "type": "extension_ui_response",
                "id": response.permission_id,
                "confirmed": confirmed,
            })
        }
        "select" => {
            let chosen = response
                .answers
                .first()
                .and_then(|a| a.value.clone())
                .or_else(|| {
                    response
                        .option_id
                        .as_deref()
                        .and_then(|id| pending.options.iter().find(|o| o.option_id == id))
                        .map(|o| o.label.clone())
                })
                .or_else(|| response.option_id.clone())
                .unwrap_or_default();
            json!({
                "type": "extension_ui_response",
                "id": response.permission_id,
                "value": chosen,
            })
        }
        _ => {
            let value = if pending.is_question {
                response
                    .answers
                    .first()
                    .and_then(|a| a.value.clone())
                    .or_else(|| response.message.clone())
                    .unwrap_or_default()
            } else {
                response.message.clone().unwrap_or_default()
            };
            json!({
                "type": "extension_ui_response",
                "id": response.permission_id,
                "value": value,
            })
        }
    }
}

pub(super) fn parse_pi_commands(resp: &Value) -> Vec<PiCommandInfo> {
    let data = resp.get("data").unwrap_or(resp);
    let arr = data
        .get("commands")
        .and_then(Value::as_array)
        .or_else(|| data.as_array());
    let Some(arr) = arr else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| serde_json::from_value::<PiCommandInfo>(item.clone()).ok())
        .collect()
}

pub(super) fn tool_call_title(tool_name: &str, detail: &ToolCallDetail) -> String {
    match detail {
        ToolCallDetail::Read { path, .. } if !path.is_empty() => format!("Read {path}"),
        ToolCallDetail::Edit { path, .. } if !path.is_empty() => format!("Edit {path}"),
        ToolCallDetail::Write { path, .. } if !path.is_empty() => format!("Write {path}"),
        ToolCallDetail::Shell { command, .. } if !command.is_empty() => command.clone(),
        ToolCallDetail::Search { query, .. } if !query.is_empty() => format!("Search {query}"),
        _ => tool_name.to_owned(),
    }
}

pub(super) fn extract_pi_result_text(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        return Some(s.to_owned());
    }
    if let Some(arr) = val.get("content").and_then(Value::as_array) {
        let parts: Vec<&str> = arr
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect();
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    None
}

pub(super) fn resolve_pi_thinking_options(
    item: &Value,
) -> (Vec<AgentThinkingOption>, Option<String>) {
    let supports_reasoning = item
        .get("reasoning")
        .or_else(|| item.get("thinking"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let level_map = item.get("thinkingLevelMap").and_then(Value::as_object);
    if !supports_reasoning && level_map.is_none() {
        return (Vec::new(), None);
    }

    const ALL_LEVELS: [(&str, &str); 7] = [
        ("off", "Off"),
        ("minimal", "Minimal"),
        ("low", "Low"),
        ("medium", "Medium"),
        ("high", "High"),
        ("xhigh", "Extra High"),
        ("max", "Max"),
    ];

    let mut options = Vec::new();
    for (id, label) in ALL_LEVELS {
        let allowed = match level_map {
            Some(map) => match map.get(id) {
                Some(Value::Null) => false,
                Some(_) => true,
                None => !matches!(id, "xhigh" | "max"),
            },
            None => id != "max",
        };
        if allowed {
            let display_label = if id == "xhigh" && level_map.and_then(|m| m.get("max")).is_none() {
                "Max"
            } else {
                label
            };
            options.push(AgentThinkingOption {
                id: id.to_owned(),
                label: display_label.to_owned(),
                is_default: None,
            });
        }
    }

    let default_id = if options.iter().any(|o| o.id == "medium") {
        Some("medium".to_owned())
    } else if options.iter().any(|o| o.id == "max") {
        Some("max".to_owned())
    } else if options.iter().any(|o| o.id == "high") {
        Some("high".to_owned())
    } else {
        options.first().map(|o| o.id.clone())
    };
    if let Some(ref def) = default_id {
        for opt in &mut options {
            if &opt.id == def {
                opt.is_default = Some(true);
            }
        }
    }
    (options, default_id)
}

pub(super) fn parse_pi_models(resp: &Value) -> Vec<AgentModelDefinition> {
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
            let aliases = match upstream {
                Some(p) if !raw_id.contains('/') => vec![format!("{p}/{raw_id}")],
                _ => Vec::new(),
            };
            let label = item
                .get("label")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .unwrap_or(raw_id);
            let mut metadata = BTreeMap::new();
            if let Some(input) = item.get("input") {
                metadata.insert("input".to_owned(), input.clone());
            }
            if let Some(supports) = item
                .get("supportsImages")
                .or_else(|| item.get("imageInput"))
            {
                metadata.insert("supportsImages".to_owned(), supports.clone());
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
            if let Some(p) = upstream {
                metadata.insert("upstreamProvider".to_owned(), Value::String(p.to_owned()));
                metadata.insert("modelId".to_owned(), Value::String(raw_id.to_owned()));
            }
            let (thinking_options, default_thinking_option_id) = resolve_pi_thinking_options(item);
            Some(AgentModelDefinition {
                provider: PI_PROVIDER_ID.to_owned(),
                id: raw_id.to_owned(),
                aliases,
                label: label.to_owned(),
                description: item
                    .get("description")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                is_default: item.get("isDefault").and_then(Value::as_bool),
                is_selectable: Some(true),
                thinking_options,
                default_thinking_option_id,
                metadata,
            })
        })
        .collect()
}

pub(super) fn is_image_attachment(attachment: &Value) -> bool {
    if let Some(t) = attachment.get("type").and_then(Value::as_str)
        && t.eq_ignore_ascii_case("image")
    {
        return true;
    }
    if let Some(mime) = attachment
        .get("mimeType")
        .or_else(|| attachment.get("mediaType"))
        .and_then(Value::as_str)
        && mime.to_ascii_lowercase().starts_with("image/")
    {
        return true;
    }
    attachment
        .get("dataUrl")
        .and_then(Value::as_str)
        .is_some_and(|u| u.starts_with("data:image/"))
}

pub(super) fn decode_image_attachment(
    attachment: &Value,
) -> Result<(Vec<u8>, String), AgentProviderError> {
    if let Some(data_url) = attachment.get("dataUrl").and_then(Value::as_str)
        && let Some(rest) = data_url.strip_prefix("data:")
        && let Some((header, b64)) = rest.split_once(";base64,")
    {
        let bytes =
            BASE64_STANDARD
                .decode(b64.trim())
                .map_err(|err| AgentProviderError::Other {
                    code: "pi_image_decode_failed",
                    message: format!("invalid base64 image dataUrl: {err}"),
                })?;
        return Ok((bytes, header.to_owned()));
    }
    if let Some(b64) = attachment.get("data").and_then(Value::as_str) {
        let mime = attachment
            .get("mimeType")
            .or_else(|| attachment.get("mediaType"))
            .and_then(Value::as_str)
            .unwrap_or("image/png")
            .to_owned();
        let bytes =
            BASE64_STANDARD
                .decode(b64.trim())
                .map_err(|err| AgentProviderError::Other {
                    code: "pi_image_decode_failed",
                    message: format!("invalid base64 image data: {err}"),
                })?;
        return Ok((bytes, mime));
    }
    Err(AgentProviderError::Other {
        code: "pi_image_decode_failed",
        message: "image attachment missing data, dataUrl, or path".to_owned(),
    })
}

pub(super) fn extension_for_mime(mime: &str) -> &'static str {
    match mime.to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/svg+xml" => "svg",
        _ => "png",
    }
}

pub(super) fn append_marker(message: &mut String, marker: &str) {
    if !message.is_empty() {
        message.push('\n');
    }
    message.push_str(marker);
}

pub(super) fn string_field(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| value.get(*k).and_then(Value::as_str))
        .map(ToOwned::to_owned)
}

pub(super) fn stderr_tail_nonempty(s: &str) -> bool {
    !s.trim().is_empty()
}

pub(super) fn map_rpc_error(err: JsonlRpcError) -> AgentProviderError {
    AgentProviderError::Other {
        code: err.code(),
        message: err.to_string(),
    }
}

pub(super) fn mark_pi_default_model(models: &mut [AgentModelDefinition], state_data: &Value) {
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

pub(super) fn extract_pi_agent_end_outcome(msg: &Value) -> (bool, Option<String>) {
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
                .or_else(|| Some("Pi agent error".to_owned()));
            return (false, err_msg);
        }
        return (false, None);
    }
    (false, None)
}
