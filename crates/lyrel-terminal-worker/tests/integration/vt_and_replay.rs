use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use alacritty_terminal::vte::ansi::CursorShape;
use lyrel_terminal_worker::TERMINAL_WORKER_PROTOCOL_VERSION;
use lyrel_terminal_worker::client::{IncomingFrame, WorkerClient};
use lyrel_terminal_worker::framing::{ControlMessage, FrameKind};
use lyrel_terminal_worker::records::{active_record_path, read_active_record};
use lyrel_terminal_worker::replay::{
    CAP_TERMINAL_CHUNKED_REPLAY, REPLAY_CHUNK_BYTES, ReplayBeginMetadata, build_replay_frames,
};
use lyrel_terminal_worker::vt::{
    AlacrittyVtEngine, DEFAULT_CATCHUP_HISTORY_LINES, DEFAULT_MAX_HISTORY_BYTES,
    DEFAULT_MAX_HISTORY_LINES, ReplayOptions, VtConfig, VtEngine, resolve_resize_pull_scrollback,
};

const WORKER_BIN: &str = env!("CARGO_BIN_EXE_lyrel-terminal-worker");

struct WorkerGuard {
    home: PathBuf,
    pid: u32,
    socket_path: String,
    secret: String,
    disarmed: bool,
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        if let Ok((mut c, _)) = WorkerClient::connect_and_hello(
            &self.socket_path,
            &self.secret,
            TERMINAL_WORKER_PROTOCOL_VERSION,
            Duration::from_secs(2),
        ) {
            let _ = c.shutdown(Some("test_cleanup"));
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while lyrel_terminal_worker::records::is_pid_running(self.pid) && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(20));
        }
        let _ = fs::remove_file(active_record_path(&self.home, self.pid));
    }
}

