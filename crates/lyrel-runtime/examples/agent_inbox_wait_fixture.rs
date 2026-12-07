//! Real-PTY multi-process fixture for M3c #617 Seam 1 integration tests.

use std::io::{self, BufRead, Read, Write};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use lyrel_foundation::core::program_resume::{PaneResumeToken, format_osc_7577_set};
use sha2::{Digest, Sha256};

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn emit_osc7577_lyrel(marker: &str) {
    let secret = std::env::var("LYREL_RESUME_TOKEN").expect("LYREL_RESUME_TOKEN set by holder");
    let exe = std::env::current_exe()
        .expect("current_exe")
        .to_string_lossy()
        .into_owned();
    let cwd = std::env::current_dir()
        .expect("current_dir")
        .to_string_lossy()
        .into_owned();
    let token = PaneResumeToken::from_secret(secret);
    let argv = vec![exe, "--marker".into(), marker.to_owned()];
    let seq = format_osc_7577_set(
        &token,
        std::process::id(),
        unix_now_secs(),
        Some(&cwd),
        &argv,
    );
    let mut out = io::stdout().lock();
    let _ = out.write_all(seq.as_bytes());
    let _ = out.write_all(b"OSC7577_LYREL_SENT\r\n");
    let _ = out.flush();
    loop {
        std::thread::sleep(Duration::from_secs(60));
    }
}

fn emit_osc7577_rex(marker: &str) {
    let rex_secret = std::env::var("OSC7577_TOKEN").expect("OSC7577_TOKEN set by holder");
    let exe = std::env::current_exe()
        .expect("current_exe")
        .to_string_lossy()
        .into_owned();
    let cwd = std::env::current_dir()
        .expect("current_dir")
        .to_string_lossy()
        .into_owned();
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s.as_bytes());
    let argv = format!("{},{},{}", b64(&exe), b64("--marker"), b64(marker));
    let body = format!(
        "pid={}:time={}:cwd={}:argv={}",
        std::process::id(),
        unix_now_secs(),
        b64(&cwd),
        argv
    );
    let mut mac = Sha256::new();
    mac.update(body.as_bytes());
    mac.update(b":");
    mac.update(rex_secret.as_bytes());
    let digest = mac.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    let seq = format!("\x1b]7577;{body}:mac={hex}\x07");
    let mut out = io::stdout().lock();
    let _ = out.write_all(seq.as_bytes());
    let _ = out.write_all(b"OSC7577_REX_SENT\r\n");
    let _ = out.flush();
    loop {
        std::thread::sleep(Duration::from_secs(60));
    }
}

#[cfg(windows)]
fn enable_raw_stdin() {
    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_VIRTUAL_TERMINAL_INPUT, GetConsoleMode,
        GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
    };
    unsafe {
        let handle = GetStdHandle(STD_INPUT_HANDLE);
        let mut mode: u32 = 0;
        if GetConsoleMode(handle, &mut mode) != 0 {
            let new_mode =
                (mode & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT)) | ENABLE_VIRTUAL_TERMINAL_INPUT;
            let _ = SetConsoleMode(handle, new_mode);
        }
    }
}

#[cfg(unix)]
fn enable_raw_stdin() {
    use std::os::unix::io::AsRawFd as _;
    unsafe {
        let fd = io::stdin().as_raw_fd();
        let mut termios: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut termios) == 0 {
            termios.c_lflag &= !(libc::ICANON | libc::ECHO);
            termios.c_cc[libc::VMIN] = 1;
            termios.c_cc[libc::VTIME] = 0;
            let _ = libc::tcsetattr(fd, libc::TCSANOW, &termios);
        }
    }
}

#[cfg(not(any(windows, unix)))]
fn enable_raw_stdin() {}

