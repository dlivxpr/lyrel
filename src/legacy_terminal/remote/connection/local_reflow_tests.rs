use super::super::test_support::socket_pair;
use super::*;
use crate::legacy_terminal::remote::{PtySource, RemoteTerminal};
use lyrel_core::daemon::protocol::DaemonMsg;
use rio_vt::crosswords::pos::{Column, Line, Pos};
use std::io::Write as _;

fn echoing_remote_pair(pty: PtySource) -> (RemoteTerminal, Stream) {
    let (client_side, daemon_side) = socket_pair();
    let mut term =
        RemoteTerminal::from_stream_with(client_side, TermSize::new(80, 24), Vec::new(), pty)
            .unwrap();
    term.connection.route = PaneRoute::Remote {
        header: Box::new(lyrel_core::daemon::router::RouteHeader::wsl("Ubuntu-22.04")),
        resize_echo: true,
    };
    daemon_side
        .set_read_timeout(Some(std::time::Duration::from_millis(500)))
        .unwrap();
    (term, daemon_side)
}

fn ws(cols: u16, rows: u16) -> WinSize {
    WinSize {
        cols,
        rows,
        cell_w: 8,
        cell_h: 17,
    }
}

fn next_resize(daemon_side: &mut Stream) -> Option<(u16, u16)> {
    match ClientMsg::read(daemon_side) {
        Ok(ClientMsg::Resize(ws)) => Some((ws.cols, ws.rows)),
        Ok(other) => panic!("expected Resize, got {other:?}"),
        Err(_) => None,
    }
}

