use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use lyrel_terminal_worker::TERMINAL_WORKER_PROTOCOL_VERSION;
use lyrel_terminal_worker::client::{IncomingFrame, WorkerClient};
use lyrel_terminal_worker::framing::{CommandZonePhase, ControlMessage, FrameKind};
use lyrel_terminal_worker::input_mode::CursorShape;
use lyrel_terminal_worker::palette::{RgbColor, TerminalPaletteSpec};
use lyrel_terminal_worker::pty_manager::{PtyManager, SpawnTerminalParams};
use lyrel_terminal_worker::records::{active_record_path, read_active_record};
use lyrel_terminal_worker::replay::{
    CAP_TERMINAL_CHUNKED_REPLAY, REPLAY_CHUNK_BYTES, ReplayBeginMetadata, build_replay_frames,
};
use lyrel_terminal_worker::vt::{
    DEFAULT_CATCHUP_HISTORY_LINES, DEFAULT_GRAPHICS_TOTAL_LIMIT_BYTES, DEFAULT_MAX_HISTORY_BYTES,
    DEFAULT_MAX_HISTORY_LINES, ReplayOptions, RioVtEngine, VtCommandOutput, VtConfig, VtEngine,
    resolve_resize_pull_scrollback,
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

    let mut vt = RioVtEngine::new(cfg);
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
    let mut vt = RioVtEngine::new(small_cfg);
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
    let mut prod_vt = RioVtEngine::new(VtConfig::new(2000, 5));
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
    let mut vt = RioVtEngine::new(VtConfig::new(80, 24));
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
        "\x1b]2;Lyrel Build\x1b\\",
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
        "\x1b]2;Lyrel Build\x1b\\",
        "\x1b[>5u",
        "\x1b[?9001h",
    ] {
        assert!(
            ansi.contains(expected),
            "serialized replay missing {expected:?}; got:\n{ansi:?}"
        );
    }

    // Round-trip into a brand-new engine and verify exact state parity.
    let mut restored = RioVtEngine::new(VtConfig::new(80, 24));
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
    let mut conpty_vt = RioVtEngine::with_conpty_policy(cfg.clone(), true);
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
    let mut posix_vt = RioVtEngine::with_conpty_policy(cfg, false);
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
    let mut vt = RioVtEngine::new(VtConfig::new(80, 24));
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
    let mut vt = RioVtEngine::new(VtConfig::new(100, 10));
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
        ..ReplayOptions::default()
    });
    assert_eq!(
        catchup.retained_history_lines,
        DEFAULT_CATCHUP_HISTORY_LINES as u64
    );
    let mut restored_catchup = RioVtEngine::new(VtConfig::new(100, 10));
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

#[test]
fn single_pass_handler_forwards_simd_fast_paths_win32_and_kitty_graphics() {
    let mut vt = RioVtEngine::new(VtConfig::new(80, 24));

    // Contiguous printable ASCII run MUST hit `input_ascii_str` fast path, not char-by-char `input`.
    let ascii_run = "A".repeat(256);
    vt.feed(ascii_run.as_bytes());
    assert!(
        vt.input_mode_tracker().ascii_fast_path_calls() >= 1,
        "contiguous ASCII run must forward through Handler::input_ascii_str fast path"
    );
    assert_eq!(
        vt.input_mode_tracker().char_input_calls(),
        0,
        "contiguous ASCII run must not degrade to char-by-char Handler::input"
    );

    // Multi-byte UTF-8 run MUST hit `input_codepoints` / `input_str` fast path.
    let utf8_run = "\r\n你好世界终端迁移测试".repeat(8);
    vt.feed(utf8_run.as_bytes());
    assert!(
        vt.input_mode_tracker().codepoints_fast_path_calls() >= 1
            || vt.input_mode_tracker().str_fast_path_calls() >= 1,
        "UTF-8 run must forward through batch fast path (codepoints={} str={})",
        vt.input_mode_tracker().codepoints_fast_path_calls(),
        vt.input_mode_tracker().str_fast_path_calls()
    );

    // Win32 input mode (DECSET/DECRST 9001) tracking + RIS reset.
    vt.feed(b"\x1b[?9001h");
    assert!(vt.input_mode_tracker().win32_input_mode());
    vt.feed(b"\x1b[?9001l");
    assert!(!vt.input_mode_tracker().win32_input_mode());
    vt.feed(b"\x1b[?9001h");
    assert!(vt.input_mode_tracker().win32_input_mode());
    vt.feed(b"\x1bc");
    assert!(!vt.input_mode_tracker().win32_input_mode());

    // Kitty graphics transmit (1x1 RGBA pixel: 4 raw bytes `AAAA` base64 = `QUFBQQ==`, f=32,s=1,v=1,a=t,i=42).
    // Verifies `kitty_chunking_state_mut` and `store_graphic` are forwarded through SinglePassHandler!
    vt.feed(b"\x1b_Ga=t,f=32,s=1,v=1,i=42;QUFBQQ==\x1b\\");
    assert!(
        vt.crosswords().graphics.kitty_images.contains_key(&42),
        "SinglePassHandler must forward kitty_chunking_state_mut and store_graphic"
    );
    assert_eq!(vt.input_mode_tracker().parse_batches(), 7);
}

#[test]
fn history_budget_never_decompresses_lz4_blocks_and_compression_shrinks_memory() {
    let mut cfg = VtConfig::new(120, 10);
    cfg.max_history_bytes = 256 * 1024;
    let mut vt = RioVtEngine::new(cfg);

    // Push 1,500 lines (~6 blocks of 256 rows) so incremental LZ4 compression runs.
    let mut batch = String::with_capacity(64 * 100);
    for i in 0..1_500 {
        batch.push_str(&format!(
            "BUILD_LOG_LINE_{i:05} [INFO] compiling crate module alpha::beta::gamma\r\n"
        ));
        if i % 100 == 99 {
            vt.feed(batch.as_bytes());
            batch.clear();
        }
    }
    if !batch.is_empty() {
        vt.feed(batch.as_bytes());
    }
    // Finish compressing all eligible cold history blocks.
    while vt.compress_history(Some(2)) {}

    let mem = vt.history_memory();
    assert!(
        mem.compressed_rows >= 512,
        "expected >= 512 LZ4 compressed rows, got {:?}",
        mem
    );
    let uncompressed_row_bytes = mem.compressed_rows * 120 * 8;
    assert!(
        mem.compressed_bytes > 0 && mem.compressed_bytes < uncompressed_row_bytes / 4,
        "LZ4 byte-plane compressed bytes ({}) should be far below uncompressed cell bytes ({})",
        mem.compressed_bytes,
        uncompressed_row_bytes
    );

    // Record decode count BEFORE budget checks, hyperlink accounting, and oldest-row byte-cap eviction.
    let decodes_before = vt.history_decodes();

    // Feed additional lines with large OSC 8 hyperlinks that push past the 256 KiB byte budget
    // and force oldest-row eviction via `update_history`.
    let long_uri = format!("https://example.invalid/{}", "p".repeat(1_000));
    for i in 0..220 {
        let line = format!("\x1b]8;;{long_uri}\x07LINK_{i:03}\x1b]8;;\x07\r\n");
        vt.feed(line.as_bytes());
        assert!(vt.history_bytes() <= 256 * 1024);
    }

    assert_eq!(
        vt.history_decodes(),
        decodes_before,
        "O(1) history byte budget checks and eviction must NEVER decode compressed LZ4 blocks"
    );

    // Snapshot reads history (decoding blocks), and post-snapshot + idle compression re-encodes them.
    let snap = vt.serialize_replay(ReplayOptions::default());
    assert!(!snap.reset_occurred);
    assert!(
        vt.history_decodes() > decodes_before,
        "full snapshot reading compressed history should increment history_decodes"
    );
    while vt.compress_history(Some(2)) {}
    assert_eq!(
        vt.history_memory().decoded_bytes,
        0,
        "recompression after snapshot decode should drop decoded block copies"
    );
}