fn run_tsp_sendable() {
    enable_raw_stdin();
    let mut out = io::stdout().lock();
    // Negotiate features: ["send"] and open a sendable surface.
    let hello = "\x1b_tsp;q;{\"q\":\"hello\",\"v\":1,\"features\":[\"send\"]}\x1b\\";
    let open = "\x1b_tsp;o;{\"id\":\"draft-sf\",\"mode\":\"inline\",\"title\":\"Draft\",\"listen\":true,\"sendable\":true}\x1b\\";
    let _ = out.write_all(hello.as_bytes());
    let _ = out.write_all(open.as_bytes());
    let _ = out.write_all(b"TSP_SENDABLE_READY\r\n");
    let _ = out.flush();
    drop(out);

    let mut stdin = io::stdin().lock();
    let mut buf = [0u8; 4096];
    let mut acc = String::new();
    while let Ok(n) = stdin.read(&mut buf) {
        if n == 0 {
            break;
        }
        acc.push_str(&String::from_utf8_lossy(&buf[..n]));
        if acc.contains("\"ev\":\"send\"") {
            let mut out = io::stdout().lock();
            let sanitized = acc.replace(['\x1b', '\x07', '\r', '\n'], " ");
            let _ = write!(out, "TSP_SEND_RECEIVED:{sanitized}\r\n");
            let _ = out.flush();
            acc.clear();
        }
    }
}

fn run_interactive() {
    {
        let mut out = io::stdout().lock();
        let _ = out.write_all(b"FIXTURE_READY\r\n");
        let _ = out.flush();
    }
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let cmd = line.trim();
        let mut out = io::stdout().lock();
        match cmd {
            "OSC133_RUN" => {
                let _ = out.write_all(b"\x1b]133;C\x07OSC133_RUNNING\r\n");
            }
            "OSC133_DONE" => {
                let _ = out.write_all(b"\x1b]133;D;0\x07OSC133_FINISHED\r\n");
            }
            "OSC7501_WORK" => {
                let _ = out.write_all(
                    b"\x1b]7501;state=working;app=agent;message=working-7501\x07OSC7501_WORKING\r\n",
                );
            }
            "OSC7501_DONE" => {
                let _ = out.write_all(
                    b"\x1b]7501;state=done;app=agent;message=done-7501\x07OSC7501_FINISHED\r\n",
                );
            }
            "OSC7501_CLEAR" => {
                let _ = out.write_all(b"\x1b]7501;state=clear\x07OSC7501_CLEARED\r\n");
            }
            "ALT_ON" => {
                let _ = out.write_all(b"\x1b[?1049hALT_ACTIVE\r\n");
            }
            "ALT_OFF" => {
                let _ = out.write_all(b"\x1b[?1049lALT_INACTIVE\r\n");
            }
            "STREAM_BUSY" => {
                let _ = out.write_all(b"BUSY_START\r\n");
                let _ = out.flush();
                drop(out);
                std::thread::spawn(|| {
                    for i in 0..20 {
                        {
                            let mut out = io::stdout().lock();
                            let _ = write!(out, "BUSY_{i}\r\n");
                            let _ = out.flush();
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    let mut out = io::stdout().lock();
                    let _ = out.write_all(b"BUSY_DONE\r\n");
                    let _ = out.flush();
                });
                continue;
            }
            "EXIT" => {
                let _ = out.write_all(b"EXITING\r\n");
                let _ = out.flush();
                std::process::exit(0);
            }
            other => {
                let _ = write!(out, "LINE:{other}\r\n");
            }
        }
        let _ = out.flush();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--marker") => {
            let path = args.get(1).expect("marker path");
            std::fs::write(path, "COLD_RESUMED").expect("write cold resume marker");
            std::process::exit(0);
        }
        Some("--emit-osc7577-lyrel") => {
            let marker = args.get(1).expect("marker path");
            emit_osc7577_lyrel(marker);
        }
        Some("--emit-osc7577-rex") => {
            let marker = args.get(1).expect("marker path");
            emit_osc7577_rex(marker);
        }
        Some("--tsp-sendable") => {
            run_tsp_sendable();
        }
        Some("--short-exit") => {
            let code = args.get(1).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
            let mut out = io::stdout().lock();
            let _ = out.write_all(b"SHORT_EXIT_START\r\n");
            let _ = out.flush();
            std::process::exit(code);
        }
        _ => run_interactive(),
    }
}