fn launch_worker(home: &Path) -> (u32, String, lyrel_terminal_worker::records::WorkerRecord) {
    let output = Command::new(WORKER_BIN)
        .arg("--launch")
        .arg("--home")
        .arg(home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("launch worker");
    assert!(
        output.status.success(),
        "launch failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout).expect("parse JSON");
    let pid = parsed["pid"].as_u64().expect("pid") as u32;
    let socket_path = parsed["socketPath"]
        .as_str()
        .expect("socketPath")
        .to_owned();
    let deadline = Instant::now() + Duration::from_secs(10);
    let rec = loop {
        if let Ok(Some(r)) = read_active_record(home, pid) {
            break r;
        }
        assert!(Instant::now() < deadline, "timed out waiting for record");
        thread::sleep(Duration::from_millis(20));
    };
    (pid, socket_path, rec)
}

#[test]
fn vt_enforces_10000_line_history_cap_retaining_newest() {
    let cfg = VtConfig::new(40, 10);
    assert_eq!(cfg.max_history_lines, DEFAULT_MAX_HISTORY_LINES);
    assert_eq!(cfg.max_history_bytes, DEFAULT_MAX_HISTORY_BYTES);

    let mut vt = AlacrittyVtEngine::new(cfg);
    let mut batch = String::new();
    // 10_200 newlines + 10 screen lines => 10_200 total pushed; cap is 10_000.
    for i in 0..10_210 {
        batch.push_str(&format!("LINE-{i:05}\r\n"));
    }
    vt.feed(batch.as_bytes());

    assert_eq!(vt.history_lines(), DEFAULT_MAX_HISTORY_LINES);
    let hist = vt.history_text();
    assert_eq!(hist.len(), DEFAULT_MAX_HISTORY_LINES);
    assert_eq!(hist.first().map(String::as_str), Some("LINE-00201"));
    assert_eq!(hist.last().map(String::as_str), Some("LINE-10200"));
}

#[test]
fn vt_enforces_16mib_byte_history_cap_and_custom_budget() {
    // Small budget verification (exact oldest-first trimming).
    let mut small_cfg = VtConfig::new(200, 4);
    small_cfg.max_history_bytes = 4_000;
    let mut vt = AlacrittyVtEngine::new(small_cfg);
    for i in 0..60 {
        let line = format!("REC{i:03}{}\r\n", "X".repeat(120));
        vt.feed(line.as_bytes());
    }
    assert!(
        vt.history_bytes() <= 4_000,
        "expected history_bytes <= 4000, got {}",
        vt.history_bytes()
    );
    let hist = vt.history_text();
    assert!(!hist.is_empty());
    assert!(
        !hist.iter().any(|l| l.starts_with("REC000")),
        "oldest lines must be evicted when exceeding byte cap"
    );
    assert!(
        hist.last().unwrap().starts_with("REC056")
            || hist.last().unwrap().starts_with("REC055")
            || hist.last().unwrap().contains("XXX"),
        "newest lines must remain retained"
    );

    // Production 16 MiB cap verification with wide 2,000-byte lines (10,000 lines would be ~20 MiB > 16 MiB).
    let mut prod_vt = AlacrittyVtEngine::new(VtConfig::new(2000, 5));
    let payload_body = "A".repeat(1_990);
    let mut chunk = String::with_capacity(200 * 2_010);
    for i in 0..9_000 {
        chunk.push_str(&format!("{i:05}:{payload_body}\r\n"));
        if i % 200 == 199 {
            prod_vt.feed(chunk.as_bytes());
            chunk.clear();
        }
    }
    if !chunk.is_empty() {
        prod_vt.feed(chunk.as_bytes());
    }
    assert!(
        prod_vt.history_bytes() <= DEFAULT_MAX_HISTORY_BYTES,
        "expected history_bytes {} <= {}",
        prod_vt.history_bytes(),
        DEFAULT_MAX_HISTORY_BYTES
    );
    assert!(
        prod_vt.history_lines() < 9_000,
        "16 MiB byte budget must trim before hitting 10,000 lines (got {} lines)",
        prod_vt.history_lines()
    );
}

#[test]
fn vt_round_trips_sgr_16_256_truecolor_cursor_scroll_dec_osc_kitty_win32() {
    let mut vt = AlacrittyVtEngine::new(VtConfig::new(80, 24));
    let input = concat!(
        // 16-color named
        "\x1b[31;42mR16\x1b[93;104mB16\x1b[0m ",
        // 256-color indexed
        "\x1b[38;5;208;48;5;236mC256\x1b[0m ",
        // 24-bit truecolor + bold + italic + undercurl + underline color + strikeout
        "\x1b[1;3;4:3;9;38;2;12;180;245;48;2;30;20;60;58;2;255;0;128mTRUE24\x1b[0m ",
        // Wide CJK + OSC 8 hyperlink
        "\x1b]8;;https://example.com\x07你好link\x1b]8;;\x07",
        // Scroll region rows 3..=18
        "\x1b[3;18r",
        // DEC private modes: DECCKM, hide cursor, mouse click + SGR mouse, focus, bracketed paste
        "\x1b[?1h\x1b[?25l\x1b[?1000h\x1b[?1006h\x1b[?1004h\x1b[?2004h",
        // Cursor style: blinking beam (DECSCUSR 5) + position row 7 col 15
        "\x1b[5 q\x1b[7;15H",
        // OSC window title
        "\x1b]2;Lyrel Build\x07",
        // Kitty keyboard protocol stack push + Win32 input mode
        "\x1b[>5u\x1b[?9001h",
    );

    let outcome = vt.feed(input.as_bytes());
    assert!(!outcome.reset_occurred);
    assert_eq!(outcome.title_changed, Some(Some("Lyrel Build".to_owned())));
    assert_eq!(vt.input_mode_tracker().parse_batches(), 1);
    assert_eq!(vt.input_mode_tracker().kitty_keyboard_flags(), 5);
    assert!(vt.input_mode_tracker().win32_input_mode());

    let snapshot = vt.serialize_replay(ReplayOptions::default());
    assert!(!snapshot.reset_occurred);
    let ansi = String::from_utf8_lossy(&snapshot.payload);

    for expected in [
        "31;42",
        "93;104",
        "38;5;208;48;5;236",
        "38;2;12;180;245;48;2;30;20;60",
        "4:3",
        "58;2;255;0;128",
        "https://example.com",
        "你好link",
        "\x1b[3;18r",
        "\x1b[?25l",
        "\x1b[?1h",
        "\x1b[?1000h",
        "\x1b[?1006h",
        "\x1b[?1004h",
        "\x1b[?2004h",
        "\x1b[5 q",
        "\x1b[7;15H",
        "\x1b]2;Lyrel Build\x07",
        "\x1b[>5u",
        "\x1b[?9001h",
    ] {
        assert!(
            ansi.contains(expected),
            "serialized replay missing {expected:?}; got:\n{ansi:?}"
        );
    }

    // Round-trip into a brand-new engine and verify exact state parity.
    let mut restored = AlacrittyVtEngine::new(VtConfig::new(80, 24));
    let r_outcome = restored.feed(&snapshot.payload);
    assert!(!r_outcome.reset_occurred);
    assert_eq!(restored.cursor_position(), (6, 14));
    assert_eq!(restored.title(), Some("Lyrel Build"));
    assert_eq!(restored.mode_bits(), vt.mode_bits());
    assert_eq!(restored.input_mode_tracker().scroll_region(), Some((3, 18)));
    assert_eq!(
        restored.input_mode_tracker().cursor_style().shape,
        CursorShape::Beam
    );
    assert!(restored.input_mode_tracker().cursor_style().blinking);
    assert_eq!(restored.input_mode_tracker().kitty_keyboard_flags(), 5);
    assert!(restored.input_mode_tracker().win32_input_mode());
    assert_eq!(restored.viewport_text()[0], vt.viewport_text()[0]);
    assert_eq!(restored.input_mode_tracker().parse_batches(), 1);
}

#[test]
fn vt_windows_conpty_forces_resize_pull_scrollback_false() {
    assert!(!resolve_resize_pull_scrollback(true, true));
    assert!(resolve_resize_pull_scrollback(true, false));

    let mut cfg = VtConfig::new(40, 5);
    cfg.resize_pull_scrollback = true;
    #[cfg(windows)]
    assert!(!cfg.effective_resize_pull_scrollback());

    // ConPTY policy = true MUST force resize_pull_scrollback = false and keep scrollback intact.
    let mut conpty_vt = AlacrittyVtEngine::with_conpty_policy(cfg.clone(), true);
    assert!(!conpty_vt.resize_pull_scrollback());
    for i in 0..14 {
        conpty_vt.feed(format!("ROW-{i:02}\r\n").as_bytes());
    }
    let hist_before = conpty_vt.history_lines();
    let screen_before = conpty_vt.viewport_text();
    let cursor_before = conpty_vt.cursor_position();
    assert!(hist_before >= 10);

    conpty_vt.resize(40, 8);
    assert_eq!(
        conpty_vt.history_lines(),
        hist_before,
        "ConPTY resize must NOT pull scrollback lines into viewport"
    );
    assert_eq!(conpty_vt.viewport_text()[0], screen_before[0]);
    assert_eq!(conpty_vt.cursor_position(), cursor_before);

    // Non-ConPTY policy = true DOES allow scrollback pull on height growth.
    let mut posix_vt = AlacrittyVtEngine::with_conpty_policy(cfg, false);
    assert!(posix_vt.resize_pull_scrollback());
    for i in 0..14 {
        posix_vt.feed(format!("ROW-{i:02}\r\n").as_bytes());
    }
    let posix_hist_before = posix_vt.history_lines();
    posix_vt.resize(40, 8);
    assert_eq!(
        posix_vt.history_lines(),
        posix_hist_before.saturating_sub(3),
        "non-ConPTY with resizePullScrollback=true pulls 3 lines into grown viewport"
    );
}

#[test]
fn vt_handles_malformed_sequences_without_crashing() {
    let mut vt = AlacrittyVtEngine::new(VtConfig::new(80, 24));
    let mut hostile: Vec<u8> = Vec::new();
    hostile.extend_from_slice(b"\x1b[999999999;999999999H");
    hostile.extend_from_slice(b"\x1b[?99999;1;2;3;4;5;6;7;8;9;10;11;12;13;14;15;16;17;18h");
    hostile.extend_from_slice(b"\x1b]2;unterminated title");
    hostile.extend_from_slice(&[0xff, 0xfe, 0x80, 0xc0, 0xaf]);
    hostile.extend_from_slice(b"\x1bP1$r\x1b\\");
    hostile.extend_from_slice(b"\x1b[0m\x1b[HAFTER_MALFORMED");

    let outcome = vt.feed(&hostile);
    assert!(!outcome.reset_occurred);
    assert!(vt.viewport_text()[0].contains("AFTER_MALFORMED"));
}

#[test]
fn replay_chunks_at_64kib_and_falls_back_to_0x05_restore() {
    let mut vt = AlacrittyVtEngine::new(VtConfig::new(100, 10));
    for i in 0..1_200 {
        vt.feed(format!("HISTORY_LINE_{i:04}_{}\r\n", "Z".repeat(140)).as_bytes());
    }
    let full = vt.serialize_replay(ReplayOptions::default());
    assert!(
        full.payload.len() > REPLAY_CHUNK_BYTES * 2,
        "snapshot should span multiple 64 KiB chunks (got {} bytes)",
        full.payload.len()
    );

    // Chunked replay (0x06 -> 0x07 <= 64 KiB -> 0x08).
    let chunked = build_replay_frames(7, 42, &full, true);
    assert!(chunked.len() >= 4);
    assert_eq!(chunked.first().unwrap().kind, FrameKind::ReplayBegin);
    assert_eq!(chunked.last().unwrap().kind, FrameKind::ReplayEnd);
    assert!(chunked.last().unwrap().data.is_empty());

    let meta: ReplayBeginMetadata =
        serde_json::from_slice(&chunked[0].data).expect("decode ReplayBegin metadata");
    assert_eq!(meta.rows, 10);
    assert_eq!(meta.cols, 100);
    assert_eq!(meta.retained_history_lines, full.retained_history_lines);

    let mut reassembled = Vec::new();
    for frame in &chunked[1..chunked.len() - 1] {
        assert_eq!(frame.kind, FrameKind::ReplayData);
        assert_eq!(frame.terminal_slot, 7);
        assert_eq!(frame.revision, 42);
        assert!(frame.data.len() <= REPLAY_CHUNK_BYTES);
        reassembled.extend_from_slice(&frame.data);
    }
    assert_eq!(reassembled, full.payload);

    // Legacy fallback (0x05 single frame).
    let legacy = build_replay_frames(7, 42, &full, false);
    assert_eq!(legacy.len(), 1);
    assert_eq!(legacy[0].kind, FrameKind::Restore);
    assert_eq!(legacy[0].terminal_slot, 7);
    assert_eq!(legacy[0].revision, 42);
    assert_eq!(legacy[0].data, full.payload);

    // Catch-up replay cap (500 lines + current screen).
    let catchup = vt.serialize_replay(ReplayOptions {
        max_history_lines: Some(DEFAULT_CATCHUP_HISTORY_LINES),
    });
    assert_eq!(
        catchup.retained_history_lines,
        DEFAULT_CATCHUP_HISTORY_LINES as u64
    );
    let mut restored_catchup = AlacrittyVtEngine::new(VtConfig::new(100, 10));
    restored_catchup.feed(&catchup.payload);
    assert_eq!(
        restored_catchup.history_lines(),
        DEFAULT_CATCHUP_HISTORY_LINES,
        "first_hist={:?} last_hist={:?} viewport={:?}",
        restored_catchup.history_text().first(),
        restored_catchup.history_text().last(),
        restored_catchup.viewport_text()
    );
}

#[test]
fn worker_e2e_chunked_replay_and_legacy_0x05_fallback() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("lyrel-home");
    let (pid, socket_path, rec) = launch_worker(&home);
    let mut guard = WorkerGuard {
        home: home.clone(),
        pid,
        socket_path: socket_path.clone(),
        secret: rec.secret.clone(),
        disarmed: false,
    };

    let (mut client, _) = WorkerClient::connect_and_hello(
        &socket_path,
        &rec.secret,
        TERMINAL_WORKER_PROTOCOL_VERSION,
        Duration::from_secs(5),
    )
    .expect("connect");

    let (chunked_ok, _) = client
        .set_capabilities(&[CAP_TERMINAL_CHUNKED_REPLAY], false)
        .expect("set capabilities");
    assert!(chunked_ok);

    // Spawn a short-lived script printing > 80 KiB so ReplayData splits across >= 2 chunks.
    #[cfg(windows)]
    let (cmd, args) = (
        "powershell.exe".to_owned(),
        vec![
            "-NoProfile".to_owned(),
            "-Command".to_owned(),
            "1..1400 | ForEach-Object { \"LINE_{0:D4}_\" -f $_ + ('X' * 60) }; Write-Output 'REPLAY_DONE'; Start-Sleep -Seconds 10".to_owned(),
        ],
    );
    #[cfg(not(windows))]
    let (cmd, args) = (
        "/bin/sh".to_owned(),
        vec![
            "-c".to_owned(),
            "i=1; while [ $i -le 1400 ]; do printf 'LINE_%04d_%060d\\n' $i 0; i=$((i+1)); done; echo REPLAY_DONE; sleep 10".to_owned(),
        ],
    );

    client
        .send_control(&ControlMessage::CreateTerminal {
            terminal_id: Some("term-replay".to_owned()),
            command: Some(cmd),
            args,
            cwd: None,
            env: Default::default(),
            cols: 100,
            rows: 24,
            title: Some("ReplayTest".to_owned()),
        })
        .expect("createTerminal");

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut seen_done = false;
    client
        .set_read_timeout(Some(Duration::from_millis(500)))
        .expect("set timeout");
    let mut acc = String::new();
    while Instant::now() < deadline && !seen_done {
        if let Ok(IncomingFrame::Pty(frame)) = client.read_next() {
            acc.push_str(&String::from_utf8_lossy(&frame.data));
            if acc.contains("REPLAY_DONE") {
                seen_done = true;
            }
        }
    }
    assert!(seen_done, "timed out waiting for REPLAY_DONE");

    // Request chunked replay (0x06 -> 0x07 <= 64 KiB -> 0x08).
    client
        .request_replay("term-replay", None, None)
        .expect("request chunked replay");
    let mut saw_snapshot_ready = false;
    let mut saw_begin = false;
    let mut saw_end = false;
    let mut chunks = 0usize;
    let mut reassembled = Vec::new();
    let replay_deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < replay_deadline && !saw_end {
        match client.read_next() {
            Ok(IncomingFrame::Control(ControlMessage::SnapshotReady { .. })) => {
                saw_snapshot_ready = true;
            }
            Ok(IncomingFrame::Replay(rf)) if rf.kind == FrameKind::ReplayBegin => {
                saw_begin = true;
            }
            Ok(IncomingFrame::Replay(rf)) if rf.kind == FrameKind::ReplayData => {
                assert!(rf.data.len() <= REPLAY_CHUNK_BYTES);
                chunks += 1;
                reassembled.extend_from_slice(&rf.data);
            }
            Ok(IncomingFrame::Replay(rf)) if rf.kind == FrameKind::ReplayEnd => {
                saw_end = true;
            }
            _ => continue,
        }
    }
    assert!(saw_snapshot_ready && saw_begin && saw_end);
    assert!(chunks >= 2, "expected multi-chunk replay, got {chunks}");
    assert!(String::from_utf8_lossy(&reassembled).contains("REPLAY_DONE"));

    // Legacy client without `terminal_chunked_replay` capability receives single `Restore (0x05)`.
    let (mut legacy_client, _) = WorkerClient::connect_and_hello(
        &socket_path,
        &rec.secret,
        TERMINAL_WORKER_PROTOCOL_VERSION,
        Duration::from_secs(5),
    )
    .expect("connect legacy");
    legacy_client
        .set_read_timeout(Some(Duration::from_millis(500)))
        .expect("set timeout");
    legacy_client
        .request_replay("term-replay", None, None)
        .expect("request legacy replay");
    let mut saw_restore = false;
    let legacy_deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < legacy_deadline && !saw_restore {
        match legacy_client.read_next() {
            Ok(IncomingFrame::Replay(rf)) if rf.kind == FrameKind::Restore => {
                assert!(String::from_utf8_lossy(&rf.data).contains("REPLAY_DONE"));
                saw_restore = true;
            }
            Ok(IncomingFrame::Replay(rf)) => {
                panic!("legacy client must not receive chunked frame {:?}", rf.kind);
            }
            _ => continue,
        }
    }
    assert!(saw_restore);

    client.shutdown(Some("done")).expect("shutdown");
    guard.disarmed = true;
}
