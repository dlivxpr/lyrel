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
    let log_path = env::var("FAKE_OMP_LOG").unwrap_or_default();
    let args: Vec<String> = env::args().collect();
    log_req(&log_path, &format!("ARGS:{}", args.join(" ")));
    let mut out = io::stdout();
    let _ = writeln!(
        out,
        r#"{{"type":"ready","protocolVersion":1,"supportedProtocolVersions":[1,2],"version":"19.9.1"}}"#
    );
    let _ = out.flush();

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
            "register_host_tools" => {
                // Simulate omp 19.9.1 rejecting legacy register_host_tools -> adapter falls back to set_host_tools!
                let _ = writeln!(
                    out,
                    r#"{{"type":"response","id":"{id}","command":"register_host_tools","success":false,"error":"Unknown command: register_host_tools"}}"#
                );
            }
            "set_host_tools" => {
                if !t.contains("\"parameters\":")
                    || t.contains("\"inputSchema\":")
                    || !t.contains("\"label\":")
                {
                    let _ = writeln!(
                        out,
                        r#"{{"type":"response","id":"{id}","command":"set_host_tools","success":false,"error":"Host tool must provide parameters and label, not inputSchema"}}"#
                    );
                } else {
                    let _ = writeln!(
                        out,
                        r#"{{"type":"response","id":"{id}","command":"set_host_tools","success":true,"data":{{"registered":true}}}}"#
                    );
                }
            }
            "get_commands" => {
                // Simulate omp 19.9.1 rejecting get_commands.
                let _ = writeln!(
                    out,
                    r#"{{"type":"response","id":"{id}","command":"get_commands","success":false,"error":"Unknown command: get_commands"}}"#
                );
            }
            "get_available_commands" => {
                let _ = writeln!(
                    out,
                    r#"{{"type":"response","id":"{id}","command":"get_available_commands","success":true,"data":{{"commands":[{{"name":"review","description":"Code review"}}]}}}}"#
                );
            }
            "get_available_models" => {
                let _ = writeln!(
                    out,
                    r#"{{"type":"response","id":"{id}","command":"get_available_models","success":true,"data":{{"models":[{{"id":"claude-sonnet-4-5","provider":"anthropic","name":"Claude Sonnet 4.5","reasoning":true,"thinking":{{"efforts":["low","medium","high","max"],"defaultLevel":"high"}}}}]}}}}"#
                );
            }
            "get_state" => {
                let _ = writeln!(
                    out,
                    r#"{{"type":"response","id":"{id}","command":"get_state","success":true,"data":{{"sessionId":"omp-v19-sess","model":{{"provider":"anthropic","id":"claude-sonnet-4-5"}},"fastModeEnabled":true,"fastModeActive":false,"thinkingLevel":"high"}}}}"#
                );
            }
            "prompt" => {
                let msg = extract_str(t, "message").unwrap_or_default();
                if msg.contains("trigger:err") {
                    let _ = writeln!(
                        out,
                        r#"{{"type":"agent_end","messages":[{{"role":"assistant","stopReason":"error","errorMessage":"OMP upstream error"}}]}}"#
                    );
                } else if msg.contains("trigger:slow") {
                    std::thread::sleep(std::time::Duration::from_millis(80));
                    let _ = writeln!(
                        out,
                        r#"{{"type":"agent_end","interrupted":true,"isSettled":true}}"#
                    );
                } else {
                    let _ = writeln!(
                        out,
                        r#"{{"type":"extension_ui_request","id":"ui-widget-1","method":"setWidget","widgetKey":"autoresearch","content":["ok"]}}"#
                    );
                    let _ = writeln!(
                        out,
                        r#"{{"type":"extension_ui_request","id":"ui-status-1","method":"setStatus","statusKey":"bg","statusText":"running"}}"#
                    );
                    let _ = writeln!(
                        out,
                        r#"{{"type":"extension_ui_request","id":"ui-title-1","method":"setTitle","title":"OMP Title"}}"#
                    );
                    let _ = writeln!(
                        out,
                        r#"{{"type":"extension_ui_request","id":"ui-editor-1","method":"setEditorText","text":"draft"}}"#
                    );
                    let _ = writeln!(
                        out,
                        r#"{{"type":"extension_ui_request","id":"ui-notify-1","method":"notify","message":"Autoresearch ready","notifyType":"info"}}"#
                    );
                    let _ = writeln!(
                        out,
                        r#"{{"type":"message_update","assistantMessageEvent":{{"type":"thinking_delta","contentIndex":0,"delta":"pondering"}}}}"#
                    );
                    let _ = writeln!(
                        out,
                        r#"{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","contentIndex":1,"delta":"omp-v19-reply"}}}}"#
                    );
                    let _ = writeln!(
                        out,
                        r#"{{"type":"message_end","usage":{{"inputTokens":12,"outputTokens":8}}}}"#
                    );
                    let _ = writeln!(
                        out,
                        r#"{{"type":"agent_end","interrupted":false,"isSettled":true}}"#
                    );
                }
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
