//! Shared history-import reduction helpers used by **Provider** `history_import` submodules.

use std::path::PathBuf;

use serde_json::{Value, json};

use crate::agents::{AgentPersistenceHandle, ImportedSessionHistory, ImportedTimelineEntry};

/// Resolves an importable history file path from canonical persistence metadata or the raw
/// requested handle when it points to an existing file on disk.
pub(crate) fn resolve_candidate_history_file(
    requested_handle: &str,
    canonical: Option<&AgentPersistenceHandle>,
) -> Option<PathBuf> {
    canonical
        .and_then(|c| c.metadata.get("sessionFile").and_then(Value::as_str))
        .map(PathBuf::from)
        .or_else(|| {
            let p = PathBuf::from(requested_handle);
            p.is_file().then_some(p)
        })
}

/// Extracts plain text from either a string content value or an array of text content blocks.
pub(crate) fn extract_history_text_content(content: Option<&Value>) -> String {
    let Some(val) = content else {
        return String::new();
    };
    if let Some(s) = val.as_str() {
        return s.to_owned();
    }
    if let Some(arr) = val.as_array() {
        let mut parts = Vec::new();
        for item in arr {
            if let Some(t) = item.as_str() {
                parts.push(t.to_owned());
            } else if let Some(t) = item.get("text").and_then(Value::as_str) {
                parts.push(t.to_owned());
            }
        }
        return parts.join("\n");
    }
    String::new()
}

/// Reduces live `AgentSession::initial_replay_items()` into normalized timeline entries.
///
/// Coalesces cumulative `user_message`/`reasoning` delta chunks and assigns sequential imported
/// turn identifiers and fallback item identities.
pub(crate) fn reduce_session_initial_replay_items(raw_items: &[Value]) -> ImportedSessionHistory {
    let mut coalesced: Vec<Value> = Vec::with_capacity(raw_items.len());
    let mut last_was_delta_chunk = false;

    for raw in raw_items {
        let item_type = raw.get("type").and_then(Value::as_str).unwrap_or("");
        let has_delta = raw.get("delta").is_some();
        if (item_type == "user_message" || item_type == "reasoning") && has_delta {
            let new_text = raw.get("text").and_then(Value::as_str).unwrap_or("");
            if last_was_delta_chunk
                && let Some(prev) = coalesced.last_mut()
                && prev.get("type").and_then(Value::as_str) == Some(item_type)
            {
                let prev_text = prev.get("text").and_then(Value::as_str).unwrap_or("");
                if new_text.starts_with(prev_text)
                    && let Some(obj) = prev.as_object_mut()
                {
                    obj.insert("text".to_owned(), Value::String(new_text.to_owned()));
                    continue;
                }
            }
            let mut clean = raw.clone();
            if let Some(obj) = clean.as_object_mut() {
                obj.remove("delta");
            }
            coalesced.push(clean);
            last_was_delta_chunk = true;
            continue;
        }

        let mut clean = raw.clone();
        if let Some(obj) = clean.as_object_mut() {
            obj.remove("delta");
        }
        coalesced.push(clean);
        last_was_delta_chunk = false;
    }

    let mut entries = Vec::with_capacity(coalesced.len());
    let mut turn_idx = 0usize;
    let mut current_turn_id: Option<String> = None;
    let mut first_prompt: Option<String> = None;

    for (idx, mut item) in coalesced.into_iter().enumerate() {
        let item_type = item
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if item_type.is_empty() {
            continue;
        }
        let ts = item
            .get("timestamp")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        match item_type.as_str() {
            "user_message" => {
                let text = item
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if text.is_empty() {
                    continue;
                }
                turn_idx += 1;
                current_turn_id = Some(format!("imported_turn_{turn_idx}"));
                if first_prompt.is_none() {
                    first_prompt = Some(text.chars().take(80).collect());
                }
                let msg_id = item
                    .get("messageId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("imp_u_{idx}"));
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("messageId".to_owned(), Value::String(msg_id.clone()));
                }
                entries.push(ImportedTimelineEntry {
                    item,
                    turn_id: current_turn_id.clone(),
                    turn_trigger: true,
                    identity: Some(msg_id),
                    timestamp: ts,
                });
            }
            "assistant_message" => {
                let text = item
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if text.is_empty() {
                    continue;
                }
                let msg_id = item
                    .get("messageId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("imp_a_{idx}"));
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("messageId".to_owned(), Value::String(msg_id.clone()));
                }
                entries.push(ImportedTimelineEntry {
                    item,
                    turn_id: current_turn_id.clone(),
                    turn_trigger: false,
                    identity: Some(msg_id),
                    timestamp: ts,
                });
            }
            "reasoning" => {
                let text = item
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if text.is_empty() {
                    continue;
                }
                let msg_id = item
                    .get("messageId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("imp_r_{idx}"));
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("messageId".to_owned(), Value::String(msg_id.clone()));
                }
                entries.push(ImportedTimelineEntry {
                    item,
                    turn_id: current_turn_id.clone(),
                    turn_trigger: false,
                    identity: Some(msg_id),
                    timestamp: ts,
                });
            }
            "tool_call" => {
                let call_id = item
                    .get("callId")
                    .or_else(|| item.get("call_id"))
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("imp_tc_{idx}"));
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("callId".to_owned(), Value::String(call_id.clone()));
                }
                entries.push(ImportedTimelineEntry {
                    item,
                    turn_id: current_turn_id.clone(),
                    turn_trigger: false,
                    identity: Some(call_id),
                    timestamp: ts,
                });
            }
            "provider_switch" | "compaction" => {
                entries.push(ImportedTimelineEntry {
                    item,
                    turn_id: None,
                    turn_trigger: false,
                    identity: None,
                    timestamp: ts,
                });
            }
            _ => {
                entries.push(ImportedTimelineEntry {
                    item,
                    turn_id: current_turn_id.clone(),
                    turn_trigger: false,
                    identity: None,
                    timestamp: ts,
                });
            }
        }
    }

    ImportedSessionHistory {
        entries,
        model: None,
        thinking: None,
        title: first_prompt,
    }
}

