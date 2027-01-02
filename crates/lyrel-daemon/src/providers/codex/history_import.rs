//! Codex rollout JSONL history discovery, parsing, and timeline reduction.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader as StdBufReader};
use std::path::{Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agents::AgentPersistenceHandle;
use crate::agents::{ImportedSessionHistory, ImportedTimelineEntry};

/// One normalized item imported from a Codex rollout JSONL file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedCodexItem {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub text: String,
}

/// Imported Codex rollout session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedCodexSession {
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    pub source_path: PathBuf,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub items: Vec<ImportedCodexItem>,
}

/// Imports a Codex rollout JSONL transcript (`session_meta`, `response_item`, `event_msg`).
pub fn import_codex_rollout_jsonl(path: &Path) -> io::Result<ImportedCodexSession> {
    let file = File::open(path)?;
    let reader = StdBufReader::new(file);
    let mut thread_id = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut cwd: Option<String> = None;
    let mut model_provider: Option<String> = None;
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;
    let mut items = Vec::new();

    for line_res in reader.lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let payload = val.get("payload").unwrap_or(&Value::Null);
        match val.get("type").and_then(Value::as_str) {
            Some("session_meta") => {
                if let Some(id) = payload.get("id").and_then(Value::as_str) {
                    thread_id = id.to_owned();
                }
                if let Some(c) = payload.get("cwd").and_then(Value::as_str) {
                    cwd = Some(c.to_owned());
                }
                if let Some(mp) = payload.get("model_provider").and_then(Value::as_str) {
                    model_provider = Some(mp.to_owned());
                }
            }
            Some("response_item") => {
                let ptype = payload
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if ptype == "message" {
                    let role = payload
                        .get("role")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    let text = payload
                        .get("content")
                        .and_then(|c| {
                            c.as_str().map(ToOwned::to_owned).or_else(|| {
                                c.as_array().map(|arr| {
                                    arr.iter()
                                        .filter_map(|b| b.get("text").and_then(Value::as_str))
                                        .collect::<Vec<_>>()
                                        .join("\n")
                                })
                            })
                        })
                        .unwrap_or_default();
                    items.push(ImportedCodexItem {
                        kind: "message".to_owned(),
                        role,
                        text,
                    });
                } else if ptype == "function_call" {
                    items.push(ImportedCodexItem {
                        kind: "tool_call".to_owned(),
                        role: Some("assistant".to_owned()),
                        text: payload
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    });
                }
            }
            Some("event_msg") => {
                let etype = payload
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if etype == "token_count"
                    && let Some(usage) = payload.pointer("/info/total_token_usage")
                {
                    if let Some(inp) = usage.get("input_tokens").and_then(Value::as_u64) {
                        input_tokens = inp;
                    }
                    if let Some(out) = usage.get("output_tokens").and_then(Value::as_u64) {
                        output_tokens = out;
                    }
                } else if etype == "turn_aborted" {
                    items.push(ImportedCodexItem {
                        kind: "turn_aborted".to_owned(),
                        role: None,
                        text: payload
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("aborted")
                            .to_owned(),
                    });
                }
            }
            _ => {}
        }
    }

    Ok(ImportedCodexSession {
        thread_id,
        cwd,
        model_provider,
        source_path: path.to_path_buf(),
        input_tokens,
        output_tokens,
        items,
    })
}

pub(super) fn resolve_codex_sessions_roots(env_map: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let codex_home = env_map
        .get("CODEX_HOME")
        .cloned()
        .or_else(|| std::env::var("CODEX_HOME").ok());
    if let Some(dir) = codex_home
        && !dir.trim().is_empty()
    {
        roots.push(PathBuf::from(dir).join("sessions"));
    }
    if let Some(home) = env_map
        .get("HOME")
        .cloned()
        .or_else(|| std::env::var("HOME").ok())
        .map(PathBuf::from)
    {
        roots.push(home.join(".codex").join("sessions"));
    }
    roots
}

pub(super) fn collect_codex_rollout_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_codex_rollout_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(path);
        }
    }
}

