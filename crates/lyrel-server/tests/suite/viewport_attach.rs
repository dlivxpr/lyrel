//! Real daemon + PTY integration tests for viewport-first attach, sequenced
//! output, newest-first background history fill, legacy fallback, and recorded
//! latency/bandwidth measurements (#552).

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_core::daemon::protocol::{
    ClientMsg, DaemonMsg, FEATURE_VIEWPORT_ATTACH, HistoryPage, ViewportCheckpoint, WinSize,
    negotiate_pane,
};
use lyrel_core::daemon::transport::{self, Stream};

const READY_WITHIN: Duration = Duration::from_secs(30);
const STREAM_WITHIN: Duration = Duration::from_secs(30);

struct DaemonInstance {
    dir: tempfile::TempDir,
    child: Child,
}

impl DaemonInstance {
    fn start() -> Self {
        let dir = tempfile::TempDir::new().unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_lyrel-server"))
            .arg("--daemon")
            .arg("--config-dir")
            .arg(dir.path())
            .env("LYREL_DATA_DIR", dir.path())
            .env("LYREL_CONTROL_SOCK", dir.path().join("control.sock"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn lyrel-server --daemon");
        let inst = Self { dir, child };
        let deadline = Instant::now() + READY_WITHIN;
        while Instant::now() < deadline {
            if let Ok(mut stream) = transport::connect_endpoint_at(&inst.endpoint()) {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                if negotiate_pane(&mut stream).is_ok() {
                    return inst;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("lyrel-server daemon did not become ready within {READY_WITHIN:?}");
    }

    fn endpoint(&self) -> PathBuf {
        #[cfg(unix)]
        let name = "daemon.sock";
        #[cfg(windows)]
        let name = "daemon.port";
        self.dir.path().join(name)
    }

    fn connect(&self) -> Stream {
        let stream = transport::connect_endpoint_at(&self.endpoint()).expect("connect to daemon");
        stream
            .set_read_timeout(Some(STREAM_WITHIN))
            .expect("set read timeout");
        stream
    }
}

impl Drop for DaemonInstance {
    fn drop(&mut self) {
        if let Ok(mut stream) = transport::connect_endpoint_at(&self.endpoint()) {
            let _ = ClientMsg::Shutdown.encode(&mut stream);
            let _ = stream.flush();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn ws() -> WinSize {
    WinSize {
        cols: 80,
        rows: 24,
        cell_w: 8,
        cell_h: 16,
    }
}

fn spawn_shell_with_long_output(daemon: &DaemonInstance, lines: usize) -> u64 {
    let mut stream = daemon.connect();
    let version = negotiate_pane(&mut stream).expect("negotiate");
    assert!(
        version.has_feature(FEATURE_VIEWPORT_ATTACH),
        "daemon must advertise {FEATURE_VIEWPORT_ATTACH}"
    );
    ClientMsg::Spawn {
        cwd: None,
        size: ws(),
        shell: None,
        owner: None,
        workspace: None,
        restore: None,
        allow_remote_clipboard_write: false,
        await_claim: false,
    }
    .encode(&mut stream)
    .unwrap();
    stream.flush().unwrap();

    let pane_id = loop {
        match DaemonMsg::read(&mut stream).unwrap() {
            DaemonMsg::Spawned { pane_id } => break pane_id,
            DaemonMsg::Error(e) => panic!("spawn failed: {e}"),
            _ => {}
        }
    };

    // Emit enough lines to exceed the 32 KiB viewport checkpoint cleanly on both
    // Windows PowerShell/cmd and Unix shells. Split the sentinel literal in the
    // command so the shell's input echo never satisfies the completion check.
    #[cfg(windows)]
    let cmd = format!(
        "1..{lines} | ForEach-Object {{ Write-Output ('VP552-ROW-' + $_.ToString('D5') + '-PADDING-0123456789ABCDEF0123456789ABCDEF') }}; Write-Output ('VP552' + '_DONE_MARKER')\r"
    );
    #[cfg(unix)]
    let cmd = format!(
        "awk 'BEGIN {{ for (i = 1; i <= {lines}; i++) printf \"VP552-ROW-%05d-PADDING-0123456789ABCDEF0123456789ABCDEF\\n\", i; print \"VP552\" \"_DONE_MARKER\" }}'\n"
    );

    ClientMsg::Input(cmd.into_bytes())
        .encode(&mut stream)
        .unwrap();
    stream.flush().unwrap();

    let mut seen = Vec::new();
    let deadline = Instant::now() + STREAM_WITHIN;
    while Instant::now() < deadline {
        match DaemonMsg::read(&mut stream).unwrap() {
            DaemonMsg::Output(b) | DaemonMsg::Snapshot(b) => {
                seen.extend_from_slice(&b);
                if seen
                    .windows(b"VP552_DONE_MARKER".len())
                    .any(|w| w == b"VP552_DONE_MARKER")
                {
                    break;
                }
            }
            DaemonMsg::Error(e) => panic!("pane error: {e}"),
            _ => {}
        }
    }
    assert!(
        seen.windows(b"VP552_DONE_MARKER".len())
            .any(|w| w == b"VP552_DONE_MARKER"),
        "shell did not finish emitting {lines} lines within timeout"
    );
    let _ = ClientMsg::Detach.encode(&mut stream);
    let _ = stream.flush();
    pane_id
}

#[test]
fn viewport_first_attach_delivers_checkpoint_pages_and_live_output_without_gaps() {
    let daemon = DaemonInstance::start();
    let pane_id = spawn_shell_with_long_output(&daemon, 1200);

    let mut stream = daemon.connect();
    let version = negotiate_pane(&mut stream).unwrap();
    assert!(version.has_feature(FEATURE_VIEWPORT_ATTACH));
    ClientMsg::SubscribeViewportAttach
        .encode(&mut stream)
        .unwrap();
    ClientMsg::Attach {
        pane_id,
        size: ws(),
        allow_remote_clipboard_write: false,
    }
    .encode(&mut stream)
    .unwrap();
    stream.flush().unwrap();

    // 1. First frame must be ViewportCheckpoint with has_history = true.
    let cp: ViewportCheckpoint = loop {
        match DaemonMsg::read(&mut stream).unwrap() {
            DaemonMsg::ViewportCheckpoint(cp) => break cp,
            DaemonMsg::Snapshot(_) => {
                panic!("opted-in viewport-attach client must not receive legacy Snapshot")
            }
            DaemonMsg::Error(e) => panic!("attach failed: {e}"),
            _ => {}
        }
    };
    assert!(cp.has_history, "1200 lines must exceed 32 KiB checkpoint");
    assert!(cp.viewport_start_seq > cp.oldest_seq);
    assert!(cp.checkpoint_seq > cp.viewport_start_seq);
    let cp_bytes: Vec<u8> = cp
        .segments
        .iter()
        .flat_map(|s| s.bytes.iter().copied())
        .collect();
    assert!(
        cp_bytes
            .windows(b"VP552_DONE_MARKER".len())
            .any(|w| w == b"VP552_DONE_MARKER"),
        "viewport checkpoint must contain the latest viewport output"
    );

    // 2. Send interactive keyboard input BEFORE requesting any history pages.
    #[cfg(windows)]
    let live_cmd = b"Write-Output ('VP552' + '_LIVE_INPUT_OK')\r".to_vec();
    #[cfg(unix)]
    let live_cmd = b"printf 'VP552%s\\n' '_LIVE_INPUT_OK'\n".to_vec();
    ClientMsg::Input(live_cmd).encode(&mut stream).unwrap();
    stream.flush().unwrap();

    let mut live_bytes = Vec::new();
    let mut last_seq = cp.checkpoint_seq;
    let deadline = Instant::now() + STREAM_WITHIN;
    while Instant::now() < deadline {
        match DaemonMsg::read(&mut stream).unwrap() {
            DaemonMsg::OutputSeq { seq, bytes } => {
                assert!(seq > last_seq, "live OutputSeq must advance monotonically");
                last_seq = seq;
                live_bytes.extend_from_slice(&bytes);
                if live_bytes
                    .windows(b"VP552_LIVE_INPUT_OK".len())
                    .any(|w| w == b"VP552_LIVE_INPUT_OK")
                {
                    break;
                }
            }
            DaemonMsg::Output(_) => {
                panic!("opted-in client must receive OutputSeq, not legacy Output")
            }
            DaemonMsg::Error(e) => panic!("stream error: {e}"),
            _ => {}
        }
    }
    assert!(
        live_bytes
            .windows(b"VP552_LIVE_INPUT_OK".len())
            .any(|w| w == b"VP552_LIVE_INPUT_OK"),
        "interactive input must work before history paging begins"
    );

    // 3. Pull history pages newest-first until !has_more.
    let mut pages: Vec<HistoryPage> = Vec::new();
    let mut cursor = cp.viewport_start_seq;
    loop {
        ClientMsg::HistoryPageRequest {
            before_seq: cursor,
            max_bytes: 32 * 1024,
        }
        .encode(&mut stream)
        .unwrap();
        stream.flush().unwrap();

        let page = loop {
            match DaemonMsg::read(&mut stream).unwrap() {
                DaemonMsg::HistoryPage(page) => break page,
                DaemonMsg::OutputSeq { seq, .. } => {
                    assert!(seq > last_seq);
                    last_seq = seq;
                }
                DaemonMsg::Error(e) => panic!("history page error: {e}"),
                _ => {}
            }
        };
        assert_eq!(
            page.end_seq, cursor,
            "pages must be contiguous with no gaps"
        );
        cursor = page.start_seq;
        let has_more = page.has_more;
        pages.push(page);
        if !has_more {
            break;
        }
    }
    assert!(pages.len() >= 2, "expected multiple history pages");

    // 4. Reassemble chronologically and verify earliest + latest lines present in order.
    let mut stitched = Vec::new();
    for page in pages.iter().rev() {
        for seg in &page.segments {
            stitched.extend_from_slice(&seg.bytes);
        }
    }
    stitched.extend_from_slice(&cp_bytes);
    let text = String::from_utf8_lossy(&stitched);
    let pos_first = text.find("VP552-ROW-00001").expect("first row present");
    let pos_mid = text.find("VP552-ROW-00600").expect("middle row present");
    let pos_last = text.find("VP552-ROW-01200").expect("last row present");
    assert!(pos_first < pos_mid && pos_mid < pos_last);
}

#[test]
fn legacy_attach_without_viewport_opt_in_keeps_full_snapshot_replay() {
    let daemon = DaemonInstance::start();
    let pane_id = spawn_shell_with_long_output(&daemon, 200);

    let mut stream = daemon.connect();
    let _version = negotiate_pane(&mut stream).unwrap();
    // Deliberately do NOT send ClientMsg::SubscribeViewportAttach.
    ClientMsg::Attach {
        pane_id,
        size: ws(),
        allow_remote_clipboard_write: false,
    }
    .encode(&mut stream)
    .unwrap();
    stream.flush().unwrap();

    let mut snapshot_bytes = Vec::new();
    let mut saw_size = false;
    let deadline = Instant::now() + STREAM_WITHIN;
    while Instant::now() < deadline {
        match DaemonMsg::read(&mut stream).unwrap() {
            DaemonMsg::Size(_) => saw_size = true,
            DaemonMsg::Snapshot(b) => {
                snapshot_bytes.extend_from_slice(&b);
                if snapshot_bytes
                    .windows(b"VP552_DONE_MARKER".len())
                    .any(|w| w == b"VP552_DONE_MARKER")
                {
                    break;
                }
            }
            DaemonMsg::ViewportCheckpoint(_)
            | DaemonMsg::HistoryPage(_)
            | DaemonMsg::OutputSeq { .. } => {
                panic!("legacy peer must never receive viewport-attach frames")
            }
            DaemonMsg::Error(e) => panic!("legacy attach failed: {e}"),
            _ => {}
        }
    }
    assert!(saw_size);
    let text = String::from_utf8_lossy(&snapshot_bytes);
    assert!(text.contains("VP552-ROW-00001"));
    assert!(text.contains("VP552-ROW-00200"));
}

/// Recorded benchmark comparing full-ring attach (pre-change behavior) vs
/// viewport-first attach + background history paging over a simulated
/// high-latency / bandwidth-constrained link. Run explicitly with:
/// `cargo test --locked -p lyrel-server --test server_integration viewport_attach::benchmark_viewport_attach_vs_full_replay -- --ignored --nocapture`
#[test]
#[ignore]
fn benchmark_viewport_attach_vs_full_replay() {
    let daemon = DaemonInstance::start();
    // ~500 KiB of scrollback history from a real shell PTY.
    let lines = 6000;
    let pane_id = spawn_shell_with_long_output(&daemon, lines);

    let repetitions = 5usize;
    let simulated_rtt_ms = 40u64;
    let simulated_bw_bytes_per_ms = 512usize; // ~4 Mbps WAN link

    let mut legacy_ttfi_ms = Vec::with_capacity(repetitions);
    let mut legacy_first_bytes = Vec::with_capacity(repetitions);
    let mut vp_ttfi_ms = Vec::with_capacity(repetitions);
    let mut vp_first_bytes = Vec::with_capacity(repetitions);
    let mut vp_fill_ms = Vec::with_capacity(repetitions);
    let mut vp_total_bytes = Vec::with_capacity(repetitions);

    for _ in 0..repetitions {
        // Baseline: legacy full-ring attach (pre-change path).
        let mut s = daemon.connect();
        let _ = negotiate_pane(&mut s).unwrap();
        let t0 = Instant::now();
        ClientMsg::Attach {
            pane_id,
            size: ws(),
            allow_remote_clipboard_write: false,
        }
        .encode(&mut s)
        .unwrap();
        s.flush().unwrap();
        let mut total = 0usize;
        loop {
            match DaemonMsg::read(&mut s).unwrap() {
                DaemonMsg::Snapshot(b) => {
                    total += b.len();
                    if b.windows(b"VP552_DONE_MARKER".len())
                        .any(|w| w == b"VP552_DONE_MARKER")
                    {
                        break;
                    }
                }
                DaemonMsg::Error(e) => panic!("{e}"),
                _ => {}
            }
        }
        let local_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let simulated_ms =
            local_ms + simulated_rtt_ms as f64 + (total as f64 / simulated_bw_bytes_per_ms as f64);
        legacy_first_bytes.push(total);
        legacy_ttfi_ms.push(simulated_ms);
        let _ = ClientMsg::Detach.encode(&mut s);
        let _ = s.flush();

        // New: viewport-first attach + newest-first background history fill.
        let mut s = daemon.connect();
        let _ = negotiate_pane(&mut s).unwrap();
        ClientMsg::SubscribeViewportAttach.encode(&mut s).unwrap();
        let t0 = Instant::now();
        ClientMsg::Attach {
            pane_id,
            size: ws(),
            allow_remote_clipboard_write: false,
        }
        .encode(&mut s)
        .unwrap();
        s.flush().unwrap();
        let cp = loop {
            match DaemonMsg::read(&mut s).unwrap() {
                DaemonMsg::ViewportCheckpoint(cp) => break cp,
                DaemonMsg::Error(e) => panic!("{e}"),
                _ => {}
            }
        };
        let cp_len = cp.byte_len();
        let local_cp_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let simulated_cp_ms = local_cp_ms
            + simulated_rtt_ms as f64
            + (cp_len as f64 / simulated_bw_bytes_per_ms as f64);
        vp_first_bytes.push(cp_len);
        vp_ttfi_ms.push(simulated_cp_ms);

        let t_fill = Instant::now();
        let mut cursor = cp.viewport_start_seq;
        let mut hist_bytes = 0usize;
        let mut page_count = 0u64;
        while cp.has_history {
            ClientMsg::HistoryPageRequest {
                before_seq: cursor,
                max_bytes: 64 * 1024,
            }
            .encode(&mut s)
            .unwrap();
            s.flush().unwrap();
            let page = loop {
                match DaemonMsg::read(&mut s).unwrap() {
                    DaemonMsg::HistoryPage(page) => break page,
                    DaemonMsg::Error(e) => panic!("{e}"),
                    _ => {}
                }
            };
            hist_bytes += page.byte_len();
            page_count += 1;
            cursor = page.start_seq;
            if !page.has_more {
                break;
            }
        }
        let local_fill_ms = t_fill.elapsed().as_secs_f64() * 1000.0;
        let simulated_fill_ms = local_fill_ms
            + (page_count * simulated_rtt_ms) as f64
            + (hist_bytes as f64 / simulated_bw_bytes_per_ms as f64);
        vp_fill_ms.push(simulated_fill_ms);
        vp_total_bytes.push(cp_len + hist_bytes);
        let _ = ClientMsg::Detach.encode(&mut s);
        let _ = s.flush();
    }

    let avg = |xs: &[f64]| xs.iter().sum::<f64>() / xs.len() as f64;
    println!("=== #552 Viewport-First Attach Benchmark ===");
    println!("platform: {}", std::env::consts::OS);
    println!("sample_size_lines: {lines}");
    println!("repetitions: {repetitions}");
    println!("simulated_link_rtt_ms: {simulated_rtt_ms}");
    println!("simulated_bandwidth_bytes_per_ms: {simulated_bw_bytes_per_ms}");
    println!("legacy_first_screen_bytes: {}", legacy_first_bytes[0]);
    println!("legacy_ttfi_ms_avg: {:.2}", avg(&legacy_ttfi_ms));
    println!("viewport_first_screen_bytes: {}", vp_first_bytes[0]);
    println!("viewport_ttfi_ms_avg: {:.2}", avg(&vp_ttfi_ms));
    println!("viewport_history_fill_ms_avg: {:.2}", avg(&vp_fill_ms));
    println!("viewport_total_bytes: {}", vp_total_bytes[0]);
    assert!(vp_first_bytes[0] < legacy_first_bytes[0]);
    assert!(avg(&vp_ttfi_ms) < avg(&legacy_ttfi_ms));
}
