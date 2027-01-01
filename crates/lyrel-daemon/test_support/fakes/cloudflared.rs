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
    let mode = env::var("FAKE_CF_MODE").unwrap_or_else(|_| "normal".to_owned());
    let log_path = env::var("FAKE_CF_LOG").unwrap_or_default();
    let pid_path = env::var("FAKE_CF_PID").unwrap_or_default();
    let marker = args.join(" ");
    log_line(&log_path, &format!("ARGS:{marker}"));

    if args.len() == 1 && args[0] == "--version" {
        if mode == "unavailable" {
            eprintln!("cloudflared unavailable");
            std::process::exit(1);
        }
        println!("cloudflared version 2026.1.0 (built fake)");
        return;
    }

    if !pid_path.is_empty() {
        let _ = fs::write(&pid_path, std::process::id().to_string());
    }

    match mode.as_str() {
        "api_echo_then_real" => {
            eprintln!("ERR failed to contact https://api.trycloudflare.com/tunnel");
            eprintln!("INF +------------------------------------------------------------+");
            eprintln!("INF |  https://real-quick-123.trycloudflare.com                  |");
            eprintln!("INF +------------------------------------------------------------+");
            let _ = io::stderr().flush();
            thread::sleep(Duration::from_secs(60));
        }
        "api_echo_only" => {
            eprintln!("ERR https://api.trycloudflare.com/tunnel returned 500");
            let _ = io::stderr().flush();
            thread::sleep(Duration::from_secs(60));
        }
        "stdout_url" => {
            println!("https://From-Stdout-42.trycloudflare.com");
            let _ = io::stdout().flush();
            thread::sleep(Duration::from_secs(60));
        }
        "crash_after_ready" => {
            let crash_flag = env::var("FAKE_CF_CRASH_FLAG").unwrap_or_default();
            if crash_flag.is_empty() || !std::path::Path::new(&crash_flag).exists() {
                if !crash_flag.is_empty() {
                    let _ = fs::write(&crash_flag, "1");
                }
                eprintln!("https://ephemeral-crash.trycloudflare.com");
                let _ = io::stderr().flush();
                thread::sleep(Duration::from_millis(150));
                std::process::exit(2);
            } else {
                eprintln!("https://ephemeral-recovered.trycloudflare.com");
                let _ = io::stderr().flush();
                thread::sleep(Duration::from_secs(60));
            }
        }
        "exit_before_ready" => {
            eprintln!("fatal tunnel startup failure");
            let _ = io::stderr().flush();
            std::process::exit(1);
        }
        _ => {
            eprintln!("INF Thank you for trying Cloudflare Tunnel.");
            eprintln!("INF |  https://quick-tunnel-ok.trycloudflare.com                 |");
            let _ = io::stderr().flush();
            thread::sleep(Duration::from_secs(60));
        }
    }
}
