use std::io::{self, BufRead, Write};
use std::thread;
use std::time::Duration;

pub fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(path) = std::env::var("FAKE_ARGS_FILE") {
        let joined = args.join("\n");
        let _ = std::fs::write(path, joined);
    }
    #[cfg(unix)]
    if let Ok(gc_pid_file) = std::env::var("FAKE_GRANDCHILD_PID_FILE") {
        if let Ok(child) = std::process::Command::new("sleep").arg("60").spawn() {
            let _ = std::fs::write(gc_pid_file, child.id().to_string());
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
        if t.contains("\"type\":\"echo\"") || t.contains("\"type\": \"echo\"") {
            let id = extract_id(t).unwrap_or_else(|| "0".into());
            let _ = writeln!(
                out,
                "{{\"type\":\"response\",\"id\":\"{id}\",\"success\":true,\"data\":{{\"argsCount\":{}}}}}",
                args.len()
            );
            let _ = out.flush();
        } else if t.contains("\"type\":\"stall_forever\"")
            || t.contains("\"type\": \"stall_forever\"")
        {
            // Intentionally never respond so control timeout fires.
        } else if t.contains("\"type\":\"long_turn\"") || t.contains("\"type\": \"long_turn\"") {
            thread::sleep(Duration::from_millis(260));
            let _ = writeln!(out, "{{\"type\":\"agent_end\",\"interrupted\":false}}");
            let _ = out.flush();
        } else if t.contains("\"type\":\"ignore_eof_sleep\"")
            || t.contains("\"type\": \"ignore_eof_sleep\"")
        {
            thread::sleep(Duration::from_secs(30));
        }
    }
}

fn extract_id(s: &str) -> Option<String> {
    let idx = s.find("\"id\"")?;
    let rest = s[idx + 4..].trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}
