//! OMP session directory discovery, branching, parsing, and timeline history reduction.

use std::path::{Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::agents::ImportedSessionHistory;
use crate::agents::{AgentPersistenceHandle, AgentProviderError};
use crate::atomic_fs::{ensure_private_dir, write_file_atomic};

/// Imported OMP session record produced by [`import_omp_session_dir`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OmpImportedSession {
    pub session_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    #[serde(default)]
    pub child_sessions: Vec<String>,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub entries: Vec<Value>,
}

/// Imports all `*.jsonl` OMP session files from `dir`, preserving `parentSession` lineage links.
pub fn import_omp_session_dir(dir: &Path) -> Result<Vec<OmpImportedSession>, AgentProviderError> {
    let meta = std::fs::metadata(dir).map_err(|err| AgentProviderError::Other {
        code: "omp_history_import_failed",
        message: format!(
            "failed to access OMP session dir '{}': {err}",
            dir.display()
        ),
    })?;
    if !meta.is_dir() {
        return Err(AgentProviderError::Other {
            code: "omp_history_import_failed",
            message: format!("OMP session path '{}' is not a directory", dir.display()),
        });
    }

    let read_dir = std::fs::read_dir(dir).map_err(|err| AgentProviderError::Other {
        code: "omp_history_import_failed",
        message: format!("failed to read OMP session dir '{}': {err}", dir.display()),
    })?;

    let mut sessions = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|err| AgentProviderError::Other {
            code: "omp_history_import_failed",
            message: format!("failed to read dir entry in '{}': {err}", dir.display()),
        })?;
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        sessions.push(parse_omp_session_file(&path)?);
    }

    sessions.sort_by(|a, b| {
        a.timestamp
            .cmp(&b.timestamp)
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(sessions)
}

pub(super) fn parse_omp_session_file(
    path: &Path,
) -> Result<OmpImportedSession, AgentProviderError> {
    let raw = std::fs::read_to_string(path).map_err(|err| AgentProviderError::Other {
        code: "omp_history_import_failed",
        message: format!("failed to read OMP session '{}': {err}", path.display()),
    })?;
    let mut session_id = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let mut cwd = None;
    let mut parent_session = None;
    let mut timestamp = None;
    let mut child_sessions = Vec::new();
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
                code: "omp_history_import_failed",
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
                if let Some(ts) = val.get("timestamp").and_then(Value::as_str) {
                    timestamp = Some(ts.to_owned());
                }
            }
            "child_session" => {
                if let Some(cid) = val
                    .get("childSessionId")
                    .or_else(|| val.get("subagentId"))
                    .or_else(|| val.get("id"))
                    .and_then(Value::as_str)
                    && !child_sessions.iter().any(|existing| existing == cid)
                {
                    child_sessions.push(cid.to_owned());
                }
                entries.push(val);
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
            _ => entries.push(val),
        }
    }

    Ok(OmpImportedSession {
        session_id,
        path: path.to_string_lossy().into_owned(),
        cwd,
        parent_session,
        timestamp,
        child_sessions,
        input_tokens,
        output_tokens,
        entries,
    })
}

/// Writes a branched OMP session JSONL file with `"parentSession"` pointing at `parent_ref`,
/// leaving `source_file` completely intact.
pub fn write_branched_session_file(
    sessions_dir: &Path,
    source_file: &Path,
    target_seq: u64,
    cwd: &str,
) -> Result<(String, PathBuf), AgentProviderError> {
    let raw = std::fs::read_to_string(source_file).map_err(|err| AgentProviderError::Other {
        code: "omp_rewind_failed",
        message: format!(
            "failed to read source session '{}': {err}",
            source_file.display()
        ),
    })?;

    ensure_private_dir(sessions_dir).map_err(|err| AgentProviderError::Other {
        code: "omp_rewind_failed",
        message: format!("failed to create OMP sessions dir: {err}"),
    })?;

    let new_session_id = format!("omp-{}", Uuid::new_v4());
    let new_path = sessions_dir.join(format!("{new_session_id}.jsonl"));
    let parent_ref = source_file.to_string_lossy().into_owned();
    let header = json!({
        "type": "session",
        "id": new_session_id,
        "parentSession": parent_ref,
        "cwd": cwd,
        "timestamp": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        "rewindTargetSeq": target_seq,
    });

    let mut lines =
        vec![
            serde_json::to_string(&header).map_err(|err| AgentProviderError::Other {
                code: "omp_rewind_failed",
                message: format!("failed to encode branched session header: {err}"),
            })?,
        ];

    let mut seq = 0u64;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if val.get("type").and_then(Value::as_str) == Some("session") {
            continue;
        }
        if seq >= target_seq {
            break;
        }
        lines.push(trimmed.to_owned());
        seq += 1;
    }

    let mut content = lines.join("\n");
    content.push('\n');
    write_file_atomic(&new_path, content.as_bytes()).map_err(|err| AgentProviderError::Other {
        code: "omp_rewind_failed",
        message: format!("failed to write branched session file: {err}"),
    })?;

    Ok((new_session_id, new_path))
}