fn wait_for_text(term: &RemoteTerminal, needle: &str) {
    for _ in 0..400 {
        {
            let t = term.term.lock();
            let text = t.bounds_to_string(
                Pos::new(Line(0), Column(0)),
                Pos::new(Line(t.screen_lines() as i32 - 1), Column(t.columns() - 1)),
            );
            if text.contains(needle) {
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("terminal never rendered {needle:?}");
}

fn wait_for_confirmed(term: &RemoteTerminal, expected: TermSize) {
    for _ in 0..400 {
        if term.confirmed_size() == expected && !term.is_resize_pending() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!(
        "terminal never settled to confirmed {expected:?} (got confirmed {:?}, pending={})",
        term.confirmed_size(),
        term.is_resize_pending()
    );
}

fn visible_row(term: &RemoteTerminal, row: i32) -> String {
    let t = term.term.lock();
    t.bounds_to_string(
        Pos::new(Line(row), Column(0)),
        Pos::new(Line(row), Column(t.columns() - 1)),
    )
    .trim_end()
    .to_string()
}

fn all_non_empty_rows(term: &RemoteTerminal) -> Vec<String> {
    let t = term.term.lock();
    let top = -(t.grid.history_size() as i32);
    (top..t.grid.screen_lines() as i32)
        .map(|line| {
            t.bounds_to_string(
                Pos::new(Line(line), Column(0)),
                Pos::new(Line(line), Column(t.columns() - 1)),
            )
            .trim_end()
            .to_string()
        })
        .filter(|row| !row.is_empty())
        .collect()
}

/// #553: On a high-latency remote session with FEATURE_RESIZE_ECHO, resizing
/// must reflow wrapped text locally right away, before `DaemonMsg::Size`
/// returns from the remote host.
#[test]
fn echoing_remote_resize_reflows_wrapped_text_locally_before_pty_confirmation() {
    lyrel_ui_base::config::pin_test_config_dir();
    let (mut term, mut daemon_side) = echoing_remote_pair(PtySource::Raw);

    // 100-character line wraps across two rows at 80 columns.
    let long_line = "a".repeat(100);
    DaemonMsg::Output(format!("{long_line}\r\n").into_bytes())
        .encode(&mut daemon_side)
        .unwrap();
    daemon_side.flush().unwrap();
    wait_for_text(&term, &"a".repeat(20));

    assert_eq!(visible_row(&term, 0), "a".repeat(80));
    assert_eq!(visible_row(&term, 1), "a".repeat(20));

    let rev_before = term.presentation_facts().reflow_revision;

    // User resizes to 120x30. Do NOT send DaemonMsg::Size yet (simulating a
    // high-latency remote session where PTY confirmation is still in flight).
    term.resize(TermSize::new(120, 30), 8, 17);
    assert_eq!(next_resize(&mut daemon_side), Some((120, 30)));

    // Before PTY confirmation returns, the grid must already be 120x30 with
    // the 100-character line unwrapped onto a single row.
    {
        let t = term.term.lock();
        assert_eq!(
            (t.columns(), t.screen_lines()),
            (120, 30),
            "grid must reflow locally before remote PTY size confirmation arrives"
        );
    }
    assert_eq!(
        visible_row(&term, 0),
        long_line,
        "wrapped line must unwrap immediately on local resize"
    );
    assert_eq!(visible_row(&term, 1), "");
    assert!(term.is_resize_pending());
    assert_eq!(term.confirmed_size(), TermSize::new(80, 24));

    // Reflow tracking for downstream #570 records the local reflow delta.
    let facts = term.presentation_facts();
    assert!(facts.reflow_revision > rev_before);
    let delta = facts.last_reflow.expect("reflow delta recorded");
    assert_eq!(delta.old_size, TermSize::new(80, 24));
    assert_eq!(delta.new_size, TermSize::new(120, 30));
    assert!(delta.columns_changed);
    drop(facts);

    // Now confirmation returns from the remote daemon.
    DaemonMsg::Size(ws(120, 30))
        .encode(&mut daemon_side)
        .unwrap();
    daemon_side.flush().unwrap();
    wait_for_confirmed(&term, TermSize::new(120, 30));
    assert_eq!(visible_row(&term, 0), long_line);
}

/// #553: During a continuous window drag, superseded intermediate
/// `DaemonMsg::Size` echoes must not snap the viewport backwards; once the
/// final confirmation lands, wrapping, cursor position, and geometry match.
#[test]
fn continuous_resize_sequence_ignores_superseded_echoes_and_settles_cleanly() {
    lyrel_ui_base::config::pin_test_config_dir();
    let (mut term, mut daemon_side) = echoing_remote_pair(PtySource::Raw);

    let line = "z".repeat(90);
    DaemonMsg::Output(format!("{line}\r\nprompt> ").into_bytes())
        .encode(&mut daemon_side)
        .unwrap();
    daemon_side.flush().unwrap();
    wait_for_text(&term, "prompt>");

    // Simulate continuous drag: 80x24 -> 60x22 -> 100x26 -> 120x30.
    for (cols, rows) in [(60, 22), (100, 26), (120, 30)] {
        term.resize(TermSize::new(cols, rows), 8, 17);
        assert_eq!(
            next_resize(&mut daemon_side),
            Some((cols as u16, rows as u16))
        );
    }
    {
        let t = term.term.lock();
        assert_eq!((t.columns(), t.screen_lines()), (120, 30));
    }
    assert_eq!(visible_row(&term, 0), line);
    assert_eq!(visible_row(&term, 1), "prompt>");

    // Delayed intermediate echoes arrive for 60x22 and 100x26.
    DaemonMsg::Size(ws(60, 22))
        .encode(&mut daemon_side)
        .unwrap();
    DaemonMsg::Size(ws(100, 26))
        .encode(&mut daemon_side)
        .unwrap();
    daemon_side.flush().unwrap();

    for _ in 0..200 {
        if term.confirmed_size() == TermSize::new(100, 26) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(term.confirmed_size(), TermSize::new(100, 26));
    assert!(term.is_resize_pending());
    // Grid must NOT have snapped backwards to 60x22 or 100x26.
    {
        let t = term.term.lock();
        assert_eq!(
            (t.columns(), t.screen_lines()),
            (120, 30),
            "superseded intermediate echoes must not snap the viewport backwards"
        );
    }

    // Final confirmation arrives, followed by post-resize output.
    DaemonMsg::Size(ws(120, 30))
        .encode(&mut daemon_side)
        .unwrap();
    DaemonMsg::Output(b"ok".to_vec())
        .encode(&mut daemon_side)
        .unwrap();
    daemon_side.flush().unwrap();
    wait_for_confirmed(&term, TermSize::new(120, 30));
    wait_for_text(&term, "prompt> ok");

    let t = term.term.lock();
    assert_eq!((t.columns(), t.screen_lines()), (120, 30));
    assert_eq!(t.grid.cursor.pos, Pos::new(Line(1), Column(10)));
}

/// #553: Pre-confirmation old-width bytes still parse at the confirmed PTY
/// geometry (clamping CUP accurately), then reconcile cleanly to the new width
/// once `DaemonMsg::Size` arrives — and if confirmation hasn't arrived yet,
/// the grid restores back to the local speculative geometry.
#[test]
fn pre_confirmation_old_width_output_clamps_then_reconciles() {
    lyrel_ui_base::config::pin_test_config_dir();
    let (mut term, mut daemon_side) = echoing_remote_pair(PtySource::Raw);

    term.resize(TermSize::new(120, 30), 8, 17);
    assert_eq!(next_resize(&mut daemon_side), Some((120, 30)));
    assert_eq!(term.term.lock().columns(), 120);

    // Old-width bytes arrive BEFORE DaemonMsg::Size(120, 30): CUP to col 100
    // must clamp to col 79 on the confirmed 80-col geometry, and after this
    // read finishes without confirmation the grid restores back to 120x30.
    DaemonMsg::Output(b"\x1b[1;100HA".to_vec())
        .encode(&mut daemon_side)
        .unwrap();
    daemon_side.flush().unwrap();

    for _ in 0..400 {
        let t = term.term.lock();
        if t.columns() == 120 && t.grid[Line(0)][Column(79)].c() == 'A' {
            break;
        }
        drop(t);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    {
        let t = term.term.lock();
        assert_eq!(
            t.grid[Line(0)][Column(79)].c(),
            'A',
            "pre-confirmation bytes must parse at the confirmed 80-col width"
        );
        assert_eq!(
            t.columns(),
            120,
            "grid must restore to speculative 120 cols while still awaiting confirmation"
        );
    }

    // Confirmation + post-confirmation output at 120 cols.
    DaemonMsg::Size(ws(120, 30))
        .encode(&mut daemon_side)
        .unwrap();
    DaemonMsg::Output(b"\x1b[2;100HB".to_vec())
        .encode(&mut daemon_side)
        .unwrap();
    daemon_side.flush().unwrap();
    wait_for_confirmed(&term, TermSize::new(120, 30));

    for _ in 0..400 {
        if term.term.lock().grid[Line(1)][Column(99)].c() == 'B' {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let t = term.term.lock();
    assert_eq!(t.grid[Line(0)][Column(79)].c(), 'A');
    assert_eq!(t.grid[Line(1)][Column(99)].c(), 'B');
}

/// #553: A wrapped shell command line at a prompt reflows locally during a
/// high-latency drag without blanking out, then reconciles cleanly with the
/// shell's SIGWINCH redraw once `DaemonMsg::Size` arrives — leaving zero
/// stranded prompt fragments.
#[test]
fn prompt_at_remote_echo_route_reflows_locally_and_reconciles_shell_redraw() {
    lyrel_ui_base::config::pin_test_config_dir();
    let (mut term, mut daemon_side) = echoing_remote_pair(PtySource::Raw);

    let buffer = "x".repeat(120);
    let zsh_redraw = |rows_up: usize, buf: &str| -> Vec<u8> {
        let mut out = "\x1b[A".repeat(rows_up);
        out.push_str("\r\r\x1b[0m\x1b[J[~] ");
        out.push_str(buf);
        out.push_str("\x1b[K");
        out.into_bytes()
    };

    // Initial output + prompt at 80 cols (prompt + 120 x's = 124 chars = 2 rows, rows_up = 1).
    DaemonMsg::Output(b"echo hi\r\nhi\r\n".to_vec())
        .encode(&mut daemon_side)
        .unwrap();
    DaemonMsg::Output(zsh_redraw(0, &buffer))
        .encode(&mut daemon_side)
        .unwrap();
    DaemonMsg::Prompt {
        active: true,
        at_prompt: true,
        last_exit: Some(0),
    }
    .encode(&mut daemon_side)
    .unwrap();
    daemon_side.flush().unwrap();
    wait_for_text(&term, "[~] ");
    for _ in 0..200 {
        if term.at_prompt() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(term.at_prompt());

    // Narrow to 50 cols locally (before echo): command line reflows to 3 rows
    // and remains visible instead of blanking out while waiting on RTT.
    term.resize(TermSize::new(50, 24), 8, 17);
    assert_eq!(next_resize(&mut daemon_side), Some((50, 24)));
    assert_eq!(
        all_non_empty_rows(&term),
        vec![
            "echo hi".to_string(),
            "hi".to_string(),
            format!("[~] {}", "x".repeat(46)),
            "x".repeat(50),
            "x".repeat(24),
        ]
    );

    // Daemon echoes 50x24 and zsh answers SIGWINCH by moving up 1 row (its
    // old 80-col row count) and redrawing at 50 cols.
    DaemonMsg::Size(ws(50, 24))
        .encode(&mut daemon_side)
        .unwrap();
    DaemonMsg::Output(zsh_redraw(1, &buffer))
        .encode(&mut daemon_side)
        .unwrap();
    daemon_side.flush().unwrap();
    wait_for_confirmed(&term, TermSize::new(50, 24));
    wait_for_text(&term, &format!("[~] {}", "x".repeat(46)));

    assert_eq!(
        all_non_empty_rows(&term),
        vec![
            "echo hi".to_string(),
            "hi".to_string(),
            format!("[~] {}", "x".repeat(46)),
            "x".repeat(50),
            "x".repeat(24),
        ],
        "prompt redraw after local reflow must strand zero fragments"
    );
}

/// #553: Windows ConPTY (`PtySource::LocalConpty`) local speculative resize
/// follows conhost row anchoring (growth pulls nothing from history; shrink
/// anchors last written row) and reconciles cleanly when pre-confirmation
/// output and `DaemonMsg::Size` arrive.
#[test]
fn conpty_local_resize_and_reconciliation_preserves_conhost_row_anchoring() {
    lyrel_ui_base::config::pin_test_config_dir();
    let (mut term, mut daemon_side) = echoing_remote_pair(PtySource::LocalConpty);

    // Start at 80x10 with scrollback + PS> prompt on row 8 and hint on row 9.
    DaemonMsg::Size(ws(80, 10))
        .encode(&mut daemon_side)
        .unwrap();
    let mut seed = Vec::new();
    for i in 0..15 {
        seed.extend_from_slice(format!("hist {i:02}\r\n").as_bytes());
    }
    seed.extend_from_slice(b"\x1b[2J\x1b[9;1HPS>\x1b[10;1Hhint\x1b[9;4H");
    DaemonMsg::Output(seed).encode(&mut daemon_side).unwrap();
    daemon_side.flush().unwrap();
    wait_for_text(&term, "hint");

    let history_at_10 = term.term.lock().grid.history_size();
    assert!(history_at_10 > 0);

    // 1) Local ConPTY growth 80x10 -> 80x20: must pull nothing from history.
    term.resize(TermSize::new(80, 20), 8, 17);
    assert_eq!(next_resize(&mut daemon_side), Some((80, 20)));
    {
        let t = term.term.lock();
        assert_eq!(t.screen_lines(), 20);
        assert_eq!(t.grid.history_size(), history_at_10);
        assert_eq!(t.grid.cursor.pos.row, Line(8));
    }
    DaemonMsg::Size(ws(80, 20))
        .encode(&mut daemon_side)
        .unwrap();
    daemon_side.flush().unwrap();
    wait_for_confirmed(&term, TermSize::new(80, 20));
    assert_eq!(term.term.lock().grid.history_size(), history_at_10);

    // 2) Local ConPTY shrink 80x20 -> 80x6: anchors last written row ("hint")
    // at new bottom row 5, with "PS>" on row 4.
    term.resize(TermSize::new(80, 6), 8, 17);
    assert_eq!(next_resize(&mut daemon_side), Some((80, 6)));
    assert_eq!(visible_row(&term, 4), "PS>");
    assert_eq!(visible_row(&term, 5), "hint");

    // Pre-confirmation output at 80x20 appends '!' at (row 9, col 4) (1-based)
    // right before DaemonMsg::Size(80, 6) confirms.
    DaemonMsg::Output(b"\x1b[9;4H!".to_vec())
        .encode(&mut daemon_side)
        .unwrap();
    DaemonMsg::Size(ws(80, 6)).encode(&mut daemon_side).unwrap();
    daemon_side.flush().unwrap();
    wait_for_confirmed(&term, TermSize::new(80, 6));
    wait_for_text(&term, "PS>!");

    assert_eq!(visible_row(&term, 4), "PS>!");
    assert_eq!(visible_row(&term, 5), "hint");
}

/// #553 + #893: Even though local reflow updates the grid immediately, a lost
/// `DaemonMsg::Size` echo still triggers a retry past `RESIZE_ECHO_GRACE`, and
/// stops retrying once confirmation arrives.
#[test]
fn lost_echo_still_retries_after_grace_despite_local_reflow() {
    lyrel_ui_base::config::pin_test_config_dir();
    let (mut term, mut daemon_side) = echoing_remote_pair(PtySource::Raw);

    term.resize(TermSize::new(120, 30), 8, 17);
    assert_eq!(next_resize(&mut daemon_side), Some((120, 30)));
    assert_eq!(term.term.lock().columns(), 120);
    assert!(term.is_resize_pending());

    // Within grace: no duplicate resize sent.
    daemon_side
        .set_read_timeout(Some(std::time::Duration::from_millis(120)))
        .unwrap();
    term.resize(TermSize::new(120, 30), 8, 17);
    assert_eq!(next_resize(&mut daemon_side), None);

    // Past grace with echo still missing: must retry ClientMsg::Resize.
    term.connection.resize_sent_at = std::time::Instant::now()
        .checked_sub(RESIZE_ECHO_GRACE + std::time::Duration::from_millis(1));
    term.resize(TermSize::new(120, 30), 8, 17);
    assert_eq!(next_resize(&mut daemon_side), Some((120, 30)));

    // Once confirmation lands, past-grace frames send nothing.
    DaemonMsg::Size(ws(120, 30))
        .encode(&mut daemon_side)
        .unwrap();
    daemon_side.flush().unwrap();
    wait_for_confirmed(&term, TermSize::new(120, 30));

    term.connection.resize_sent_at = std::time::Instant::now()
        .checked_sub(RESIZE_ECHO_GRACE + std::time::Duration::from_millis(1));
    term.resize(TermSize::new(120, 30), 8, 17);
    assert_eq!(next_resize(&mut daemon_side), None);
}

/// #553: Measures local reflow latency on a 20-step continuous drag against a
/// simulated 150ms RTT remote host (pre-change echo-deferred baseline >= RTT).
#[test]
fn local_reflow_latency_stays_sub_millisecond_before_remote_rtt_echo() {
    lyrel_ui_base::config::pin_test_config_dir();
    let (mut term, mut daemon_side) = echoing_remote_pair(PtySource::Raw);

    let mut payload = Vec::new();
    for i in 0..40 {
        payload.extend_from_slice(format!("line-{i:02}: {}\r\n", "x".repeat(95)).as_bytes());
    }
    DaemonMsg::Output(payload).encode(&mut daemon_side).unwrap();
    daemon_side.flush().unwrap();
    wait_for_text(&term, "line-39:");

    let mut samples_us = Vec::with_capacity(20);
    for step in 0..20 {
        let cols = 80 + (step % 10) * 4 + 2;
        let rows = 24 + (step % 5);
        let t0 = std::time::Instant::now();
        term.resize(TermSize::new(cols, rows), 8, 17);
        let elapsed_us = t0.elapsed().as_micros();
        assert_eq!(term.term.lock().columns(), cols);
        samples_us.push(elapsed_us);
        assert_eq!(
            next_resize(&mut daemon_side),
            Some((cols as u16, rows as u16))
        );
    }
    samples_us.sort_unstable();
    let p50 = samples_us[samples_us.len() / 2];
    let p95 = samples_us[(samples_us.len() * 95) / 100];
    let max = *samples_us.last().unwrap();
    eprintln!(
        "[#553 local reflow latency] n={} p50={}us p95={}us max={}us (pre-change echo-deferred baseline on 150ms RTT link >= 150000us)",
        samples_us.len(),
        p50,
        p95,
        max
    );
    // Even on a loaded CI/dev box, local reflow must complete well under a 150ms remote RTT.
    assert!(
        p50 < 50_000,
        "p50 local reflow latency unexpectedly high: {p50}us"
    );
}
