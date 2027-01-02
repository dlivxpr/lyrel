//! Domain-organized CLI subcommand handlers.

pub mod access_auth;
pub mod agent;
pub mod daemon;
pub mod host_hub;
pub mod open_dir;
pub mod plugin;
pub mod plugin_scaffold;
pub mod provider_usage;
pub mod schedule_heartbeat;
pub mod speech;
pub mod terminal_script;
pub mod workspace_project;

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::exit_code::CliError;
use crate::output::{OutputContext, OutputFormat};

pub(crate) fn normalize_verbatim_cwd(path: &str) -> String {
    #[cfg(windows)]
    {
        if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = path.strip_prefix(r"\\?\") {
            return rest.to_owned();
        }
    }
    path.to_owned()
}

pub(crate) fn resolve_cwd_string(explicit: Option<&str>) -> Result<String, CliError> {
    match explicit {
        Some(raw) => {
            if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
                return Err(CliError::usage(
                    "INVALID_DIRECTORY",
                    "directory path must not contain control characters",
                ));
            }
            let p = Path::new(raw);
            if p.exists() {
                std::fs::canonicalize(p)
                    .map(|c| normalize_verbatim_cwd(&c.to_string_lossy()))
                    .map_err(|err| CliError::usage("INVALID_DIRECTORY", err.to_string()))
            } else {
                Ok(normalize_verbatim_cwd(raw))
            }
        }
        None => std::env::current_dir()
            .map(|c| normalize_verbatim_cwd(&c.to_string_lossy()))
            .map_err(|err| CliError::runtime("CWD_ERROR", err.to_string())),
    }
}

pub(crate) fn parse_labels(raw: &[String]) -> Result<BTreeMap<String, String>, CliError> {
    let mut map = BTreeMap::new();
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            return Err(CliError::usage("INVALID_ARGS", "label must not be empty"));
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim().is_empty() {
                return Err(CliError::usage(
                    "INVALID_ARGS",
                    format!("invalid label '{item}': key must not be empty"),
                ));
            }
            map.insert(k.trim().to_owned(), v.trim().to_owned());
        } else {
            map.insert(trimmed.to_owned(), "true".to_owned());
        }
    }
    Ok(map)
}

pub(crate) fn parse_kv_meta(items: &[String]) -> Result<BTreeMap<String, String>, CliError> {
    let mut map = BTreeMap::new();
    for item in items {
        let Some((k, v)) = item.split_once('=') else {
            return Err(CliError::usage(
                "INVALID_ARGS",
                format!("invalid --meta entry '{item}': expected key=value"),
            ));
        };
        if k.trim().is_empty() {
            return Err(CliError::usage(
                "INVALID_ARGS",
                format!("invalid --meta entry '{item}': key must not be empty"),
            ));
        }
        map.insert(k.to_owned(), v.to_owned());
    }
    Ok(map)
}

pub(crate) fn read_secret_line(
    force_stdin: bool,
    prompt: &str,
    out: &OutputContext,
) -> Result<String, CliError> {
    if !force_stdin && out.is_interactive() {
        let mut stderr = io::stderr().lock();
        let _ = write!(stderr, "{prompt}");
        let _ = stderr.flush();
    }
    let mut line = String::new();
    let n = io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|err| CliError::runtime("STDIN_READ_ERROR", err.to_string()))?;
    if n == 0 {
        return Err(CliError::usage(
            "INVALID_ARGS",
            "input value is required on stdin",
        ));
    }
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return Err(CliError::usage(
            "INVALID_ARGS",
            "input value must not be empty",
        ));
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn insert_opt_str(map: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(v) = value {
        map.insert(key.to_owned(), Value::String(v.to_owned()));
    }
}

pub(crate) fn insert_opt_u64(map: &mut Map<String, Value>, key: &str, value: Option<u64>) {
    if let Some(v) = value {
        map.insert(key.to_owned(), json!(v));
    }
}

pub(crate) fn emit_payload<F>(out: &OutputContext, payload: &Value, human_fmt: F)
where
    F: FnOnce(&Value) -> String,
{
    if out.quiet {
        let ids = extract_quiet_ids(payload);
        out.print_quiet(&ids);
        return;
    }
    match out.format {
        OutputFormat::Json => out.print_json(payload),
        OutputFormat::Yaml => out.print_yaml(payload),
        OutputFormat::Table => out.print_text(&human_fmt(payload)),
    }
}

fn extract_quiet_ids(payload: &Value) -> Vec<String> {
    for list_key in [
        "schedules",
        "providers",
        "models",
        "reports",
        "hosts",
        "accounts",
        "invitations",
        "sources",
        "requests",
        "plugins",
        "logs",
        "entries",
    ] {
        if let Some(arr) = payload.get(list_key).and_then(Value::as_array) {
            return arr
                .iter()
                .filter_map(|item| {
                    item.get("id")
                        .or_else(|| item.get("provider"))
                        .or_else(|| item.get("registrationId"))
                        .or_else(|| item.get("serverId"))
                        .or_else(|| item.get("accountId"))
                        .or_else(|| item.get("invitationId"))
                        .or_else(|| item.get("requestId"))
                        .or_else(|| item.get("pluginId"))
                        .or_else(|| item.get("runId"))
                        .and_then(Value::as_str)
                        .or_else(|| item.as_str())
                        .map(ToOwned::to_owned)
                })
                .collect();
        }
    }
    for single_key in ["schedule", "report", "host", "plugin"] {
        if let Some(id) = payload
            .get(single_key)
            .and_then(|v| {
                v.get("id")
                    .or_else(|| v.get("registrationId"))
                    .or_else(|| v.get("serverId"))
            })
            .and_then(Value::as_str)
        {
            return vec![id.to_owned()];
        }
    }
    for scalar_key in [
        "id",
        "scheduleId",
        "pluginId",
        "requestId",
        "registrationId",
    ] {
        if let Some(id) = payload.get(scalar_key).and_then(Value::as_str) {
            return vec![id.to_owned()];
        }
    }
    Vec::new()
}
