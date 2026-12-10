//! Test fixture for `host.luau` `lyrel.process.exec` hardening tests.
//!
//! Modes:
//! - `echo <text>`: print one line and exit 0.
//! - `spam`: print ~2.2 MiB to stdout and exit 0 (exec must cap at 1 MiB).
//! - `hang`: sleep for 60 s (exec must kill within the active time budget).

use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("echo") => {
            println!("{}", args.get(1).map(String::as_str).unwrap_or(""));
        }
        Some("spam") => {
            let line = "spam-line-0123456789abcdef\n";
            let stdout = std::io::stdout();
            let mut out = stdout.lock();
            // 90_000 * 25 bytes = 2,250,000 bytes (~2.1 MiB) > 1 MiB cap.
            for _ in 0..90_000 {
                let _ = out.write_all(line.as_bytes());
            }
            let _ = out.flush();
        }
        Some("hang") => {
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
        _ => {
            eprintln!("host_exec_fixture: unknown mode");
            std::process::exit(2);
        }
    }
}