#[test]
fn conpty_two_stage_resize_preserves_history_and_dual_cursors_with_width_change_and_margins() {
    // Case 1: Simultaneous width + height change with soft-wrapped rows + DECSC saved cursor.
    let mut cfg = VtConfig::new(40, 6);
    cfg.resize_pull_scrollback = true;
    let mut vt = RioVtEngine::with_conpty_policy(cfg, true);
    assert!(!vt.resize_pull_scrollback());

    for i in 0..12 {
        vt.feed(format!("HIST-{i:02} {}\r\n", "a".repeat(20)).as_bytes());
    }
    // Add a soft-wrapped line on screen and save cursor via DECSC at row 2 col 7.
    vt.feed(b"\x1b[3;8H\x1b7\x1b[5;12H");
    assert_eq!(vt.cursor_position(), (4, 11));

    // Compute exact post-column-reflow baseline by doing column-only resize on an identical clone.
    let mut ref_cfg = VtConfig::new(40, 6);
    ref_cfg.resize_pull_scrollback = true;
    let mut ref_vt = RioVtEngine::with_conpty_policy(ref_cfg, true);
    for i in 0..12 {
        ref_vt.feed(format!("HIST-{i:02} {}\r\n", "a".repeat(20)).as_bytes());
    }
    ref_vt.feed(b"\x1b[3;8H\x1b7\x1b[5;12H");
    ref_vt.resize(60, 6);
    let expected_hist_after_col_reflow = ref_vt.history_lines();
    let expected_screen_after_col_reflow = ref_vt.viewport_text();
    let expected_cursor_after_col_reflow = ref_vt.cursor_position();
    ref_vt.feed(b"\x1b8");
    let expected_saved_cursor_after_col_reflow = ref_vt.cursor_position();

    // Now perform simultaneous width + height grow (40x6 -> 60x11) on `vt`.
    vt.resize(60, 11);
    assert_eq!(
        vt.history_lines(),
        expected_hist_after_col_reflow,
        "simultaneous width+height grow under ConPTY must preserve exact post-reflow history count"
    );
    assert_eq!(
        &vt.viewport_text()[..6],
        &expected_screen_after_col_reflow[..6],
        "visible rows must stay anchored at top without pulling history lines down"
    );
    assert_eq!(
        vt.cursor_position(),
        expected_cursor_after_col_reflow,
        "primary cursor must not shift down when growing height under ConPTY"
    );
    // Restore saved cursor (DECRC) and verify saved cursor was rolled back too!
    vt.feed(b"\x1b8");
    assert_eq!(
        vt.cursor_position(),
        expected_saved_cursor_after_col_reflow,
        "saved cursor (DECSC) must also roll back accurately under ConPTY height grow"
    );

    // Case 2: Active partial DECSTBM scroll region + DECLRMM horizontal margins during height grow.
    let mut cfg2 = VtConfig::new(40, 6);
    cfg2.resize_pull_scrollback = true;
    let mut vt2 = RioVtEngine::with_conpty_policy(cfg2, true);
    for i in 0..16 {
        vt2.feed(format!("MARG-{i:02}\r\n").as_bytes());
    }
    // Set DECSC at row 1 col 5, then activate partial DECSTBM (rows 2..4) and DECLRMM (cols 5..25),
    // then move primary cursor to row 3 col 9.
    vt2.feed(b"\x1b[2;6H\x1b7\x1b[2;4r\x1b[?69h\x1b[5;25s\x1b[4;10H");
    let hist_before = vt2.history_lines();
    let screen_before = vt2.viewport_text();
    let cursor_before = vt2.cursor_position();
    assert!(hist_before >= 10);

    vt2.resize(40, 12);
    assert_eq!(
        vt2.history_lines(),
        hist_before,
        "ConPTY height grow with active DECSTBM + DECLRMM must still push all pulled rows back"
    );
    assert_eq!(&vt2.viewport_text()[..6], &screen_before[..6]);
    assert_eq!(vt2.cursor_position(), cursor_before);
    vt2.feed(b"\x1b8");
    assert_eq!(
        vt2.cursor_position(),
        (1, 5),
        "saved cursor must remain at (1, 5) after ConPTY height grow with active margins"
    );
}

#[test]
fn snapshot_restores_dual_screen_soft_wrap_tabs_charsets_kitty_stack_and_pending_wrap() {
    let mut src = RioVtEngine::new(VtConfig::new(20, 6));

    // Primary screen: history + soft-wrapped line (25 chars on 20-col screen) + custom tab stop
    // at col 5 (1-based col 6) + DEC line-drawing charset G0 + 2-level Kitty keyboard stack (1 -> 5).
    src.feed(
        concat!(
            "HIST-0\r\nHIST-1\r\n",
            "0123456789abcdefghijKLMNO\r\n", // 25 chars -> soft-wraps across 2 rows
            "\x1b[3g\x1b[6G\x1bH",           // clear tabs, set single tab stop at col 5 (0-based)
            "\x1b(0",                        // designate DEC line-drawing into G0
            "\x1b[>1u\x1b[>5u",              // primary Kitty keyboard stack: [0, 1, 5]
            "\x1b[?9001h",                   // Win32 input mode
            "\x1b[5;4H",                     // primary cursor at (4, 3)
        )
        .as_bytes(),
    );
    let primary_vp_before_alt = src.viewport_text();
    let primary_cursor_before_alt = src.cursor_position();

    // Enter alt screen, designate ASCII on alt screen, write full-width row leaving cursor in
    // pending-wrap state at col 19.
    src.feed(b"\x1b[?1049h\x1b(B\x1b[1;1HALT_SCREEN_012345678");
    assert_eq!(src.viewport_text()[0], "ALT_SCREEN_012345678");
    assert!(src.crosswords().grid.cursor.should_wrap);

    let snap = src.serialize_replay(ReplayOptions::default());
    assert!(!snap.reset_occurred);

    let mut dst = RioVtEngine::new(VtConfig::new(20, 6));
    dst.feed(&snap.payload);

    // Verify alt screen + Win32 mode + pending-wrap state!
    assert_eq!(dst.viewport_text()[0], "ALT_SCREEN_012345678");
    assert!(dst.input_mode_tracker().win32_input_mode());
    assert!(
        dst.crosswords().grid.cursor.should_wrap,
        "snapshot must preserve cursor pending-wrap state"
    );
    // Writing 'Z' must wrap onto row 1 col 0 instead of overwriting row 0 col 19.
    dst.feed(b"Z");
    assert_eq!(dst.viewport_text()[0], "ALT_SCREEN_012345678");
    assert_eq!(dst.viewport_text()[1], "Z");

    // Leave alt screen -> primary screen, history, primary cursor, Kitty stack, tabs & charset restored!
    dst.feed(b"\x1b[?1049l");
    assert_eq!(dst.viewport_text(), primary_vp_before_alt);
    assert_eq!(dst.cursor_position(), primary_cursor_before_alt);
    assert_eq!(dst.input_mode_tracker().kitty_keyboard_flags(), 5);
    // Popping 1 level of Kitty stack must return to 1 (proving full stack was restored, not just top!).
    dst.feed(b"\x1b[<1u");
    assert_eq!(dst.input_mode_tracker().kitty_keyboard_flags(), 1);
    // Primary G0 DEC line-drawing charset restored ('q' draws box horizontal line '─') and custom
    // tab stop at col 5 restored!
    dst.feed(b"\r\tq");
    assert_eq!(dst.cursor_position(), (4, 6));
    assert!(
        dst.viewport_text()[4].contains('─'),
        "primary DEC line-drawing charset and custom tab stop must survive snapshot restore; got {:?}",
        dst.viewport_text()[4]
    );

    // Verify soft-wrap reflow preserved: widening to 40 cols rejoins "0123456789abcdefghijKLMNO" onto one row!
    dst.resize(40, 6);
    assert!(
        dst.viewport_text()
            .iter()
            .chain(dst.history_text().iter())
            .any(|line| line == "0123456789abcdefghijKLMNO"),
        "soft-wrapped line must reflow into a single line when widened after snapshot restore"
    );
}

