//! Opt-in terminal shell integration, idempotent marker-based agent hook installation
//! (bash, zsh, fish, PowerShell, Claude Code, Codex POSIX + `commandWindows`, OpenCode),
//! environment variable injection (`LYREL_*` + compatibility `PASEO_*`), and standalone
//! fail-open hook CLI entrypoint (`run_fail_open_hook`, always exits `0`).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::atomic_fs::{AtomicFsError, read_file_with_retry, write_file_atomic, write_json_atomic};

/// Beginning marker for shell integration blocks.
pub const SHELL_MARKER_BEGIN: &str = "# >>> lyrel terminal integration >>>";
/// Ending marker for shell integration blocks.
pub const SHELL_MARKER_END: &str = "# <<< lyrel terminal integration <<<";
/// Stable marker tag embedded inside JSON hook entries installed by Lyrel.
pub const JSON_HOOK_MARKER: &str = "__lyrelManagedHook";

const HOOK_POST_TIMEOUT: Duration = Duration::from_millis(500);

/// Supported shells for marker-based terminal integration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellIntegrationKind {
    Bash,
    Zsh,
    Fish,
    PowerShell,
}

/// Supported coding agents for marker-based hook configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentHookTarget {
    Claude,
    Codex,
    OpenCode,
}

/// Builds the environment variables injected into a managed terminal when
/// `daemon.enableTerminalAgentHooks` is explicitly enabled (`true`).
///
/// Injects both canonical `LYREL_*` and compatibility passthrough `PASEO_*` variables.
pub fn build_terminal_hook_env(
    terminal_id: &str,
    activity_token: &str,
    activity_url: &str,
    hook_cli: &str,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("LYREL_TERMINAL_ID".to_owned(), terminal_id.to_owned());
    env.insert("LYREL_ACTIVITY_TOKEN".to_owned(), activity_token.to_owned());
    env.insert(
        "LYREL_TERMINAL_ACTIVITY_URL".to_owned(),
        activity_url.to_owned(),
    );
    if !hook_cli.is_empty() {
        env.insert("LYREL_HOOK_CLI".to_owned(), hook_cli.to_owned());
    }
    // Compatibility passthrough for existing scripts expecting Paseo env names.
    env.insert("PASEO_TERMINAL_ID".to_owned(), terminal_id.to_owned());
    env.insert("PASEO_ACTIVITY_TOKEN".to_owned(), activity_token.to_owned());
    env.insert(
        "PASEO_TERMINAL_ACTIVITY_URL".to_owned(),
        activity_url.to_owned(),
    );
    if !hook_cli.is_empty() {
        env.insert("PASEO_HOOK_CLI".to_owned(), hook_cli.to_owned());
    }
    env
}

/// Returns the fail-open shell integration snippet for the specified shell.
pub fn render_shell_integration_block(shell: ShellIntegrationKind) -> String {
    let body = match shell {
        ShellIntegrationKind::Bash => {
            r#"__lyrel_report_activity() {
  local cli="${LYREL_HOOK_CLI:-${PASEO_HOOK_CLI:-}}"
  [ -n "$cli" ] && [ -n "${LYREL_TERMINAL_ID:-${PASEO_TERMINAL_ID:-}}" ] || return 0
  "$cli" --hook --event "$1" >/dev/null 2>&1 || true
}"#
        }
        ShellIntegrationKind::Zsh => {
            r#"__lyrel_report_activity() {
  local cli="${LYREL_HOOK_CLI:-${PASEO_HOOK_CLI:-}}"
  [[ -n "$cli" && -n "${LYREL_TERMINAL_ID:-${PASEO_TERMINAL_ID:-}}" ]] || return 0
  "$cli" --hook --event "$1" >/dev/null 2>&1 || true
}"#
        }
        ShellIntegrationKind::Fish => {
            r#"function __lyrel_report_activity
  set -l cli "$LYREL_HOOK_CLI"
  if test -z "$cli"
    set cli "$PASEO_HOOK_CLI"
  end
  if test -z "$cli"
    return 0
  end
  "$cli" --hook --event $argv[1] >/dev/null 2>&1; or true
end"#
        }
        ShellIntegrationKind::PowerShell => {
            r#"function Invoke-LyrelReportActivity {
  param([string]$EventName)
  $cli = if ($env:LYREL_HOOK_CLI) { $env:LYREL_HOOK_CLI } else { $env:PASEO_HOOK_CLI }
  $tid = if ($env:LYREL_TERMINAL_ID) { $env:LYREL_TERMINAL_ID } else { $env:PASEO_TERMINAL_ID }
  if (-not $cli -or -not $tid) { return }
  try { & $cli --hook --event $EventName *> $null } catch { }
}"#
        }
    };
    format!("{SHELL_MARKER_BEGIN}\n{body}\n{SHELL_MARKER_END}")
}

