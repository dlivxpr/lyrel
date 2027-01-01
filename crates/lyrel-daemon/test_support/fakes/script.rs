use std::env;
use std::fs;
use std::io::{self, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

fn print_env() {
    for key in [
        "PORT",
        "LYREL_SERVICE_PORT",
        "LYREL_WORKSPACE_ID",
        "LYREL_WORKTREE_PATH",
        "LYREL_SCRIPT_NAME",
    ] {
        if let Ok(v) = env::var(key) {
            println!("ENV:{key}={v}");
        }
    }
    let _ = io::stdout().flush();
}

pub fn run() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("print_and_exit");
    match mode {
        "print_and_exit" => {
            print_env();
            eprintln!("STDERR:hello-from-script");
            let _ = io::stderr().flush();
            let code: i32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            std::process::exit(code);
        }
        "port_script" => {
            let preferred: Option<u16> = args.get(1).and_then(|s| s.parse().ok());
            if let Some(p) = preferred {
                println!("{p}");
            } else {
                let l = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
                println!("{}", l.local_addr().unwrap().port());
            }
        }
        "bad_port_script" => {
            println!("not-a-valid-port");
        }
        "noisy_output" => {
            let chunk = "X".repeat(1024);
            for i in 0..200 {
                println!("LINE-{i:04}:{chunk}");
            }
            let _ = io::stdout().flush();
            eprintln!("FINAL-STDERR-MARKER");
            let _ = io::stderr().flush();
        }
        "serve_tcp" => {
            print_env();
            let port: u16 = env::var("PORT")
                .expect("PORT env required")
                .parse()
                .expect("valid PORT");
            let stop_file = args.get(1).cloned().unwrap_or_default();
            let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind service port");
            listener.set_nonblocking(true).ok();
            println!("READY:{port}");
            let _ = io::stdout().flush();
            let mut listener_opt = Some(listener);
            loop {
                if !stop_file.is_empty() && fs::metadata(&stop_file).is_ok() {
                    listener_opt = None;
                }
                if let Some(ref l) = listener_opt {
                    let _ = l.accept();
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        "no_listen_stay_alive" => {
            print_env();
            let exit_flag = args.get(1).cloned().unwrap_or_default();
            loop {
                if !exit_flag.is_empty() && fs::metadata(&exit_flag).is_ok() {
                    std::process::exit(3);
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
        "serve_until_flag_then_exit" => {
            print_env();
            let port: u16 = env::var("PORT")
                .expect("PORT env required")
                .parse()
                .expect("valid PORT");
            let flag = args.get(1).cloned().unwrap_or_default();
            let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind service port");
            listener.set_nonblocking(true).ok();
            println!("READY:{port}");
            let _ = io::stdout().flush();
            loop {
                let _ = listener.accept();
                if !flag.is_empty() && fs::metadata(&flag).is_ok() {
                    std::process::exit(7);
                }
                thread::sleep(Duration::from_millis(15));
            }
        }
        "sleep_forever" => {
            print_env();
            if let Some(pid_file) = args.get(1) {
                let _ = fs::write(pid_file, std::process::id().to_string());
            }
            thread::sleep(Duration::from_secs(60));
        }
        other => {
            eprintln!("unknown mode: {other}");
            std::process::exit(2);
        }
    }
}
