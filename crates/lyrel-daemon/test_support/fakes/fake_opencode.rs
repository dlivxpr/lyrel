use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread;

pub fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--version") {
        println!("2.0.31");
        return;
    }
    let mut port: u16 = 0;
    let mut host = "127.0.0.1".to_string();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                if let Some(p) = args.get(i + 1) {
                    port = p.parse().unwrap_or(0);
                }
                i += 2;
            }
            "--hostname" => {
                if let Some(h) = args.get(i + 1) {
                    host = h.clone();
                }
                i += 2;
            }
            _ => i += 1,
        }
    }
    let listener = TcpListener::bind(format!("{host}:{port}")).expect("bind fake opencode");
    for conn in listener.incoming().flatten() {
        thread::spawn(move || handle(conn));
    }
}

fn handle(mut stream: std::net::TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    let path = parts.get(1).copied().unwrap_or("/");
    let mut content_len = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            content_len = v.trim().parse().unwrap_or(0);
        }
    }
    if content_len > 0 {
        let mut buf = vec![0u8; content_len];
        let _ = std::io::Read::read_exact(&mut reader, &mut buf);
    }

    match path {
        "/global/health" => write_json(&mut stream, 200, r#"{"healthy":true,"version":"2.0.31"}"#),
        "/plugin" => write_json(
            &mut stream,
            200,
            r#"{"ready":true,"plugins":[{"name":"lyrel-opencode-bridge","status":"ready"}]}"#,
        ),
        "/global/event" | "/event" => {
            let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n: ok\n\n";
            let _ = stream.write_all(hdr.as_bytes());
            let _ = stream.flush();
            thread::sleep(std::time::Duration::from_secs(2));
        }
        "/session" => write_json(&mut stream, 200, r#"{"id":"ses-managed-1"}"#),
        "/config/providers" => write_json(&mut stream, 200, r#"{"providers":[]}"#),
        _ => write_json(&mut stream, 404, r#"{"error":"not_found"}"#),
    }
}

fn write_json(stream: &mut std::net::TcpStream, status: u16, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}