pub(super) fn codex_file_mtime_iso_and_ms(path: &Path) -> (String, u128) {
    if let Ok(meta) = std::fs::metadata(path)
        && let Ok(modified) = meta.modified()
    {
        let ms = modified
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let dt: chrono::DateTime<Utc> = modified.into();
        return (dt.to_rfc3339_opts(SecondsFormat::Millis, true), ms);
    }
    (String::new(), 0)
}

/// Locates and imports a Codex rollout JSONL transcript by `thread_id` (falling back across
/// `codex_home_override`, `$CODEX_HOME`, and `~/.codex/sessions`).
pub fn find_codex_rollout_by_thread_id(
    thread_id: &str,
    codex_home_override: Option<&Path>,
) -> Option<ImportedCodexSession> {
    let target = thread_id.trim();
    if target.is_empty() {
        return None;
    }
    let mut roots = Vec::new();
    if let Some(dir) = codex_home_override {
        roots.push(dir.join("sessions"));
        roots.push(dir.to_path_buf());
    }
    roots.extend(resolve_codex_sessions_roots(&BTreeMap::new()));
    let mut files = Vec::new();
    for root in roots {
        if root.is_dir() {
            collect_codex_rollout_files(&root, &mut files);
        }
    }
    for file in files {
        if let Ok(sess) = import_codex_rollout_jsonl(&file)
            && sess.thread_id == target
        {
            return Some(sess);
        }
    }
    None
}

/// Imports and reduces a Codex rollout JSONL session into normalized timeline entries.
pub fn import_codex_session_history(
    requested_handle: &str,
    canonical: Option<&AgentPersistenceHandle>,
    credentials_dir: Option<&Path>,
) -> ImportedSessionHistory {
    let candidate_file = crate::providers::history_common::resolve_candidate_history_file(
        requested_handle,
        canonical,
    );
    let found = candidate_file
        .and_then(|path| import_codex_rollout_jsonl(&path).ok())
        .or_else(|| find_codex_rollout_by_thread_id(requested_handle, credentials_dir));
    let Some(sess) = found else {
        return ImportedSessionHistory::default();
    };
    let mut entries = Vec::with_capacity(sess.items.len());
    let mut first_prompt: Option<String> = None;
    let mut turn_idx = 0usize;
    let mut current_turn_id: Option<String> = None;
    for (idx, item) in sess.items.iter().enumerate() {
        let text = item.text.trim();
        if text.is_empty() {
            continue;
        }
        if item.kind == "tool_call" {
            let call_id = format!("imp_tc_{idx}");
            entries.push(ImportedTimelineEntry {
                item: json!({
                    "type": "tool_call",
                    "callId": call_id,
                    "name": text,
                    "status": "completed",
                }),
                turn_id: current_turn_id.clone(),
                turn_trigger: false,
                identity: Some(call_id),
                timestamp: None,
            });
        } else if item.kind == "turn_aborted" {
            entries.push(ImportedTimelineEntry {
                item: json!({
                    "type": "error",
                    "code": "turn_aborted",
                    "message": text,
                }),
                turn_id: current_turn_id.clone(),
                turn_trigger: false,
                identity: None,
                timestamp: None,
            });
        } else if item.role.as_deref() == Some("user") {
            turn_idx += 1;
            current_turn_id = Some(format!("imported_turn_{turn_idx}"));
            if first_prompt.is_none() {
                first_prompt = Some(text.chars().take(80).collect());
            }
            entries.push(ImportedTimelineEntry {
                item: json!({
                    "type": "user_message",
                    "messageId": format!("imp_u_{idx}"),
                    "text": text,
                }),
                turn_id: current_turn_id.clone(),
                turn_trigger: true,
                identity: None,
                timestamp: None,
            });
        } else {
            entries.push(ImportedTimelineEntry {
                item: json!({
                    "type": "assistant_message",
                    "messageId": format!("imp_a_{idx}"),
                    "text": text,
                }),
                turn_id: current_turn_id.clone(),
                turn_trigger: false,
                identity: None,
                timestamp: None,
            });
        }
    }
    ImportedSessionHistory {
        entries,
        model: None,
        thinking: None,
        title: first_prompt,
    }
}
