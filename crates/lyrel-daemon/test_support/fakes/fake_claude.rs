use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Write};
use std::thread;
use std::time::Duration;

fn append_log(log_path: &Option<String>, line: &str) {
    if let Some(p) = log_path
        && let Ok(mut f) = OpenOptions::new().create(true).append(true).open(p)
    {
        let _ = writeln!(f, "{line}");
    }
}

fn emit(val: &str) {
    let mut out = io::stdout();
    let _ = writeln!(out, "{val}");
    let _ = out.flush();
}

pub fn run() {
    let args: Vec<String> = env::args().skip(1).collect();
    let log_path = env::var("FAKE_CLAUDE_LOG").ok();
    let version = env::var("FAKE_CLAUDE_VERSION").unwrap_or_else(|_| "1.0.80".to_owned());
    let mode = env::var("FAKE_CLAUDE_MODE").unwrap_or_else(|_| "interactive".to_owned());

    if args.iter().any(|a| a == "--version") {
        println!("{version} (Claude Code)");
        return;
    }

    let cwd = env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let entrypoint = env::var("CLAUDE_CODE_ENTRYPOINT").unwrap_or_else(|_| "<UNSET>".to_owned());
    let sdk_ver = env::var("CLAUDE_AGENT_SDK_VERSION").unwrap_or_else(|_| "<UNSET>".to_owned());
    let config_dir = env::var("CLAUDE_CONFIG_DIR").unwrap_or_else(|_| "<UNSET>".to_owned());
    let wrap_marker = env::var("FAKE_WRAP_MARKER").unwrap_or_else(|_| "<UNSET>".to_owned());
    append_log(
        &log_path,
        &format!(
            "START cwd={cwd} entrypoint={entrypoint} sdk={sdk_ver} configDir={config_dir} wrap={wrap_marker} pid={}",
            std::process::id()
        ),
    );
    for a in &args {
        append_log(&log_path, &format!("ARG:{a}"));
    }

    let stdin = io::stdin();
    for line_res in stdin.lock().lines() {
        let Ok(line) = line_res else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        append_log(&log_path, &format!("IN:{trimmed}"));

        if trimmed.contains("\"subtype\":\"initialize\"")
            || trimmed.contains("\"subtype\": \"initialize\"")
        {
            let req_id = extract_str(trimmed, "request_id").unwrap_or_else(|| "init".to_owned());
            emit(&format!(
                r#"{{"type":"control_response","response":{{"subtype":"success","request_id":"{req_id}","response":{{"models":[{{"value":"claude-sonnet-4","displayName":"Claude Sonnet 4","isDefault":true}},{{"value":"claude-opus-4","displayName":"Claude Opus 4"}}],"commands":[{{"name":"compact","description":"Compact context"}}]}}}}}}"#
            ));
            if mode == "discovery-hang" {
                if let Ok(pid_file) = env::var("FAKE_CLAUDE_PID_FILE") {
                    let _ = fs::write(pid_file, std::process::id().to_string());
                }
                // Wait for stdin EOF cleanly, then intentionally sleep past short exit_wait
                // to prove the adapter NEVER sends SIGKILL.
                break;
            }
        } else if trimmed.contains("\"subtype\":\"apply_options\"")
            || trimmed.contains("\"subtype\":\"set_model\"")
            || trimmed.contains("\"subtype\":\"set_permission_mode\"")
            || trimmed.contains("\"subtype\":\"set_thinking\"")
        {
            let req_id = extract_str(trimmed, "request_id").unwrap_or_default();
            emit(&format!(
                r#"{{"type":"control_response","response":{{"subtype":"success","request_id":"{req_id}","response":{{}}}}}}"#
            ));
        } else if trimmed.contains("\"subtype\":\"interrupt\"") {
            let req_id = extract_str(trimmed, "request_id").unwrap_or_default();
            append_log(&log_path, "INTERRUPT_RECEIVED");
            emit(&format!(
                r#"{{"type":"control_response","response":{{"subtype":"success","request_id":"{req_id}","response":{{}}}}}}"#
            ));
            emit(
                r#"{"type":"result","subtype":"interrupted","session_id":"sess-claude-1","is_error":false}"#,
            );
        } else if trimmed.contains("\"type\":\"control_response\"") {
            append_log(&log_path, &format!("PERM_REPLY:{trimmed}"));
            if mode == "ask-and-finish" && trimmed.contains("perm-q") {
                emit(
                    r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Answered!"}],"usage":{"input_tokens":50,"output_tokens":10}}}"#,
                );
                emit(
                    r#"{"type":"result","subtype":"success","session_id":"sess-claude-1","is_error":false}"#,
                );
            }
        } else if trimmed.contains("\"type\":\"user\"")
            && !trimmed.contains("\"steer\":true")
            && !trimmed.contains("\"steer\": true")
        {
            if mode == "bg-lifecycle" {
                emit(
                    r#"{"type":"system","subtype":"init","session_id":"sess-claude-bg","turn_id":"t-1"}"#,
                );
                emit(
                    r#"{"type":"system","subtype":"command_lifecycle","task_id":"bg-1","state":"started","summary":"bg started"}"#,
                );
                emit(
                    r#"{"type":"user","command_lifecycle":{"taskId":"bg-1","state":"wakeup"},"message":{"content":"Background worker finished"}}"#,
                );
                emit(
                    r#"{"type":"result","subtype":"success","session_id":"sess-claude-bg","is_error":false}"#,
                );
            } else if mode == "hold-turn" {
                emit(
                    r#"{"type":"system","subtype":"init","session_id":"sess-claude-hold","turn_id":"t-hold"}"#,
                );
            } else {
                emit(
                    r#"{"type":"system","subtype":"init","session_id":"sess-claude-1","turn_id":"t-1"}"#,
                );
                emit(r#"{"type":"ai-title","aiTitle":"Auto Title Test"}"#);
                emit(
                    r#"{"type":"stream_event","event":{"delta":{"type":"thinking_delta","thinking":"plan..."}}}"#,
                );
                emit(
                    r#"{"type":"stream_event","event":{"delta":{"type":"text_delta","text":"Hi "}}}"#,
                );
                emit(
                    r#"{"type":"control_request","request_id":"perm-1","request":{"subtype":"can_use_tool","tool_name":"Bash","description":"Run ls","input":{"command":"ls"}}}"#,
                );
                emit(
                    r#"{"type":"control_request","request_id":"perm-q","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"id":"q1","question":"Pick one","options":[{"label":"A"},{"label":"B"}]}]}}}"#,
                );
                emit(
                    r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu-1","name":"Bash","input":{"command":"ls"}}],"usage":{"input_tokens":10,"output_tokens":5}}}"#,
                );
                emit(
                    r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tu-1","content":"ok","is_error":false}]}}"#,
                );
                emit(
                    r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Done."}],"usage":{"input_tokens":20,"output_tokens":8}}}"#,
                );
                emit(
                    r#"{"type":"result","subtype":"success","session_id":"sess-claude-1","is_error":false,"usage":{"input_tokens":30,"output_tokens":13}}"#,
                );
            }
        }
    }

    append_log(&log_path, "STDIN_EOF");
    if mode == "discovery-hang" {
        thread::sleep(Duration::from_secs(15));
    }
}

fn extract_str(s: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let idx = s.find(&needle)?;
    let rest = s[idx + needle.len()..]
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}