#[test]
fn snapshot_continuation_stitches_8kib_boundary_splits_for_utf8_csi_and_osc() {
    // 1. Multi-byte UTF-8 ('中' = E4 B8 AD) split right across an 8192-byte read boundary.
    let mut stream_utf8 = vec![b'A'; 8190];
    stream_utf8.extend_from_slice("中文🚀END".as_bytes());
    let (chunk1, chunk2) = stream_utf8.split_at(8192);

    let mut src_utf8 = RioVtEngine::new(VtConfig::new(80, 24));
    src_utf8.feed(chunk1);
    assert!(
        src_utf8
            .parser_continuation()
            .is_some_and(|c| !c.is_empty()),
        "incomplete UTF-8 across 8 KiB boundary must produce continuation bytes"
    );
    let snap_utf8 = src_utf8.serialize_replay(ReplayOptions::default());

    let mut dst_utf8 = RioVtEngine::new(VtConfig::new(80, 24));
    dst_utf8.feed(&snap_utf8.payload);
    dst_utf8.feed(chunk2); // Simulates ReplayLiveTail arriving after snapshot.
    src_utf8.feed(chunk2);
    assert_eq!(dst_utf8.viewport_text(), src_utf8.viewport_text());
    assert!(
        dst_utf8
            .viewport_text()
            .iter()
            .any(|l| l.contains("中文🚀END")),
        "UTF-8 sequence split at 8 KiB boundary must stitch cleanly without U+FFFD"
    );

    // 2. CSI truecolor SGR split right across an 8192-byte read boundary.
    let mut stream_csi = vec![b'B'; 8184];
    stream_csi.extend_from_slice(b"\x1b[38;2;12;180;245mCSI_OK\x1b[0m");
    let (csi_c1, csi_c2) = stream_csi.split_at(8192);

    let mut src_csi = RioVtEngine::new(VtConfig::new(80, 24));
    src_csi.feed(csi_c1);
    let snap_csi = src_csi.serialize_replay(ReplayOptions::default());

    let mut dst_csi = RioVtEngine::new(VtConfig::new(80, 24));
    dst_csi.feed(&snap_csi.payload);
    dst_csi.feed(csi_c2);
    src_csi.feed(csi_c2);
    assert_eq!(dst_csi.viewport_text(), src_csi.viewport_text());
    let joined_csi = dst_csi.viewport_text().join("\n");
    assert!(joined_csi.contains("CSI_OK"));
    assert!(
        !joined_csi.contains("180;245m"),
        "split CSI bytes must not leak into visible screen text"
    );

    // 3. OSC 2 title split right across an 8192-byte read boundary.
    let mut stream_osc = vec![b'C'; 8185];
    stream_osc.extend_from_slice(b"\x1b]2;StitchedTitle\x07DONE");
    let (osc_c1, osc_c2) = stream_osc.split_at(8192);

    let mut src_osc = RioVtEngine::new(VtConfig::new(80, 24));
    src_osc.feed(osc_c1);
    let snap_osc = src_osc.serialize_replay(ReplayOptions::default());

    let mut dst_osc = RioVtEngine::new(VtConfig::new(80, 24));
    dst_osc.feed(&snap_osc.payload);
    dst_osc.feed(osc_c2);
    src_osc.feed(osc_c2);
    assert_eq!(dst_osc.title(), Some("StitchedTitle"));
    assert_eq!(dst_osc.viewport_text(), src_osc.viewport_text());
}

#[test]
fn catchup_replay_preserves_live_history_and_restores_500_lines_modes_win32_and_continuation() {
    let mut src = RioVtEngine::new(VtConfig::new(100, 10));
    for i in 0..1_200 {
        src.feed(format!("CATCHUP_ROW_{i:04}\r\n").as_bytes());
    }
    // Enable Kitty keyboard mode, Win32 input mode, and leave an incomplete UTF-8 char at the end.
    src.feed(b"\x1b[>5u\x1b[?9001hTAIL_");
    let incomplete_utf8 = "好".as_bytes();
    src.feed(&incomplete_utf8[..2]);
    let live_hist_before = src.history_lines();
    assert!(live_hist_before >= 1_190);

    let catchup = src.serialize_replay(ReplayOptions {
        max_history_lines: Some(DEFAULT_CATCHUP_HISTORY_LINES),
        ..ReplayOptions::default()
    });
    assert!(!catchup.reset_occurred);
    assert_eq!(
        catchup.retained_history_lines,
        DEFAULT_CATCHUP_HISTORY_LINES as u64
    );
    // Live terminal's own full history MUST NOT be trimmed by catch-up serialization!
    assert_eq!(src.history_lines(), live_hist_before);

    let mut dst = RioVtEngine::new(VtConfig::new(100, 10));
    dst.feed(&catchup.payload);
    dst.feed(&incomplete_utf8[2..]);
    src.feed(&incomplete_utf8[2..]);

    assert_eq!(dst.history_lines(), DEFAULT_CATCHUP_HISTORY_LINES);
    let src_hist = src.history_text();
    let dst_hist = dst.history_text();
    assert_eq!(
        dst_hist.first(),
        src_hist.get(src_hist.len() - DEFAULT_CATCHUP_HISTORY_LINES)
    );
    assert_eq!(dst_hist.last(), src_hist.last());
    assert_eq!(dst.viewport_text(), src.viewport_text());
    assert!(dst.viewport_text().iter().any(|l| l.contains("TAIL_好")));
    assert_eq!(dst.input_mode_tracker().kitty_keyboard_flags(), 5);
    assert!(dst.input_mode_tracker().win32_input_mode());
}

#[test]
fn pty_manager_idle_compression_recompresses_decoded_history_blocks() {
    use std::sync::Arc;

    let pty = PtyManager::new(Arc::new(|_| {}), Arc::new(|_| {}));

    #[cfg(windows)]
    let (cmd, args) = (
        "powershell.exe".to_owned(),
        vec![
            "-NoProfile".to_owned(),
            "-Command".to_owned(),
            "1..700 | ForEach-Object { \"COMPRESS_LINE_{0:D4}_\" -f $_ + ('R' * 40) }; Write-Output 'COMPRESS_DONE'; Start-Sleep -Seconds 10".to_owned(),
        ],
    );
    #[cfg(not(windows))]
    let (cmd, args) = (
        "/bin/sh".to_owned(),
        vec![
            "-c".to_owned(),
            "i=1; while [ $i -le 700 ]; do printf 'COMPRESS_LINE_%04d_%040d\\n' $i 0; i=$((i+1)); done; echo COMPRESS_DONE; sleep 10".to_owned(),
        ],
    );

    pty.spawn(SpawnTerminalParams {
        terminal_id: Some("term-compress".to_owned()),
        command: Some(cmd),
        args,
        cwd: None,
        env: Default::default(),
        cols: 80,
        rows: 12,
        title: Some("CompressTest".to_owned()),
    })
    .expect("spawn terminal");

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let (_, _, snap) = pty
            .snapshot_replay("term-compress", ReplayOptions::default())
            .expect("snapshot");
        if String::from_utf8_lossy(&snap.payload).contains("COMPRESS_DONE") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for COMPRESS_DONE"
        );
        thread::sleep(Duration::from_millis(50));
    }

    // Drive bounded incremental idle compression passes until decoded copies are re-encoded.
    for _ in 0..8 {
        let _ = pty.compress_idle_terminals(Duration::ZERO, 2);
    }

    let mem = pty
        .terminal_history_memory("term-compress")
        .expect("history memory");
    assert!(
        mem.compressed_rows >= 256,
        "expected >= 256 compressed history rows after idle compression, got {mem:?}"
    );
    assert_eq!(
        mem.decoded_bytes, 0,
        "idle compression must drop decoded block copies after snapshot"
    );
    let uncompressed_bytes = mem.compressed_rows * 80 * 8;
    assert!(
        mem.compressed_bytes > 0 && mem.compressed_bytes < uncompressed_bytes / 4,
        "compressed_bytes ({}) should be far smaller than uncompressed cell bytes ({})",
        mem.compressed_bytes,
        uncompressed_bytes
    );

    pty.kill("term-compress").expect("kill terminal");
}

