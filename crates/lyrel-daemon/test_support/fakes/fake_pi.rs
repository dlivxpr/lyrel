use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};
use std::thread;
use std::time::Duration;

fn log_line(path: &Option<String>, content: &str) {
    if let Some(p) = path
        && let Ok(mut f) = OpenOptions::new().create(true).append(true).open(p)
    {
        let _ = writeln!(f, "{content}");
    }
}

fn extract_str(s: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                i += 1;
            }
            b'"' => {
                if depth == 1 && s[i..].starts_with(&needle) {
                    let rest = s[i + needle.len()..].trim_start();
                    if let Some(after_colon) = rest.strip_prefix(':') {
                        let val_start = after_colon.trim_start();
                        if let Some(str_body) = val_start.strip_prefix('"') {
                            let mut out = String::new();
                            let mut e = false;
                            for c in str_body.chars() {
                                if e {
                                    match c {
                                        'n' => out.push('\n'),
                                        'r' => out.push('\r'),
                                        't' => out.push('\t'),
                                        '"' => out.push('"'),
                                        '\\' => out.push('\\'),
                                        other => out.push(other),
                                    }
                                    e = false;
                                } else if c == '\\' {
                                    e = true;
                                } else if c == '"' {
                                    return Some(out);
                                } else {
                                    out.push(c);
                                }
                            }
                            return None;
                        }
                    }
                }
                in_str = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

pub fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let log_path = std::env::var("FAKE_PI_CMD_LOG").ok();
    let args_path = std::env::var("FAKE_PI_ARGS_LOG").ok();
    let ext_copy_path = std::env::var("FAKE_PI_EXT_COPY").ok();
    let mcp_mode = std::env::var("FAKE_PI_MCP_MODE").unwrap_or_else(|_| "none".into());
    let session_file =
        std::env::var("FAKE_PI_SESSION_FILE").unwrap_or_else(|_| "/tmp/pi-sess.jsonl".into());

    if let Some(ref p) = args_path {
        let _ = std::fs::write(p, args.join("\n"));
    }
    for i in 0..args.len() {
        if args[i] == "--extension"
            && i + 1 < args.len()
            && let (Ok(content), Some(dst)) = (
                std::fs::read_to_string(&args[i + 1]),
                ext_copy_path.as_ref(),
            )
        {
            let _ = std::fs::write(dst, content);
        }
    }

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        log_line(&log_path, t);
        let cmd = extract_str(t, "type").unwrap_or_default();
        let id = extract_str(t, "id").unwrap_or_else(|| "0".into());

        match cmd.as_str() {
            "get_commands" => {
                let commands = match mcp_mode.as_str() {
                    "builtin:mcp" => {
                        "[{\"name\":\"mcp:list\",\"description\":\"List MCP tools\",\"source\":\"builtin:mcp\"}]"
                    }
                    "pi-mcp-adapter" => {
                        "[{\"name\":\"mcp\",\"description\":\"MCP adapter\",\"extension\":\"pi-mcp-adapter\"}]"
                    }
                    _ => "[{\"name\":\"help\",\"description\":\"Help\",\"source\":\"builtin\"}]",
                };
                let _ = writeln!(
                    out,
                    "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"commands\":{commands}}}}}"
                );
            }
            "get_available_models" => {
                let _ = writeln!(
                    out,
                    "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"models\":[{{\"id\":\"text-only\",\"label\":\"Text Only\",\"input\":[\"text\"]}},{{\"id\":\"vision-model\",\"label\":\"Vision Model\",\"input\":[\"text\",\"image\"]}}]}}}}"
                );
            }
            "get_state" => {
                let sf = session_file.replace('\\', "\\\\").replace('"', "\\\"");
                let _ = writeln!(
                    out,
                    "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"sessionId\":\"pi-sess-001\",\"sessionFile\":\"{sf}\"}}}}"
                );
            }
            "set_model" => {
                let model = extract_str(t, "modelId").unwrap_or_default();
                let supports = model == "vision-model";
                let _ = writeln!(
                    out,
                    "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"modelId\":\"{model}\",\"supportsImages\":{supports}}}}}"
                );
            }
            "clear_queue" => {
                let _ = writeln!(
                    out,
                    "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"cleared\":[\"queued-steer-1\"]}}}}"
                );
            }
            "abort" => {
                let _ = writeln!(
                    out,
                    "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{}}}}"
                );
                let _ = writeln!(out, "{{\"type\":\"agent_end\",\"interrupted\":true}}");
            }
            "prompt" => {
                let message = extract_str(t, "message").unwrap_or_default();
                if message.contains("trigger:confirm") {
                    let _ = writeln!(
                        out,
                        "{{\"type\":\"extension_ui_request\",\"id\":\"ui-confirm-1\",\"method\":\"confirm\",\"title\":\"Approve?\",\"message\":\"Run command\"}}"
                    );
                    let _ = out.flush();
                } else if message.contains("trigger:select") {
                    let _ = writeln!(
                        out,
                        "{{\"type\":\"extension_ui_request\",\"id\":\"ui-select-1\",\"method\":\"select\",\"title\":\"Choose\",\"message\":\"Pick one\",\"options\":[\"Alpha\",\"Beta\"]}}"
                    );
                    let _ = out.flush();
                } else if message.contains("trigger:slow_turn") {
                    thread::sleep(Duration::from_millis(260));
                    let _ = writeln!(out, "{{\"type\":\"agent_end\",\"interrupted\":false}}");
                } else if message.contains("trigger:wait_interrupt") {
                    let _ = writeln!(
                        out,
                        "{{\"type\":\"message_update\",\"assistantMessageEvent\":{{\"type\":\"text_delta\",\"contentIndex\":0,\"delta\":\"working...\"}}}}"
                    );
                    let _ = out.flush();
                } else {
                    let _ = writeln!(
                        out,
                        "{{\"type\":\"message_update\",\"assistantMessageEvent\":{{\"type\":\"text_delta\",\"contentIndex\":0,\"delta\":\"ok\"}}}}"
                    );
                    let _ = writeln!(out, "{{\"type\":\"agent_end\",\"interrupted\":false}}");
                }
            }
            "extension_ui_response" => {
                let _ = writeln!(out, "{{\"type\":\"agent_end\",\"interrupted\":false}}");
            }
            _ => {
                let _ = writeln!(
                    out,
                    "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{}}}}"
                );
            }
        }
        let _ = out.flush();
    }
}
