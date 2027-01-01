use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use lyrel_terminal_worker::TERMINAL_WORKER_PROTOCOL_VERSION;
use lyrel_terminal_worker::backpressure::{
    BACKPRESSURE_LIMIT_BYTES, BoundedByteQueue, LiveTailPushOutcome, QueuePushResult,
    ReplayLiveTail, SLOW_CLIENT_OUTPUT_THRESHOLD_BYTES, SlowClientDecision, SlowClientTracker,
};
use lyrel_terminal_worker::client::{IncomingFrame, WorkerClient};
use lyrel_terminal_worker::coalescer::{COALESCE_WINDOW, TerminalOutputCoalescer};
use lyrel_terminal_worker::framing::{ControlMessage, PtyBinaryFrame};
use lyrel_terminal_worker::input_mode::TerminalInputModeTracker;
use lyrel_terminal_worker::pty_manager::{PtyManager, SpawnTerminalParams};
use lyrel_terminal_worker::records::{active_record_path, read_active_record};
use lyrel_terminal_worker::vt::{
    AlacrittyVtEngine, DEFAULT_CATCHUP_HISTORY_LINES, ReplayOptions, VtConfig, VtEngine,
    VtFeedOutcome, VtReplaySnapshot,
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
fn coalescer_leading_trailing_5ms_carries_last_revision_and_flushes_at_boundaries() {
    let mut coal = TerminalOutputCoalescer::default_window();
    let t0 = Instant::now();

    // Leading edge flushes immediately with revision 1.
    let first = coal.push(
        PtyBinaryFrame {
            terminal_slot: 1,
            revision: 1,
            data: b"A".to_vec(),
        },
        t0,
    );
    assert_eq!(
        first,
        Some(PtyBinaryFrame {
            terminal_slot: 1,
            revision: 1,
            data: b"A".to_vec(),
        })
    );

    // Next chunks inside 5ms window coalesce into 1 trailing frame with LAST revision (4).
    assert!(
        coal.push(
            PtyBinaryFrame {
                terminal_slot: 1,
                revision: 2,
                data: b"B".to_vec(),
            },
            t0 + Duration::from_millis(1),
        )
        .is_none()
    );
    assert!(
        coal.push(
            PtyBinaryFrame {
                terminal_slot: 1,
                revision: 3,
                data: b"C".to_vec(),
            },
            t0 + Duration::from_millis(2),
        )
        .is_none()
    );
    assert!(
        coal.push(
            PtyBinaryFrame {
                terminal_slot: 1,
                revision: 4,
                data: b"D".to_vec(),
            },
            t0 + Duration::from_millis(3),
        )
        .is_none()
    );

    // Sibling slot 2 is independent and still gets its own immediate leading flush!
    let sibling = coal.push(
        PtyBinaryFrame {
            terminal_slot: 2,
            revision: 1,
            data: b"SIB".to_vec(),
        },
        t0 + Duration::from_millis(2),
    );
    assert!(sibling.is_some());

    // Before 5ms expires, nothing is due yet.
    assert!(coal.flush_due(t0 + Duration::from_millis(4)).is_empty());

    // At exactly 5ms, trailing edge emits 1 frame carrying "BCD" and revision 4.
    let due = coal.flush_due(t0 + COALESCE_WINDOW);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].terminal_slot, 1);
    assert_eq!(due[0].revision, 4);
    assert_eq!(due[0].data, b"BCD");

    // Boundary flush forces immediate drain before snapshotReady / titleChange / exit.
    assert!(
        coal.push(
            PtyBinaryFrame {
                terminal_slot: 1,
                revision: 5,
                data: b"E".to_vec(),
            },
            t0 + Duration::from_millis(6),
        )
        .is_none()
    );
    assert!(
        coal.push(
            PtyBinaryFrame {
                terminal_slot: 1,
                revision: 6,
                data: b"F".to_vec(),
            },
            t0 + Duration::from_millis(7),
        )
        .is_none()
    );
    let boundary = coal
        .flush_terminal(1, t0 + Duration::from_millis(7))
        .expect("boundary flush");
    assert_eq!(boundary.revision, 6);
    assert_eq!(boundary.data, b"EF");
    assert!(!coal.has_pending(1));
}

