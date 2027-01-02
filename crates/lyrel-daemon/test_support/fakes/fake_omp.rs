use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};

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
    let log_path = std::env::var("FAKE_OMP_CMD_LOG").ok();
    let args_path = std::env::var("FAKE_OMP_ARGS_LOG").ok();
    let session_file = std::env::var("FAKE_OMP_SESSION_FILE").unwrap_or_default();

    if let Some(ref p) = args_path {
        let _ = std::fs::write(p, args.join("\n"));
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
            "register_host_tools" => {
                let _ = writeln!(
                    out,
                    "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"registered\":true}}}}"
                );
            }
            "get_state" => {
                let sf = session_file.replace('\\', "\\\\").replace('"', "\\\"");
                let _ = writeln!(
                    out,
                    "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"sessionId\":\"omp-sess-001\",\"sessionFile\":\"{sf}\",\"fastModeEnabled\":false,\"fastModeActive\":false,\"thinkingLevel\":\"high\"}}}}"
                );
            }
            "get_available_models" => {
                let _ = writeln!(
                    out,
                    "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"models\":[{{\"id\":\"k3.1-pro\",\"provider\":\"kimi-code\",\"name\":\"K3.1 Pro\",\"reasoning\":true,\"thinking\":{{\"efforts\":[\"low\",\"high\",\"max\"],\"defaultLevel\":\"high\"}}}}]}}}}"
                );
            }
            "get_commands" => {
                let _ = writeln!(
                    out,
                    "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"commands\":[{{\"name\":\"status\",\"description\":\"Status\"}}]}}}}"
                );
            }
            "switch_session" => {
                let _ = writeln!(
                    out,
                    "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"switched\":true}}}}"
                );
            }
            "prompt" => {
                let msg = extract_str(t, "message").unwrap_or_default();
                if let Some(tool) = msg.strip_prefix("trigger:host_tool:") {
                    let _ = writeln!(
                        out,
                        "{{\"type\":\"host_tool_call\",\"id\":\"tc-1\",\"name\":\"{tool}\",\"arguments\":{{\"text\":\"hello\"}}}}"
                    );
                } else if msg.contains("trigger:child_session") {
                    let _ = writeln!(
                        out,
                        "{{\"type\":\"child_session_started\",\"childSessionId\":\"sub-42\",\"title\":\"Research child\"}}"
                    );
                    let _ = writeln!(
                        out,
                        "{{\"type\":\"child_session_event\",\"childSessionId\":\"sub-42\",\"item\":{{\"text\":\"scanning\"}}}}"
                    );
                    let _ = writeln!(
                        out,
                        "{{\"type\":\"child_session_ended\",\"childSessionId\":\"sub-42\",\"status\":\"completed\"}}"
                    );
                    let _ = writeln!(
                        out,
                        "{{\"type\":\"agent_end\",\"interrupted\":false,\"isSettled\":true}}"
                    );
                } else if msg.contains("trigger:async_job") {
                    let _ = writeln!(
                        out,
                        "{{\"type\":\"async_job_started\",\"jobId\":\"job-99\"}}"
                    );
                    let _ = writeln!(
                        out,
                        "{{\"type\":\"agent_end\",\"interrupted\":false,\"isSettled\":false}}"
                    );
                } else if msg.contains("finish:async_job") {
                    let _ = writeln!(
                        out,
                        "{{\"type\":\"async_job_completed\",\"jobId\":\"job-99\"}}"
                    );
                    let _ = writeln!(out, "{{\"type\":\"settled\"}}");
                    let _ = writeln!(
                        out,
                        "{{\"type\":\"agent_end\",\"interrupted\":false,\"isSettled\":true}}"
                    );
                } else {
                    let _ = writeln!(
                        out,
                        "{{\"type\":\"message_update\",\"assistantMessageEvent\":{{\"type\":\"text_delta\",\"contentIndex\":0,\"delta\":\"omp-ok\"}}}}"
                    );
                    let _ = writeln!(
                        out,
                        "{{\"type\":\"agent_end\",\"interrupted\":false,\"isSettled\":true}}"
                    );
                }
            }
            "host_tool_result" => {
                let _ = writeln!(
                    out,
                    "{{\"type\":\"agent_end\",\"interrupted\":false,\"isSettled\":true}}"
                );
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
