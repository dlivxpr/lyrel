use std::env;
use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};

fn log_req(path: &str, line: &str) {
    if !path.is_empty()
        && let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path)
    {
        let _ = writeln!(f, "{line}");
    }
}

fn extract_str(json: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":\"");
    let start = json.find(&pat)? + pat.len();
    let rest = &json[start..];
    let mut out = String::new();
    let mut esc = false;
    for ch in rest.chars() {
        if esc {
            out.push(ch);
            esc = false;
            continue;
        }
        if ch == '\\' {
            esc = true;
            continue;
        }
        if ch == '"' {
            return Some(out);
        }
        out.push(ch);
    }
    None
}

fn extract_id(json: &str) -> String {
    if let Some(pos) = json.find("\"id\":") {
        let rest = json[pos + 5..].trim_start();
        let end = rest.find([',', '}']).unwrap_or(rest.len());
        return rest[..end].trim().to_owned();
    }
    "1".to_owned()
}

pub fn run() {
    let flavor = env::var("FAKE_ACP_FLAVOR").unwrap_or_else(|_| "kimi".to_owned());
    let log_path = env::var("FAKE_ACP_LOG").unwrap_or_default();
    let mut out = io::stdout();
    let stdin = io::stdin();
    let mut active_prompt_id = String::from("4");

    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        log_req(&log_path, t);
        let id = extract_id(t);
        let method = extract_str(t, "method").unwrap_or_default();

        match (flavor.as_str(), method.as_str()) {
            ("kimi", "initialize") => {
                let _ = writeln!(
                    out,
                    r#"{{"jsonrpc":"2.0","id":{id},"result":{{"protocolVersion":1,"agentInfo":{{"name":"kimi-cli","version":"2.11.1"}},"agentCapabilities":{{"loadSession":true,"sessionCapabilities":{{"list":{{}}}}}}}}}}"#
                );
            }
            ("kimi", "session/new") => {
                let _ = writeln!(
                    out,
                    r#"{{"jsonrpc":"2.0","id":{id},"result":{{"sessionId":"kimi-s1","modes":{{"currentModeId":"default","availableModes":[{{"id":"default","name":"Default"}},{{"id":"yolo","name":"YOLO"}}]}},"configOptions":[{{"id":"model","name":"Model","category":"model","currentValue":"kimi-k2.5","options":[{{"value":"kimi-k2.5","name":"Kimi K2.5"}}]}},{{"id":"thinking","name":"Thinking","category":"thought_level","currentValue":"off","options":[{{"value":"off","name":"Off"}},{{"value":"high","name":"High"}}]}},{{"id":"mode","name":"Mode","category":"mode","currentValue":"default","options":[{{"value":"default","name":"Default"}}]}}],"models":{{"currentModelId":"kimi-k2.5","availableModels":[{{"modelId":"kimi-k2.5","name":"Kimi K2.5"}}]}}}}}}"#
                );
            }
            ("kimi", "session/list") => {
                let _ = writeln!(
                    out,
                    r#"{{"jsonrpc":"2.0","id":{id},"result":{{"sessions":[{{"sessionId":"kimi-old-1","cwd":"/repo/k","title":"Kimi History","updatedAt":"2026-03-01T00:00:00Z"}}]}}}}"#
                );
            }
            ("kimi", "session/set_config_option") => {
                let _ = writeln!(
                    out,
                    r#"{{"jsonrpc":"2.0","id":{id},"result":{{"configOptions":[{{"id":"thinking","name":"Thinking","category":"thought_level","currentValue":"high","options":[{{"value":"off","name":"Off"}},{{"value":"high","name":"High"}}]}}]}}}}"#
                );
            }
            ("agy_old", "initialize") => {
                let _ = writeln!(
                    out,
                    r#"{{"jsonrpc":"2.0","id":{id},"result":{{"protocolVersion":1,"agentInfo":{{"name":"Antigravity ACP Server","version":"1.4.9"}},"agentCapabilities":{{"loadSession":true}}}}}}"#
                );
            }
            ("agy", "initialize") => {
                let _ = writeln!(
                    out,
                    r#"{{"jsonrpc":"2.0","id":{id},"result":{{"protocolVersion":1,"agentInfo":{{"name":"Antigravity ACP Server","version":"1.6.7"}},"agentCapabilities":{{"loadSession":true}},"_meta":{{"antigravity":{{"systemPrompt":{{"append":true}}}}}}}}}}"#
                );
            }
            ("agy", "session/new") => {
                let _ = writeln!(
                    out,
                    r#"{{"jsonrpc":"2.0","id":{id},"result":{{"sessionId":"agy-s1","modes":{{"currentModeId":"default","availableModes":[{{"id":"default","name":"Default"}},{{"id":"plan","name":"Plan"}}]}},"configOptions":[{{"id":"thought_level","name":"Thought Level","category":"thought_level","currentValue":"medium","options":[{{"value":"low","name":"Low"}},{{"value":"medium","name":"Medium"}},{{"value":"high","name":"High"}}]}}],"models":{{"currentModelId":"gemini-4-neon-high","availableModels":[{{"modelId":"gemini-4-neon-high","name":"Gemini 4 Neon High"}}]}}}}}}"#
                );
                let _ = writeln!(
                    out,
                    r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-s1","update":{{"sessionUpdate":"available_commands_update","availableCommands":[{{"name":"agy-cmd","description":"Antigravity command"}}]}}}}}}"#
                );
            }
            ("agy", "session/set_model") => {
                let _ = writeln!(
                    out,
                    r#"{{"jsonrpc":"2.0","id":{id},"result":{{"configOptions":[{{"id":"thought_level","name":"Thought Level","category":"thought_level","currentValue":"high","options":[{{"value":"low","name":"Low"}},{{"value":"high","name":"High"}}]}}]}}}}"#
                );
            }
            ("agy", "session/prompt") => {
                active_prompt_id = id.clone();
                let prompt_txt = extract_str(t, "text").unwrap_or_default();
                if prompt_txt.contains("turnerr") {
                    let _ = writeln!(
                        out,
                        r#"{{"jsonrpc":"2.0","id":{id},"result":{{"stopReason":"error","error":{{"message":"Antigravity quota exceeded"}}}}}}"#
                    );
                } else {
                    // Emit relayed subagent tool call (must be ignored!) and a top-level tool call.
                    let _ = writeln!(
                        out,
                        r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-s1","update":{{"sessionUpdate":"tool_call","toolCallId":"123e4567-e89b-12d3-a456-426614174000:child_call","kind":"execute","title":"Child run"}}}}}}"#
                    );
                    let _ = writeln!(
                        out,
                        r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-s1","update":{{"sessionUpdate":"tool_call","toolCallId":"direct-call-1","kind":"read","title":"Direct read"}}}}}}"#
                    );
                    // Trigger permission with MULTIPLE allow options -> full-access must STILL auto-approve!
                    let _ = writeln!(
                        out,
                        r#"{{"jsonrpc":"2.0","id":888,"method":"session/request_permission","params":{{"toolCall":{{"toolCallId":"direct-call-1","title":"Direct write"}},"options":[{{"optionId":"allow_once","name":"Allow once","kind":"allow_once"}},{{"optionId":"allow_always","name":"Allow always","kind":"allow_always"}},{{"optionId":"reject_once","name":"Reject","kind":"reject_once"}}]}}}}"#
                    );
                }
            }
            ("agy", "") if id == "888" => {
                // Reply to our permission request -> end prompt, then complete deferred tool!
                let _ = writeln!(
                    out,
                    r#"{{"jsonrpc":"2.0","id":{active_prompt_id},"result":{{"stopReason":"end_turn"}}}}"#
                );
                let _ = out.flush();
                std::thread::sleep(std::time::Duration::from_millis(20));
                let _ = writeln!(
                    out,
                    r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-s1","update":{{"sessionUpdate":"tool_call_update","toolCallId":"direct-call-1","kind":"read","title":"Direct read","status":"completed"}}}}}}"#
                );
            }
            _ => {
                let _ = writeln!(out, r#"{{"jsonrpc":"2.0","id":{id},"result":{{}}}}"#);
            }
        }
        let _ = out.flush();
    }
}
