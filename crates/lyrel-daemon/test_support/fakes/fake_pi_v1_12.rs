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

pub fn run() {
    let log_path = env::var("FAKE_PI_LOG").unwrap_or_default();
    let mut out = io::stdout();
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        log_req(&log_path, t);
        let cmd = if t.contains(r#""type":"register_host_tools""#) {
            "register_host_tools".to_owned()
        } else if t.contains(r#""type":"set_host_tools""#) {
            "set_host_tools".to_owned()
        } else {
            extract_str(t, "type").unwrap_or_default()
        };
        let id = extract_str(t, "id").unwrap_or_else(|| "0".into());

        match cmd.as_str() {
            "get_available_models" => {
                let _ = writeln!(
                    out,
                    r#"{{"type":"response","id":"{id}","success":true,"data":{{"models":[{{"provider":"anthropic","id":"claude-sonnet-4-5","name":"Claude Sonnet 4.5","reasoning":true,"input":["text","image"]}},{{"provider":"openai","id":"gpt-5","name":"GPT-5","reasoning":true}}]}}}}"#
                );
            }
            "get_state" => {
                let _ = writeln!(
                    out,
                    r#"{{"type":"response","id":"{id}","success":true,"data":{{"sessionId":"pi-v112","model":{{"provider":"anthropic","id":"claude-sonnet-4-5"}},"thinkingLevel":"medium"}}}}"#
                );
            }
            "get_commands" => {
                let _ = writeln!(
                    out,
                    r#"{{"type":"response","id":"{id}","success":true,"data":{{"commands":[{{"name":"compact","description":"Compact context"}}]}}}}"#
                );
            }
            "prompt" => {
                let _ = writeln!(
                    out,
                    r#"{{"type":"agent_end","messages":[{{"role":"assistant","stopReason":"error","errorMessage":"Pi upstream failure"}}]}}"#
                );
            }
            _ => {
                let _ = writeln!(
                    out,
                    r#"{{"type":"response","id":"{id}","success":true,"data":{{}}}}"#
                );
            }
        }
        let _ = out.flush();
    }
}
