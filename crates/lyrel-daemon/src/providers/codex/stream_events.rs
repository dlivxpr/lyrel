//! Codex bounded JSON-RPC framing, message translation, and question parsing.

use std::io::{self};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::process::ChildStdout;
use tokio::sync::broadcast;
use uuid::Uuid;

use super::provider::*;
use super::session::*;
use crate::agents::{
    AgentProviderError, AgentRunResult, AgentStatus, AgentStreamEvent, PermissionOption,
    PermissionOptionKind, PermissionRequest, QuestionOption, QuestionPromptStep,
};

/// Outcome of reading a single bounded newline-delimited frame from stdout.
pub(super) enum BoundedLineRead {
    Line(Vec<u8>),
    /// Line exceeded `max_bytes`. `head` contains up to `OVERSIZE_HEAD_CAPTURE_BYTES`.
    TooLarge {
        head: Vec<u8>,
        total_bytes: usize,
    },
    Eof,
}

/// Reads one `\n`-delimited line without allocating more than `max_bytes` (plus a single read
/// chunk). On overflow, drains until the next `\n` (or EOF) so the reader stays synchronized.
pub(super) async fn read_bounded_line(
    stdout: &mut ChildStdout,
    pending: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<BoundedLineRead> {
    let mut chunk = [0u8; STDOUT_READ_CHUNK_BYTES];
    let mut overflow = false;
    let mut head: Vec<u8> = Vec::new();
    let mut line_buf: Vec<u8> = Vec::new();
    let mut total_bytes: usize = 0;

    loop {
        if let Some(pos) = pending.iter().position(|&b| b == b'\n') {
            let segment: Vec<u8> = pending.drain(..=pos).collect();
            let content = &segment[..segment.len() - 1];
            total_bytes += content.len();
            if overflow {
                if head.len() < OVERSIZE_HEAD_CAPTURE_BYTES {
                    let take = (OVERSIZE_HEAD_CAPTURE_BYTES - head.len()).min(content.len());
                    head.extend_from_slice(&content[..take]);
                }
                return Ok(BoundedLineRead::TooLarge { head, total_bytes });
            }
            if line_buf.len() + content.len() > max_bytes {
                head.extend_from_slice(
                    &line_buf[..line_buf.len().min(OVERSIZE_HEAD_CAPTURE_BYTES)],
                );
                if head.len() < OVERSIZE_HEAD_CAPTURE_BYTES {
                    let take = (OVERSIZE_HEAD_CAPTURE_BYTES - head.len()).min(content.len());
                    head.extend_from_slice(&content[..take]);
                }
                return Ok(BoundedLineRead::TooLarge { head, total_bytes });
            }
            line_buf.extend_from_slice(content);
            return Ok(BoundedLineRead::Line(line_buf));
        }

        // No newline yet in `pending`: fold it into `line_buf` (or discard if overflowing).
        if !pending.is_empty() {
            total_bytes += pending.len();
            if overflow {
                if head.len() < OVERSIZE_HEAD_CAPTURE_BYTES {
                    let take = (OVERSIZE_HEAD_CAPTURE_BYTES - head.len()).min(pending.len());
                    head.extend_from_slice(&pending[..take]);
                }
                pending.clear();
            } else if line_buf.len() + pending.len() > max_bytes {
                overflow = true;
                head.extend_from_slice(
                    &line_buf[..line_buf.len().min(OVERSIZE_HEAD_CAPTURE_BYTES)],
                );
                if head.len() < OVERSIZE_HEAD_CAPTURE_BYTES {
                    let take = (OVERSIZE_HEAD_CAPTURE_BYTES - head.len()).min(pending.len());
                    head.extend_from_slice(&pending[..take]);
                }
                line_buf.clear();
                line_buf.shrink_to_fit();
                pending.clear();
            } else {
                line_buf.extend_from_slice(pending);
                pending.clear();
            }
        }

        let n = stdout.read(&mut chunk).await?;
        if n == 0 {
            if overflow {
                return Ok(BoundedLineRead::TooLarge { head, total_bytes });
            }
            if !line_buf.is_empty() {
                return Ok(BoundedLineRead::Line(line_buf));
            }
            return Ok(BoundedLineRead::Eof);
        }
        pending.extend_from_slice(&chunk[..n]);
    }
}

/// Extracts a JSON-RPC `"id"` (string or integer) from a truncated line prefix without requiring
/// valid complete JSON.
pub(super) fn extract_json_rpc_id_from_prefix(prefix: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(prefix);
    let idx = text.find("\"id\"")?;
    let after = text[idx + 4..].trim_start();
    let after = after.strip_prefix(':')?.trim_start();
    if let Some(rest) = after.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some(rest[..end].to_owned());
    }
    let num: String = after
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    if num.is_empty() { None } else { Some(num) }
}