/// Idempotently installs (or replaces in place) the marker-delimited shell integration block.
pub fn install_shell_integration(
    target_path: &Path,
    shell: ShellIntegrationKind,
) -> Result<(), AtomicFsError> {
    let existing = match read_file_with_retry(target_path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(AtomicFsError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };
    let block = render_shell_integration_block(shell);
    let updated = upsert_marked_block(&existing, &block);
    write_file_atomic(target_path, updated.as_bytes())
}

/// Removes the marker-delimited shell integration block while preserving surrounding user content.
pub fn uninstall_shell_integration(target_path: &Path) -> Result<bool, AtomicFsError> {
    let existing = match read_file_with_retry(target_path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(AtomicFsError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(false);
        }
        Err(err) => return Err(err),
    };
    let (updated, removed) = remove_marked_block(&existing);
    if removed {
        write_file_atomic(target_path, updated.as_bytes())?;
    }
    Ok(removed)
}

fn upsert_marked_block(content: &str, block: &str) -> String {
    if let (Some(start), Some(end_start)) = (
        content.find(SHELL_MARKER_BEGIN),
        content.find(SHELL_MARKER_END),
    ) && end_start >= start
    {
        let end = end_start + SHELL_MARKER_END.len();
        let mut out = String::with_capacity(content.len() + block.len());
        out.push_str(&content[..start]);
        out.push_str(block);
        out.push_str(&content[end..]);
        return out;
    }
    if content.is_empty() {
        format!("{block}\n")
    } else if content.ends_with('\n') {
        format!("{content}\n{block}\n")
    } else {
        format!("{content}\n\n{block}\n")
    }
}

fn remove_marked_block(content: &str) -> (String, bool) {
    let (Some(start), Some(end_start)) = (
        content.find(SHELL_MARKER_BEGIN),
        content.find(SHELL_MARKER_END),
    ) else {
        return (content.to_owned(), false);
    };
    if end_start < start {
        return (content.to_owned(), false);
    }
    let mut end = end_start + SHELL_MARKER_END.len();
    if content[end..].starts_with("\r\n") {
        end += 2;
    } else if content[end..].starts_with('\n') {
        end += 1;
    }
    let mut out = String::with_capacity(content.len());
    out.push_str(&content[..start]);
    out.push_str(&content[end..]);
    (out, true)
}

/// Idempotently installs marker-tagged JSON agent hooks for Claude Code, Codex (POSIX + `commandWindows`),
/// or OpenCode, preserving all unrelated user settings.
pub fn install_agent_hooks(
    config_path: &Path,
    target: AgentHookTarget,
    hook_cli: &str,
) -> Result<(), AtomicFsError> {
    let mut root: Value = match read_file_with_retry(config_path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({})),
        Err(AtomicFsError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(err) => return Err(err),
    };
    if !root.is_object() {
        root = json!({});
    }
    let obj = root.as_object_mut().expect("ensured JSON object");

    match target {
        AgentHookTarget::Claude => {
            let hooks = obj
                .entry("hooks")
                .or_insert_with(|| json!({}))
                .as_object_mut();
            if let Some(hooks_obj) = hooks {
                for (hook_name, event_name) in [
                    ("UserPromptSubmit", "working"),
                    ("Notification", "needs-input"),
                    ("Stop", "idle"),
                ] {
                    let entry = json!({
                        JSON_HOOK_MARKER: true,
                        "hooks": [{
                            "type": "command",
                            "command": format!("\"{hook_cli}\" --hook --agent claude --event {event_name}")
                        }]
                    });
                    upsert_marked_json_entry(hooks_obj, hook_name, entry);
                }
            }
        }
        AgentHookTarget::Codex => {
            let hooks = obj
                .entry("hooks")
                .or_insert_with(|| json!({}))
                .as_object_mut();
            if let Some(hooks_obj) = hooks {
                for (hook_name, event_name) in [
                    ("UserPromptSubmit", "working"),
                    ("Notification", "needs-input"),
                    ("Stop", "idle"),
                ] {
                    let posix_cmd =
                        format!("\"{hook_cli}\" --hook --agent codex --event {event_name} || true");
                    let win_cmd =
                        format!("\"{hook_cli}\" --hook --agent codex --event {event_name}");
                    let entry = json!({
                        JSON_HOOK_MARKER: true,
                        "command": posix_cmd,
                        "commandWindows": win_cmd
                    });
                    upsert_marked_json_entry(hooks_obj, hook_name, entry);
                }
            }
        }
        AgentHookTarget::OpenCode => {
            let hooks = obj
                .entry("hooks")
                .or_insert_with(|| json!({}))
                .as_object_mut();
            if let Some(hooks_obj) = hooks {
                for (hook_name, event_name) in [
                    ("session.busy", "working"),
                    ("permission.asked", "needs-input"),
                    ("session.idle", "idle"),
                ] {
                    let entry = json!({
                        JSON_HOOK_MARKER: true,
                        "command": format!("\"{hook_cli}\" --hook --agent opencode --event {event_name}")
                    });
                    upsert_marked_json_entry(hooks_obj, hook_name, entry);
                }
            }
        }
    }

    write_json_atomic(config_path, &root)
}

/// Removes only Lyrel marker-tagged entries from an agent hooks JSON config file.
pub fn uninstall_agent_hooks(config_path: &Path) -> Result<bool, AtomicFsError> {
    let mut root: Value = match read_file_with_retry(config_path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(_) => return Ok(false),
        },
        Err(AtomicFsError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(false);
        }
        Err(err) => return Err(err),
    };
    let mut removed_any = false;
    if let Some(hooks_obj) = root.get_mut("hooks").and_then(Value::as_object_mut) {
        let keys: Vec<String> = hooks_obj.keys().cloned().collect();
        for key in keys {
            if let Some(arr) = hooks_obj.get_mut(&key).and_then(Value::as_array_mut) {
                let before = arr.len();
                arr.retain(|item| {
                    item.get(JSON_HOOK_MARKER).and_then(Value::as_bool) != Some(true)
                });
                if arr.len() != before {
                    removed_any = true;
                }
                if arr.is_empty() {
                    hooks_obj.remove(&key);
                }
            }
        }
    }
    if removed_any {
        write_json_atomic(config_path, &root)?;
    }
    Ok(removed_any)
}