#[test]
fn vt_osc133_tracks_command_phases_exit_code_and_clean_output_across_soft_wrap_and_scrollback() {
    let mut vt = RioVtEngine::new(VtConfig::new(20, 6));

    // Before any OSC 133 marks, no command output is reported.
    assert_eq!(
        vt.last_command_output(),
        VtCommandOutput {
            output: None,
            exit_code: None,
            running: false,
            truncated: false,
        }
    );

    // Emit prompt (A), input (B), command start (C), and soft-wrapped output exceeding 20 cols.
    let start_out = vt.feed(
        b"\x1b]133;A\x07$ \x1b]133;B\x07cat report.txt\r\n\x1b]133;C\x070123456789abcdefghijKLMN\r\nsecond line",
    );
    assert!(!start_out.reset_occurred);
    let phases: Vec<CommandZonePhase> = start_out.command_events().map(|e| e.phase).collect();
    assert_eq!(
        phases,
        vec![
            CommandZonePhase::Prompt,
            CommandZonePhase::Input,
            CommandZonePhase::Running
        ]
    );

    let running_output = vt.last_command_output();
    assert!(running_output.running);
    assert_eq!(running_output.exit_code, None);
    assert!(!running_output.truncated);
    assert_eq!(
        running_output.output.as_deref(),
        Some("0123456789abcdefghijKLMN\nsecond line")
    );

    // Finish command with exit code 42 and emit next prompt.
    let finish_out = vt.feed(b"\r\n\x1b]133;D;42\x07\x1b]133;A\x07$ \x1b]133;B\x07");
    let finish_cmds: Vec<_> = finish_out.command_events().collect();
    assert_eq!(finish_cmds.len(), 3);
    assert_eq!(finish_cmds[0].phase, CommandZonePhase::Finished);
    assert_eq!(finish_cmds[0].exit_code, Some(42));
    assert!(finish_cmds[0].duration_ms.is_some());
    assert_eq!(finish_cmds[1].phase, CommandZonePhase::Prompt);
    assert_eq!(finish_cmds[2].phase, CommandZonePhase::Input);

    // Soft-wrapped output remains unwrapped even after reflow resize.
    vt.resize(12, 6);
    let after_resize = vt.last_command_output();
    assert!(!after_resize.running);
    assert_eq!(after_resize.exit_code, Some(42));
    assert!(!after_resize.truncated);
    assert_eq!(
        after_resize.output.as_deref(),
        Some("0123456789abcdefghijKLMN\nsecond line")
    );

    // Scroll a multi-line command cleanly into scrollback without eviction.
    let mut hist_vt = RioVtEngine::new(VtConfig::new(30, 4));
    let lines: Vec<String> = (0..10).map(|i| format!("out-line-{i}")).collect();
    let batch = format!(
        "\x1b]133;A\x07$ \x1b]133;B\x07seq 10\r\n\x1b]133;C\x07{}\r\n\x1b]133;D;0\x07\x1b]133;A\x07$ \x1b]133;B\x07",
        lines.join("\r\n")
    );
    hist_vt.feed(batch.as_bytes());
    let scrolled = hist_vt.last_command_output();
    assert!(!scrolled.running);
    assert_eq!(scrolled.exit_code, Some(0));
    assert!(!scrolled.truncated);
    assert_eq!(scrolled.output.as_deref(), Some(lines.join("\n").as_str()));

    // Evicting the prompt from a small scrollback cap marks `truncated = true`.
    let mut small_cfg = VtConfig::new(20, 4);
    small_cfg.max_history_lines = 5;
    let mut trunc_vt = RioVtEngine::new(small_cfg);
    let many: Vec<String> = (0..25).map(|i| format!("row-{i}")).collect();
    let trunc_batch = format!(
        "\x1b]133;A\x07$ \x1b]133;B\x07seq 25\r\n\x1b]133;C\x07{}\r\n\x1b]133;D;1\x07",
        many.join("\r\n")
    );
    trunc_vt.feed(trunc_batch.as_bytes());
    let truncated = trunc_vt.last_command_output();
    assert!(!truncated.running);
    assert_eq!(truncated.exit_code, Some(1));
    assert!(truncated.truncated);
    let text = truncated.output.expect("truncated tail output");
    assert!(text.ends_with("row-23\nrow-24"), "got: {text:?}");
    assert!(!text.contains("seq 25"));
}

#[test]
fn worker_e2e_emits_osc133_command_events_after_output_flush_and_answers_get_command_output() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("lyrel-home");
    let (pid, socket_path, rec) = launch_worker(&home);
    let _guard = WorkerGuard {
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

    #[cfg(windows)]
    let (cmd, args) = (
        "powershell.exe".to_owned(),
        vec![
            "-NoProfile".to_owned(),
            "-Command".to_owned(),
            concat!(
                "$e=[char]27; $b=[char]7; ",
                "[Console]::Write(\"${e}]133;A${b}`$ ${e}]133;B${b}build`r`n${e}]133;C${b}CLEAN_OUTPUT_LINE_1`r`nCLEAN_OUTPUT_LINE_2`r`n${e}]133;D;7${b}${e}]133;A${b}`$ ${e}]133;B${b}\"); ",
                "Start-Sleep -Seconds 10"
            )
            .to_owned(),
        ],
    );
    #[cfg(not(windows))]
    let (cmd, args) = (
        "/bin/sh".to_owned(),
        vec![
            "-c".to_owned(),
            "printf '\\033]133;A\\007$ \\033]133;B\\007build\\r\\n\\033]133;C\\007CLEAN_OUTPUT_LINE_1\\r\\nCLEAN_OUTPUT_LINE_2\\r\\n\\033]133;D;7\\007\\033]133;A\\007$ \\033]133;B\\007'; sleep 10".to_owned(),
        ],
    );

    client
        .send_control(&ControlMessage::CreateTerminal {
            terminal_id: Some("term-osc133".to_owned()),
            command: Some(cmd),
            args,
            cwd: None,
            env: Default::default(),
            cols: 80,
            rows: 24,
            title: Some("Osc133Test".to_owned()),
        })
        .expect("createTerminal");

    client
        .set_read_timeout(Some(Duration::from_millis(500)))
        .expect("set timeout");

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut seen_output = String::new();
    let mut saw_running = false;
    let mut saw_finished_code: Option<Option<i32>> = None;
    let mut output_flushed_before_finished = false;

    while Instant::now() < deadline && saw_finished_code.is_none() {
        match client.read_next() {
            Ok(IncomingFrame::Pty(frame)) => {
                seen_output.push_str(&String::from_utf8_lossy(&frame.data));
            }
            Ok(IncomingFrame::Control(ControlMessage::TerminalCommandEvent {
                terminal_id,
                phase,
                exit_code,
                duration_ms,
                ..
            })) if terminal_id == "term-osc133" => {
                if phase == CommandZonePhase::Running {
                    saw_running = true;
                } else if phase == CommandZonePhase::Finished {
                    assert!(duration_ms.is_some());
                    output_flushed_before_finished = seen_output.contains("CLEAN_OUTPUT_LINE_1")
                        && seen_output.contains("CLEAN_OUTPUT_LINE_2");
                    saw_finished_code = Some(exit_code);
                }
            }
            Ok(_) => {}
            Err(_) => {}
        }
    }

    assert!(saw_running, "expected OSC 133 running command event");
    assert_eq!(saw_finished_code, Some(Some(7)));
    assert!(
        output_flushed_before_finished,
        "coalesced PTY output must flush BEFORE TerminalCommandEvent(finished); seen={seen_output:?}"
    );

    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let cmd_out = client
        .get_command_output("term-osc133")
        .expect("get_command_output");
    assert_eq!(
        cmd_out.output.as_deref(),
        Some("CLEAN_OUTPUT_LINE_1\nCLEAN_OUTPUT_LINE_2")
    );
    assert_eq!(cmd_out.exit_code, Some(7));
    assert!(!cmd_out.running);
    assert!(!cmd_out.truncated);
}

