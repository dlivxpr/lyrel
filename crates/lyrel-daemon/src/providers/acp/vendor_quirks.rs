//! ACP vendor-specific capability merging, parsing, version checks, and error classification.

use std::collections::{BTreeMap, HashMap};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::provider::AcpProvider;
use super::vendor_specs::*;
use crate::agents::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentProviderError,
    AgentSessionConfig, AgentSlashCommand, ToolCallDetail, stat_binary_fingerprint,
};

pub(super) fn merge_agent_capabilities(
    base: &AgentCapabilityFlags,
    init_res: &Value,
) -> AgentCapabilityFlags {
    let mut caps = base.clone();
    let agent_caps = init_res.get("agentCapabilities").unwrap_or(&Value::Null);
    if !agent_caps.is_null() {
        let load = agent_caps
            .get("loadSession")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let resume = agent_caps
            .get("sessionCapabilities")
            .and_then(|s| s.get("resume"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
        let list = agent_caps
            .get("sessionCapabilities")
            .and_then(|s| s.get("list"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
        caps.supports_session_persistence = load || resume;
        caps.supports_session_listing = list;
        if let Some(http_mcp) = agent_caps
            .get("mcpCapabilities")
            .and_then(|m| m.get("http"))
            .and_then(Value::as_bool)
        {
            caps.supports_mcp_servers = http_mcp;
        }
    }
    caps
}

pub(super) fn build_acp_mcp_servers(config: &AgentSessionConfig) -> Vec<Value> {
    let Some(ref mcp) = config.mcp_endpoint else {
        return Vec::new();
    };
    vec![json!({
        "type": "http",
        "name": "lyrel",
        "url": mcp.url,
        "headers": [
            {
                "name": "Authorization",
                "value": format!("Bearer {}", mcp.token),
            }
        ]
    })]
}

pub(super) fn parse_models_from_session(
    provider_id: &str,
    session_resp: &Value,
    config_options: &[AcpConfigOption],
) -> Vec<AgentModelDefinition> {
    let mut out = Vec::new();
    if let Some(models_obj) = session_resp.get("models") {
        let current = models_obj.get("currentModelId").and_then(Value::as_str);
        if let Some(arr) = models_obj.get("availableModels").and_then(Value::as_array) {
            for m in arr {
                let Some(id) = m
                    .get("modelId")
                    .or_else(|| m.get("id"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                let label = m
                    .get("name")
                    .or_else(|| m.get("label"))
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_owned();
                let description = m
                    .get("description")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                out.push(AgentModelDefinition {
                    provider: provider_id.to_owned(),
                    id: id.to_owned(),
                    aliases: Vec::new(),
                    label,
                    description,
                    is_default: current.map(|cur| cur == id),
                    is_selectable: Some(true),
                    thinking_options: Vec::new(),
                    default_thinking_option_id: None,
                    metadata: BTreeMap::new(),
                });
            }
        }
    }
    if out.is_empty()
        && let Some(model_opt) = config_options.iter().find(|o| o.is_model())
    {
        for opt in &model_opt.options {
            out.push(AgentModelDefinition {
                provider: provider_id.to_owned(),
                id: opt.value.clone(),
                aliases: Vec::new(),
                label: opt.name.clone(),
                description: opt.description.clone(),
                is_default: model_opt
                    .current_value
                    .as_deref()
                    .map(|cur| cur == opt.value),
                is_selectable: Some(true),
                thinking_options: Vec::new(),
                default_thinking_option_id: None,
                metadata: BTreeMap::new(),
            });
        }
    }
    out
}

pub(super) fn parse_models_from_cursor_response(
    provider_id: &str,
    resp: &Value,
) -> Vec<AgentModelDefinition> {
    let current = resp
        .get("currentModelId")
        .or_else(|| resp.get("defaultModelId"))
        .and_then(Value::as_str);
    let arr = resp
        .get("models")
        .or_else(|| resp.get("availableModels"))
        .and_then(Value::as_array)
        .or_else(|| resp.as_array());
    let Some(items) = arr else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|m| {
            let id = m
                .get("modelId")
                .or_else(|| m.get("id"))
                .and_then(Value::as_str)?;
            let label = m
                .get("name")
                .or_else(|| m.get("displayName"))
                .or_else(|| m.get("label"))
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_owned();
            let description = m
                .get("description")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let mut metadata = BTreeMap::new();
            if let Some(fast) = m.get("supportsFast").or_else(|| m.get("fast")) {
                metadata.insert("fast".to_owned(), fast.clone());
            }
            Some(AgentModelDefinition {
                provider: provider_id.to_owned(),
                id: id.to_owned(),
                aliases: Vec::new(),
                label,
                description,
                is_default: m
                    .get("isDefault")
                    .and_then(Value::as_bool)
                    .or_else(|| current.map(|cur| cur == id)),
                is_selectable: Some(true),
                thinking_options: Vec::new(),
                default_thinking_option_id: None,
                metadata,
            })
        })
        .collect()
}

pub(super) fn parse_modes_from_session(
    session_resp: &Value,
    config_options: &[AcpConfigOption],
) -> Vec<AgentModeDefinition> {
    if let Some(modes_obj) = session_resp.get("modes") {
        let parsed = parse_modes_from_value(modes_obj);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    if let Some(mode_opt) = config_options.iter().find(|o| o.is_mode()) {
        return mode_opt
            .options
            .iter()
            .map(|opt| AgentModeDefinition {
                id: opt.value.clone(), // Preserve full URI mode IDs verbatim.
                label: opt.name.clone(),
                description: opt.description.clone(),
                ..Default::default()
            })
            .collect();
    }
    Vec::new()
}

pub(super) fn parse_modes_from_value(val: &Value) -> Vec<AgentModeDefinition> {
    let arr = val
        .get("availableModes")
        .or_else(|| val.get("modes"))
        .and_then(Value::as_array);
    let Some(items) = arr else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|m| {
            let id = m
                .get("id")
                .or_else(|| m.get("modeId"))
                .and_then(Value::as_str)?;
            let label = m
                .get("name")
                .or_else(|| m.get("label"))
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_owned();
            let description = m
                .get("description")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Some(AgentModeDefinition {
                id: id.to_owned(), // Preserve full URI mode IDs verbatim.
                label,
                description,
                ..Default::default()
            })
        })
        .collect()
}

pub(super) fn extract_content_text(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_owned();
    }
    if let Some(s) = content.get("text").and_then(Value::as_str) {
        return s.to_owned();
    }
    String::new()
}

pub(super) fn map_acp_tool_detail(update: &Value) -> ToolCallDetail {
    let kind = update.get("kind").and_then(Value::as_str).unwrap_or("");
    let raw_input = update.get("rawInput").unwrap_or(&Value::Null);
    match kind {
        "read" => ToolCallDetail::Read {
            path: raw_input
                .get("path")
                .or_else(|| update.get("title"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            content: update
                .get("rawOutput")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        },
        "edit" => ToolCallDetail::Edit {
            path: raw_input
                .get("path")
                .or_else(|| update.get("title"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            diff: update
                .get("rawOutput")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        },
        "execute" => ToolCallDetail::Shell {
            command: raw_input
                .get("command")
                .or_else(|| update.get("title"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            output: update
                .get("rawOutput")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            exit_code: update
                .get("rawOutput")
                .and_then(|o| o.get("exitCode"))
                .and_then(Value::as_i64)
                .map(|c| c as i32),
        },
        "search" => ToolCallDetail::Search {
            query: raw_input
                .get("query")
                .or_else(|| update.get("title"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            matches: Vec::new(),
        },
        "fetch" => ToolCallDetail::Fetch {
            url: raw_input
                .get("url")
                .or_else(|| update.get("title"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            status: update
                .get("rawOutput")
                .and_then(|o| o.get("status"))
                .and_then(Value::as_u64)
                .map(|s| s as u16),
        },
        _ => ToolCallDetail::Generic {
            data: update.clone(),
        },
    }
}

pub(super) async fn wait_for_initial_commands(
    commands_store: &Arc<Mutex<Vec<AgentSlashCommand>>>,
    commands_notify: &Arc<Notify>,
    timeout: Duration,
    cancel: &CancellationToken,
) {
    if !commands_store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty()
    {
        return;
    }
    let notified = commands_notify.notified();
    if !commands_store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty()
    {
        return;
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => {}
        _ = notified => {}
        _ = tokio::time::sleep(timeout) => {}
    }
}

impl AcpProvider {
    pub(super) fn decorate_modes(
        &self,
        mut modes: Vec<AgentModeDefinition>,
    ) -> Vec<AgentModeDefinition> {
        if let Some(ref native_id) = self.spec.synthetic_full_access_native_mode {
            let has_full = modes.iter().any(|m| m.id == "full-access");
            if !has_full {
                let base_idx = modes.iter().position(|m| &m.id == native_id);
                let desc = Some(format!(
                    "Automatically approves tool calls (maps to native ACP mode '{native_id}')."
                ));
                let full_def = AgentModeDefinition {
                    id: "full-access".to_owned(),
                    label: "Full access".to_owned(),
                    description: desc,
                    is_unattended: Some(true),
                    permission_tier: Some("unrestricted".to_owned()),
                    ..Default::default()
                };
                if let Some(idx) = base_idx {
                    modes.insert(idx, full_def);
                } else {
                    modes.insert(0, full_def);
                }
            }
        }
        modes
    }
}

pub(super) fn check_acp_agent_min_version(
    provider_id: &str,
    init_res: &Value,
    min_ver: (u64, u64, u64),
) -> Result<(), AgentProviderError> {
    let raw = init_res
        .get("agentInfo")
        .and_then(|i| i.get("version"))
        .and_then(Value::as_str);
    let Some(raw) = raw else {
        return Ok(());
    };
    let Some(parsed) = parse_simple_semver(raw) else {
        return Ok(());
    };
    if parsed < min_ver {
        return Err(AgentProviderError::Other {
            code: "provider_version_unsupported",
            message: format!(
                "{provider_id} version {raw} is unsupported; minimum required is {}.{}.{}",
                min_ver.0, min_ver.1, min_ver.2
            ),
        });
    }
    Ok(())
}

pub(super) fn parse_simple_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let cleaned = raw
        .trim()
        .strip_prefix('v')
        .unwrap_or(raw.trim())
        .split(['-', '+'])
        .next()?;
    let mut parts = cleaned.split('.');
    let maj = parts.next()?.parse::<u64>().ok()?;
    let min = parts.next()?.parse::<u64>().ok()?;
    let pat = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    Some((maj, min, pat))
}

pub(super) fn is_ssh_session() -> bool {
    std::env::var_os("SSH_CONNECTION").is_some()
        || std::env::var_os("SSH_CLIENT").is_some()
        || std::env::var_os("SSH_TTY").is_some()
}

pub(super) fn is_auth_error_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("auth")
        || lower.contains("sign in")
        || lower.contains("login")
        || lower.contains("unauthorized")
        || lower.contains("credential")
}

/// Returns `true` when `call_id` matches Antigravity relayed subagent format `<uuid>:<call>`.
pub fn is_relayed_subagent_tool_call_id(call_id: &str) -> bool {
    let Some((prefix, rest)) = call_id.split_once(':') else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    Uuid::parse_str(prefix).is_ok()
}

pub(super) fn parse_acp_turn_error(
    resp: &Value,
    last_assistant_message: &str,
    ssh_auth_hint: bool,
) -> Option<String> {
    let err_val = resp
        .get("error")
        .or_else(|| resp.get("_meta").and_then(|m| m.get("error")));
    if let Some(err) = err_val
        && !err.is_null()
    {
        let raw_msg = if let Some(s) = err.as_str() {
            s.to_owned()
        } else {
            err.get("message")
                .or_else(|| err.get("detail"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| err.to_string())
        };
        if !raw_msg.trim().is_empty() {
            if ssh_auth_hint && is_ssh_session() && is_auth_error_text(&raw_msg) {
                return Some(format!(
                    "{raw_msg} (SSH session detected: sign in locally or forward Antigravity auth)"
                ));
            }
            return Some(raw_msg);
        }
    }
    let stop_reason = resp.get("stopReason").and_then(Value::as_str);
    if stop_reason == Some("error") {
        return Some("Agent turn stopped with error".to_owned());
    }
    if stop_reason == Some("end_turn")
        && !last_assistant_message.is_empty()
        && let Some(parsed) = parse_antigravity_turn_error(last_assistant_message)
    {
        if ssh_auth_hint && is_ssh_session() && is_auth_error_text(&parsed) {
            return Some(format!(
                "{parsed} (SSH session detected: sign in locally or forward Antigravity auth)"
            ));
        }
        return Some(parsed);
    }
    None
}

/// Ports Paseo `plugins/antigravity-provider/server/turn-error.ts` (`parseTurnError`):
/// extracts status code and executor errors placed inside assistant text on `end_turn`.
pub fn parse_antigravity_turn_error(text: &str) -> Option<String> {
    let normalized = text.replace("\r\n", "\n");

    // 1. Trailing warning: `\n⚠️?\s+<line>\n$`
    if let Some(stripped_end) = normalized.strip_suffix('\n')
        && let Some((_, last_line)) = stripped_end.rsplit_once('\n')
        && let Some(candidate) = strip_warning_prefix(last_line)
        && (is_status_error_line(candidate) || is_executor_error_line(candidate))
    {
        return Some(candidate.to_owned());
    }

    // 2. Standalone warning: `^\n?⚠️?\s*<line>\n?$`
    let trimmed_nl = normalized
        .strip_prefix('\n')
        .unwrap_or(&normalized)
        .strip_suffix('\n')
        .unwrap_or(normalized.strip_prefix('\n').unwrap_or(&normalized));
    if !trimmed_nl.contains('\n')
        && let Some(candidate) = strip_warning_prefix_loose(trimmed_nl)
        && is_status_error_line(candidate)
    {
        return Some(candidate.to_owned());
    }

    // 3. Legacy executor error (optional warning icon + arbitrary whitespace)
    let legacy = normalized
        .trim_start_matches(['⚠', '\u{fe0f}', ' ', '\t', '\n'])
        .trim_end_matches('\n');
    if is_executor_error_line(legacy) {
        return Some(legacy.to_owned());
    }

    None
}

pub(super) fn strip_warning_prefix(line: &str) -> Option<&str> {
    let after_icon = line.strip_prefix('⚠')?.trim_start_matches('\u{fe0f}');
    let rest = after_icon.trim_start_matches([' ', '\t']);
    (rest.len() < after_icon.len() && !rest.is_empty()).then_some(rest)
}

pub(super) fn strip_warning_prefix_loose(line: &str) -> Option<&str> {
    let after_icon = line.strip_prefix('⚠')?.trim_start_matches('\u{fe0f}');
    let rest = after_icon.trim_start_matches([' ', '\t']);
    (!rest.is_empty()).then_some(rest)
}

pub(super) fn is_status_error_line(line: &str) -> bool {
    let Some((code_part, rest)) = line.split_once(" (code ") else {
        return false;
    };
    let mut chars = code_part.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_uppercase()
        || !chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    {
        return false;
    }
    let Some((digits, msg)) = rest.split_once("): ") else {
        return false;
    };
    digits.len() == 3 && digits.chars().all(|c| c.is_ascii_digit()) && !msg.is_empty()
}

pub(super) fn is_executor_error_line(line: &str) -> bool {
    (line.starts_with("agent executor error: ")
        || line.starts_with("failed to construct executor: "))
        && !line.contains('\n')
}

pub(super) fn should_defer_turn_for_tool(tool_name: &str, input: &Value) -> bool {
    let Some(obj) = input.as_object() else {
        return true;
    };
    if obj.get("IsDaemon").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    let recurring_schedule = tool_name == "schedule"
        && obj
            .get("CronExpression")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
    !recurring_schedule
}

pub(super) fn split_antigravity_legacy_model_effort(
    model: &str,
    known_model_ids: &[String],
) -> (String, Option<String>) {
    if known_model_ids.iter().any(|id| id == model) {
        return (model.to_owned(), None);
    }
    for suffix in ["xhigh", "high", "medium", "low", "minimal"] {
        let needle = format!("-{suffix}");
        if let Some(base) = model.strip_suffix(&needle)
            && known_model_ids.iter().any(|id| id == base)
        {
            return (base.to_owned(), Some(suffix.to_owned()));
        }
    }
    (model.to_owned(), None)
}

pub(super) async fn check_cached_binary_min_version(
    path: &std::path::Path,
    min_ver: (u64, u64, u64),
) -> bool {
    type VersionCache = Mutex<HashMap<(String, u64, i64), bool>>;
    static CACHE: OnceLock<VersionCache> = OnceLock::new();
    let fp = stat_binary_fingerprint(path);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(ref f) = fp
        && let Some(&cached) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&(
            f.path.clone(),
            f.size,
            f.mtime_ms,
        ))
    {
        return cached;
    }

    let mut cmd = Command::new(path);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let ok = match cmd.spawn() {
        Ok(child) => {
            let mut job = child
                .id()
                .and_then(crate::managed_processes::HelperJobObject::attach);
            let res = tokio::time::timeout(Duration::from_secs(2), child.wait_with_output()).await;
            if res.is_err()
                && let Some(j) = job.take()
            {
                j.terminate_and_close();
            }
            match res {
                Ok(Ok(out)) => {
                    let text = format!(
                        "{}\n{}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                    text.split_whitespace()
                        .find_map(parse_simple_semver)
                        .is_none_or(|parsed| parsed >= min_ver)
                }
                _ => true,
            }
        }
        Err(_) => true,
    };

    if let Some(f) = fp {
        cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((f.path, f.size, f.mtime_ms), ok);
    }
    ok
}