fn upsert_marked_json_entry(
    hooks_obj: &mut serde_json::Map<String, Value>,
    hook_name: &str,
    entry: Value,
) {
    let arr = hooks_obj
        .entry(hook_name.to_owned())
        .or_insert_with(|| json!([]));
    if !arr.is_array() {
        *arr = json!([]);
    }
    let list = arr.as_array_mut().expect("ensured array");
    list.retain(|item| item.get(JSON_HOOK_MARKER).and_then(Value::as_bool) != Some(true));
    list.push(entry);
}

/// Parses an agent hook payload (or explicit `--event`) into a canonical terminal activity event:
/// `"working"`, `"idle"`, or `"needs-input"`.
pub fn parse_hook_event(explicit_event: Option<&str>, stdin_json: &str) -> Option<&'static str> {
    if let Some(raw) = explicit_event
        && let Some(mapped) = map_event_name(raw)
    {
        return Some(mapped);
    }
    let trimmed = stdin_json.trim();
    if trimmed.is_empty() {
        return None;
    }
    let value: Value = serde_json::from_str(trimmed).ok()?;
    for field in [
        "event",
        "hook_event_name",
        "hookEventName",
        "type",
        "state",
        "notification_type",
        "notificationType",
    ] {
        if let Some(raw) = value.get(field).and_then(Value::as_str)
            && let Some(mapped) = map_event_name(raw)
        {
            return Some(mapped);
        }
    }
    None
}