/// Reduces Pi or OMP JSONL session entries into normalized timeline entries.
pub(crate) fn reduce_pi_or_omp_entries(
    entries: &[Value],
    model: Option<String>,
    thinking: Option<String>,
    default_ts: Option<String>,
) -> ImportedSessionHistory {
    let mut out = Vec::new();
    let mut turn_idx = 0usize;
    let mut current_turn_id: Option<String> = None;
    let mut first_prompt: Option<String> = None;

    for (idx, entry) in entries.iter().enumerate() {
        let entry_type = entry.get("type").and_then(Value::as_str).unwrap_or("");
        let ts = entry
            .get("timestamp")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or_else(|| default_ts.clone());

        if entry_type == "provider_switch" {
            out.push(ImportedTimelineEntry {
                item: entry.clone(),
                turn_id: None,
                turn_trigger: false,
                identity: None,
                timestamp: ts,
            });
            continue;
        }
        if entry_type != "message" {
            continue;
        }
        let msg = entry.get("message").unwrap_or(entry);
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        let content = msg.get("content");

        match role {
            "user" => {
                let text = extract_history_text_content(content);
                if text.trim().is_empty() {
                    continue;
                }
                turn_idx += 1;
                current_turn_id = Some(format!("imported_turn_{turn_idx}"));
                if first_prompt.is_none() {
                    first_prompt = Some(text.trim().chars().take(80).collect());
                }
                let msg_id = entry
                    .get("id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("imp_u_{idx}"));
                out.push(ImportedTimelineEntry {
                    item: json!({
                        "type": "user_message",
                        "messageId": msg_id,
                        "text": text,
                    }),
                    turn_id: current_turn_id.clone(),
                    turn_trigger: true,
                    identity: None,
                    timestamp: ts,
                });
            }
            "assistant" => {
                if let Some(s) = content.and_then(Value::as_str) {
                    if !s.trim().is_empty() {
                        out.push(ImportedTimelineEntry {
                            item: json!({
                                "type": "assistant_message",
                                "messageId": format!("imp_a_{idx}"),
                                "text": s,
                            }),
                            turn_id: current_turn_id.clone(),
                            turn_trigger: false,
                            identity: None,
                            timestamp: ts,
                        });
                    }
                } else if let Some(blocks) = content.and_then(Value::as_array) {
                    for (bidx, block) in blocks.iter().enumerate() {
                        let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                        match btype {
                            "thinking" => {
                                let t_text = block
                                    .get("thinking")
                                    .or_else(|| block.get("text"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                if !t_text.trim().is_empty() {
                                    out.push(ImportedTimelineEntry {
                                        item: json!({
                                            "type": "reasoning",
                                            "messageId": format!("imp_r_{idx}_{bidx}"),
                                            "text": t_text,
                                        }),
                                        turn_id: current_turn_id.clone(),
                                        turn_trigger: false,
                                        identity: None,
                                        timestamp: ts.clone(),
                                    });
                                }
                            }
                            "toolCall" | "tool_use" => {
                                let call_id = block
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .map(ToOwned::to_owned)
                                    .unwrap_or_else(|| format!("imp_tc_{idx}_{bidx}"));
                                let tool_name =
                                    block.get("name").and_then(Value::as_str).unwrap_or("tool");
                                let args = block
                                    .get("arguments")
                                    .or_else(|| block.get("input"))
                                    .cloned()
                                    .unwrap_or_else(|| json!({}));
                                out.push(ImportedTimelineEntry {
                                    item: json!({
                                        "type": "tool_call",
                                        "callId": call_id,
                                        "name": tool_name,
                                        "status": "completed",
                                        "input": args,
                                    }),
                                    turn_id: current_turn_id.clone(),
                                    turn_trigger: false,
                                    identity: Some(call_id),
                                    timestamp: ts.clone(),
                                });
                            }
                            "text" => {
                                let a_text =
                                    block.get("text").and_then(Value::as_str).unwrap_or("");
                                if !a_text.trim().is_empty() {
                                    out.push(ImportedTimelineEntry {
                                        item: json!({
                                            "type": "assistant_message",
                                            "messageId": format!("imp_a_{idx}_{bidx}"),
                                            "text": a_text,
                                        }),
                                        turn_id: current_turn_id.clone(),
                                        turn_trigger: false,
                                        identity: None,
                                        timestamp: ts.clone(),
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            "toolResult" | "tool_result" => {
                let call_id = msg
                    .get("toolCallId")
                    .or_else(|| msg.get("tool_call_id"))
                    .or_else(|| msg.get("id"))
                    .and_then(Value::as_str);
                if let Some(cid) = call_id.filter(|s| !s.is_empty()) {
                    let is_err = msg.get("isError").and_then(Value::as_bool).unwrap_or(false);
                    let out_text = extract_history_text_content(content);
                    let tool_name = msg
                        .get("toolName")
                        .or_else(|| msg.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("tool");
                    out.push(ImportedTimelineEntry {
                        item: json!({
                            "type": "tool_call",
                            "callId": cid,
                            "name": tool_name,
                            "status": if is_err { "failed" } else { "completed" },
                            "detail": {
                                "type": "plain_text",
                                "output": out_text,
                            },
                        }),
                        turn_id: current_turn_id.clone(),
                        turn_trigger: false,
                        identity: Some(cid.to_owned()),
                        timestamp: ts,
                    });
                }
            }
            _ => {}
        }
    }

    ImportedSessionHistory {
        entries: out,
        model,
        thinking,
        title: first_prompt,
    }
}
