use std::io::{self, Write};
use std::thread;
use std::time::Duration;

pub fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        println!("0.0.0");
        return;
    }
    match args[0].as_str() {
        "version" => {
            println!("1.2.3-fake");
        }
        "check" => {
            println!("2.0.0-fake");
        }
        "update-big" => {
            let chunk = "A".repeat(4096);
            let mut out = io::stdout();
            for _ in 0..32 {
                let _ = out.write_all(chunk.as_bytes());
            }
            let _ = out.flush();
        }
        "update-slow" => {
            println!("started");
            let _ = io::stdout().flush();
            thread::sleep(Duration::from_secs(30));
            println!("done");
        }
        "echo-args" => {
            // Proves shell: false preserves spaces & quotes verbatim.
            for a in &args[1..] {
                println!("ARG:{a}");
            }
        }
        "sleep-forever" => {
            thread::sleep(Duration::from_secs(60));
        }
        other => {
            eprintln!("unknown:{other}");
            std::process::exit(2);
        }
    }
}
