use std::env;
use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};
use std::thread;
use std::time::Duration;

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
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(esc) = chars.next() {
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    other => out.push(other),
                }
            }
        } else if c == '"' {
            return Some(out);
        } else {
            out.push(c);
        }
    }
    None
}

fn read_json_id(line: &str) -> Option<String> {
    let idx = line.find("\"id\"")?;
    let rest = line[idx + 4..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    if let Some(s) = rest.strip_prefix('"') {
        let end = s.find('"')?;
        return Some(format!("\"{}\"", &s[..end]));
    }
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
    let mode = env::var("FAKE_ACP_MODE").unwrap_or_else(|_| "standard".to_owned());
    let log_path = env::var("FAKE_ACP_LOG").unwrap_or_default();
    let term_prog = env::var("FAKE_TERM_PROG").unwrap_or_default();
    let term_arg = env::var("FAKE_TERM_ARG").unwrap_or_default();
    let delay_ms: u64 = env::var("FAKE_TRAE_DELAY_MS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    log_event(&log_path, &format!("ARGS:{}", args.join(" ")));
    if let Ok(cwd) = env::current_dir() {
        log_event(&log_path, &format!("CWD:{}", cwd.display()));
    }

    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let mut waiting_perm_id: Option<String> = None;
    let mut active_prompt_id: Option<String> = None;
    let mut waiting_term_create = false;
    let mut waiting_term_wait = false;
    let mut waiting_term_output = false;
    let mut waiting_term_release = false;
    let mut created_term_id = String::new();

    while let Some(Ok(line)) = lines.next() {
        let method = read_json_str(&line, "method");
        let id = read_json_id(&line);

        if let Some(ref m) = method {
            log_event(&log_path, &format!("METHOD:{m}"));
        }

        // Handle responses to our server->client requests.
        if method.is_none() && id.is_some() {
            if let Some(pid) = waiting_perm_id.take() {
                log_event(&log_path, &format!("PERM_REPLY:{line}"));
                let prompt_id = active_prompt_id.take().unwrap_or(pid);
                send(
                    r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"after-perm"}}}}"#,
                );
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{prompt_id},"result":{{"stopReason":"end_turn"}}}}"#
                ));
                continue;
            }
            if waiting_term_create {
                waiting_term_create = false;
                if let Some(tid) = read_json_str(&line, "terminalId") {
                    created_term_id = tid;
                    waiting_term_wait = true;
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":9002,"method":"terminal/wait_for_exit","params":{{"sessionId":"s1","terminalId":"{created_term_id}"}}}}"#
                    ));
                    continue;
                }
            }
            if waiting_term_wait {
                waiting_term_wait = false;
                log_event(&log_path, &format!("TERM_EXIT:{line}"));
                waiting_term_output = true;
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":9003,"method":"terminal/output","params":{{"sessionId":"s1","terminalId":"{created_term_id}"}}}}"#
                ));
                continue;
            }
            if waiting_term_output {
                waiting_term_output = false;
                log_event(&log_path, &format!("TERM_OUTPUT:{line}"));
                waiting_term_release = true;
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":9004,"method":"terminal/release","params":{{"sessionId":"s1","terminalId":"{created_term_id}"}}}}"#
                ));
                continue;
            }
            if waiting_term_release {
                waiting_term_release = false;
                if let Some(pid) = active_prompt_id.take() {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{pid},"result":{{"stopReason":"end_turn"}}}}"#
                    ));
                }
                continue;
            }
            continue;
        }

        let Some(m) = method else {
            continue;
        };
        let req_id = id.unwrap_or_else(|| "0".to_owned());

        match m.as_str() {
            "initialize" => {
                let caps = if mode == "load_only" {
                    r#"{"loadSession":true,"sessionCapabilities":{}}"#
                } else {
                    r#"{"loadSession":true,"sessionCapabilities":{"resume":{},"list":{}},"mcpCapabilities":{"http":true}}"#
                };
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"protocolVersion":1,"agentCapabilities":{caps}}}}}"#
                ));
            }
            "cursor/list_available_models" => {
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"currentModelId":"composer-1","models":[{{"id":"composer-1","name":"Composer 1","supportsFast":true}},{{"id":"sonnet-4","name":"Sonnet 4","supportsFast":false}}],"modes":[{{"id":"agent","name":"Agent"}},{{"id":"plan","name":"Plan"}}]}}}}"#
                ));
            }
            "session/new" | "session/resume" | "session/load" => {
                let sid =
                    read_json_str(&line, "sessionId").unwrap_or_else(|| "sess_fake_1".to_owned());
                if mode == "copilot" {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessionId":"{sid}","models":{{"currentModelId":"gpt-5","availableModels":[{{"modelId":"gpt-5","name":"GPT-5"}}]}},"modes":{{"currentModeId":"https://agentclientprotocol.com/protocol/session-modes#agent","availableModes":[{{"id":"https://agentclientprotocol.com/protocol/session-modes#agent","name":"Agent"}},{{"id":"https://agentclientprotocol.com/protocol/session-modes#plan","name":"Plan"}},{{"id":"allow-all","name":"Allow All"}}]}},"configOptions":[{{"id":"model","name":"Model","category":"model","currentValue":"gpt-5","options":[{{"value":"gpt-5","name":"GPT-5"}}]}},{{"id":"mode","name":"Mode","category":"mode","currentValue":"https://agentclientprotocol.com/protocol/session-modes#agent","options":[{{"value":"https://agentclientprotocol.com/protocol/session-modes#agent","name":"Agent"}},{{"value":"allow-all","name":"Allow All"}}]}}]}}}}"#
                    ));
                } else if mode == "kimi" {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessionId":"{sid}","configOptions":[{{"id":"model","name":"Model","category":"model","currentValue":"kimi-k2","options":[{{"value":"kimi-k2","name":"Kimi K2"}},{{"value":"kimi-fast","name":"Kimi Fast"}}]}},{{"id":"thought_level","name":"Thought Level","category":"thought_level","currentValue":"medium","options":[{{"value":"low","name":"Low"}},{{"value":"medium","name":"Medium"}},{{"value":"high","name":"High"}}]}}]}}}}"#
                    ));
                } else if mode == "kiro" {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessionId":"{sid}","models":{{"currentModelId":"kiro-default","availableModels":[{{"modelId":"kiro-default","name":"Kiro Default"}}]}}}}}}"#
                    ));
                    send(
                        r#"{"jsonrpc":"2.0","method":"_kiro.dev/commands/available","params":{"commands":[{"name":"/kiro-review","description":"Run Kiro review"}]}}"#,
                    );
                } else if mode == "trae" {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessionId":"{sid}","models":{{"currentModelId":"trae-1","availableModels":[{{"modelId":"trae-1","name":"Trae 1"}}]}}}}}}"#
                    ));
                    if delay_ms > 0 {
                        thread::sleep(Duration::from_millis(delay_ms));
                    }
                    send(
                        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"/trae-init","description":"Trae initial command"}]}}}"#,
                    );
                } else if mode == "trae_silent" {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessionId":"{sid}","models":{{"currentModelId":"trae-1","availableModels":[{{"modelId":"trae-1","name":"Trae 1"}}]}}}}}}"#
                    ));
                } else {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"sessionId":"{sid}","models":{{"currentModelId":"default-model","availableModels":[{{"modelId":"default-model","name":"Default Model"}}]}},"modes":{{"currentModeId":"default","availableModes":[{{"id":"default","name":"Default"}}]}},"configOptions":[{{"id":"model","name":"Model","category":"model","currentValue":"default-model","options":[{{"value":"default-model","name":"Default Model"}}]}},{{"id":"fast","name":"Fast","category":"other","currentValue":"false","options":[{{"value":"true","name":"On"}},{{"value":"false","name":"Off"}}]}}]}}}}"#
                    ));
                }
            }
            "session/set_config_option" => {
                let cid = read_json_str(&line, "configId").unwrap_or_default();
                let val = read_json_str(&line, "value").unwrap_or_else(|| "true".to_owned());
                log_event(&log_path, &format!("SET_CONFIG:{cid}={val}"));
                if mode == "kimi" && cid == "model" {
                    if val == "kimi-k2" {
                        send(&format!(
                            r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"configOptions":[{{"id":"model","name":"Model","category":"model","currentValue":"kimi-k2","options":[{{"value":"kimi-k2","name":"Kimi K2"}},{{"value":"kimi-fast","name":"Kimi Fast"}}]}},{{"id":"thought_level","name":"Thought Level","category":"thought_level","currentValue":"high","options":[{{"value":"low","name":"Low"}},{{"value":"high","name":"High"}}]}}]}}}}"#
                        ));
                    } else {
                        send(&format!(
                            r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"configOptions":[{{"id":"model","name":"Model","category":"model","currentValue":"kimi-fast","options":[{{"value":"kimi-k2","name":"Kimi K2"}},{{"value":"kimi-fast","name":"Kimi Fast"}}]}},{{"id":"thought_level","name":"Thought Level","category":"thought_level","currentValue":"off","options":[{{"value":"off","name":"Off"}}]}}]}}}}"#
                        ));
                    }
                } else {
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"configOptions":[]}}}}"#
                    ));
                }
            }
            "session/set_model" => {
                let model = read_json_str(&line, "modelId").unwrap_or_default();
                log_event(&log_path, &format!("SET_MODEL:{model}"));
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{}}}}"#
                ));
            }
            "session/set_mode" => {
                let mid = read_json_str(&line, "modeId").unwrap_or_default();
                log_event(&log_path, &format!("SET_MODE:{mid}"));
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{}}}}"#
                ));
            }
            "session/prompt" => {
                let text = read_json_str(&line, "text").unwrap_or_default();
                if text.contains("[multi-allow]") {
                    active_prompt_id = Some(req_id.clone());
                    waiting_perm_id = Some(req_id);
                    send(
                        r#"{"jsonrpc":"2.0","id":8001,"method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"tc_multi","title":"Bash"},"options":[{"optionId":"opt_reject_first","name":"Reject once","kind":"reject_once"},{"optionId":"opt_allow_once","name":"Allow once","kind":"allow_once"},{"optionId":"opt_allow_always","name":"Allow always","kind":"allow_always"},{"optionId":"opt_reject_always","name":"Reject always","kind":"reject_always"}]}}"#,
                    );
                } else if text.contains("[single-allow]") {
                    active_prompt_id = Some(req_id.clone());
                    waiting_perm_id = Some(req_id);
                    send(
                        r#"{"jsonrpc":"2.0","id":8002,"method":"session/request_permission","params":{"sessionId":"s1","toolCall":{"toolCallId":"tc_single","title":"Read"},"options":[{"optionId":"opt_only_allow","name":"Allow once","kind":"allow_once"},{"optionId":"opt_deny","name":"Reject","kind":"reject_once"}]}}"#,
                    );
                } else if text.contains("[terminal]") {
                    active_prompt_id = Some(req_id);
                    waiting_term_create = true;
                    let esc_prog = term_prog.replace('\\', "\\\\");
                    let args_json: Vec<String> = term_arg
                        .split('|')
                        .filter(|s| !s.is_empty())
                        .map(|s| format!("\"{}\"", s.replace('\\', "\\\\")))
                        .collect();
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":9001,"method":"terminal/create","params":{{"sessionId":"s1","command":"{esc_prog}","args":[{}]}}}}"#,
                        args_json.join(",")
                    ));
                } else if text.contains("[overflow]") {
                    let big = "X".repeat(4096);
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"text":"{big}"}}}}"#
                    ));
                } else if text.contains("[stream]") {
                    send(
                        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"thinking..."}}}}"#,
                    );
                    send(
                        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"tool_call","toolCallId":"tc1","kind":"read","title":"Read README","status":"completed","rawInput":{"path":"README.md"}}}}"#,
                    );
                    send(
                        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"plan","entries":[{"id":"p1","content":"Step 1","status":"in_progress"}]}}}"#,
                    );
                    send(
                        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello "}}}}"#,
                    );
                    send(
                        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"acp"}}}}"#,
                    );
                    send(
                        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"usage_update","inputTokens":12,"outputTokens":34}}}"#,
                    );
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"stopReason":"end_turn"}}}}"#
                    ));
                } else {
                    send(
                        r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ok"}}}}"#,
                    );
                    send(&format!(
                        r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{"stopReason":"end_turn"}}}}"#
                    ));
                }
            }
            "session/cancel" => {}
            _ => {
                send(&format!(
                    r#"{{"jsonrpc":"2.0","id":{req_id},"result":{{}}}}"#
                ));
            }
        }
    }
}
