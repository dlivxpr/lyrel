use std::env;
use std::fs::OpenOptions;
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

fn emit(line: &str) {
    let mut out = io::stdout();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn extract_id(s: &str) -> String {
    let needle = "\"id\"";
    let Some(idx) = s.find(needle) else {
        return "null".to_owned();
    };
    let after = s[idx + needle.len()..].trim_start();
    let Some(after) = after.strip_prefix(':') else {
        return "null".to_owned();
    };
    let after = after.trim_start();
    if let Some(rest) = after.strip_prefix('"')
        && let Some(end) = rest.find('"')
    {
        return format!("\"{}\"", &rest[..end]);
    }
    let num: String = after
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    if num.is_empty() {
        "null".to_owned()
    } else {
        num
    }
}

pub fn run() {
    let args: Vec<String> = env::args().skip(1).collect();
    let log_path = env::var("FAKE_CODEX_LOG").ok();
    let mode = env::var("FAKE_CODEX_MODE").unwrap_or_else(|_| "normal".to_owned());
    let codex_home = env::var("CODEX_HOME").unwrap_or_else(|_| "<UNSET>".to_owned());
    append_log(
        &log_path,
        &format!("START codexHome={codex_home} pid={}", std::process::id()),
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
        let id = extract_id(trimmed);

        if trimmed.contains("\"method\":\"initialize\"") {
            emit(&format!(
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"userAgent":"fake-codex/0.156.0"}}}}"#
            ));
        } else if trimmed.contains("\"method\":\"model/list\"") {
            emit(&format!(
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"data":[{{"id":"gpt-5.1-codex","displayName":"GPT-5.1 Codex","isDefault":true,"supportedReasoningEfforts":[{{"reasoningEffort":"medium","isDefault":true}}]}}]}}}}"#
            ));
        } else if trimmed.contains("\"method\":\"thread/start\"") {
            emit(&format!(
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"thread":{{"id":"thr-1"}}}}}}"#
            ));
        } else if trimmed.contains("\"method\":\"thread/resume\"") {
            emit(&format!(
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"thread":{{"id":"thr-resumed"}}}}}}"#
            ));
        } else if trimmed.contains("\"method\":\"thread/fork\"") {
            emit(&format!(
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"thread":{{"id":"thr-forked-2"}}}}}}"#
            ));
        } else if trimmed.contains("\"method\":\"thread/updateConfig\"") {
            emit(&format!(
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"ok":true}}}}"#
            ));
        } else if trimmed.contains("\"method\":\"big/response\"") {
            let big = "X".repeat(4096);
            emit(&format!(
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"big":"{big}"}}}}"#
            ));
        } else if trimmed.contains("\"method\":\"small/ping\"") {
            emit(&format!(
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"pong":true}}}}"#
            ));
        } else if trimmed.contains("\"method\":\"turn/steer\"") {
            emit(&format!(
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"accepted":true}}}}"#
            ));
        } else if trimmed.contains("\"method\":\"turn/interrupt\"") {
            emit(&format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{}}}}"#));
            emit(
                r#"{"jsonrpc":"2.0","method":"turn/completed","params":{"turn":{"id":"turn-comp","status":"interrupted"}}}"#,
            );
        } else if trimmed.contains("\"method\":\"turn/start\"") {
            if mode == "compaction-hold" {
                emit(&format!(
                    r#"{{"jsonrpc":"2.0","id":{id},"result":{{"turn":{{"id":"turn-comp"}}}}}}"#
                ));
                emit(
                    r#"{"jsonrpc":"2.0","method":"turn/started","params":{"turn":{"id":"turn-comp"}}}"#,
                );
                emit(
                    r#"{"jsonrpc":"2.0","method":"item/started","params":{"item":{"id":"cmp-1","type":"contextCompaction"}}}"#,
                );
            } else {
                emit(&format!(
                    r#"{{"jsonrpc":"2.0","id":{id},"result":{{"turn":{{"id":"turn-1"}}}}}}"#
                ));
                emit(
                    r#"{"jsonrpc":"2.0","method":"turn/started","params":{"turn":{"id":"turn-1"}}}"#,
                );
                emit(
                    r#"{"jsonrpc":"2.0","method":"item/reasoning/summaryTextDelta","params":{"delta":"thinking"}}"#,
                );
                emit(
                    r#"{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"delta":"hello"}}"#,
                );
                emit(
                    r#"{"jsonrpc":"2.0","id":"srv-perm-1","method":"item/commandExecution/requestApproval","params":{"command":"echo hi"}}"#,
                );
                emit(
                    r#"{"jsonrpc":"2.0","method":"item/completed","params":{"item":{"id":"msg-1","type":"agentMessage","text":"hello world"}}}"#,
                );
                emit(
                    r#"{"jsonrpc":"2.0","method":"thread/tokenUsage/updated","params":{"tokenUsage":{"last":{"inputTokens":42,"outputTokens":17}}}}"#,
                );
                emit(
                    r#"{"jsonrpc":"2.0","method":"turn/completed","params":{"turn":{"id":"turn-1","status":"completed"}}}"#,
                );
            }
        }
    }

    if mode == "ignore-eof" {
        thread::sleep(Duration::from_secs(30));
    }
}
