use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::thread;
use std::time::Duration;

fn log_line(path: &str, msg: &str) {
    if path.is_empty() {
        return;
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{msg}");
    }
}

pub fn run() {
    let args: Vec<String> = env::args().skip(1).collect();
    let log_path = env::var("FAKE_CF_LOG").unwrap_or_default();
    let pid_path = env::var("FAKE_CF_PID").unwrap_or_default();
    log_line(&log_path, &format!("ARGS:{}", args.join(" ")));

    if args.len() == 1 && args[0] == "--version" {
        println!("cloudflared version 2026.2.0 (fake)");
        return;
    }

    if !pid_path.is_empty() {
        let _ = fs::write(&pid_path, std::process::id().to_string());
    }
    eprintln!("INF | https://svc-quick-42.trycloudflare.com |");
    let _ = io::stderr().flush();
    thread::sleep(Duration::from_secs(60));
}
