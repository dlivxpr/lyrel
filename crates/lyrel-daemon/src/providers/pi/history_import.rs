//! Pi JSONL session discovery, parsing, and timeline history reduction.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::agents::ImportedSessionHistory;
use crate::agents::{AgentPersistenceHandle, AgentProviderError};

/// Imported Pi JSONL session record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiImportedSession {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub entries: Vec<Value>,
}

/// Imports a Pi session history from a JSONL file.
pub fn import_pi_session_jsonl(path: &Path) -> Result<PiImportedSession, AgentProviderError> {
    let raw = std::fs::read_to_string(path).map_err(|err| AgentProviderError::Other {
        code: "pi_history_import_failed",
        message: format!("failed to read Pi JSONL '{}': {err}", path.display()),
    })?;

    let mut session_id = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let mut cwd = None;
    let mut parent_session = None;
    let mut model = None;
    let mut thinking = None;
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;
    let mut entries = Vec::new();

    for (line_no, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let val: Value =
            serde_json::from_str(trimmed).map_err(|err| AgentProviderError::Other {
                code: "pi_history_import_failed",
                message: format!("invalid JSON at {}:{}: {err}", path.display(), line_no + 1),
            })?;
        match val.get("type").and_then(Value::as_str).unwrap_or_default() {
            "session" => {
                if let Some(id) = val.get("id").and_then(Value::as_str) {
                    session_id = id.to_owned();
                }
                if let Some(c) = val.get("cwd").and_then(Value::as_str) {
                    cwd = Some(c.to_owned());
                }
                if let Some(p) = val
                    .get("parentSession")
                    .or_else(|| val.get("parent_session"))
                    .and_then(Value::as_str)
                {
                    parent_session = Some(p.to_owned());
                }
            }
            "model_change" => {
                if let Some(m) = val
                    .get("modelId")
                    .or_else(|| val.get("model"))
                    .and_then(Value::as_str)
                {
                    model = Some(m.to_owned());
                }
            }
            "thinking_level_change" => {
                if let Some(t) = val
                    .get("thinkingLevel")
                    .or_else(|| val.get("thinking"))
                    .and_then(Value::as_str)
                {
                    thinking = Some(t.to_owned());
                }
            }
            "message" => {
                let msg = val.get("message").unwrap_or(&val);
                if let Some(usage) = msg.get("usage") {
                    input_tokens += usage
                        .get("input")
                        .or_else(|| usage.get("inputTokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    output_tokens += usage
                        .get("output")
                        .or_else(|| usage.get("outputTokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                }
                entries.push(val);
            }
            _ => {
                entries.push(val);
            }
        }
    }

    Ok(PiImportedSession {
        session_id,
        cwd,
        parent_session,
        model,
        thinking,
        input_tokens,
        output_tokens,
        entries,
    })
}

#[derive(Debug)]
pub(super) struct PiDiscoveredSession {
    pub(super) session_id: String,
    pub(super) path: String,
    pub(super) cwd: Option<String>,
    pub(super) timestamp: Option<String>,
    pub(super) title: Option<String>,
    pub(super) first_prompt_preview: Option<String>,
    pub(super) last_prompt_preview: Option<String>,
}

pub(super) fn resolve_pi_session_roots(env_map: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let session_dir = env_map
        .get("PI_CODING_AGENT_SESSION_DIR")
        .cloned()
        .or_else(|| std::env::var("PI_CODING_AGENT_SESSION_DIR").ok());
    if let Some(dir) = session_dir
        && !dir.trim().is_empty()
    {
        roots.push(PathBuf::from(dir));
    }
    let agent_dir = env_map
        .get("PI_CODING_AGENT_DIR")
        .cloned()
        .or_else(|| std::env::var("PI_CODING_AGENT_DIR").ok());
    if let Some(dir) = agent_dir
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
        roots.push(home.join(".pi").join("agent").join("sessions"));
    }
    roots
}

pub(super) fn collect_pi_sessions_recursive(dir: &Path, out: &mut Vec<PiDiscoveredSession>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_pi_sessions_recursive(&path, out);
        } else if path.is_file()
            && path.extension().and_then(|e| e.to_str()) == Some("jsonl")
            && let Ok(parsed) = import_pi_session_jsonl(&path)
        {
            let mut timestamp = None;
            let mut title = None;
            let mut first_prompt = None;
            let mut last_prompt = None;
            for entry in &parsed.entries {
                if timestamp.is_none()
                    && entry.get("type").and_then(Value::as_str) == Some("session")
                {
                    timestamp = entry
                        .get("timestamp")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                }
                if entry.get("type").and_then(Value::as_str) == Some("session_info")
                    && let Some(name) = entry.get("name").and_then(Value::as_str)
                    && !name.trim().is_empty()
                {
                    title = Some(name.trim().to_owned());
                }
                let msg = entry.get("message").unwrap_or(entry);
                if msg.get("role").and_then(Value::as_str) == Some("user") {
                    let text = msg
                        .get("content")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                        .or_else(|| {
                            msg.get("content").and_then(Value::as_array).map(|arr| {
                                arr.iter()
                                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            })
                        })
                        .or_else(|| {
                            msg.get("text")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned)
                        });
                    if let Some(t) = text {
                        let trimmed = t.trim();
                        if !trimmed.is_empty() {
                            if first_prompt.is_none() {
                                first_prompt = Some(trimmed.chars().take(160).collect());
                            }
                            last_prompt = Some(trimmed.chars().take(160).collect());
                        }
                    }
                }
            }
            if timestamp.is_none()
                && let Ok(meta) = std::fs::metadata(&path)
                && let Ok(modified) = meta.modified()
            {
                let dt: chrono::DateTime<Utc> = modified.into();
                timestamp = Some(dt.to_rfc3339_opts(SecondsFormat::Millis, true));
            }
            if title.is_none() {
                title = first_prompt.clone();
            }
            out.push(PiDiscoveredSession {
                session_id: parsed.session_id,
                path: path.to_string_lossy().into_owned(),
                cwd: parsed.cwd,
                timestamp,
                title,
                first_prompt_preview: first_prompt,
                last_prompt_preview: last_prompt,
            });
        }
    }
}

/// Imports and reduces a Pi JSONL session file into normalized timeline entries.
pub fn import_pi_session_history(
    requested_handle: &str,
    canonical: Option<&AgentPersistenceHandle>,
) -> ImportedSessionHistory {
    let Some(path) = crate::providers::history_common::resolve_candidate_history_file(
        requested_handle,
        canonical,
    ) else {
        return ImportedSessionHistory::default();
    };
    let Ok(sess) = import_pi_session_jsonl(&path) else {
        return ImportedSessionHistory::default();
    };
    crate::providers::history_common::reduce_pi_or_omp_entries(
        &sess.entries,
        sess.model,
        sess.thinking,
        None,
    )
}

#[cfg(test)]
mod pi_normalization_tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use serde_json::json;
    use tokio::sync::broadcast;

    use super::super::extensions::{PiExtensionRegistry, PiMcpDetection, PiMcpKind};
    use super::super::session::PiSessionState;
    use super::super::stream_events::{handle_pi_event, parse_pi_models};
    use crate::agents::{AgentStatus, AgentStreamEvent};

    fn test_state() -> Arc<Mutex<PiSessionState>> {
        Arc::new(Mutex::new(PiSessionState {
            status: AgentStatus::Running,
            active_turn_id: Some("pi-turn-1".to_owned()),
            active_turn_gen: Some(1),
            model: Some("k3.2-flash".to_owned()),
            thinking: Some("medium".to_owned()),
            session_file: None,
            detected_mcp: PiMcpDetection {
                mcp_kind: PiMcpKind::None,
                detected_extensions: Vec::new(),
                has_builtin_mcp: false,
                has_pi_mcp_adapter: false,
            },
            model_image_caps: HashMap::new(),
            model_providers: HashMap::new(),
            pending_ui: HashMap::new(),
            streaming_thinking: HashMap::new(),
            streaming_text: HashMap::new(),
            active_tools: HashMap::new(),
        }))
    }

    #[test]
    fn normalizes_message_update_thinking_text_and_usage() {
        let state = test_state();
        let registry = PiExtensionRegistry::default_registry();
        let (tx, mut rx) = broadcast::channel(32);

        handle_pi_event(
            "sess-1",
            &registry,
            &state,
            &tx,
            &json!({
                "type": "message_update",
                "assistantMessageEvent": { "type": "thinking_delta", "contentIndex": 0, "delta": "Plan " }
            }),
        );
        handle_pi_event(
            "sess-1",
            &registry,
            &state,
            &tx,
            &json!({
                "type": "message_update",
                "assistantMessageEvent": { "type": "thinking_delta", "contentIndex": 0, "delta": "step." }
            }),
        );
        handle_pi_event(
            "sess-1",
            &registry,
            &state,
            &tx,
            &json!({
                "type": "message_update",
                "assistantMessageEvent": { "type": "text_delta", "contentIndex": 1, "delta": "Hello!" },
                "usage": { "input": 100, "cacheRead": 50, "output": 20 }
            }),
        );

        let mut items = Vec::new();
        let mut usages = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            match ev {
                AgentStreamEvent::TimelineItem { item, identity, .. } => {
                    items.push((item, identity));
                }
                AgentStreamEvent::UsageUpdated {
                    input_tokens,
                    output_tokens,
                } => usages.push((input_tokens, output_tokens)),
                _ => {}
            }
        }
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].0["type"], "reasoning");
        assert_eq!(items[0].0["text"], "Plan ");
        assert_eq!(items[1].0["text"], "Plan step.");
        assert_eq!(items[0].1, items[1].1);
        assert_eq!(items[2].0["type"], "assistant_message");
        assert_eq!(items[2].0["text"], "Hello!");
        assert_eq!(usages, vec![(150, 20)]);
    }

    #[test]
    fn folds_tool_execution_start_and_end_under_same_identity() {
        let state = test_state();
        let registry = PiExtensionRegistry::default_registry();
        let (tx, mut rx) = broadcast::channel(32);

        handle_pi_event(
            "sess-1",
            &registry,
            &state,
            &tx,
            &json!({
                "type": "tool_execution_start",
                "toolCallId": "call-42",
                "toolName": "read",
                "args": { "path": "src/main.rs" }
            }),
        );
        handle_pi_event(
            "sess-1",
            &registry,
            &state,
            &tx,
            &json!({
                "type": "tool_execution_end",
                "toolCallId": "call-42",
                "isError": false,
                "result": { "content": [{ "type": "text", "text": "fn main() {}" }] }
            }),
        );

        let first = rx.try_recv().unwrap();
        let second = rx.try_recv().unwrap();
        match (first, second) {
            (
                AgentStreamEvent::TimelineItem {
                    item: i1,
                    identity: id1,
                    ..
                },
                AgentStreamEvent::TimelineItem {
                    item: i2,
                    identity: id2,
                    ..
                },
            ) => {
                assert_eq!(id1, Some("pi-tool:call-42".to_owned()));
                assert_eq!(id2, id1);
                assert_eq!(i1["status"], "running");
                assert_eq!(i2["status"], "completed");
                assert_eq!(i2["name"], "read");
            }
            _ => panic!("expected two TimelineItem events"),
        }
    }

    #[test]
    fn parse_pi_models_populates_thinking_options_and_context_window() {
        let resp = json!({
            "data": {
                "models": [
                    {
                        "id": "k3.2-flash",
                        "label": "Kimi K3.2 Flash",
                        "provider": "kimi-coding",
                        "reasoning": true,
                        "contextWindow": 1000000
                    }
                ]
            }
        });
        let models = parse_pi_models(&resp);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "k3.2-flash");
        assert_eq!(models[0].thinking_options.len(), 6);
        assert_eq!(
            models[0].default_thinking_option_id.as_deref(),
            Some("medium")
        );
        assert_eq!(
            models[0].metadata.get("contextWindow"),
            Some(&json!(1000000))
        );
        assert_eq!(
            models[0].metadata.get("upstreamProvider"),
            Some(&json!("kimi-coding"))
        );
    }
}
