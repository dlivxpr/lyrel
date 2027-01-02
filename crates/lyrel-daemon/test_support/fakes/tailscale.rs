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
    let mode = env::var("FAKE_TS_MODE").unwrap_or_else(|_| "normal".to_owned());
    let log_path = env::var("FAKE_TS_LOG").unwrap_or_default();
    let pid_path = env::var("FAKE_TS_PID").unwrap_or_default();
    let status_file = env::var("FAKE_TS_STATUS_FILE").unwrap_or_default();
    let funnel_status_file = env::var("FAKE_TS_FUNNEL_STATUS_FILE").unwrap_or_default();
    log_line(&log_path, &format!("ARGS:{}", args.join(" ")));

    if args.as_slice() == ["status", "--json"] {
        if !status_file.is_empty()
            && let Ok(content) = fs::read_to_string(&status_file)
        {
            println!("{content}");
            return;
        }
        match mode.as_str() {
            "stopped" => {
                println!(
                    r#"{{"BackendState":"Stopped","Self":{{"DNSName":"node.ts.net.","CapMap":{{"funnel":true}}}}}}"#
                );
                return;
            }
            "no_cap" => {
                println!(
                    r#"{{"BackendState":"Running","Self":{{"DNSName":"node.ts.net.","CapMap":{{}}}}}}"#
                );
                return;
            }
            "bad_status_json" => {
                println!("not-json");
                return;
            }
            _ => {
                println!(
                    r#"{{"BackendState":"Running","Self":{{"DNSName":"dev-box.tail123.ts.net.","Capabilities":["https://tailscale.com/cap/funnel"]}}}}"#
                );
                return;
            }
        }
    }

    if args.as_slice() == ["funnel", "status", "--json"] {
        if !funnel_status_file.is_empty()
            && let Ok(content) = fs::read_to_string(&funnel_status_file)
        {
            println!("{content}");
            return;
        }
        match mode.as_str() {
            "funnel_status_fail" => {
                eprintln!("failed to query funnel status");
                std::process::exit(1);
            }
            "funnel_status_malformed" => {
                println!("{{bad json");
                return;
            }
            "port_443_busy" => {
                println!(
                    r#"{{"TCP":{{"443":{{"HTTPS":true}}}},"Web":{{"dev-box.tail123.ts.net:8443":{{}}}},"AllowFunnel":{{"dev-box.tail123.ts.net:443":true}}}}"#
                );
                return;
            }
            "all_ports_busy" => {
                println!(
                    r#"{{"TCP":{{"443":{{}},"8443":{{}}}},"AllowFunnel":{{"dev-box.tail123.ts.net:10000":true}}}}"#
                );
                return;
            }
            _ => {
                println!(r#"{{"TCP":{{}},"Web":{{}},"AllowFunnel":{{}}}}"#);
                return;
            }
        }
    }

    if args.first().map(String::as_str) == Some("funnel") {
        if args.iter().any(|a| a == "--bg") {
            eprintln!("FORBIDDEN --bg flag passed");
            std::process::exit(99);
        }
        if !pid_path.is_empty() {
            let _ = fs::write(&pid_path, std::process::id().to_string());
        }
        println!("Available on the internet:");
        println!("https://dev-box.tail123.ts.net/");
        let _ = io::stdout().flush();
        thread::sleep(Duration::from_secs(60));
        return;
    }

    eprintln!("unexpected args: {args:?}");
    std::process::exit(2);
}