fn map_event_name(raw: &str) -> Option<&'static str> {
    let normalized = raw.trim().to_ascii_lowercase().replace('_', "-");
    match normalized.as_str() {
        "working" | "busy" | "running" | "start" | "userpromptsubmit" | "user-prompt-submit"
        | "pretooluse" | "pre-tool-use" | "session.busy" | "turn.started" => Some("working"),
        "idle" | "done" | "finished" | "stop" | "subagentstop" | "session.idle"
        | "turn.completed" => Some("idle"),
        "needs-input" | "permission" | "permission-prompt" | "permission.asked"
        | "notification" | "question" | "attention" | "idle-prompt" => Some("needs-input"),
        _ => None,
    }
}

/// Standalone fail-open hook entrypoint (ready to merge into Slice 9 `lyrel hooks`).
///
/// Missing env vars, malformed JSON, invalid URLs, or unreachable daemons ALWAYS return `0`
/// silently without panicking or blocking the user's shell.
pub fn run_fail_open_hook(
    args: &[String],
    stdin_payload: &str,
    env: &BTreeMap<String, String>,
) -> i32 {
    let _ = std::panic::catch_unwind(|| {
        let explicit_event = flag_value(args, "--event");
        let Some(event) = parse_hook_event(explicit_event.as_deref(), stdin_payload) else {
            return;
        };
        let terminal_id = env
            .get("LYREL_TERMINAL_ID")
            .or_else(|| env.get("PASEO_TERMINAL_ID"))
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty());
        let token = env
            .get("LYREL_ACTIVITY_TOKEN")
            .or_else(|| env.get("PASEO_ACTIVITY_TOKEN"))
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty());
        let activity_url = env
            .get("LYREL_TERMINAL_ACTIVITY_URL")
            .or_else(|| env.get("PASEO_TERMINAL_ACTIVITY_URL"))
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty());

        let (Some(terminal_id), Some(token), Some(activity_url)) =
            (terminal_id, token, activity_url)
        else {
            return;
        };

        let _ = post_terminal_activity_best_effort(activity_url, terminal_id, token, event);
    });
    0
}

/// CLI wrapper reading stdin (non-empty JSON when piped) and process env, ALWAYS returning `0`.
pub fn run_fail_open_hook_cli(args: &[String]) -> i32 {
    let _ = std::panic::catch_unwind(|| {
        let has_explicit_event = flag_value(args, "--event").is_some();
        let mut stdin_buf = String::new();
        // Never block reading stdin when `--event` is already specified or stdin is a TTY.
        if !has_explicit_event && !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
            let _ = std::io::stdin()
                .take(64 * 1024)
                .read_to_string(&mut stdin_buf);
        }
        let env: BTreeMap<String, String> = std::env::vars().collect();
        let _ = run_fail_open_hook(args, &stdin_buf, &env);
    });
    0
}

fn post_terminal_activity_best_effort(
    raw_url: &str,
    terminal_id: &str,
    token: &str,
    event: &str,
) -> Result<(), ()> {
    let parsed = url::Url::parse(raw_url).map_err(|_| ())?;
    if parsed.scheme() != "http" {
        return Err(());
    }
    let host = parsed.host_str().ok_or(())?;
    let port = parsed.port_or_known_default().unwrap_or(80);
    let path = if parsed.path().is_empty() {
        "/api/terminal-activity"
    } else {
        parsed.path()
    };
    let host_header = if parsed.port().is_some() {
        format!("{host}:{port}")
    } else {
        host.to_owned()
    };
    let body = serde_json::to_vec(&json!({
        "terminalId": terminal_id,
        "event": event,
        "token": token,
    }))
    .map_err(|_| ())?;

    let addr = (host, port)
        .to_socket_addrs()
        .map_err(|_| ())?
        .next()
        .ok_or(())?;
    let mut stream = TcpStream::connect_timeout(&addr, HOOK_POST_TIMEOUT).map_err(|_| ())?;
    let _ = stream.set_write_timeout(Some(HOOK_POST_TIMEOUT));
    let _ = stream.set_read_timeout(Some(HOOK_POST_TIMEOUT));

    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {host_header}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(req.as_bytes()).map_err(|_| ())?;
    stream.write_all(&body).map_err(|_| ())?;
    let _ = stream.flush();
    let mut discard = [0u8; 256];
    let _ = stream.read(&mut discard);
    Ok(())
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}