#[test]
fn osc7_and_osc9_9_track_deduplicate_and_clear_working_directory() {
    let mut vt = RioVtEngine::new(VtConfig::new(80, 24));
    assert_eq!(vt.current_directory(), None);

    // Seed initial spawn working directory without emitting a dirty OSC transition.
    vt.set_current_directory(Some("/tmp/initial".to_owned()));
    assert_eq!(vt.current_directory(), Some("/tmp/initial"));

    // Repeating the initial directory via OSC 7 must deduplicate (no redundant change).
    let repeat_init = vt.feed(b"\x1b]7;file://localhost/tmp/initial\x07");
    assert_eq!(repeat_init.cwd_changed, None);
    assert_eq!(vt.current_directory(), Some("/tmp/initial"));

    // Standard OSC 7 with percent-encoded spaces updates working directory once.
    let osc7 = vt.feed(b"\x1b]7;file://localhost/tmp/my%20workspace\x07");
    assert_eq!(osc7.cwd_changed, Some(Some("/tmp/my workspace".to_owned())));
    assert_eq!(vt.current_directory(), Some("/tmp/my workspace"));

    // Repeating the same OSC 7 directory must NOT re-emit.
    let osc7_dup = vt.feed(b"\x1b]7;file:///tmp/my%20workspace\x1b\\");
    assert_eq!(osc7_dup.cwd_changed, None);

    // Malformed / non-local host OSC 7 is ignored and leaves directory intact.
    let remote = vt.feed(b"\x1b]7;file://other-host.invalid/etc\x07");
    assert_eq!(remote.cwd_changed, None);
    assert_eq!(vt.current_directory(), Some("/tmp/my workspace"));

    // Windows Terminal OSC 9;9 with raw & quoted paths updates working directory.
    let osc99 = vt.feed(b"\x1b]9;9;C:\\Users\\dev\\repo\x07");
    assert_eq!(
        osc99.cwd_changed,
        Some(Some(r"C:\Users\dev\repo".to_owned()))
    );
    assert_eq!(vt.current_directory(), Some(r"C:\Users\dev\repo"));

    // Repeating the same Windows path (quoted) must deduplicate.
    let osc99_dup = vt.feed(b"\x1b]9;9;\"C:\\Users\\dev\\repo\"\x07");
    assert_eq!(osc99_dup.cwd_changed, None);

    // Empty OSC 9;9 clears stored directory and emits `Some(None)` once.
    let clear_99 = vt.feed(b"\x1b]9;9;\x07");
    assert_eq!(clear_99.cwd_changed, Some(None));
    assert_eq!(vt.current_directory(), None);

    // Repeating empty OSC 7 after already cleared must NOT re-emit.
    let clear_7_dup = vt.feed(b"\x1b]7;\x07");
    assert_eq!(clear_7_dup.cwd_changed, None);

    // Quoted Windows path with spaces via OSC 9;9, then empty OSC 7 clears it.
    let quoted = vt.feed(b"\x1b]9;9;\"C:\\Program Files\\Lyrel\"\x1b\\");
    assert_eq!(
        quoted.cwd_changed,
        Some(Some(r"C:\Program Files\Lyrel".to_owned()))
    );
    let clear_7 = vt.feed(b"\x1b]7;\x07");
    assert_eq!(clear_7.cwd_changed, Some(None));
    assert_eq!(vt.current_directory(), None);

    // Windows-style OSC 7 `file:///C:/Users/dev/sub` works cleanly on Windows and Unix.
    let win_file = vt.feed(b"\x1b]7;file:///C:/Users/dev/sub\x07");
    #[cfg(windows)]
    {
        assert_eq!(
            win_file.cwd_changed,
            Some(Some(r"C:\Users\dev\sub".to_owned()))
        );
        // Equivalent backslash path via OSC 9;9 must deduplicate on Windows.
        let win_dup = vt.feed(b"\x1b]9;9;C:\\Users\\dev\\sub\x07");
        assert_eq!(win_dup.cwd_changed, None);
    }
    #[cfg(not(windows))]
    {
        assert_eq!(
            win_file.cwd_changed,
            Some(Some("/C:/Users/dev/sub".to_owned()))
        );
    }
}

fn kitty_rgba_transmit(
    action: char,
    image_id: u32,
    width: usize,
    height: usize,
    rgba: &[u8],
    extra: &str,
) -> String {
    let b64 = BASE64_STANDARD.encode(rgba);
    let extra_part = if extra.is_empty() {
        String::new()
    } else {
        format!(",{extra}")
    };
    format!("\x1b_Ga={action},f=32,s={width},v={height},t=d,i={image_id}{extra_part};{b64}\x1b\\")
}

#[test]
fn single_responder_reply_sink_answers_all_inband_queries_in_stream_order_and_updates_palette() {
    use std::sync::{Arc, Mutex};

    let mut vt = RioVtEngine::new(VtConfig::new(80, 24));
    let replies = Arc::new(Mutex::new(Vec::<String>::new()));
    let replies_sink = Arc::clone(&replies);
    vt.set_reply_sink(Some(Arc::new(move |reply| {
        replies_sink.lock().unwrap().push(reply);
    })));

    // 1. Combined stream batch: Kitty a=q, Kitty a=t, DA1, DA2, DSR, CPR, DECRQM, Kitty keyboard mode, OSC 10/11/12.
    let rgba_1x1 = [0x11u8, 0x22, 0x33, 0xff];
    let batch = format!(
        "{}{}{}",
        kitty_rgba_transmit('q', 31, 1, 1, &rgba_1x1, ""),
        kitty_rgba_transmit('t', 42, 1, 1, &rgba_1x1, ""),
        concat!(
            "\x1b[c",          // DA1
            "\x1b[>c",         // DA2
            "\x1b[5n",         // DSR
            "\x1b[4;10H",      // move cursor to row 4 col 10 (1-based)
            "\x1b[6n",         // CPR
            "\x1b[?2004$p",    // DECRQM bracketed paste (initially reset = 2)
            "\x1b[?2004h",     // enable bracketed paste
            "\x1b[?2004$p",    // DECRQM bracketed paste (now set = 1)
            "\x1b[?u",         // Kitty keyboard mode query (0)
            "\x1b[>5u",        // push Kitty keyboard mode 5
            "\x1b[?u",         // Kitty keyboard mode query (5)
            "\x1b]10;?\x07",   // OSC 10 fg (default dark #fafafa)
            "\x1b]11;?\x1b\\", // OSC 11 bg (default dark #000000)
            "\x1b]12;?\x07",   // OSC 12 cursor (default dark #fafafa)
        )
    );
    vt.feed(batch.as_bytes());

    let got = std::mem::take(&mut *replies.lock().unwrap());
    assert_eq!(got.len(), 13, "expected 13 ordered replies, got: {got:?}");
    assert_eq!(got[0], "\x1b_Gi=31;OK\x1b\\");
    assert_eq!(got[1], "\x1b_Gi=42;OK\x1b\\");
    assert!(
        got[2].starts_with("\x1b[?62;") && got[2].ends_with('c'),
        "DA1: {:?}",
        got[2]
    );
    assert!(
        got[3].starts_with("\x1b[>0;") && got[3].ends_with('c'),
        "DA2: {:?}",
        got[3]
    );
    assert_eq!(got[4], "\x1b[0n");
    assert_eq!(got[5], "\x1b[4;10R");
    assert_eq!(got[6], "\x1b[?2004;2$y");
    assert_eq!(got[7], "\x1b[?2004;1$y");
    assert_eq!(got[8], "\x1b[?0u");
    assert_eq!(got[9], "\x1b[?5u");
    assert_eq!(got[10], "\x1b]10;rgb:fafa/fafa/fafa\x07");
    assert_eq!(got[11], "\x1b]11;rgb:0000/0000/0000\x1b\\");
    assert_eq!(got[12], "\x1b]12;rgb:fafa/fafa/fafa\x07");

    // 2. Dynamically switch to a light palette -> OSC 10/11/12 immediately reflect light colors.
    let light_palette = TerminalPaletteSpec {
        foreground: Some(RgbColor::new(0x1a, 0x1a, 0x1e)),
        background: Some(RgbColor::new(0xff, 0xff, 0xff)),
        cursor: Some(RgbColor::new(0x20, 0x74, 0x4a)),
        ansi: Vec::new(),
    };
    vt.set_default_colors(&light_palette);
    vt.feed(b"\x1b]10;?\x07\x1b]11;?\x07\x1b]12;?\x07");
    let light_replies = std::mem::take(&mut *replies.lock().unwrap());
    assert_eq!(
        light_replies,
        vec![
            "\x1b]10;rgb:1a1a/1a1a/1e1e\x07",
            "\x1b]11;rgb:ffff/ffff/ffff\x07",
            "\x1b]12;rgb:2020/7474/4a4a\x07",
        ]
    );

    // 3. Program-set OSC 12 overrides default cursor until OSC 112 resets it back.
    vt.feed(b"\x1b]12;#ff0088\x07\x1b]12;?\x07\x1b]112\x07\x1b]12;?\x07");
    let cursor_replies = std::mem::take(&mut *replies.lock().unwrap());
    assert_eq!(
        cursor_replies,
        vec![
            "\x1b]12;rgb:ffff/0000/8888\x07",
            "\x1b]12;rgb:2020/7474/4a4a\x07",
        ]
    );

    // 4. Resetting the VT preserves both reply_sink and synchronized palette.
    vt.reset();
    vt.feed(b"\x1b]11;?\x07");
    let after_reset = std::mem::take(&mut *replies.lock().unwrap());
    assert_eq!(after_reset, vec!["\x1b]11;rgb:ffff/ffff/ffff\x07"]);
}

