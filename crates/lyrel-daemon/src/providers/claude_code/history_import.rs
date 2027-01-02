//! Claude Code project JSONL history discovery, parsing, and timeline reduction.

use std::fs::{self, File};
use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::provider::CLAUDE_IMPORT_CHUNK_BYTES;
use super::stream_events::extract_usage_tokens;
use crate::agents::AgentPersistenceHandle;
use crate::agents::{ImportedSessionHistory, ImportedTimelineEntry};

/// One normalized message imported from a Claude Code JSONL transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedClaudeMessage {
    pub role: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub is_sidechain: bool,
}

/// Imported Claude Code session record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedClaudeSession {
    pub session_id: String,
    pub source_path: PathBuf,
    pub is_subagent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_title: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub messages: Vec<ImportedClaudeMessage>,
    /// Number of `1 MiB` (or final partial) chunks read from disk.
    pub chunks_read: usize,
}

/// Imports a single `~/.claude/projects/<project>/<session>.jsonl` file in strict `1 MiB` chunks.
///
/// For subagent files (`subagents/` path, `isSidechain: true`, or `is_subagent == true`), token
/// counts are taken strictly from the **LAST assistant message's `usage`**, NOT the cumulative sum.
pub fn import_claude_project_jsonl(path: &Path) -> io::Result<ImportedClaudeSession> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; CLAUDE_IMPORT_CHUNK_BYTES];
    let mut carry: Vec<u8> = Vec::new();
    let mut chunks_read = 0usize;

    let mut session_id = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut is_subagent = path.components().any(|c| c.as_os_str() == "subagents");
    let mut ai_title: Option<String> = None;
    let mut messages = Vec::new();
    let mut sum_input = 0u64;
    let mut sum_output = 0u64;
    let mut last_assistant_input = 0u64;
    let mut last_assistant_output = 0u64;

    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        chunks_read += 1;
        carry.extend_from_slice(&buf[..n]);

        while let Some(pos) = carry.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = carry.drain(..=pos).collect();
            let trimmed = String::from_utf8_lossy(&line_bytes);
            process_import_line(
                trimmed.trim(),
                &mut session_id,
                &mut is_subagent,
                &mut ai_title,
                &mut messages,
                &mut sum_input,
                &mut sum_output,
                &mut last_assistant_input,
                &mut last_assistant_output,
            );
        }
    }

    if !carry.is_empty() {
        let trimmed = String::from_utf8_lossy(&carry);
        process_import_line(
            trimmed.trim(),
            &mut session_id,
            &mut is_subagent,
            &mut ai_title,
            &mut messages,
            &mut sum_input,
            &mut sum_output,
            &mut last_assistant_input,
            &mut last_assistant_output,
        );
    }

    let (input_tokens, output_tokens) = if is_subagent {
        // Subagent invariant: token count = LAST assistant usage, NOT cumulative sum.
        (last_assistant_input, last_assistant_output)
    } else {
        (sum_input, sum_output)
    };

    Ok(ImportedClaudeSession {
        session_id,
        source_path: path.to_path_buf(),
        is_subagent,
        ai_title,
        input_tokens,
        output_tokens,
        messages,
        chunks_read,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn process_import_line(
    line: &str,
    session_id: &mut String,
    is_subagent: &mut bool,
    ai_title: &mut Option<String>,
    messages: &mut Vec<ImportedClaudeMessage>,
    sum_input: &mut u64,
    sum_output: &mut u64,
    last_assistant_input: &mut u64,
    last_assistant_output: &mut u64,
) {
    if line.is_empty() {
        return;
    }
    let Ok(val) = serde_json::from_str::<Value>(line) else {
        return;
    };
    if let Some(sid) = val.get("sessionId").and_then(Value::as_str) {
        *session_id = sid.to_owned();
    }
    let sidechain = val
        .get("isSidechain")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if sidechain || val.get("agentId").is_some() {
        *is_subagent = true;
    }
    match val.get("type").and_then(Value::as_str) {
        Some("ai-title") | Some("ai_title") | Some("custom-title") | Some("custom_title") => {
            if let Some(title) = val
                .get("aiTitle")
                .or_else(|| val.get("customTitle"))
                .or_else(|| val.get("title"))
                .and_then(Value::as_str)
            {
                *ai_title = Some(title.to_owned());
            }
        }
        Some("user") => {
            let text = extract_message_text(val.pointer("/message/content"));
            let timestamp = val
                .get("timestamp")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            messages.push(ImportedClaudeMessage {
                role: "user".to_owned(),
                text,
                timestamp,
                input_tokens: None,
                output_tokens: None,
                is_sidechain: sidechain,
            });
        }
        Some("assistant") => {
            let text = extract_message_text(val.pointer("/message/content"));
            let timestamp = val
                .get("timestamp")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let (inp, out) = val
                .pointer("/message/usage")
                .map(extract_usage_tokens)
                .unwrap_or((0, 0));
            if val.pointer("/message/usage").is_some() {
                *sum_input += inp;
                *sum_output += out;
                *last_assistant_input = inp;
                *last_assistant_output = out;
            }
            messages.push(ImportedClaudeMessage {
                role: "assistant".to_owned(),
                text,
                timestamp,
                input_tokens: val.pointer("/message/usage").map(|_| inp),
                output_tokens: val.pointer("/message/usage").map(|_| out),
                is_sidechain: sidechain,
            });
        }
        _ => {}
    }
}

pub(super) fn extract_message_text(content: Option<&Value>) -> String {
    let Some(content) = content else {
        return String::new();
    };
    if let Some(s) = content.as_str() {
        return s.to_owned();
    }
    if let Some(arr) = content.as_array() {
        let mut parts = Vec::new();
        for block in arr {
            if let Some(t) = block.get("text").and_then(Value::as_str) {
                parts.push(t);
            }
        }
        return parts.join("\n");
    }
    String::new()
}

/// Recursively imports every `*.jsonl` file under `projects_dir`.
pub fn import_claude_projects_dir(projects_dir: &Path) -> io::Result<Vec<ImportedClaudeSession>> {
    let mut files = Vec::new();
    collect_jsonl_files(projects_dir, &mut files)?;
    files.sort();
    let mut out = Vec::with_capacity(files.len());
    for file in files {
        out.push(import_claude_project_jsonl(&file)?);
    }
    Ok(out)
}

pub(super) fn collect_jsonl_files(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_jsonl_files(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(path);
        }
    }
    Ok(())
}

pub(super) fn extract_claude_session_cwd(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut reader = io::BufReader::new(file);
    let mut line = String::new();
    for _ in 0..16 {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        if let Ok(val) = serde_json::from_str::<Value>(line.trim())
            && let Some(cwd) = val.get("cwd").and_then(Value::as_str)
            && !cwd.trim().is_empty()
        {
            return Some(cwd.to_owned());
        }
    }
    None
}

pub(super) fn file_mtime_iso_and_ms(path: &Path) -> (String, u128) {
    if let Ok(meta) = fs::metadata(path)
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

/// Imports and reduces a Claude Code project JSONL session into normalized timeline entries.
pub fn import_claude_session_history(
    requested_handle: &str,
    canonical: Option<&AgentPersistenceHandle>,
) -> ImportedSessionHistory {
    let candidate_file = crate::providers::history_common::resolve_candidate_history_file(
        requested_handle,
        canonical,
    );
    let direct = candidate_file.and_then(|p| import_claude_project_jsonl(&p).ok());
    let found = direct.or_else(|| {
        let home = std::env::var_os("HOME").map(PathBuf::from)?;
        let projects_dir = home.join(".claude").join("projects");
        import_claude_projects_dir(&projects_dir)
            .ok()?
            .into_iter()
            .find(|s| s.session_id == requested_handle)
    });
    let Some(sess) = found else {
        return ImportedSessionHistory::default();
    };
    let mut entries = Vec::with_capacity(sess.messages.len());
    let mut first_prompt: Option<String> = None;
    let mut turn_idx = 0usize;
    let mut current_turn_id: Option<String> = None;
    for (idx, msg) in sess.messages.iter().enumerate() {
        let text = msg.text.trim();
        if text.is_empty() {
            continue;
        }
        if msg.role == "user" {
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
                timestamp: msg.timestamp.clone(),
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
                timestamp: msg.timestamp.clone(),
            });
        }
    }
    ImportedSessionHistory {
        entries,
        model: None,
        thinking: None,
        title: sess.ai_title.or(first_prompt),
    }
}
