use std::env;
use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};

fn log_event(path: &str, line: &str) {
    if path.is_empty() {
        return;
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

fn send(line: &str) {
    let mut out = io::stdout();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn read_json_str(line: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\"");
    let idx = line.find(&pat)?;
    let rest = line[idx + pat.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

fn read_json_id(line: &str) -> Option<String> {
    let idx = line.find("\"id\"")?;
    let rest = line[idx + 4..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit() && c != '-')
        .unwrap_or(rest.len());
    let tok = &rest[..end];
    if tok.is_empty() {
        None
    } else {
        Some(tok.to_owned())
    }
}

pub fn run() {
    let args: Vec<String> = env::args().skip(1).collect();
    let log_path = env::var("FAKE_MUSE_LOG").unwrap_or_default();
    let schema = env::var("FAKE_MUSE_SCHEMA")
        .unwrap_or_else(|_| "msp-v1-sha256:0000000000000000".to_owned());
    log_event(&log_path, &format!("ARGS:{}", args.join(" ")));

    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let mut stage = 0u32;
    let mut pending_prompt_id: Option<String> = None;

    while let Some(Ok(line)) = lines.next() {
        let method = read_json_str(&line, "method");
        let id = read_json_id(&line);
        if let Some(ref cid) = read_json_str(&line, "commandId") {
            let m = method.as_deref().unwrap_or("reply");
            log_event(&log_path, &format!("CMD_ID:{m}:{cid}"));
        }

        // Response to approval.requested server->client request.
        if method.is_none() && id.is_some() {
            log_event(&log_path, &format!("APPROVAL_REPLY:{line}"));
            if stage == 1 {
                stage = 2;
                send(
                    r#"{"jsonrpc":"2.0","id":7002,"method":"approval.requested","params":{"approvalId":"appr_1","stage":2,"totalStages":2,"toolName":"deploy","title":"Final approval","options":[{"optionId":"s2_allow_1","name":"Approve prod","kind":"allow_once"},{"optionId":"s2_allow_2","name":"Approve canary","kind":"allow_always"},{"optionId":"s2_deny","name":"Cancel","kind":"reject_once"}]}}"#,
                );
            } else if stage == 2 {
                stage = 0;
                if let Some(pid) = pending_prompt_id.take() {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{pid},"result":{{"stopReason":"end_turn"}}}}"#
                    ));
                }
            }
            continue;
        }

        let Some(m) = method else {
            continue;
        };
        let req_id = id.unwrap_or_else(|| "0".to_owned());

        match m.as_str() {
            "initialize" => {
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"schemaFingerprint":"{schema}","models":[{{"id":"muse-pro","label":"Muse Pro","isDefault":true}}],"modes":[{{"id":"auto","label":"Auto"}}],"commands":[{{"name":"/muse-help","description":"Muse help"}}]}}}}"#
                ));
            }
            "session.list" => {
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessions":[{{"sessionId":"ms_1","title":"First task","cwd":"/repo","model":"muse-pro","status":"idle"}},{{"sessionId":"ms_2","title":"Second task","cwd":"/repo","model":"muse-pro","status":"completed"}}]}}}}"#
                ));
            }
            "session.create" | "session.resume" => {
                if line.contains("sessionMcp") {
                    log_event(&log_path, &format!("SESSION_MCP:{line}"));
                }
                let sid = read_json_str(&line, "sessionId").unwrap_or_else(|| "ms_new".to_owned());
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessionId":"{sid}"}}}}"#
                ));
            }
            "session.prompt" => {
                let text = read_json_str(&line, "text").unwrap_or_default();
                if text.contains("[multi-stage]") {
                    stage = 1;
                    pending_prompt_id = Some(req_id);
                    send(
                        r#"{"jsonrpc":"2.0","id":7001,"method":"approval.requested","params":{"approvalId":"appr_1","stage":1,"totalStages":2,"toolName":"deploy","title":"Review plan","options":[{"optionId":"s1_allow","name":"Proceed","kind":"allow_once"},{"optionId":"s1_deny","name":"Abort","kind":"reject_once"}]}}"#,
                    );
                } else if text.contains("[subagent]") {
                    send(
                        r#"{"jsonrpc":"2.0","method":"subagent.started","params":{"subagentId":"sub_42","title":"Explorer"}}"#,
                    );
                    send(
                        r#"{"jsonrpc":"2.0","method":"subagent.delta","params":{"subagentId":"sub_42","title":"Explorer","text":"Found 3 matches"}}"#,
                    );
                    send(
                        r#"{"jsonrpc":"2.0","method":"subagent.completed","params":{"subagentId":"sub_42","title":"Explorer","summary":"Done"}}"#,
                    );
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"stopReason":"end_turn"}}}}"#
                    ));
                } else {
                    send(
                        r#"{"jsonrpc":"2.0","method":"session.delta","params":{"text":"muse says hi"}}"#,
                    );
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"stopReason":"end_turn"}}}}"#
                    ));
                }
            }
            "session.set_model" | "session.set_mode" | "session.interrupt"
            | "session.configure" => {
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{}}}}"#
                ));
            }
            _ => {
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{}}}}"#
                ));
            }
        }
    }
}
