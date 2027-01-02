//! Claude Code `stream-json` stdout message translation and question/usage parsing.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::broadcast;
use uuid::Uuid;

use super::session::*;
use crate::agents::{
    AgentRunResult, AgentStatus, AgentStreamEvent, PermissionOption, PermissionOptionKind,
    PermissionRequest, QuestionOption, QuestionPromptStep,
};

pub(super) fn handle_claude_stdout_message(
    agent_id: &str,
    state: &Arc<Mutex<ClaudeSessionState>>,
    tx: &broadcast::Sender<AgentStreamEvent>,
    val: Value,
) {
    let msg_type = val.get("type").and_then(Value::as_str).unwrap_or_default();
    match msg_type {
        "system" => {
            let subtype = val
                .get("subtype")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if subtype == "init" {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(sid) = val.get("session_id").and_then(Value::as_str) {
                    st.session_id = sid.to_owned();
                }
                st.in_main_turn = true;
                st.status = AgentStatus::Running;
                let turn_id = val
                    .get("turn_id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .or_else(|| st.active_turn_id.clone())
                    .unwrap_or_else(|| format!("turn-{}", Uuid::new_v4().simple()));
                st.active_turn_id = Some(turn_id.clone());
                drop(st);
                let _ = tx.send(AgentStreamEvent::StatusChanged {
                    status: AgentStatus::Running,
                });
                let _ = tx.send(AgentStreamEvent::TurnStarted { turn_id });
            } else if subtype == "command_lifecycle"
                || val.get("command_lifecycle").is_some()
                || matches!(
                    subtype,
                    "task_started" | "task_progress" | "task_notification" | "task_completed"
                )
            {
                let task_id = val
                    .get("task_id")
                    .or_else(|| val.get("command_id"))
                    .or_else(|| val.pointer("/command_lifecycle/taskId"))
                    .or_else(|| val.pointer("/command_lifecycle/commandId"))
                    .and_then(Value::as_str)
                    .unwrap_or("background")
                    .to_owned();
                let lifecycle_state = val
                    .get("state")
                    .or_else(|| val.get("status"))
                    .or_else(|| val.pointer("/command_lifecycle/state"))
                    .and_then(Value::as_str)
                    .unwrap_or(subtype)
                    .to_owned();
                let is_terminal = matches!(
                    lifecycle_state.as_str(),
                    "completed" | "failed" | "stopped" | "cancelled" | "task_completed"
                );
                let is_wakeup = subtype == "command_lifecycle"
                    || val.get("wakeup").and_then(Value::as_bool) == Some(true)
                    || lifecycle_state == "wakeup"
                    || val.pointer("/command_lifecycle/wakeup").is_some();
                {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    st.last_command_lifecycle = Some(lifecycle_state.clone());
                    if is_terminal {
                        st.active_background_tasks.remove(&task_id);
                    } else if matches!(
                        lifecycle_state.as_str(),
                        "started" | "running" | "task_started" | "task_progress"
                    ) {
                        st.active_background_tasks.insert(task_id.clone());
                    }
                }
                if let Some(summary) = val
                    .get("summary")
                    .or_else(|| val.get("message"))
                    .or_else(|| val.pointer("/command_lifecycle/message"))
                    .and_then(Value::as_str)
                {
                    let _ = tx.send(AgentStreamEvent::SubagentTimelineItem {
                        subagent_id: task_id.clone(),
                        title: val
                            .get("description")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        item: json!({
                            "type": if is_wakeup { "background_wakeup" } else { "task_lifecycle" },
                            "taskId": task_id,
                            "state": lifecycle_state,
                            "commandLifecycle": val.get("command_lifecycle").cloned().unwrap_or_else(|| json!({ "state": lifecycle_state, "taskId": task_id })),
                            "text": summary,
                        }),
                        turn_id: None,
                        retired: is_terminal,
                    });
                }
            }
        }
        "ai-title" | "ai_title" => {
            if let Some(title) = val
                .get("aiTitle")
                .or_else(|| val.get("title"))
                .and_then(Value::as_str)
            {
                state.lock().unwrap_or_else(|e| e.into_inner()).ai_title = Some(title.to_owned());
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({ "type": "ai_title", "title": title }),
                    turn_id: None,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: None,
                });
            }
        }
        "control_response" => {
            let req_id = val
                .pointer("/response/request_id")
                .or_else(|| val.get("request_id"))
                .and_then(Value::as_str);
            let Some(req_id) = req_id else {
                return;
            };
            let waiter = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_controls
                .remove(req_id);
            if let Some(waiter) = waiter {
                let is_err =
                    val.pointer("/response/subtype").and_then(Value::as_str) == Some("error");
                if is_err {
                    let msg = val
                        .pointer("/response/error")
                        .and_then(Value::as_str)
                        .unwrap_or("control request failed")
                        .to_owned();
                    let _ = waiter.send(Err(msg));
                } else {
                    let _ = waiter.send(Ok(val));
                }
            }
        }
        "control_request" => {
            let req_id = val
                .get("request_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let request = val.get("request").unwrap_or(&Value::Null);
            let subtype = request
                .get("subtype")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if subtype == "can_use_tool" {
                let tool_name = request
                    .get("tool_name")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_owned();
                let input = request.get("input").cloned().unwrap_or(Value::Null);
                let is_question = tool_name == "AskUserQuestion";
                let questions = if is_question {
                    parse_claude_questions(&input)
                } else {
                    Vec::new()
                };
                let perm_id = format!("perm-{}", Uuid::new_v4().simple());
                let turn_id = {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    st.pending_permissions.insert(perm_id.clone(), req_id);
                    st.active_turn_id.clone()
                };
                let options = if is_question {
                    Vec::new()
                } else {
                    vec![
                        PermissionOption {
                            option_id: "allow".to_owned(),
                            label: "Allow".to_owned(),
                            kind: PermissionOptionKind::AllowOnce,
                            description: None,
                        },
                        PermissionOption {
                            option_id: "allow_always".to_owned(),
                            label: "Always allow".to_owned(),
                            kind: PermissionOptionKind::AllowAlways,
                            description: None,
                        },
                        PermissionOption {
                            option_id: "deny".to_owned(),
                            label: "Deny".to_owned(),
                            kind: PermissionOptionKind::RejectOnce,
                            description: None,
                        },
                    ]
                };
                let _ = tx.send(AgentStreamEvent::PermissionRequested {
                    request: PermissionRequest {
                        permission_id: perm_id,
                        agent_id: agent_id.to_owned(),
                        turn_id,
                        tool_name,
                        title: request
                            .get("description")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        description: None,
                        input,
                        options,
                        is_question,
                        questions,
                    },
                });
            }
        }
        "assistant" => {
            let turn_id = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active_turn_id
                .clone();
            let command_lifecycle = val.get("command_lifecycle").cloned();
            let is_wakeup = command_lifecycle.is_some()
                && val
                    .get("parent_tool_use_id")
                    .and_then(Value::as_str)
                    .is_some();
            if let Some(usage) = val.pointer("/message/usage") {
                let (inp, out) = extract_usage_tokens(usage);
                if inp > 0 || out > 0 {
                    let _ = tx.send(AgentStreamEvent::UsageUpdated {
                        input_tokens: inp,
                        output_tokens: out,
                    });
                }
            }
            if let Some(blocks) = val.pointer("/message/content").and_then(Value::as_array) {
                for block in blocks {
                    let item = claude_block_to_timeline_item(block, command_lifecycle.as_ref());
                    if let Some(item) = item {
                        if is_wakeup
                            && let Some(sub_id) =
                                val.get("parent_tool_use_id").and_then(Value::as_str)
                        {
                            let _ = tx.send(AgentStreamEvent::SubagentTimelineItem {
                                subagent_id: sub_id.to_owned(),
                                title: None,
                                item,
                                turn_id: turn_id.clone(),
                                retired: false,
                            });
                        } else {
                            let _ = tx.send(AgentStreamEvent::TimelineItem {
                                item,
                                turn_id: turn_id.clone(),
                                turn_trigger: false,
                                client_message_id: None,
                                identity: None,
                            });
                        }
                    }
                }
            }
        }
        "user" => {
            // Route background wakeup user messages annotated with `command_lifecycle`.
            if let Some(lifecycle) = val.get("command_lifecycle") {
                let sub_id = lifecycle
                    .get("taskId")
                    .or_else(|| lifecycle.get("commandId"))
                    .or_else(|| val.get("parent_tool_use_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("background")
                    .to_owned();
                let text = val
                    .pointer("/message/content")
                    .and_then(|c| {
                        c.as_str().map(ToOwned::to_owned).or_else(|| {
                            c.as_array().and_then(|arr| {
                                arr.iter()
                                    .find_map(|b| b.get("text").and_then(Value::as_str))
                                    .map(ToOwned::to_owned)
                            })
                        })
                    })
                    .unwrap_or_default();
                let _ = tx.send(AgentStreamEvent::SubagentTimelineItem {
                    subagent_id: sub_id.clone(),
                    title: None,
                    item: json!({
                        "type": "background_wakeup",
                        "commandLifecycle": lifecycle,
                        "text": text,
                    }),
                    turn_id: None,
                    retired: false,
                });
                return;
            }
            let turn_id = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active_turn_id
                .clone();
            if let Some(blocks) = val.pointer("/message/content").and_then(Value::as_array) {
                for block in blocks {
                    if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                        let _ = tx.send(AgentStreamEvent::TimelineItem {
                            item: json!({
                                "type": "tool_result",
                                "toolCallId": block.get("tool_use_id"),
                                "content": block.get("content"),
                                "isError": block.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                            }),
                            turn_id: turn_id.clone(),
                            turn_trigger: false,
                            client_message_id: None,
                            identity: None,
                        });
                    }
                }
            }
        }
        "stream_event" => {
            let turn_id = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active_turn_id
                .clone();
            if let Some(delta) = val.pointer("/event/delta") {
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str) {
                            let _ = tx.send(AgentStreamEvent::TimelineItem {
                                item: json!({ "type": "assistant_delta", "text": text }),
                                turn_id,
                                turn_trigger: false,
                                client_message_id: None,
                                identity: None,
                            });
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(text) = delta.get("thinking").and_then(Value::as_str) {
                            let _ = tx.send(AgentStreamEvent::TimelineItem {
                                item: json!({ "type": "reasoning_delta", "text": text }),
                                turn_id,
                                turn_trigger: false,
                                client_message_id: None,
                                identity: None,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        "result" => {
            if let Some(usage) = val.get("usage") {
                let (inp, out) = extract_usage_tokens(usage);
                if inp > 0 || out > 0 {
                    let _ = tx.send(AgentStreamEvent::UsageUpdated {
                        input_tokens: inp,
                        output_tokens: out,
                    });
                }
            }
            let is_error = val
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let subtype = val
                .get("subtype")
                .and_then(Value::as_str)
                .unwrap_or("success");
            let interrupted = subtype == "interrupted";
            let err_msg = if is_error {
                val.get("result")
                    .or_else(|| val.get("error"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            } else {
                None
            };
            let (turn_id, waiter, retracted) = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(sid) = val.get("session_id").and_then(Value::as_str) {
                    st.session_id = sid.to_owned();
                }
                st.in_main_turn = false;
                let tid = st.active_turn_id.take().unwrap_or_default();
                let retracted: Vec<String> = st.unread_steers.drain(..).collect();
                st.status = if is_error && !interrupted {
                    AgentStatus::Error
                } else {
                    AgentStatus::Idle
                };
                (tid, st.turn_waiter.take(), retracted)
            };
            let final_status = if is_error && !interrupted {
                AgentStatus::Error
            } else {
                AgentStatus::Idle
            };
            let _ = tx.send(AgentStreamEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                interrupted,
                retracted_steer_texts: retracted.clone(),
                error: err_msg.clone(),
            });
            let _ = tx.send(AgentStreamEvent::StatusChanged {
                status: final_status,
            });
            if let Some(w) = waiter {
                let _ = w.tx.send(AgentRunResult {
                    turn_id,
                    status: final_status,
                    interrupted,
                    retracted_steer_texts: retracted,
                    error: err_msg,
                });
            }
        }
        _ => {}
    }
}

pub(super) fn claude_block_to_timeline_item(
    block: &Value,
    lifecycle: Option<&Value>,
) -> Option<Value> {
    let kind = block.get("type").and_then(Value::as_str)?;
    let mut item = match kind {
        "text" => json!({
            "type": "assistant_message",
            "text": block.get("text").and_then(Value::as_str).unwrap_or_default(),
        }),
        "thinking" => json!({
            "type": "reasoning",
            "text": block.get("thinking").and_then(Value::as_str).unwrap_or_default(),
        }),
        "tool_use" => json!({
            "type": "tool_call",
            "toolCallId": block.get("id"),
            "name": block.get("name"),
            "input": block.get("input"),
            "status": "running",
        }),
        _ => return None,
    };
    if let Some(lc) = lifecycle
        && let Some(obj) = item.as_object_mut()
    {
        obj.insert("commandLifecycle".to_owned(), lc.clone());
    }
    Some(item)
}

pub(super) fn parse_claude_questions(input: &Value) -> Vec<QuestionPromptStep> {
    let Some(arr) = input.get("questions").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .enumerate()
        .map(|(idx, q)| {
            let options = q
                .get("options")
                .and_then(Value::as_array)
                .map(|opts| {
                    opts.iter()
                        .filter_map(|o| {
                            Some(QuestionOption {
                                label: o.get("label")?.as_str()?.to_owned(),
                                description: o
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            QuestionPromptStep {
                id: q
                    .get("id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("q_{idx}")),
                question: q
                    .get("question")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                required: q.get("required").and_then(Value::as_bool).unwrap_or(true),
                multi_select: q
                    .get("multiSelect")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                options,
            }
        })
        .collect()
}

pub(super) fn extract_usage_tokens(usage: &Value) -> (u64, u64) {
    let input = usage
        .get("input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        + usage
            .get("cache_read_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0)
        + usage
            .get("cache_creation_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
    let output = usage
        .get("output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    (input, output)
}