#[test]
fn kitty_graphics_64mib_two_tier_eviction_prefers_unused_before_referenced_images() {
    let mut vt = RioVtEngine::new(VtConfig::new(80, 24));
    assert_eq!(
        vt.crosswords().graphics.total_limit,
        DEFAULT_GRAPHICS_TOTAL_LIMIT_BYTES
    );

    // Shrink limit on this test instance to verify native two-tier eviction deterministically.
    vt.crosswords_mut().graphics.total_limit = 60_000;

    let img_bytes = vec![0xabu8; 100 * 100 * 4]; // 40,000 bytes RGBA
    let small_bytes = vec![0xcdu8; 50 * 50 * 4]; // 10,000 bytes RGBA

    // Image 1: 40 KB, actively referenced by a U=1 virtual placement.
    vt.feed(kitty_rgba_transmit('t', 1, 100, 100, &img_bytes, "q=2").as_bytes());
    vt.feed(b"\x1b_Ga=p,U=1,i=1,p=1,c=2,r=2,q=2\x1b\\");
    // Image 2: 10 KB, unreferenced (unused).
    vt.feed(kitty_rgba_transmit('t', 2, 50, 50, &small_bytes, "q=2").as_bytes());
    assert!(vt.crosswords().graphics.kitty_images.contains_key(&1));
    assert!(vt.crosswords().graphics.kitty_images.contains_key(&2));

    // Image 3: 15 KB triggers eviction (40 + 10 + 15 = 65 KB > 60 KB).
    // Unused image 2 MUST be evicted first while actively referenced image 1 survives!
    let third_bytes = vec![0xefu8; 75 * 50 * 4]; // 15,000 bytes RGBA
    vt.feed(kitty_rgba_transmit('t', 3, 75, 50, &third_bytes, "q=2").as_bytes());
    assert!(
        vt.crosswords().graphics.kitty_images.contains_key(&1),
        "referenced U=1 image must survive two-tier eviction over unused image"
    );
    assert!(
        !vt.crosswords().graphics.kitty_images.contains_key(&2),
        "unused image must be evicted first"
    );
    assert!(vt.crosswords().graphics.kitty_images.contains_key(&3));
    assert!(vt.crosswords().graphics.total_bytes <= 60_000);
}

#[test]
fn full_snapshot_replays_u1_and_direct_kitty_png_images_while_catchup_skips_images() {
    let mut src = RioVtEngine::new(VtConfig::new(80, 24));

    // 2x2 solid red RGBA for U=1 image id=7
    let red_2x2 = [
        255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255,
    ];
    // 2x2 solid blue RGBA for direct image id=9
    let blue_2x2 = [
        0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255,
    ];

    // Push some scrollback lines so both history and viewport are present.
    for i in 0..10 {
        src.feed(format!("LOG-{i:02}\r\n").as_bytes());
    }

    // 1. Transmit & register U=1 virtual placement (id=7, p=3, 2x2 cells) + emit U+10EEEE grid cells.
    src.feed(kitty_rgba_transmit('t', 7, 2, 2, &red_2x2, "q=2").as_bytes());
    src.feed(b"\x1b_Ga=p,U=1,i=7,p=3,c=2,r=2,q=2\x1b\\");
    // Place U+10EEEE with fg=indexed 7 (image_id=7), underline=indexed 3 (placement_id=3), diacritics row 0/col 0 & col 1.
    src.feed(
        "\x1b[38;5;7;58;5;3m\u{10EEEE}\u{0305}\u{0305}\u{10EEEE}\u{0305}\u{030D}\x1b[0m\r\n"
            .as_bytes(),
    );

    // 2. Transmit & directly place image id=9 at row 5 col 10 (1-based) with c=3, r=2, C=1.
    src.feed(b"\x1b[5;10H");
    src.feed(kitty_rgba_transmit('T', 9, 2, 2, &blue_2x2, "p=4,c=3,r=2,C=1,q=2").as_bytes());
    // Move cursor to known final coordinate (row 12, col 15 -> 0-based (11, 14)).
    src.feed(b"\x1b[12;15HAFTER_IMAGES");
    let expected_cursor = src.cursor_position();

    // Full reconnect snapshot (`max_history_lines: None`) must include PNG `a=t,f=100`, `a=p,U=1`, and direct `a=p`.
    let full = src.serialize_replay(ReplayOptions::default());
    let full_str = String::from_utf8_lossy(&full.payload);
    let u1_tx_pos = full_str
        .find("\x1b_Ga=t,f=100,t=d,i=7,q=2;")
        .expect("U=1 PNG transmit missing");
    let u1_place_pos = full_str
        .find("\x1b_Ga=p,U=1,i=7,p=3,c=2,r=2,q=2\x1b\\")
        .expect("U=1 virtual placement missing");
    let text_pos = full_str.find("AFTER_IMAGES").expect("screen text missing");
    let direct_place_pos = full_str
        .find("\x1b_Ga=p,i=9,C=1,p=4,c=3,r=2,q=2\x1b\\")
        .expect("direct placement missing");
    assert!(
        u1_tx_pos < u1_place_pos && u1_place_pos < text_pos,
        "U=1 transmit & virtual placement must precede FormatOptions::snapshot()"
    );
    assert!(
        text_pos < direct_place_pos,
        "direct placement must follow FormatOptions::snapshot()"
    );

    // Round-trip into a brand-new engine and verify full restoration!
    let mut dst = RioVtEngine::new(VtConfig::new(80, 24));
    dst.feed(&full.payload);
    assert_eq!(dst.cursor_position(), expected_cursor);
    assert_eq!(
        dst.crosswords().graphics.kitty_images[&7].data.pixels,
        red_2x2
    );
    assert_eq!(
        dst.crosswords().graphics.kitty_images[&9].data.pixels,
        blue_2x2
    );
    let dst_vp = dst
        .crosswords()
        .graphics
        .kitty_virtual_placements
        .get(&(7, 3))
        .expect("restored U=1 virtual placement");
    assert_eq!((dst_vp.columns, dst_vp.rows), (2, 2));
    let dst_dp = dst
        .crosswords()
        .graphics
        .kitty_placements
        .get(&(9, 4))
        .expect("restored direct placement");
    assert_eq!(
        (
            dst_dp.dest_col,
            dst_dp.requested_columns,
            dst_dp.requested_rows
        ),
        (9, 3, 2)
    );

    // Slow-client 500-line catch-up snapshot MUST skip all image retransmission!
    let catchup = src.serialize_replay(ReplayOptions {
        max_history_lines: Some(DEFAULT_CATCHUP_HISTORY_LINES),
        plain: false,
    });
    let catchup_str = String::from_utf8_lossy(&catchup.payload);
    assert!(
        !catchup_str.contains("\x1b_G"),
        "500-line catch-up snapshot must skip Kitty image retransmission"
    );
    assert!(catchup_str.contains("AFTER_IMAGES"));
}

#[test]
fn full_snapshot_replays_alt_screen_kitty_u1_and_respects_png_budget_priority() {
    // 1. Alt-screen TUI (`oh-my-pi` / `pi` style) with U=1 image restores into active alt screen.
    let mut src = RioVtEngine::new(VtConfig::new(80, 24));
    src.feed(b"PRIMARY_PROMPT\r\n");
    src.feed(b"\x1b[?1049h\x1b[H");
    let green_2x2 = [
        0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255,
    ];
    src.feed(kitty_rgba_transmit('t', 15, 2, 2, &green_2x2, "q=2").as_bytes());
    src.feed(b"\x1b_Ga=p,U=1,i=15,p=1,c=2,r=1,q=2\x1b\\");
    src.feed("\x1b[38;5;15;58;5;1m\u{10EEEE}\u{0305}\u{0305}\x1b[0m ALT_TUI".as_bytes());

    let snap = src.serialize_replay(ReplayOptions::default());
    let mut dst = RioVtEngine::new(VtConfig::new(80, 24));
    dst.feed(&snap.payload);
    assert!(
        dst.crosswords().graphics.kitty_images.contains_key(&15),
        "alt-screen U=1 image must be active on alt screen after snapshot restore"
    );
    assert!(
        dst.crosswords()
            .graphics
            .kitty_virtual_placements
            .contains_key(&(15, 1))
    );
    assert!(dst.viewport_text()[0].contains("ALT_TUI"));

    // 2. Budget prioritization: when PNGs exceed budget, active-viewport & newest images win.
    let mut cfg = VtConfig::new(80, 10);
    // Allow ~1.5 noisy 32x32 PNGs (each noisy 32x32 RGBA PNG is ~4 KB).
    cfg.snapshot_image_budget_bytes = 5_000;
    let mut budgeted = RioVtEngine::new(cfg);

    let make_noisy_rgba = |seed: u32| -> Vec<u8> {
        let mut s = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let mut out = Vec::with_capacity(32 * 32 * 4);
        for _ in 0..(32 * 32) {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            out.push((s >> 24) as u8);
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            out.push((s >> 24) as u8);
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            out.push((s >> 24) as u8);
            out.push(255);
        }
        out
    };

    // Older offscreen image (id=1) scrolled into history.
    budgeted.feed(kitty_rgba_transmit('t', 1, 32, 32, &make_noisy_rgba(1), "q=2").as_bytes());
    budgeted.feed(b"\x1b_Ga=p,U=1,i=1,p=1,c=2,r=2,q=2\x1b\\");
    budgeted.feed("\x1b[38;5;1;58;5;1m\u{10EEEE}\u{0305}\u{0305}\x1b[0m\r\n".as_bytes());
    for i in 0..15 {
        budgeted.feed(format!("SCROLL-{i}\r\n").as_bytes());
    }

    // Newer active-viewport image (id=2).
    budgeted.feed(kitty_rgba_transmit('t', 2, 32, 32, &make_noisy_rgba(2), "q=2").as_bytes());
    budgeted.feed(b"\x1b_Ga=p,U=1,i=2,p=1,c=2,r=2,q=2\x1b\\");
    budgeted.feed("\x1b[38;5;2;58;5;1m\u{10EEEE}\u{0305}\u{0305}\x1b[0m".as_bytes());

    let snap_b = budgeted.serialize_replay(ReplayOptions::default());
    let mut dst_b = RioVtEngine::new(VtConfig::new(80, 10));
    dst_b.feed(&snap_b.payload);
    assert!(
        dst_b.crosswords().graphics.kitty_images.contains_key(&2),
        "active-viewport newest image must be prioritized within PNG budget"
    );
    assert!(
        !dst_b.crosswords().graphics.kitty_images.contains_key(&1),
        "older offscreen image must be dropped when exceeding PNG budget"
    );
}