pub(super) fn json_rpc_id_key(id: &Value) -> Option<String> {
    match id {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

pub(super) fn handle_codex_message(
    agent_id: &str,
    state: &Arc<Mutex<CodexSessionState>>,
    tx: &broadcast::Sender<AgentStreamEvent>,
    val: Value,
) {
    let method = val.get("method").and_then(Value::as_str);
    let has_id = val.get("id").is_some();

    // 1. Response to a client-initiated JSON-RPC request.
    if method.is_none() && has_id {
        let Some(id_key) = val.get("id").and_then(json_rpc_id_key) else {
            return;
        };
        let waiter = state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_requests
            .remove(&id_key);
        if let Some(waiter) = waiter {
            if let Some(err) = val.get("error") {
                let msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("codex RPC error")
                    .to_owned();
                let _ = waiter.send(Err(AgentProviderError::Other {
                    code: "codex_rpc_error",
                    message: msg,
                }));
            } else {
                let result = val.get("result").cloned().unwrap_or(Value::Null);
                let _ = waiter.send(Ok(result));
            }
        }
        return;
    }

    let Some(method) = method else {
        return;
    };
    let params = val.get("params").unwrap_or(&Value::Null);

    // 2. Server-initiated requests (approvals / questions).
    if has_id {
        let rpc_id = val.get("id").cloned().unwrap_or(Value::Null);
        match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                let perm_id = format!("perm-{}", Uuid::new_v4().simple());
                let turn_id = {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    st.pending_permissions
                        .insert(perm_id.clone(), (rpc_id, method.to_owned()));
                    st.active_turn_id.clone()
                };
                let tool_name = if method.contains("commandExecution") {
                    "shell"
                } else {
                    "file_change"
                };
                let _ = tx.send(AgentStreamEvent::PermissionRequested {
                    request: PermissionRequest {
                        permission_id: perm_id,
                        agent_id: agent_id.to_owned(),
                        turn_id,
                        tool_name: tool_name.to_owned(),
                        title: params
                            .get("reason")
                            .or_else(|| params.get("command"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        description: None,
                        input: params.clone(),
                        options: vec![
                            PermissionOption {
                                option_id: "accept".to_owned(),
                                label: "Approve".to_owned(),
                                kind: PermissionOptionKind::AllowOnce,
                                description: None,
                            },
                            PermissionOption {
                                option_id: "acceptForSession".to_owned(),
                                label: "Approve for session".to_owned(),
                                kind: PermissionOptionKind::AllowAlways,
                                description: None,
                            },
                            PermissionOption {
                                option_id: "decline".to_owned(),
                                label: "Decline".to_owned(),
                                kind: PermissionOptionKind::RejectOnce,
                                description: None,
                            },
                        ],
                        is_question: false,
                        questions: Vec::new(),
                    },
                });
            }
            "item/tool/requestUserInput" => {
                let perm_id = format!("perm-{}", Uuid::new_v4().simple());
                let turn_id = {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    st.pending_permissions
                        .insert(perm_id.clone(), (rpc_id, method.to_owned()));
                    st.active_turn_id.clone()
                };
                let questions = parse_codex_questions(params);
                let _ = tx.send(AgentStreamEvent::PermissionRequested {
                    request: PermissionRequest {
                        permission_id: perm_id,
                        agent_id: agent_id.to_owned(),
                        turn_id,
                        tool_name: "requestUserInput".to_owned(),
                        title: None,
                        description: None,
                        input: params.clone(),
                        options: Vec::new(),
                        is_question: true,
                        questions,
                    },
                });
            }
            _ => {}
        }
        return;
    }

    // 3. Notifications.
    match method {
        "turn/started" => {
            let turn_id = params
                .pointer("/turn/id")
                .or_else(|| params.get("turnId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("turn-{}", Uuid::new_v4().simple()));
            {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.has_started_turn = true;
                st.status = AgentStatus::Running;
                st.active_turn_id = Some(turn_id.clone());
                if !st.turn_history_ids.contains(&turn_id) {
                    st.turn_history_ids.push(turn_id.clone());
                }
            }
            let _ = tx.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Running,
            });
            let _ = tx.send(AgentStreamEvent::TurnStarted { turn_id });
        }
        "item/started" => {
            let item = params.get("item").unwrap_or(&Value::Null);
            let item_type = item.get("type").and_then(Value::as_str).unwrap_or_default();
            let item_id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let turn_id = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active_turn_id
                .clone();
            if item_type == "contextCompaction" || item_type == "context_compaction" {
                state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .dangling_compaction_item_id = Some(item_id.clone());
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "context_compaction",
                        "itemId": item_id,
                        "status": "running",
                    }),
                    turn_id,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(item_id),
                });
            } else if item_type == "commandExecution" {
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "tool_call",
                        "toolCallId": item_id,
                        "name": "shell",
                        "command": item.get("command"),
                        "status": "running",
                    }),
                    turn_id,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(item_id),
                });
            }
        }
        "item/completed" => {
            let item = params.get("item").unwrap_or(&Value::Null);
            let item_type = item.get("type").and_then(Value::as_str).unwrap_or_default();
            let item_id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let turn_id = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .active_turn_id
                .clone();
            if item_type == "contextCompaction" || item_type == "context_compaction" {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if st.dangling_compaction_item_id.as_deref() == Some(item_id.as_str()) {
                    st.dangling_compaction_item_id = None;
                }
                drop(st);
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "context_compaction",
                        "itemId": item_id,
                        "status": "completed",
                    }),
                    turn_id,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(item_id),
                });
            } else if item_type == "agentMessage" {
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "assistant_message",
                        "itemId": item_id,
                        "text": item.get("text").and_then(Value::as_str).unwrap_or_default(),
                    }),
                    turn_id,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(item_id),
                });
            } else if item_type == "commandExecution" {
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "tool_result",
                        "toolCallId": item_id,
                        "output": item.get("aggregatedOutput"),
                        "exitCode": item.get("exitCode"),
                        "status": "completed",
                    }),
                    turn_id,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(item_id),
                });
            }
        }
        "item/agentMessage/delta" => {
            if let Some(delta) = params.get("delta").and_then(Value::as_str) {
                let turn_id = state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .active_turn_id
                    .clone();
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({ "type": "assistant_delta", "text": delta }),
                    turn_id,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: None,
                });
            }
        }
        "item/reasoning/summaryTextDelta" => {
            if let Some(delta) = params.get("delta").and_then(Value::as_str) {
                let turn_id = state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .active_turn_id
                    .clone();
                let _ = tx.send(AgentStreamEvent::TimelineItem {
                    item: json!({ "type": "reasoning_delta", "text": delta }),
                    turn_id,
                    turn_trigger: false,
                    client_message_id: None,
                    identity: None,
                });
            }
        }
        "thread/tokenUsage/updated" => {
            let inp = params
                .pointer("/tokenUsage/last/inputTokens")
                .or_else(|| params.pointer("/tokenUsage/total/inputTokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let out = params
                .pointer("/tokenUsage/last/outputTokens")
                .or_else(|| params.pointer("/tokenUsage/total/outputTokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let _ = tx.send(AgentStreamEvent::UsageUpdated {
                input_tokens: inp,
                output_tokens: out,
            });
        }
        "turn/completed" => {
            let status_str = params
                .pointer("/turn/status")
                .or_else(|| params.get("status"))
                .and_then(Value::as_str)
                .unwrap_or("completed");
            let interrupted = status_str == "interrupted";
            let is_failed = status_str == "failed";
            let err_msg = if is_failed {
                params
                    .pointer("/turn/error/message")
                    .or_else(|| params.get("error"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            } else {
                None
            };
            let (turn_id, waiter) = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                let tid = params
                    .pointer("/turn/id")
                    .or_else(|| params.get("turnId"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .or_else(|| st.active_turn_id.take())
                    .unwrap_or_default();
                st.active_turn_id = None;
                st.status = if is_failed {
                    AgentStatus::Error
                } else {
                    AgentStatus::Idle
                };
                (tid, st.turn_waiter.take())
            };
            let final_status = if is_failed {
                AgentStatus::Error
            } else {
                AgentStatus::Idle
            };
            let _ = tx.send(AgentStreamEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                interrupted,
                retracted_steer_texts: Vec::new(),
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
                    retracted_steer_texts: Vec::new(),
                    error: err_msg,
                });
            }
        }
        _ => {}
    }
}

pub(super) fn parse_codex_questions(params: &Value) -> Vec<QuestionPromptStep> {
    let Some(arr) = params.get("questions").and_then(Value::as_array) else {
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