#[test]
fn backpressure_tier1_tier2_tier3_isolation_units() {
    // Tier 1: controller socket backlog > 4 MiB disconnects cleanly.
    let mut q: BoundedByteQueue<u8> = BoundedByteQueue::new(BACKPRESSURE_LIMIT_BYTES);
    assert_eq!(
        q.push(1, BACKPRESSURE_LIMIT_BYTES),
        QueuePushResult::Enqueued
    );
    assert_eq!(q.push(2, 1), QueuePushResult::OverflowDisconnect);
    assert!(q.is_closed());
    assert_eq!(q.queued_bytes(), 0);

    // Tier 2: viewer replay live-tail deduplicates <= replayRevision and caps at 4 MiB independently.
    let mut tail_a = ReplayLiveTail::default_cap(10);
    let mut tail_b = ReplayLiveTail::default_cap(10);
    assert_eq!(
        tail_a.push(PtyBinaryFrame {
            terminal_slot: 1,
            revision: 9,
            data: b"old".to_vec(),
        }),
        LiveTailPushOutcome::Deduplicated
    );
    assert_eq!(
        tail_a.push(PtyBinaryFrame {
            terminal_slot: 1,
            revision: 10,
            data: b"dup".to_vec(),
        }),
        LiveTailPushOutcome::Deduplicated
    );
    assert_eq!(
        tail_a.push(PtyBinaryFrame {
            terminal_slot: 1,
            revision: 11,
            data: vec![b'a'; BACKPRESSURE_LIMIT_BYTES],
        }),
        LiveTailPushOutcome::Buffered
    );
    assert_eq!(
        tail_a.push(PtyBinaryFrame {
            terminal_slot: 1,
            revision: 12,
            data: b"overflow".to_vec(),
        }),
        LiveTailPushOutcome::OverflowDropViewer
    );
    // Sibling viewer/terminal live-tail remains completely healthy.
    assert_eq!(
        tail_b.push(PtyBinaryFrame {
            terminal_slot: 2,
            revision: 11,
            data: b"healthy".to_vec(),
        }),
        LiveTailPushOutcome::Buffered
    );
    assert_eq!(tail_b.drain_all().len(), 1);

    // Tier 3: slow client triggers ONLY when output > 256 KiB AND total queued > 4 MiB.
    let mut tracker = SlowClientTracker::default();
    tracker.record_queued(BACKPRESSURE_LIMIT_BYTES + 1);
    assert_eq!(
        tracker.record_output(SLOW_CLIENT_OUTPUT_THRESHOLD_BYTES),
        SlowClientDecision::Normal
    );
    assert_eq!(
        tracker.record_output(1),
        SlowClientDecision::TriggerCatchUp {
            history_lines: DEFAULT_CATCHUP_HISTORY_LINES
        }
    );

    // High output (> 256 KiB) with queue <= 4 MiB stays Normal.
    let mut tracker2 = SlowClientTracker::default();
    assert_eq!(
        tracker2.record_output(BACKPRESSURE_LIMIT_BYTES),
        SlowClientDecision::Normal
    );
    assert_eq!(
        tracker2.record_output(1),
        SlowClientDecision::TriggerCatchUp {
            history_lines: DEFAULT_CATCHUP_HISTORY_LINES
        }
    );
}

struct PanickingVtEngine {
    inner: AlacrittyVtEngine,
    panic_next_feed: bool,
    panic_next_serialize: bool,
}

impl VtEngine for PanickingVtEngine {
    fn feed(&mut self, bytes: &[u8]) -> VtFeedOutcome {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if self.panic_next_feed {
                self.panic_next_feed = false;
                panic!("simulated VT parse crash");
            }
            self.inner.feed(bytes)
        }));
        match res {
            Ok(out) => out,
            Err(_) => {
                self.inner.reset();
                VtFeedOutcome {
                    title_changed: None,
                    reset_occurred: true,
                }
            }
        }
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        self.inner.resize(cols, rows);
    }

    fn serialize_replay(&mut self, options: ReplayOptions) -> VtReplaySnapshot {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if self.panic_next_serialize {
                self.panic_next_serialize = false;
                panic!("simulated VT serialize crash");
            }
            self.inner.serialize_replay(options)
        }));
        match res {
            Ok(snap) => snap,
            Err(_) => {
                self.inner.reset();
                let mut snap = self.inner.serialize_replay(ReplayOptions::default());
                snap.reset_occurred = true;
                snap
            }
        }
    }

    fn input_mode_tracker(&self) -> &TerminalInputModeTracker {
        self.inner.input_mode_tracker()
    }

    fn dimensions(&self) -> (u16, u16) {
        self.inner.dimensions()
    }

    fn resize_pull_scrollback(&self) -> bool {
        self.inner.resize_pull_scrollback()
    }

    fn history_lines(&self) -> usize {
        self.inner.history_lines()
    }

    fn history_bytes(&self) -> usize {
        self.inner.history_bytes()
    }

    fn title(&self) -> Option<&str> {
        self.inner.title()
    }

    fn set_title(&mut self, title: Option<String>) {
        self.inner.set_title(title);
    }

    fn viewport_text(&self) -> Vec<String> {
        self.inner.viewport_text()
    }

    fn history_text(&self) -> Vec<String> {
        self.inner.history_text()
    }

    fn cursor_position(&self) -> (usize, usize) {
        self.inner.cursor_position()
    }

    fn mode_bits(&self) -> u32 {
        self.inner.mode_bits()
    }

    fn reset(&mut self) {
        self.inner.reset();
    }
}

