use std::env;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

fn log_line(path: &str, line: &str) {
    if !path.is_empty()
        && let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path)
    {
        let _ = writeln!(f, "{line}");
    }
}

fn read_http_request(stream: &mut std::net::TcpStream) -> Option<String> {
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        data.extend_from_slice(&chunk[..n]);
        if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }
    let header_str = String::from_utf8_lossy(&data[..header_end]).into_owned();
    let content_len = header_str
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while data.len() < header_end + content_len {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
    }
    Some(String::from_utf8_lossy(&data).into_owned())
}

fn write_http(mut stream: std::net::TcpStream, status: &str, ct: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

pub fn run() {
    let args: Vec<String> = env::args().collect();
    if args.iter().any(|a| a == "--version" || a == "-v") {
        println!("2.7.0");
        return;
    }
    let port = args
        .windows(2)
        .find(|w| w[0] == "--port")
        .map(|w| w[1].clone())
        .unwrap_or_else(|| "0".to_owned());
    let log_path = env::var("FAKE_OPENCODE_LOG").unwrap_or_default();
    let listener = TcpListener::bind(format!("127.0.0.1:{port}")).expect("bind fake opencode");
    println!("server listening on http://127.0.0.1:{port}");
    println!("server password test-secret-pw");
    let _ = io::stdout().flush();

    // Expect Basic auth base64("opencode:test-secret-pw") = "b3BlbmNvZGU6dGVzdC1zZWNyZXQtcHc="
    let expected_token = "Basic b3BlbmNvZGU6dGVzdC1zZWNyZXQtcHc=";
    let plugin_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let prompt_signal = std::sync::Arc::new((
        std::sync::Mutex::new((0usize, String::new())),
        std::sync::Condvar::new(),
    ));

    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { break };
        let log_copy = log_path.clone();
        let plugin_calls_clone = std::sync::Arc::clone(&plugin_calls);
        let prompt_signal_clone = std::sync::Arc::clone(&prompt_signal);
        thread::spawn(move || {
            let Some(raw) = read_http_request(&mut stream) else {
                return;
            };
            let first = raw.lines().next().unwrap_or("");
            log_line(&log_copy, first);
            let full_target = first.split_whitespace().nth(1).unwrap_or("/");
            let path = full_target.split('?').next().unwrap_or(full_target);
            let method = first.split_whitespace().next().unwrap_or("GET");

            // SPA HTML on non-/api paths like real opencode v2.7.0!
            if !path.starts_with("/api/") {
                write_http(
                    stream,
                    "200 OK",
                    "text/html",
                    "<!doctype html><html><body>SPA</body></html>",
                );
                return;
            }
            if !raw.contains(expected_token) {
                write_http(
                    stream,
                    "401 Unauthorized",
                    "application/json",
                    r#"{"error":"unauthorized"}"#,
                );
                return;
            }

            match (method, path) {
                ("GET", "/api/plugin") => {
                    let hit = plugin_calls_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if hit == 0 {
                        // First hit returns empty data: [] (like opencode v2.7.0 t=0.0s before warmup)
                        write_http(stream, "200 OK", "application/json", r#"{"data":[]}"#);
                    } else {
                        write_http(
                            stream,
                            "200 OK",
                            "application/json",
                            r#"{"data":[{"name":"builtin","status":"ready"}]}"#,
                        );
                    }
                }
                ("GET", "/api/model") => {
                    write_http(
                        stream,
                        "200 OK",
                        "application/json",
                        r#"{"data":[{"id":"gpt-5.4","providerID":"openai","name":"GPT 5.4","variants":{"low":{},"high":{}},"defaultVariant":"high"}]}"#,
                    );
                }
                ("GET", "/api/agent") => {
                    write_http(
                        stream,
                        "200 OK",
                        "application/json",
                        r#"{"data":[{"name":"build","mode":"primary","description":"Build agent"},{"name":"plan","mode":"primary","description":"Plan agent"},{"name":"reviewer","mode":"all","description":"Review agent"},{"name":"hidden-agent","mode":"primary","hidden":true},{"name":"helper","mode":"subagent"}]}"#,
                    );
                }
                ("GET", "/api/command") => {
                    write_http(
                        stream,
                        "200 OK",
                        "application/json",
                        r#"{"data":[{"name":"init","description":"Init project"}]}"#,
                    );
                }
                ("GET", "/api/session") => {
                    write_http(
                        stream,
                        "200 OK",
                        "application/json",
                        r#"{"data":[{"id":"oc-hist-1","directory":"/repo/oc","title":"OpenCode Prev","time":{"updated":1700000000000}}]}"#,
                    );
                }
                ("POST", "/api/session") => {
                    log_line(&log_copy, &format!("CREATE_BODY:{raw}"));
                    write_http(
                        stream,
                        "200 OK",
                        "application/json",
                        r#"{"data":{"id":"oc-s1"}}"#,
                    );
                }
                ("GET", "/api/event") => {
                    let baseline_seq = prompt_signal_clone.0.lock().unwrap().0;
                    let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(headers.as_bytes());
                    let _ = stream.flush();
                    let prompt_snapshot = {
                        let (lock, cvar) = &*prompt_signal_clone;
                        let mut guard = lock.lock().unwrap();
                        let deadline =
                            std::time::Instant::now() + std::time::Duration::from_secs(2);
                        while guard.0 == baseline_seq {
                            let rem = deadline.saturating_duration_since(std::time::Instant::now());
                            if rem.is_zero() {
                                break;
                            }
                            let (g, res) = cvar.wait_timeout(guard, rem).unwrap();
                            guard = g;
                            if res.timed_out() {
                                break;
                            }
                        }
                        guard.1.clone()
                    };
                    if prompt_snapshot.contains("trigger:region_err") {
                        let evs = concat!(
                            "data: {\"id\":\"e1\",\"type\":\"session.execution.started\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\"}}\n\n",
                            "data: {\"id\":\"e2\",\"type\":\"session.step.started\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\"}}\n\n",
                            "data: {\"id\":\"e3\",\"type\":\"session.step.failed\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\",\"error\":{\"type\":\"RegionError\",\"status\":403,\"message\":\"Region blocked (403)\"}}}\n\n",
                            "data: {\"id\":\"e4\",\"type\":\"session.execution.failed\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\",\"error\":{\"type\":\"RegionError\",\"status\":403,\"message\":\"Region blocked (403)\"}}}\n\n"
                        );
                        let _ = stream.write_all(evs.as_bytes());
                    } else {
                        let evs = concat!(
                            "data: {\"id\":\"c0\",\"type\":\"server.connected\",\"data\":{}}\n\n",
                            "data: {\"id\":\"e1\",\"type\":\"session.execution.started\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\"}}\n\n",
                            "data: {\"type\":\"permission.asked\",\"properties\":{\"sessionID\":\"oc-s1\",\"id\":\"perm-auto-1\",\"tool\":\"bash\"}}\n\n",
                            "data: {\"type\":\"message.part.updated\",\"properties\":{\"sessionID\":\"oc-s1\",\"part\":{\"id\":\"r1\",\"type\":\"reasoning\",\"text\":\"thinking step\"}}}\n\n",
                            "data: {\"type\":\"message.part.updated\",\"properties\":{\"sessionID\":\"oc-s1\",\"part\":{\"id\":\"t1\",\"type\":\"tool\",\"callID\":\"call-1\",\"tool\":\"bash\",\"state\":{\"status\":\"completed\",\"output\":\"ok\"}}}}\n\n",
                            "data: {\"id\":\"e2\",\"type\":\"session.step.completed\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\",\"tokens\":{\"input\":30,\"output\":14,\"reasoning\":0,\"cache\":{\"read\":0,\"write\":0}}}}\n\n",
                            "data: {\"id\":\"e3\",\"type\":\"session.text.started\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\",\"assistantMessageID\":\"m1\",\"ordinal\":0}}\n\n",
                            "data: {\"id\":\"e4\",\"type\":\"session.text.delta\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\",\"assistantMessageID\":\"m1\",\"ordinal\":0,\"delta\":\"done v2.7\"}}\n\n",
                            "data: {\"id\":\"e5\",\"type\":\"session.execution.completed\",\"location\":{\"directory\":\"/tmp\"},\"data\":{\"sessionID\":\"oc-s1\"}}\n\n"
                        );
                        let _ = stream.write_all(evs.as_bytes());
                    }
                    let _ = stream.flush();
                }
                ("POST", p) if p.starts_with("/api/session/") && p.ends_with("/prompt") => {
                    {
                        let (lock, cvar) = &*prompt_signal_clone;
                        let mut guard = lock.lock().unwrap();
                        guard.0 += 1;
                        guard.1 = raw.clone();
                        cvar.notify_all();
                    }
                    log_line(&log_copy, &format!("PROMPT_BODY:{raw}"));
                    write_http(stream, "204 No Content", "application/json", "");
                }
                ("POST", p) if p.starts_with("/api/session/") && p.ends_with("/interrupt") => {
                    log_line(&log_copy, &format!("INTERRUPT:{p}"));
                    write_http(
                        stream,
                        "200 OK",
                        "application/json",
                        r#"{"interrupted":true}"#,
                    );
                }
                ("GET", p) if p.starts_with("/api/session/") && p.ends_with("/message") => {
                    write_http(
                        stream,
                        "200 OK",
                        "application/json",
                        r#"{"data":[{"info":{"role":"assistant","status":"completed"},"parts":[{"type":"text","text":"done v2.7"}]}]}"#,
                    );
                }
                ("POST", p) if p.starts_with("/api/permission/") && p.ends_with("/reply") => {
                    log_line(&log_copy, &format!("PERM_REPLY:{p}"));
                    write_http(stream, "200 OK", "application/json", r#"{"ok":true}"#);
                }
                _ => {
                    write_http(
                        stream,
                        "404 Not Found",
                        "application/json",
                        r#"{"error":"not found"}"#,
                    );
                }
            }
        });
    }
}
use std::io;
