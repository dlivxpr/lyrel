//! Interactive PTY fixture for M3a #616 Seam 1 integration tests
//! (Holder memory-state handover, mid-chunk TSP freeze/replay, OSC 7501,
//! and OSC 133 Command Lenses).

use std::io::{self, BufRead, Write};
use std::path::PathBuf;

fn main() {
    let marker_path = std::env::args().nth(1).map(PathBuf::from);
    let stdin = io::stdin();
    let mut stdout = io::stdout();

    let _ = write!(stdout, "FIXTURE_READY\r\n");
    let _ = stdout.flush();

    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line == "exit" {
            break;
        }
        if let Some(token) = line.strip_prefix("ping ") {
            let _ = write!(stdout, "PONG {token}\r\n");
            let _ = stdout.flush();
            continue;
        }
        if let Some(size_str) = line.strip_prefix("big_surface ") {
            let target_bytes: usize = size_str.parse().unwrap_or(3 * 1024 * 1024);
            // Open a flow surface and stream multiple frames so total in-memory
            // TSP surface state exceeds target_bytes (e.g. > 2.25 MiB).
            let _ = write!(
                stdout,
                "\x1b_tsp;o;{{\"id\":\"big-surface\",\"mode\":\"flow\",\"title\":\"Big Surface\",\"listen\":false}}\x1b\\"
            );
            let chunk_size = 4096;
            let count = target_bytes.div_ceil(chunk_size);
            let payload = "X".repeat(chunk_size);
            for i in 0..count {
                let seq = i + 1;
                let _ = write!(
                    stdout,
                    "\x1b_tsp;f;{{\"sf\":\"big-surface\",\"s\":{seq},\"ops\":[[\"add\",\"n{i}\",\"main\",null,{{\"id\":\"n{i}\",\"k\":\"text\",\"p\":{{\"text\":\"{payload}\"}}}}]]}}\x1b\\"
                );
                if i % 16 == 15 {
                    let _ = stdout.flush();
                }
            }
            let _ = write!(
                stdout,
                "\x1b_tsp;x;{{\"id\":\"big-surface\",\"keep\":true}}\x1b\\"
            );
            let _ = write!(stdout, "BIG_SURFACE_READY\r\n");
            let _ = stdout.flush();
            continue;
        }
        if line == "mid_chunk_start" {
            let _ = write!(
                stdout,
                "\x1b_tsp;o;{{\"id\":\"chunked-sf\",\"mode\":\"flow\",\"title\":\"Chunked\",\"listen\":false}}\x1b\\"
            );
            let _ = write!(
                stdout,
                "\x1b_tsp;f;{{\"sf\":\"chunked-sf\",\"s\":1,\"ops\":[[\"add\",\"t1\",\"main\",null,{{\"id\":\"t1\",\"k\":\"text\",\"p\":{{\"text\":\"before-cut\"}}}}]]}}\x1b\\"
            );
            let _ = write!(stdout, "CHUNK_PRE_READY\r\n");
            let _ = stdout.flush();
            // Immediately emit chunk 1 with m=1 (incomplete chunked TSP sequence).
            let _ = write!(
                stdout,
                "\x1b_tsp;f;c=chk1;m=1;{{\"sf\":\"chunked-sf\",\"s\":2,\"ops\":[[\"add\",\"t2\",\"main\",null,{{\"id\":\"t2\",\"k\":\"text\",\"p\":{{\"text\":\"\x1b\\"
            );
            let _ = stdout.flush();
            if let Some(path) = &marker_path {
                let _ = std::fs::write(path, b"chunk1-sent");
            }
            continue;
        }
        if line == "mid_chunk_finish" {
            let _ = write!(
                stdout,
                "\x1b_tsp;f;c=chk1;m=0;after-cut-complete\"}}}}]]}}\x1b\\"
            );
            let _ = write!(stdout, "CHUNK_POST_READY\r\n");
            let _ = stdout.flush();
            continue;
        }
        if let Some(body) = line.strip_prefix("osc7501 ") {
            let _ = write!(stdout, "\x1b]7501;{body}\x1b\\");
            let _ = write!(stdout, "OSC7501_SENT\r\n");
            let _ = stdout.flush();
            continue;
        }
        if let Some(rest) = line.strip_prefix("osc133 ") {
            let (kind, cmdline) = rest.split_once(' ').unwrap_or((rest, ""));
            let _ = write!(stdout, "\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\{cmdline}\r\n");
            let _ = write!(stdout, "\x1b]133;C;cmdline={cmdline}\x1b\\");
            match kind {
                "git_status" => {
                    let _ = write!(
                        stdout,
                        "On branch main\r\nChanges not staged for commit:\r\n\tmodified:   src/lib.rs\r\nUntracked files:\r\n\tnotes.txt\r\n"
                    );
                }
                "cargo_test" => {
                    let _ = write!(
                        stdout,
                        "running 2 tests\r\ntest alpha ... ok\r\ntest beta ... ok\r\n\r\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\r\n"
                    );
                }
                "json" => {
                    let _ = write!(
                        stdout,
                        "{{\"service\":\"lyrel\",\"healthy\":true,\"workers\":4}}\r\n"
                    );
                }
                "alt_screen_mid" => {
                    let _ = write!(stdout, "On branch main\r\n");
                    let _ = stdout.flush();
                    // Enter alt-screen mid-command, then leave alt-screen before 133;D.
                    let _ = write!(stdout, "\x1b[?1049hALT_SCREEN_CONTENT\x1b[?1049l");
                    let _ = write!(stdout, "modified:   src/lib.rs\r\n");
                }
                _ => {
                    let _ = write!(stdout, "plain output line\r\n");
                }
            }
            let _ = write!(stdout, "\x1b]133;D;0\x1b\\");
            let _ = write!(stdout, "CMD_DONE\r\n");
            let _ = stdout.flush();
            continue;
        }
    }
}