#[test]
fn catch_unwind_panic_resets_only_faulting_terminal_and_preserves_sibling() {
    let faults = Arc::new(Mutex::new(Vec::new()));
    let faults_cb = Arc::clone(&faults);
    let spawned_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let spawned_cb = Arc::clone(&spawned_count);

    let pty = PtyManager::new(Arc::new(|_| {}), Arc::new(|_| {}))
        .with_fault_callback(Arc::new(move |ev| {
            faults_cb.lock().unwrap().push(ev);
        }))
        .with_vt_factory(Arc::new(move |cols, rows| {
            let idx = spawned_cb.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            if idx == 0 {
                Box::new(PanickingVtEngine {
                    inner: AlacrittyVtEngine::new(VtConfig::new(cols, rows)),
                    panic_next_feed: true,
                    panic_next_serialize: true,
                })
            } else {
                Box::new(AlacrittyVtEngine::new(VtConfig::new(cols, rows)))
            }
        }));

    #[cfg(windows)]
    let (cmd, args_boom, args_sib) = (
        "cmd.exe".to_owned(),
        vec!["/C".to_owned(), "echo BOOM_OUTPUT".to_owned()],
        vec!["/C".to_owned(), "echo SIBLING_SURVIVED".to_owned()],
    );
    #[cfg(not(windows))]
    let (cmd, args_boom, args_sib) = (
        "/bin/sh".to_owned(),
        vec!["-c".to_owned(), "echo BOOM_OUTPUT".to_owned()],
        vec!["-c".to_owned(), "echo SIBLING_SURVIVED".to_owned()],
    );

    pty.spawn(SpawnTerminalParams {
        terminal_id: Some("term-boom".to_owned()),
        command: Some(cmd.clone()),
        args: args_boom,
        cwd: None,
        env: Default::default(),
        cols: 80,
        rows: 24,
        title: Some("Boom".to_owned()),
    })
    .expect("spawn boom");

    pty.spawn(SpawnTerminalParams {
        terminal_id: Some("term-sibling".to_owned()),
        command: Some(cmd),
        args: args_sib,
        cwd: None,
        env: Default::default(),
        cols: 80,
        rows: 24,
        title: Some("Sibling".to_owned()),
    })
    .expect("spawn sibling");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (_, _, sib_snap) = pty
            .snapshot_replay("term-sibling", ReplayOptions::default())
            .expect("sibling snapshot");
        let saw_parse_fault = !faults.lock().unwrap().is_empty();
        if saw_parse_fault
            && String::from_utf8_lossy(&sib_snap.payload).contains("SIBLING_SURVIVED")
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for fault + sibling output"
        );
        thread::sleep(Duration::from_millis(20));
    }

    // Trigger serialize panic on `term-boom` only.
    let (_, _, boom_snap) = pty
        .snapshot_replay("term-boom", ReplayOptions::default())
        .expect("boom snapshot recovers via reset");
    assert!(boom_snap.reset_occurred);

    // Sibling snapshot remains clean and untouched.
    let (_, _, sib_snap) = pty
        .snapshot_replay("term-sibling", ReplayOptions::default())
        .expect("sibling snapshot");
    assert!(!sib_snap.reset_occurred);
    assert!(String::from_utf8_lossy(&sib_snap.payload).contains("SIBLING_SURVIVED"));

    let recorded = faults.lock().unwrap();
    assert!(
        recorded
            .iter()
            .any(|e| e.terminal_id == "term-boom" && e.phase == "parse")
    );
    assert!(
        recorded
            .iter()
            .any(|e| e.terminal_id == "term-boom" && e.phase == "serialize")
    );
    assert!(recorded.iter().all(|e| e.terminal_id == "term-boom"));
}