pub(super) fn resolve_omp_session_roots(configured: Option<PathBuf>) -> Vec<PathBuf> {
    if let Some(dir) = configured {
        return vec![dir];
    }
    let mut roots = Vec::new();
    if let Ok(env_dir) = std::env::var("PI_CODING_AGENT_SESSION_DIR")
        && !env_dir.trim().is_empty()
    {
        roots.push(PathBuf::from(env_dir));
    }
    if let Ok(xdg_data) = std::env::var("XDG_DATA_HOME")
        && !xdg_data.trim().is_empty()
    {
        roots.push(PathBuf::from(xdg_data).join("omp").join("sessions"));
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        roots.push(home.join(".omp").join("agent").join("sessions"));
        roots.push(
            home.join(".local")
                .join("share")
                .join("omp")
                .join("sessions"),
        );
    }
    roots
}

pub(super) fn collect_omp_sessions_recursive(dir: &Path, out: &mut Vec<OmpImportedSession>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_omp_sessions_recursive(&path, out);
        } else if path.is_file()
            && path.extension().and_then(|e| e.to_str()) == Some("jsonl")
            && let Ok(parsed) = parse_omp_session_file(&path)
        {
            out.push(parsed);
        }
    }
}

pub(super) fn extract_omp_session_previews(
    entries: &[Value],
) -> (Option<String>, Option<String>, Option<String>) {
    let mut title = None;
    let mut first_prompt = None;
    let mut last_prompt = None;
    for entry in entries {
        if entry.get("type").and_then(Value::as_str) == Some("session_info")
            && let Some(name) = entry.get("name").and_then(Value::as_str)
            && !name.trim().is_empty()
        {
            title = Some(name.trim().to_owned());
        }
        let msg = entry.get("message").unwrap_or(entry);
        if msg.get("role").and_then(Value::as_str) == Some("user")
            && let Some(text) = extract_omp_entry_text(msg)
        {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                if first_prompt.is_none() {
                    first_prompt = Some(trimmed.chars().take(160).collect());
                }
                last_prompt = Some(trimmed.chars().take(160).collect());
            }
        }
    }
    if title.is_none() {
        title = first_prompt.clone();
    }
    (title, first_prompt, last_prompt)
}

pub(super) fn extract_omp_entry_text(msg: &Value) -> Option<String> {
    if let Some(s) = msg.get("content").and_then(Value::as_str) {
        return Some(s.to_owned());
    }
    if let Some(arr) = msg.get("content").and_then(Value::as_array) {
        let joined: Vec<&str> = arr
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect();
        if !joined.is_empty() {
            return Some(joined.join(" "));
        }
    }
    msg.get("text")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

pub(super) fn normalize_cwd_eq(a: &str, b: &str) -> bool {
    let na = a.trim_end_matches('/');
    let nb = b.trim_end_matches('/');
    na == nb
}

/// Imports and reduces an OMP session directory into normalized timeline entries.
pub fn import_omp_session_history(
    requested_handle: &str,
    canonical: Option<&AgentPersistenceHandle>,
) -> ImportedSessionHistory {
    let Some(path) = crate::providers::history_common::resolve_candidate_history_file(
        requested_handle,
        canonical,
    ) else {
        return ImportedSessionHistory::default();
    };
    let Some(dir) = path.parent() else {
        return ImportedSessionHistory::default();
    };
    let Ok(sessions) = import_omp_session_dir(dir) else {
        return ImportedSessionHistory::default();
    };
    let target_str = path.to_string_lossy();
    let Some(sess) = sessions
        .into_iter()
        .find(|s| s.path == target_str || s.session_id == requested_handle)
    else {
        return ImportedSessionHistory::default();
    };
    crate::providers::history_common::reduce_pi_or_omp_entries(
        &sess.entries,
        None,
        None,
        sess.timestamp,
    )
}