#[test]
fn plain_capture_mode_unwraps_soft_wraps_includes_scrollback_and_trims_trailing_blanks() {
    let mut vt = RioVtEngine::new(VtConfig::new(10, 5));
    // Line 1: soft-wrapped across 2 rows ("ABCDEFGHIJ" + "KLMNO"), plus color escapes.
    vt.feed(b"\x1b[32mABCDEFGHIJKLMNO\x1b[0m\r\n");
    // Push lines so line 1 scrolls into scrollback, leaving trailing blank viewport rows.
    vt.feed(b"L2\r\nL3\r\nL4\r\nL5");

    let plain = vt.serialize_replay(ReplayOptions {
        max_history_lines: None,
        plain: true,
    });
    let text = String::from_utf8(plain.payload).expect("valid UTF-8 plain text");
    assert!(
        !text.contains('\x1b'),
        "plain capture must contain zero ANSI escape sequences: {text:?}"
    );
    let lines: Vec<&str> = text.split('\n').collect();
    assert_eq!(lines, vec!["ABCDEFGHIJKLMNO", "L2", "L3", "L4", "L5"]);
}

#[test]
fn osc7501_query_replies_immediately_and_captures_reports_prompt_start_and_reset() {
    use base64::Engine as _;
    use lyrel_terminal_worker::framing::{
        ProgramBlockedKind, ProgramStatusEvent, ProgramStatusReport, ProgramStatusState,
    };
    use std::sync::{Arc, Mutex};

    let mut vt = RioVtEngine::new(VtConfig::new(80, 24));
    let replies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let replies_sink = Arc::clone(&replies);
    vt.set_reply_sink(Some(Arc::new(move |reply: String| {
        replies_sink.lock().unwrap().push(reply);
    })));

    // 1. Immediate support probe reply via single-responder reply_sink (ST terminator).
    let probe_outcome = vt.feed(b"\x1b]7501;?\x1b\\");
    assert_eq!(probe_outcome.program_status_events().count(), 0);
    {
        let r = replies.lock().unwrap();
        assert_eq!(
            r.as_slice(),
            &[
                "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\"
            ]
        );
    }

    // 2. Reports + PromptStart (OSC 133 A) + Reset (RIS) captured in exact order.
    let title_b64 = base64::engine::general_purpose::STANDARD.encode("Cargo build");
    let msg_b64 = base64::engine::general_purpose::STANDARD.encode("Compiling crate");
    let seq = format!(
        "\x1b]7501;state=working:app=cargo:progress=45:title={title_b64}:msg={msg_b64}:id=build/rust\x1b\\\
         \x1b]7501;state=blocked:kind=permission:app=claude-code:id=agent/tool\x1b\\\
         \x1b]133;A\x07\
         \x1bc"
    );
    let outcome = vt.feed(seq.as_bytes());
    assert_eq!(
        outcome.program_status_events().cloned().collect::<Vec<_>>(),
        vec![
            ProgramStatusEvent::Report {
                status: ProgramStatusReport {
                    state: ProgramStatusState::Working,
                    kind: None,
                    app: Some("cargo".to_owned()),
                    msg: Some("Compiling crate".to_owned()),
                    title: Some("Cargo build".to_owned()),
                    progress: Some(45),
                    id: Some("build/rust".to_owned()),
                },
            },
            ProgramStatusEvent::Report {
                status: ProgramStatusReport {
                    state: ProgramStatusState::Blocked,
                    kind: Some(ProgramBlockedKind::Permission),
                    app: Some("claude-code".to_owned()),
                    msg: None,
                    title: None,
                    progress: None,
                    id: Some("agent/tool".to_owned()),
                },
            },
            ProgramStatusEvent::PromptStart,
            ProgramStatusEvent::Reset,
        ]
    );

    // 3. After `reset()` / `rebuild_clean()`, OSC 7501 must remain enabled and answer probes.
    replies.lock().unwrap().clear();
    vt.reset();
    vt.feed(b"\x1b]7501;?\x07");
    let post_reset_replies = replies.lock().unwrap();
    assert_eq!(
        post_reset_replies.as_slice(),
        &["\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x07"]
    );
}