#[test]
fn worker_drops_stalled_controller_over_4mib_without_killing_pty() {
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

    // Healthy controller keeps reading and owns the PTY.
    let (mut healthy, _) = WorkerClient::connect_and_hello(
        &socket_path,
        &rec.secret,
        TERMINAL_WORKER_PROTOCOL_VERSION,
        Duration::from_secs(5),
    )
    .expect("connect healthy");

    // Stalled controller attaches and then STOPS READING completely.
    let (mut stalled, _) = WorkerClient::connect_and_hello(
        &socket_path,
        &rec.secret,
        TERMINAL_WORKER_PROTOCOL_VERSION,
        Duration::from_secs(5),
    )
    .expect("connect stalled");

    // Emit > 6 MiB of PTY output only AFTER both `healthy` and `stalled` are attached so the
    // stalled controller reliably observes the full burst and crosses its 4 MiB backlog cap.
    #[cfg(windows)]
    let (cmd, args) = (
        "powershell.exe".to_owned(),
        vec![
            "-NoProfile".to_owned(),
            "-Command".to_owned(),
            "[Console]::ReadLine() | Out-Null; $out = [Console]::OpenStandardOutput(); $chunk = [Text.Encoding]::ASCII.GetBytes((('B' * 110) + \"`r`n\") * 512); for ($i = 0; $i -lt 110; $i++) { $out.Write($chunk, 0, $chunk.Length) }; $out.Flush(); Start-Sleep -Seconds 30".to_owned(),
        ],
    );
    #[cfg(not(windows))]
    let (cmd, args) = (
        "/bin/sh".to_owned(),
        vec![
            "-c".to_owned(),
            "read _go; yes \"$(printf '%0110d' 0)\" | head -n 56000; sleep 30".to_owned(),
        ],
    );

    healthy
        .send_control(&ControlMessage::CreateTerminal {
            terminal_id: Some("term-flood".to_owned()),
            command: Some(cmd),
            args,
            cwd: None,
            env: Default::default(),
            cols: 120,
            rows: 24,
            title: Some("Flood".to_owned()),
        })
        .expect("createTerminal");

    let created = loop {
        match healthy.read_next().expect("read create result") {
            IncomingFrame::Control(ControlMessage::CreateTerminalResult { terminal }) => {
                break terminal;
            }
            _ => continue,
        }
    };
    assert!(created.alive);

    stalled
        .send_control(&ControlMessage::AttachTerminal {
            terminal_id: "term-flood".to_owned(),
        })
        .expect("stalled attach");
    loop {
        match stalled.read_next().expect("stalled attach result") {
            IncomingFrame::Control(ControlMessage::AttachTerminalResult { .. }) => break,
            _ => continue,
        }
    }
    // Now `stalled` stops calling `read_next()`, then trigger the PTY flood!
    #[cfg(windows)]
    let trigger = b"go\r\n";
    #[cfg(not(windows))]
    let trigger = b"go\n";
    healthy
        .send_pty_input(created.terminal_slot, trigger)
        .expect("trigger flood");

    // Drain flood on `healthy` controller until >= 5.5 MiB received.
    healthy
        .set_read_timeout(Some(Duration::from_millis(500)))
        .expect("timeout");
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut bytes_received = 0usize;
    while Instant::now() < deadline && bytes_received < 5_500_000 {
        if let Ok(IncomingFrame::Pty(frame)) = healthy.read_next() {
            bytes_received += frame.data.len();
        }
    }
    assert!(
        bytes_received >= 5_500_000,
        "expected >= 5.5 MiB received on healthy controller, got {bytes_received}"
    );

    // PTY MUST still be alive and healthy controller MUST remain connected and responsive!
    let list = healthy.list_terminals().expect("healthy listTerminals");
    assert_eq!(list.len(), 1);
    assert!(
        list[0].alive,
        "PTY must NOT be terminated when stalled controller drops"
    );

    // Stalled controller must have been disconnected (on macOS `setsockopt(SO_RCVTIMEO)` on an
    // already-closed Unix socket can itself return `EINVAL` / `InvalidInput`).
    let mut stalled_disconnected = match stalled.set_read_timeout(Some(Duration::from_millis(200))) {
        Ok(()) => false,
        Err(lyrel_terminal_worker::client::ClientError::Io(ref e))
            if matches!(
                e.kind(),
                std::io::ErrorKind::InvalidInput
                    | std::io::ErrorKind::NotConnected
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::ConnectionReset
            ) =>
        {
            true
        }
        Err(err) => panic!("unexpected stalled set_read_timeout error: {err:?}"),
    };
    let disconnect_deadline = Instant::now() + Duration::from_secs(5);
    while !stalled_disconnected && Instant::now() < disconnect_deadline {
        match stalled.read_next() {
            Ok(_) => continue,
            Err(lyrel_terminal_worker::client::ClientError::Frame(
                lyrel_terminal_worker::framing::FrameError::Closed,
            )) => {
                stalled_disconnected = true;
                break;
            }
            Err(lyrel_terminal_worker::client::ClientError::Frame(
                lyrel_terminal_worker::framing::FrameError::Io(ref e),
            )) if e.kind() == std::io::ErrorKind::TimedOut
                || e.kind() == std::io::ErrorKind::WouldBlock =>
            {
                continue;
            }
            Err(_) => {
                stalled_disconnected = true;
                break;
            }
        }
    }
    assert!(
        stalled_disconnected,
        "stalled controller exceeding 4 MiB backlog must be disconnected"
    );

    healthy.shutdown(Some("done")).expect("shutdown");
    guard.disarmed = true;
}