#[test]
fn sparse_primary_with_history_preserves_full_vt_state_direct_kitty_and_short_viewport_non_pushout()
{
    use rio_vt::config::colors::{AnsiColor, NamedColor};
    use rio_vt::crosswords::grid::Dimensions;
    use rio_vt::crosswords::pos::{Column, Line, Pos};

    let mut src = RioVtEngine::with_conpty_policy(VtConfig::new(80, 24), true);
    for i in 0..4 {
        src.feed(format!("HIST-{i}\r\n").as_bytes());
    }
    src.feed(b"\x1b[2J\x1b[H");
    // Grow to 36 rows under ConPTY policy so 4 history lines stay in scrollback while visible
    // viewport is sparse (only top rows occupied, bottom rows blank).
    src.resize(80, 36);

    // 1. OSC 133 command zone + visible content on rows 0..=6.
    src.feed(
        b"\x1b]133;A\x07PROMPT> \x1b]133;B\x07echo hi\x1b]133;C\x07\r\n\
          hi\r\n\
          \x1b]133;D;0\x07\x1b]133;A\x07ROW2\r\n\
          ROW3\r\n\
          ROW4\r\n\
          ROW5\r\n\
          NEXT> \x1b]133;B\x07",
    );

    // 2. Custom tab stop at column 12 (1-based 13).
    src.feed(b"\x1b[3g\x1b[13G\x1bH");
    // 3. Saved cursor (DECSC) at row 3, col 5 (1-based 4;6).
    src.feed(b"\x1b[4;6H\x1b7");
    // 4. Direct Kitty placement at screen row 2, col 3 (1-based 3;4).
    let rgba = vec![
        255u8, 0, 128, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
    ];
    src.feed(kitty_rgba_transmit('t', 7, 2, 2, &rgba, "q=2").as_bytes());
    src.feed(b"\x1b[3;4H\x1b_Ga=p,i=7,p=1,c=4,r=2,C=1,q=2\x1b\\");
    // 5. Kitty keyboard stack pushed twice (1 then 5), OSC 7 cwd, active SGR red + OSC 8 link,
    //    and final cursor on row 6, col 8 (1-based 7;9).
    src.feed(b"\x1b[>1u\x1b[>5u");
    src.feed(b"\x1b]7;file:///tmp/sparse-cwd\x1b\\");
    src.feed(b"\x1b[7;9H\x1b[31m\x1b]8;;https://lyrel.dev/docs\x1b\\");

    assert_eq!(src.cursor_position(), (6, 8));
    assert!(src.history_lines() >= 4);

    let snapshot = src.serialize_replay(ReplayOptions::default());
    assert!(!snapshot.reset_occurred);

    // (A) Replay into same-size (80x36) receiver: verify FULL VT fidelity + direct Kitty coords.
    let mut dst_36 = RioVtEngine::new(VtConfig::new(80, 36));
    let out_36 = dst_36.feed(&snapshot.payload);
    assert!(!out_36.reset_occurred);
    assert_eq!(dst_36.cursor_position(), (6, 8));
    let hist_36 = dst_36.history_text();
    assert!(
        hist_36.iter().any(|l| l == "HIST-0") && hist_36.iter().any(|l| l == "HIST-3"),
        "expected HIST-0..HIST-3 in 36-row scrollback, got {hist_36:?}"
    );
    let vp_36 = dst_36.viewport_text();
    assert_eq!(vp_36[0], "PROMPT> echo hi");
    assert_eq!(vp_36[1], "hi");
    assert_eq!(vp_36[6], "NEXT>");

    // OSC 7 cwd preserved
    assert!(
        dst_36
            .current_directory()
            .is_some_and(|d| d.ends_with("sparse-cwd")),
        "expected OSC 7 cwd preserved, got {:?}",
        dst_36.current_directory()
    );
    // OSC 133 command output preserved
    let cmd_out = dst_36.last_command_output();
    assert_eq!(
        cmd_out.output.as_deref().map(str::trim),
        Some("hi"),
        "expected OSC 133 command output preserved, got {cmd_out:?}"
    );
    // Direct Kitty placement aligned on exact screen row 2, col 3
    let cw36 = dst_36.crosswords();
    let vp_top_36 = (cw36.grid.lines_evicted() + cw36.grid.history_size() as u64) as i64;
    let placement_36 = cw36
        .graphics
        .kitty_placements
        .values()
        .find(|p| p.image_id == 7)
        .expect("direct Kitty placement id=7 preserved on 36-row receiver");
    assert_eq!(placement_36.dest_row - vp_top_36, 2);
    assert_eq!(placement_36.dest_col, 3);

    // Full Kitty keyboard stack preserved (current=5, pop once -> 1)
    assert_eq!(dst_36.input_mode_tracker().kitty_keyboard_flags(), 5);
    dst_36.feed(b"\x1b[<u");
    assert_eq!(
        dst_36.input_mode_tracker().kitty_keyboard_flags(),
        1,
        "popping Kitty keyboard stack must reveal underlying flags=1"
    );

    // Active cursor SGR (Red) and OSC 8 hyperlink preserved for next written character
    dst_36.feed(b"Z");
    {
        let cw = dst_36.crosswords();
        let pos = Pos::new(Line(6), Column(8));
        let style = cw.grid.style_of(&cw.grid[pos]);
        assert_eq!(
            style.fg,
            AnsiColor::Named(NamedColor::Red),
            "active cursor foreground SGR must survive sparse replay"
        );
        let link = cw.cell_hyperlink(Line(6), Column(8));
        assert_eq!(
            link.as_ref().map(|h| h.uri()),
            Some("https://lyrel.dev/docs"),
            "active cursor OSC 8 hyperlink must survive sparse replay"
        );
    }

    // Custom tab stop at col 12 preserved
    dst_36.feed(b"\r\tT");
    assert_eq!(
        dst_36.cursor_position(),
        (6, 13),
        "custom tab stop at col 12 must land 'T' at col 12 (cursor col 13)"
    );

    // Saved cursor (DECSC) at (3, 5) preserved
    dst_36.feed(b"\x1b8");
    assert_eq!(
        dst_36.cursor_position(),
        (3, 5),
        "saved cursor (DECSC) must survive sparse replay"
    );

    // (B) Replay into shorter (80x24) receiver: top content lines stay visible (no pushout)
    //     and direct Kitty placement aligns with visible row 2, col 3.
    let mut dst_24 = RioVtEngine::new(VtConfig::new(80, 24));
    let out_24 = dst_24.feed(&snapshot.payload);
    assert!(!out_24.reset_occurred);
    let vp_24 = dst_24.viewport_text();
    assert_eq!(
        vp_24[0], "PROMPT> echo hi",
        "top content row must remain visible in 24-row viewport (no pushout)"
    );
    assert_eq!(vp_24[1], "hi");
    assert_eq!(vp_24[6], "NEXT>");
    assert_eq!(dst_24.cursor_position(), (6, 8));
    let cw24 = dst_24.crosswords();
    let vp_top_24 = (cw24.grid.lines_evicted() + cw24.grid.history_size() as u64) as i64;
    let placement_24 = cw24
        .graphics
        .kitty_placements
        .values()
        .find(|p| p.image_id == 7)
        .expect("direct Kitty placement id=7 preserved on 24-row receiver");
    assert_eq!(
        placement_24.dest_row - vp_top_24,
        2,
        "direct Kitty placement row must align with sparse viewport row 2"
    );
    assert_eq!(placement_24.dest_col, 3);
}

#[test]
fn slow_client_500_line_catchup_on_alt_screen_retains_500_primary_history_dual_screen_and_skips_images()
 {
    let mut src = RioVtEngine::new(VtConfig::new(80, 10));
    // Push 700 lines into primary history so primary scrollback exceeds 500 lines.
    for i in 0..700 {
        src.feed(format!("PRI-{i:04}\r\n").as_bytes());
    }
    src.feed(b"PRI_VISIBLE_ANCHOR");
    let rgba = vec![
        10u8, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
    ];
    src.feed(kitty_rgba_transmit('t', 10, 2, 2, &rgba, "q=2").as_bytes());
    src.feed(b"\x1b_Ga=p,U=1,i=10,p=1,c=2,r=2,q=2\x1b\\");

    // Enter alt screen, render TUI content, enable Kitty keyboard flags, and attach alt image.
    src.feed(b"\x1b[?1049h\x1b[HALT_TUI_HEADER\x1b[>3u");
    src.feed(kitty_rgba_transmit('t', 11, 2, 2, &rgba, "q=2").as_bytes());
    src.feed(b"\x1b[3;2H\x1b_Ga=p,i=11,p=1,c=2,r=2,C=1,q=2\x1b\\");
    src.feed(b"\x1b[5;8H");

    let catchup = src.serialize_replay(ReplayOptions {
        max_history_lines: Some(DEFAULT_CATCHUP_HISTORY_LINES),
        plain: false,
    });
    assert!(!catchup.reset_occurred);
    assert_eq!(
        catchup.retained_history_lines, DEFAULT_CATCHUP_HISTORY_LINES as u64,
        "alt-screen catch-up must retain up to 500 primary history lines"
    );
    let catchup_str = String::from_utf8_lossy(&catchup.payload);
    assert!(
        !catchup_str.contains("\x1b_G"),
        "slow-client catch-up must skip Kitty image retransmission"
    );

    // Seed destination with stale history to confirm `\x1b[3J` clears stale scrollback.
    let mut dst = RioVtEngine::new(VtConfig::new(80, 10));
    for i in 0..40 {
        dst.feed(format!("STALE-{i:02}\r\n").as_bytes());
    }
    let out = dst.feed(&catchup.payload);
    assert!(!out.reset_occurred);
    assert_eq!(dst.viewport_text()[0], "ALT_TUI_HEADER");
    assert_eq!(dst.cursor_position(), (4, 7));
    assert_eq!(dst.input_mode_tracker().kitty_keyboard_flags(), 3);
    assert!(dst.crosswords().graphics.kitty_images.is_empty());

    // Leave alt screen and verify primary screen + trailing 500 history lines survived intact.
    dst.feed(b"\x1b[?1049l");
    assert!(
        dst.viewport_text()
            .iter()
            .any(|l| l.contains("PRI_VISIBLE_ANCHOR")),
        "primary visible screen must be restored after exiting alt screen: {:?}",
        dst.viewport_text()
    );
    let restored_hist = dst.history_text();
    assert_eq!(
        restored_hist.len(),
        DEFAULT_CATCHUP_HISTORY_LINES,
        "expected exactly 500 retained primary history lines after leaving alt screen"
    );
    assert!(
        !restored_hist.iter().any(|l| l.starts_with("STALE-")),
        "stale client history must be cleared by CSI 3 J"
    );
    assert!(
        !restored_hist.iter().any(|l| l == "PRI-0000"),
        "oldest primary lines beyond 500 must be dropped"
    );
    assert!(
        restored_hist.iter().any(|l| l == "PRI-0690"),
        "newest primary history lines must be retained: tail={:?}",
        &restored_hist[restored_hist.len().saturating_sub(5)..]
    );
}
