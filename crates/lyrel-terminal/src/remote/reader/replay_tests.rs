use super::*;
use lyrel_core::daemon::protocol::DaemonMsg;

use super::super::test_support::socket_pair;
#[test]
fn a_retired_title_still_lets_the_same_title_through_next_run() {
    lyrel_ui_base::config::pin_test_config_dir();
    let run = b"\x1b]133;C\x07\x1b]2;build\x07\x1b]133;D\x07";
    for synchronized in [false, true] {
        let (client_side, mut daemon) = socket_pair();
        let term = RemoteTerminal::from_stream(client_side, TermSize::new(80, 24)).unwrap();
        let mut bytes = Vec::new();
        for _ in 0..2 {
            if synchronized {
                bytes.extend_from_slice(b"\x1b[?2026h");
            }
            bytes.extend_from_slice(run);
            if synchronized {
                bytes.extend_from_slice(b"\x1b[?2026l");
            }
        }
        bytes.extend_from_slice(b"\x1b]2;shell\x07");
        // One frame makes coalescing deterministic: both retirements must
        // precede the next title even within a single reader batch.
        DaemonMsg::Output(bytes).encode(&mut daemon).unwrap();

        let mut titles = Vec::new();
        for _ in 0..600 {
            while let Ok(event) = term.events.try_recv() {
                match event {
                    PaneEvent::Title(title) => titles.push(title),
                    PaneEvent::ResetTitle => titles.push(String::new()),
                    _ => {}
                }
            }
            if titles.last().is_some_and(|title| title == "shell") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            titles,
            ["build", "", "build", "", "shell"],
            "command titles retire in stream order; synchronized={synchronized}"
        );
    }
}

fn ws(cols: u16, rows: u16) -> WinSize {
    WinSize {
        cols,
        rows,
        cell_w: 8,
        cell_h: 17,
    }
}

/// Everything the grid holds, scrollback included, one row per line.
fn all_text(term: &RemoteTerminal) -> String {
    use rio_vt::crosswords::grid::Dimensions as _;
    use rio_vt::crosswords::pos::{Column, Line};
    let t = term.term.lock();
    let grid = &t.grid;
    let mut out = String::new();
    let top = -(grid.history_size() as i32);
    for line in top..grid.screen_lines() as i32 {
        let row = &grid[Line(line)];
        let mut text = String::new();
        for col in 0..grid.columns() {
            text.push(row[Column(col)].c());
        }
        let text = text.trim_end();
        if !text.is_empty() {
            out.push_str(text);
            out.push('\n');
        }
    }
    out
}

/// The visible screen alone.
fn screen_text(term: &RemoteTerminal) -> String {
    use rio_vt::crosswords::grid::Dimensions as _;
    use rio_vt::crosswords::pos::{Column, Line};
    let t = term.term.lock();
    let grid = &t.grid;
    let mut out = String::new();
    for line in 0..grid.screen_lines() as i32 {
        let row = &grid[Line(line)];
        let mut text = String::new();
        for col in 0..grid.columns() {
            text.push(row[Column(col)].c());
        }
        let text = text.trim_end();
        if !text.is_empty() {
            out.push_str(text);
            out.push('\n');
        }
    }
    out
}

/// The grid's width. A grid is born at the size its `RemoteTerminal` was
/// built with and only ever leaves it on a `DaemonMsg::Size`, so this is
/// what says which geometry frames were applied.
fn columns(term: &RemoteTerminal) -> usize {
    use rio_vt::crosswords::grid::Dimensions as _;
    term.term.lock().grid.columns()
}

/// Waits for the reader thread to have applied everything named, then
/// returns the whole grid either way so a failure can print what landed.
fn settled(term: &RemoteTerminal, needles: &[&str]) -> String {
    for _ in 0..600 {
        let text = all_text(term);
        if needles.iter().all(|n| text.contains(n)) {
            return text;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    all_text(term)
}

/// The shape a re-attach takes: the client's grid is born at the hardcoded
/// attach size, and the daemon replays every ring segment at the geometry
/// it was recorded at.
#[test]
fn every_replayed_segment_reaches_the_grid() {
    lyrel_ui_base::config::pin_test_config_dir();
    let (client_side, mut daemon) = socket_pair();
    let term = RemoteTerminal::from_stream(client_side, TermSize::new(80, 24)).unwrap();

    DaemonMsg::Size(ws(80, 24)).encode(&mut daemon).unwrap();
    DaemonMsg::Snapshot(b"BIRTH-BANNER\r\n".to_vec())
        .encode(&mut daemon)
        .unwrap();
    DaemonMsg::Size(ws(120, 40)).encode(&mut daemon).unwrap();
    DaemonMsg::Snapshot(b"SECOND-SEGMENT\r\n".to_vec())
        .encode(&mut daemon)
        .unwrap();
    DaemonMsg::Size(ws(120, 40)).encode(&mut daemon).unwrap();
    DaemonMsg::Snapshot(b"THIRD-SEGMENT\r\n".to_vec())
        .encode(&mut daemon)
        .unwrap();

    let text = settled(&term, &["BIRTH-BANNER", "SECOND-SEGMENT", "THIRD-SEGMENT"]);
    assert!(text.contains("BIRTH-BANNER"), "grid held:\n{text}");
    assert!(text.contains("SECOND-SEGMENT"), "grid held:\n{text}");
    assert!(text.contains("THIRD-SEGMENT"), "grid held:\n{text}");
    // Each segment's geometry too, or this would pass on a replay that
    // dropped every `Size`. The unix-gated
    // `segmented_ring_replay_reproduces_live_rendering` asserts that half
    // already; nothing did on the platforms this module exists for.
    assert_eq!(
        columns(&term),
        120,
        "the geometry each segment was recorded at never reached the grid, \
         so it is still at the attach size"
    );
    drop(daemon);
}

/// A real pane's ring is megabytes; one `Snapshot` frame is far larger than
/// the reader's 256 KiB read buffer, so the frame is assembled across many
/// reads — several of which time out at `QUIT_POLL` while the sender is
/// still pushing.
#[test]
fn a_snapshot_larger_than_one_read_still_lands_whole() {
    lyrel_ui_base::config::pin_test_config_dir();
    let (client_side, daemon) = socket_pair();
    let term = RemoteTerminal::from_stream(client_side, TermSize::new(80, 24)).unwrap();

    let mut bulk = Vec::new();
    bulk.extend_from_slice(b"HEAD-OF-THE-RING\r\n");
    for i in 0..40_000 {
        bulk.extend_from_slice(format!("line {i} of the pane's history\r\n").as_bytes());
    }
    bulk.extend_from_slice(b"TAIL-OF-THE-RING\r\n");

    let feeder = std::thread::spawn(move || {
        let mut daemon = daemon;
        DaemonMsg::Size(ws(120, 40)).encode(&mut daemon).unwrap();
        DaemonMsg::Snapshot(bulk).encode(&mut daemon).unwrap();
        DaemonMsg::Size(ws(120, 40)).encode(&mut daemon).unwrap();
        DaemonMsg::Snapshot(b"AFTER-THE-BULK\r\n".to_vec())
            .encode(&mut daemon)
            .unwrap();
        daemon
    });

    let text = settled(&term, &["AFTER-THE-BULK"]);
    assert!(
        text.contains("AFTER-THE-BULK"),
        "the frame after a multi-megabyte snapshot never arrived; grid tail:\n{}",
        screen_text(&term)
    );
    assert!(
        text.contains("TAIL-OF-THE-RING"),
        "the snapshot itself was truncated"
    );
    drop(feeder.join().unwrap());
}

/// The view resizes to its real geometry the first time it paints, which
/// happens while the replay is still arriving. Against a resize-echoing
/// daemon the grid must not reflow when the request goes out — only when
/// the daemon echoes the `Size` back, which is the stream position where
/// the bytes stop being old-width — and neither step may cost the
/// replayed screen.
///
/// The two geometries are deliberately different: at identical dimensions
/// a reflow and a deferred reflow look the same, so the invariant would be
/// unobservable.
#[test]
fn a_resize_racing_the_replay_keeps_the_replayed_screen() {
    lyrel_ui_base::config::pin_test_config_dir();
    let (client_side, mut daemon) = socket_pair();
    let mut term = RemoteTerminal::from_stream(client_side, TermSize::new(80, 24)).unwrap();
    term.connection.finish_spawn(echoing_route(), None);

    DaemonMsg::Size(ws(120, 40)).encode(&mut daemon).unwrap();
    DaemonMsg::Snapshot(b"REPLAYED-SCREEN\r\n".to_vec())
        .encode(&mut daemon)
        .unwrap();
    let text = settled(&term, &["REPLAYED-SCREEN"]);
    assert!(text.contains("REPLAYED-SCREEN"), "grid held:\n{text}");

    assert_eq!(columns(&term), 120, "the replay set the grid's geometry");

    // First paint: the pane is 100x30 on screen, not the 120x40 the ring
    // was recorded at. Under #553 local reflow updates the grid immediately
    // while confirmed_size() stays at 120x40 until the daemon echoes Size.
    term.resize(TermSize::new(100, 30), 8, 17);
    assert_eq!(
        columns(&term),
        100,
        "local reflow should apply the requested width immediately (#553)"
    );
    assert_eq!(
        term.confirmed_size(),
        TermSize::new(120, 40),
        "confirmed PTY size remains 120x40 until the daemon echoes Size"
    );
    assert!(term.is_resize_pending());
    let _ = daemon.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    match ClientMsg::read(&mut daemon) {
        Ok(ClientMsg::Resize(size)) => assert_eq!((size.cols, size.rows), (100, 30)),
        other => panic!("the resize never reached the daemon: {other:?}"),
    }

    // The echo reconciles confirmed_size() without losing the replayed screen.
    DaemonMsg::Size(ws(100, 30)).encode(&mut daemon).unwrap();
    for _ in 0..600 {
        if !term.is_resize_pending() && term.confirmed_size() == TermSize::new(100, 30) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let text = all_text(&term);
    assert_eq!(columns(&term), 100, "the echo never settled the grid");
    assert_eq!(term.confirmed_size(), TermSize::new(100, 30));
    assert!(!term.is_resize_pending());
    assert!(
        text.contains("REPLAYED-SCREEN"),
        "the first paint's resize cost the replay; grid held:\n{text}"
    );
    drop(daemon);
}

/// The attach handshake reads off the same socket the reader will, far
/// enough to tell an `Error` frame from a replay, and hands what it read
/// on as the reader's starting buffer. A whole replay can already be
/// sitting in the socket when it looks, so the prefix it takes is several
/// frames wide and the split lands mid-frame — every byte of it has to
/// reach the grid.
#[test]
fn the_attach_handshakes_prefix_carries_the_replay_it_swallowed() {
    lyrel_ui_base::config::pin_test_config_dir();
    let (mut client_side, mut daemon) = socket_pair();

    // The whole replay before the client looks: this is the daemon that
    // answered instantly, which is the daemon a local attach meets.
    DaemonMsg::Size(ws(80, 24)).encode(&mut daemon).unwrap();
    DaemonMsg::Snapshot(b"BIRTH-BANNER\r\n".to_vec())
        .encode(&mut daemon)
        .unwrap();
    DaemonMsg::Size(ws(120, 40)).encode(&mut daemon).unwrap();
    let mut bulk = Vec::new();
    for i in 0..400 {
        bulk.extend_from_slice(format!("scrollback row {i}\r\n").as_bytes());
    }
    bulk.extend_from_slice(b"LAST-ROW-OF-THE-RING\r\n");
    DaemonMsg::Snapshot(bulk).encode(&mut daemon).unwrap();

    let buffered =
        attach_reply_prefix(&mut client_side, 1, std::time::Duration::from_secs(2)).unwrap();
    assert!(
        !buffered.is_empty(),
        "the handshake read nothing, so it proves nothing"
    );
    let term = RemoteTerminal::from_stream_with(
        client_side,
        TermSize::new(80, 24),
        buffered,
        PtySource::Raw,
    )
    .unwrap();

    let text = settled(&term, &["BIRTH-BANNER", "LAST-ROW-OF-THE-RING"]);
    assert!(text.contains("BIRTH-BANNER"), "grid held:\n{text}");
    assert!(
        text.contains("LAST-ROW-OF-THE-RING"),
        "the replay the handshake swallowed never reached the grid"
    );
    drop(daemon);
}

/// Issue #711: what a prompt report costs a replay that ended inside the
/// alternate screen.
///
/// A re-attach replays the pane's ring and then the pane's *state*, and
/// the state ends with the shell's prompt status. `active && at_prompt`
/// makes the reader scrub the TUI modes it finds in the grid, alternate
/// screen first — see `prompt_report_scrubs_stale_tui_modes`, which is the
/// case that is meant to reach it: a program that died without its
/// `?1049l` leaves the grid stranded on a screen nothing owns, and the
/// shell's next prompt is what proves it stale.
///
/// On a replay the alternate screen the scrub finds is the one the ring
/// just rebuilt, and `?1049l` does not undo it — it swaps it away. The
/// grid is left holding the primary screen underneath: the banner and the
/// command line the pane was born with, which is exactly what #711's
/// reporter photographed. The client cannot tell the two apart from the
/// frame, so the daemon decides — it declines to claim a prompt while a
/// foreground command owns the pty (`daemon::pane::replayed_at_prompt`).
/// Both halves of that contract are pinned here, from the side that pays
/// for it.
#[test]
fn a_replayed_prompt_report_decides_whether_the_alternate_screen_survives() {
    lyrel_ui_base::config::pin_test_config_dir();

    // A re-attach, as the daemon writes one: the shell's banner on the
    // primary screen, the agent's alternate screen drawn over it, then the
    // pane's stored state. The trailing `Output` is a barrier — frames are
    // applied in order, so a grid that holds it has already been through
    // the prompt report, and neither half can pass on a race.
    let replayed_pane = |at_prompt: bool| {
        let (client_side, mut daemon) = socket_pair();
        let term = RemoteTerminal::from_stream(client_side, TermSize::new(80, 24)).unwrap();
        DaemonMsg::Size(ws(80, 24)).encode(&mut daemon).unwrap();
        DaemonMsg::Snapshot(
            b"BIRTH-BANNER\r\nMac:Accounts joe$ omp --resume --fork-session\r\n".to_vec(),
        )
        .encode(&mut daemon)
        .unwrap();
        DaemonMsg::Snapshot(b"\x1b[?1049h\x1b[2J\x1b[HAGENT-SCREEN\r\n".to_vec())
            .encode(&mut daemon)
            .unwrap();
        DaemonMsg::Prompt {
            active: true,
            at_prompt,
            last_exit: Some(0),
        }
        .encode(&mut daemon)
        .unwrap();
        DaemonMsg::Output(b"REPORT-APPLIED\r\n".to_vec())
            .encode(&mut daemon)
            .unwrap();
        let text = settled(&term, &["REPORT-APPLIED"]);
        drop(daemon);
        text
    };

    // A program owns the pane, so the replay reports no prompt and the
    // screen the ring rebuilt is the screen the pane shows.
    let text = replayed_pane(false);
    assert!(
        text.contains("REPORT-APPLIED"),
        "the barrier never arrived, so nothing below is tested; grid held:\n{text}"
    );
    assert!(
        text.contains("AGENT-SCREEN"),
        "a replay that does not claim a prompt must leave the alternate screen it \
         rebuilt alone; grid held:\n{text}"
    );

    // The same replay under the stale claim: the scrub swaps the agent's
    // screen away, and what the pane comes back showing is the banner it
    // was born with. That is #711.
    let text = replayed_pane(true);
    assert!(
        !text.contains("AGENT-SCREEN"),
        "a prompt report still has to scrub a stranded alternate screen, or the daemon's \
         gate is load-bearing for nothing; grid held:\n{text}"
    );
    assert!(
        text.contains("BIRTH-BANNER"),
        "what the scrub leaves is the primary screen underneath; grid held:\n{text}"
    );
}

// ---- The switch, end to end, with a real daemon pane ----------------
//
// Everything above drives the client half against a scripted daemon. This
// drives the real one: a live `DaemonPane` over a real pty, in this
// process, with its `DaemonMsg` stream forwarded onto a socket pair the
// way `spawn_writer` forwards it, so an attach here is the same attach a
// re-attach makes. It is the switch (#711) minus gpui: attach, resize to
// the geometry the window actually has, produce output, drop the client,
// produce more, attach again — and read the grid the second client ends up
// with.

/// A client hung off `pane`, the way `stream_pane_with_attach` hangs one
/// off it: subscribe, forward every queued message onto the wire, and read
/// the client's own frames back the way `run_stream` does — epoch guard
/// included, so a displaced client's resize is dropped here exactly as the
/// daemon drops it.
///
/// The route is a resize-echoing one, which is what the local daemon is:
/// the grid must not reflow until the `Size` the daemon echoes back.
fn attach_client(
    pane: &std::sync::Arc<lyrel_core::daemon::pane::DaemonPane>,
) -> (u64, RemoteTerminal, std::thread::JoinHandle<()>) {
    let (client_side, daemon_side) = socket_pair();
    let mut daemon_write = daemon_side.try_clone().expect("clone the daemon half");
    let (tx, rx) = std::sync::mpsc::channel::<DaemonMsg>();
    let epoch = pane.attach(tx);
    let gate = pane.gate();
    let forward = std::thread::spawn(move || {
        while let Ok(msg) = rx.recv() {
            let drained = match &msg {
                DaemonMsg::Output(b) => b.len(),
                DaemonMsg::Graphics(b) => b.len(),
                _ => 0,
            };
            let ok = msg.encode(&mut daemon_write).is_ok();
            if drained > 0 {
                gate.sub(drained);
            }
            if !ok {
                break;
            }
        }
    });
    {
        let pane = pane.clone();
        let mut daemon_read = daemon_side;
        std::thread::spawn(move || {
            use std::io::Read as _;
            let mut pending: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 65536];
            loop {
                while let Ok(Some((kind, payload))) =
                    lyrel_core::daemon::protocol::take_frame(&mut pending)
                {
                    match ClientMsg::from_frame(kind, payload) {
                        Ok(ClientMsg::Input(bytes)) if pane.controls(epoch) => {
                            pane.write_input(&bytes)
                        }
                        Ok(ClientMsg::Resize(size)) if pane.controls(epoch) => pane.resize(size),
                        Ok(_) => {}
                        Err(_) => return,
                    }
                }
                match daemon_read.read(&mut chunk) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => pending.extend_from_slice(&chunk[..n]),
                }
            }
        });
    }
    let mut term = RemoteTerminal::from_stream(client_side, TermSize::new(80, 24))
        .expect("a client over the pair");
    term.connection.finish_spawn(echoing_route(), None);
    (epoch, term, forward)
}

/// A route whose daemon echoes `Size` when it applies a resize — which is
/// what `PaneRoute::Local` is against a current daemon, and what the
/// harness above implements.
///
/// Built the way the neighbouring resize tests build one, rather than
/// through a `PaneWorkspace`: routing a workspace is not what any of these
/// cover, and going that way would have a change to `NativeSshSpec`'s
/// serde shape fail them on an `unwrap` that has nothing to do with
/// replay.
fn echoing_route() -> PaneRoute {
    PaneRoute::Remote {
        header: Box::new(lyrel_core::daemon::router::RouteHeader::wsl("Ubuntu-22.04")),
        resize_echo: true,
    }
}

fn wait_for(term: &RemoteTerminal, needle: &str) -> bool {
    for _ in 0..600 {
        if all_text(term)
            .lines()
            .any(|line| line.trim_matches(|ch: char| ch.is_whitespace() || ch == '\0') == needle)
        {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    false
}

/// Direct PTY input does not order against the client's asynchronous resize.
/// Wait for its Size echo before recording the markers replayed by a new view.
fn wait_for_columns(term: &RemoteTerminal, expected: usize) -> bool {
    for _ in 0..600 {
        if columns(term) == expected {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    false
}

/// Readiness and command markers come from the shell, not terminal input echo.
/// No user profile or prompt command participates in replay/seat acceptance.
fn replay_shell() -> lyrel_core::daemon::protocol::ShellSpec {
    let (program, args) = if cfg!(windows) {
        ("cmd.exe", vec!["/d", "/q", "/k", "echo LYREL-REPLAY-READY"])
    } else {
        (
            "/bin/sh",
            vec![
                "-c",
                "unset ENV BASH_ENV; printf 'LYREL-REPLAY-READY\\n'; exec /bin/sh -i",
            ],
        )
    };
    lyrel_core::daemon::protocol::ShellSpec {
        program: program.into(),
        args: args.into_iter().map(str::to_owned).collect(),
        args_are_lyrel_defaults: false,
    }
}

/// Switching workspaces drops every pane and attaches to the same daemon
/// panes again. Whatever the pane put on screen while the window was
/// elsewhere — and whatever it had already — has to come back with it.
#[test]
fn a_pane_re_attached_after_a_switch_gets_its_screen_back() {
    lyrel_ui_base::config::pin_test_config_dir();
    let work = tempfile::tempdir().unwrap();
    let pane = lyrel_core::daemon::pane::DaemonPane::spawn(
        7711,
        lyrel_core::daemon::pane::PaneSpawnSpec {
            cwd: Some(work.path().to_path_buf()),
            size: ws(80, 24),
            shell: Some(replay_shell()),
        },
        None,
        None,
        None,
        false,
        || {},
    )
    .expect("a pty-backed pane");

    // The window this pane is shown in, attaching for the first time.
    let (epoch, mut first, forward) = attach_client(&pane);
    assert!(
        wait_for(&first, "LYREL-REPLAY-READY"),
        "the isolated replay shell did not become ready; grid={:?}; replay={:?}",
        all_text(&first),
        pane.scrollback_snapshot()
            .0
            .iter()
            .map(|segment| String::from_utf8_lossy(&segment.bytes).into_owned())
            .collect::<Vec<_>>()
    );
    // What the first paint does, from the same side it does it on: the
    // pane is not 80x24 on screen, so the real geometry goes down the link
    // and the grid waits for the daemon to echo it back.
    first.resize(TermSize::new(120, 40), 8, 17);
    assert!(
        wait_for_columns(&first, 120),
        "the initial resize was not acknowledged before preparing the replay"
    );
    pane.write_input(b"echo BEFORE-THE-SWITCH\r");
    assert!(
        wait_for(&first, "BEFORE-THE-SWITCH"),
        "the pane never echoed the first command; grid held:\n{}",
        all_text(&first)
    );

    // Switching away: the view is dropped, which closes the link, and the
    // daemon gives up the seat.
    drop(first);
    pane.detach(epoch);
    drop(forward);

    // The pane keeps working while the window is showing another workspace.
    // The escaped input cannot itself satisfy the retained output marker.
    pane.write_input(if cfg!(windows) {
        b"echo DURING-THE-^SWITCH\r"
    } else {
        b"echo DURING-THE-\\SWITCH\r"
    });
    let mut retained = false;
    for _ in 0..600 {
        let (segments, _, _) = pane.scrollback_snapshot();
        let bytes: Vec<u8> = segments
            .into_iter()
            .flat_map(|segment| segment.bytes)
            .collect();
        if bytes
            .windows(b"DURING-THE-SWITCH".len())
            .any(|bytes| bytes == b"DURING-THE-SWITCH")
        {
            retained = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        retained,
        "the isolated shell did not produce its hidden replay marker"
    );

    // Switching back: a brand new view, attaching at the hardcoded size.
    //
    // It deliberately never resizes. Resizing is the workaround #711's
    // reporter found — it makes the daemon `TIOCSWINSZ` the pty and the
    // *child* repaint, which would put the screen back whether or not the
    // replay ever arrived, and would also feed the grid a `Size` echo that
    // `resize_state` sends unconditionally. Everything asserted below has
    // to come from the replay itself.
    let (_epoch, second, forward) = attach_client(&pane);
    let landed = wait_for(&second, "DURING-THE-SWITCH");
    let text = all_text(&second);
    let width = columns(&second);
    pane.kill();
    drop(forward);

    assert!(
        landed,
        "the re-attached pane never got the output produced while it was hidden; \
         grid held:\n{text}"
    );
    assert!(
        text.contains("BEFORE-THE-SWITCH"),
        "the re-attached pane lost the screen it had before the switch; grid held:\n{text}"
    );
    // Nothing resized this client, so 120 can only have come from the
    // `Size` frame the replay sends ahead of the segment recorded at it.
    assert_eq!(
        width, 120,
        "the replay's geometry never reached the grid, so it is still at the attach size"
    );
}

/// A switch can rebuild a window twice — a second hydration lands while the
/// first one's panes are still draining their replay — so the same pane is
/// attached to twice in quick succession and the window keeps the later
/// view. That view must hold the screen, and it must still be the one the
/// daemon obeys: the displaced attach's teardown must not take the seat
/// with it.
///
/// The needle is weaker here than in the switch test above, and knowingly
/// so: the pane is attached to throughout, and a ConPTY that owns the whole
/// viewport reprints what is on screen as ordinary live output, so
/// `RACED-OUTPUT` can reach the second view without the replay. What only
/// the replay can supply is the geometry — nothing resizes this client —
/// and what only the seat can supply is `AFTER-THE-RACE`. Those two are the
/// assertions that discriminate.
#[test]
fn the_later_of_two_racing_attaches_keeps_the_screen_and_the_seat() {
    lyrel_ui_base::config::pin_test_config_dir();
    let work = tempfile::tempdir().unwrap();
    let pane = lyrel_core::daemon::pane::DaemonPane::spawn(
        7712,
        lyrel_core::daemon::pane::PaneSpawnSpec {
            cwd: Some(work.path().to_path_buf()),
            size: ws(80, 24),
            shell: Some(replay_shell()),
        },
        None,
        None,
        None,
        false,
        || {},
    )
    .expect("a pty-backed pane");

    let (first_epoch, mut first, first_forward) = attach_client(&pane);
    assert!(
        wait_for(&first, "LYREL-REPLAY-READY"),
        "the isolated replay shell did not become ready; grid={:?}; replay={:?}",
        all_text(&first),
        pane.scrollback_snapshot()
            .0
            .iter()
            .map(|segment| String::from_utf8_lossy(&segment.bytes).into_owned())
            .collect::<Vec<_>>()
    );
    first.resize(TermSize::new(120, 40), 8, 17);
    assert!(
        wait_for_columns(&first, 120),
        "the initial resize was not acknowledged before preparing the replay"
    );
    pane.write_input(b"echo RACED-OUTPUT\r");
    assert!(
        wait_for(&first, "RACED-OUTPUT"),
        "the pane never echoed; grid held:\n{}",
        all_text(&first)
    );

    // The second rebuild attaches before the first one's view is dropped.
    let (second_epoch, second, second_forward) = attach_client(&pane);
    drop(first);
    drop(first_forward);
    // The displaced connection detaches on its way out, epoch-guarded.
    pane.detach(first_epoch);

    // Never resized, for the reason the switch test is not: a resize would
    // repaint the pane from the child and echo a `Size` back, and both are
    // exactly what must not be allowed to stand in for the replay.
    let landed = wait_for(&second, "RACED-OUTPUT");
    let width = columns(&second);
    // Two halves of "the seat survived", and only one of them can catch a
    // detach that took it. `controls` answers from `subscriber_epoch`
    // alone, and `DaemonPane::detach` clears `subscriber` without ever
    // touching that counter — so it says the pane would obey this view's
    // input and resizes, but it would keep saying so with the epoch guard
    // stripped out of `detach`. `live` is what notices that: a detach that
    // dropped the wrong subscriber silences the surviving view.
    let controls = pane.controls(second_epoch);
    pane.write_input(b"echo AFTER-THE-RACE\r");
    let live = wait_for(&second, "AFTER-THE-RACE");
    let text = all_text(&second);
    pane.kill();
    drop(second_forward);

    assert!(
        landed,
        "the second attach's replay was lost; grid held:\n{text}"
    );
    assert_eq!(
        width, 120,
        "the second attach's replay carried no geometry, so the grid is still at the \
         attach size"
    );
    assert!(
        controls,
        "the pane no longer answers to the surviving view, so nothing it \
         types or resizes would reach the pty"
    );
    assert!(
        live,
        "the displaced attach's detach took the live seat: the surviving \
         view stopped receiving output"
    );
}

#[test]
fn viewport_checkpoint_is_interactive_before_history_pages_finish_and_stitches_live_output() {
    use lyrel_core::daemon::protocol::{HistoryPage, HistorySegment, ViewportCheckpoint};

    lyrel_ui_base::config::pin_test_config_dir();
    let (client_side, mut daemon) = socket_pair();
    daemon
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();

    let term = RemoteTerminal::from_stream_with(
        client_side,
        TermSize::new(80, 24),
        Vec::new(),
        PtySource::Raw,
    )
    .unwrap();

    let page1_bytes: Vec<u8> = (0..30)
        .flat_map(|i| format!("OLD-PAGE-1-ROW-{i:03}\r\n").into_bytes())
        .collect();
    let page2_bytes: Vec<u8> = (0..30)
        .flat_map(|i| format!("MID-PAGE-2-ROW-{i:03}\r\n").into_bytes())
        .collect();
    let viewport_bytes: Vec<u8> = (0..10)
        .flat_map(|i| format!("VIEWPORT-ROW-{i:03}\r\n").into_bytes())
        .collect();
    let live_bytes = b"LIVE-DURING-FILL-ROW\r\n".to_vec();

    let p1_end = page1_bytes.len() as u64;
    let p2_end = p1_end + page2_bytes.len() as u64;
    let cp_end = p2_end + viewport_bytes.len() as u64;
    let live_end = cp_end + live_bytes.len() as u64;

    // 1. Send only the viewport checkpoint first.
    DaemonMsg::ViewportCheckpoint(ViewportCheckpoint {
        checkpoint_seq: cp_end,
        viewport_start_seq: p2_end,
        oldest_seq: 0,
        size: ws(80, 24),
        prelude: None,
        segments: vec![HistorySegment {
            size: ws(80, 24),
            bytes: viewport_bytes.clone(),
        }],
        has_history: true,
    })
    .encode(&mut daemon)
    .unwrap();

    // Viewport becomes visible immediately before any history page is sent.
    let visible = settled(&term, &["VIEWPORT-ROW-009"]);
    assert!(
        visible.contains("VIEWPORT-ROW-000") && visible.contains("VIEWPORT-ROW-009"),
        "viewport should be visible immediately:\n{visible}"
    );
    assert!(
        !visible.contains("OLD-PAGE-1-ROW-000"),
        "history has not been sent yet"
    );

    // Client requests the newest history page (ending at viewport_start_seq).
    let first_req = ClientMsg::read(&mut daemon).unwrap();
    assert!(matches!(
        first_req,
        ClientMsg::HistoryPageRequest { before_seq, .. } if before_seq == p2_end
    ));

    // Keyboard input is accepted and reaches the daemon while history is still loading.
    term.write(&b"interactive-key\r"[..]);
    let key_msg = ClientMsg::read(&mut daemon).unwrap();
    assert_eq!(key_msg, ClientMsg::Input(b"interactive-key\r".to_vec()));

    // Duplicate OutputSeq (seq <= checkpoint_seq) is ignored; concurrent live OutputSeq is shown immediately.
    DaemonMsg::OutputSeq {
        seq: cp_end,
        bytes: b"DUPLICATE-SHOULD-NOT-APPEAR\r\n".to_vec(),
    }
    .encode(&mut daemon)
    .unwrap();
    DaemonMsg::OutputSeq {
        seq: live_end,
        bytes: live_bytes.clone(),
    }
    .encode(&mut daemon)
    .unwrap();

    let with_live = settled(&term, &["LIVE-DURING-FILL-ROW"]);
    assert!(with_live.contains("LIVE-DURING-FILL-ROW"));
    assert!(
        !with_live.contains("DUPLICATE-SHOULD-NOT-APPEAR"),
        "duplicate seq <= checkpoint_seq must be dropped"
    );

    // 2. Deliver newest history page (page 2), still has_more = true.
    DaemonMsg::HistoryPage(HistoryPage {
        start_seq: p1_end,
        end_seq: p2_end,
        oldest_seq: 0,
        segments: vec![HistorySegment {
            size: ws(80, 24),
            bytes: page2_bytes,
        }],
        prelude: None,
        has_more: true,
    })
    .encode(&mut daemon)
    .unwrap();

    // Client requests the older page (ending at p1_end).
    let second_req = ClientMsg::read(&mut daemon).unwrap();
    assert!(matches!(
        second_req,
        ClientMsg::HistoryPageRequest { before_seq, .. } if before_seq == p1_end
    ));

    // 3. Deliver oldest history page (page 1), has_more = false.
    DaemonMsg::HistoryPage(HistoryPage {
        start_seq: 0,
        end_seq: p1_end,
        oldest_seq: 0,
        segments: vec![HistorySegment {
            size: ws(80, 24),
            bytes: page1_bytes,
        }],
        prelude: None,
        has_more: false,
    })
    .encode(&mut daemon)
    .unwrap();

    // Once background loading finishes, all history + viewport + live output
    // appear in original chronological order with no gaps or duplicates.
    let final_text = settled(&term, &["OLD-PAGE-1-ROW-000", "LIVE-DURING-FILL-ROW"]);
    let i_old = final_text
        .find("OLD-PAGE-1-ROW-000")
        .expect("oldest page present");
    let i_mid = final_text
        .find("MID-PAGE-2-ROW-000")
        .expect("middle page present");
    let i_vp = final_text
        .find("VIEWPORT-ROW-000")
        .expect("viewport present");
    let i_live = final_text
        .find("LIVE-DURING-FILL-ROW")
        .expect("concurrent live output present");
    assert!(
        i_old < i_mid && i_mid < i_vp && i_vp < i_live,
        "chronological order violated:\n{final_text}"
    );
    assert_eq!(
        final_text.matches("VIEWPORT-ROW-000").count(),
        1,
        "no duplicate viewport lines"
    );
    assert_eq!(
        final_text.matches("LIVE-DURING-FILL-ROW").count(),
        1,
        "no duplicate live lines"
    );
    assert!(!final_text.contains("DUPLICATE-SHOULD-NOT-APPEAR"));
    drop(daemon);
}

#[test]
fn catch_up_and_control_role_update_terminal_without_duplicates() {
    use lyrel_core::daemon::protocol::{CatchUpPayload, HistorySegment};

    lyrel_ui_base::config::pin_test_config_dir();
    let (client, mut daemon) = socket_pair();
    daemon
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let term = RemoteTerminal::from_stream_reattached(client, TermSize::new(80, 24)).unwrap();

    // Daemon informs client it is a read-only observer and sends CatchUp + live OutputSeq.
    DaemonMsg::ControlRole {
        controlling: false,
        epoch: 2,
    }
    .encode(&mut daemon)
    .unwrap();
    let missed = b"CATCHUP-LINE-1\r\nCATCHUP-LINE-2\r\n".to_vec();
    let from_seq = 100u64;
    let to_seq = from_seq + missed.len() as u64;
    DaemonMsg::CatchUp(CatchUpPayload {
        from_seq,
        to_seq,
        size: ws(80, 24),
        segments: vec![HistorySegment {
            size: ws(80, 24),
            bytes: missed,
        }],
    })
    .encode(&mut daemon)
    .unwrap();

    // Duplicate OutputSeq at or below `to_seq` must be ignored; live OutputSeq > to_seq applied.
    DaemonMsg::OutputSeq {
        seq: to_seq,
        bytes: b"DUP-IGNORED\r\n".to_vec(),
    }
    .encode(&mut daemon)
    .unwrap();
    let live = b"LIVE-AFTER-CATCHUP\r\n".to_vec();
    let live_seq = to_seq + live.len() as u64;
    DaemonMsg::OutputSeq {
        seq: live_seq,
        bytes: live,
    }
    .encode(&mut daemon)
    .unwrap();

    let text = settled(&term, &["CATCHUP-LINE-1", "LIVE-AFTER-CATCHUP"]);
    assert!(text.contains("CATCHUP-LINE-2"));
    assert!(!text.contains("DUP-IGNORED"));
    assert!(!term.is_controlling());
    assert_eq!(term.last_output_seq(), Some(live_seq));

    // Client explicitly requests takeover and daemon grants control.
    term.take_control(true);
    let msg = ClientMsg::read(&mut daemon).unwrap();
    assert_eq!(
        msg,
        ClientMsg::TakeControl {
            allow_remote_clipboard_write: true
        }
    );
    DaemonMsg::ControlRole {
        controlling: true,
        epoch: 3,
    }
    .encode(&mut daemon)
    .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !term.is_controlling() {
        assert!(
            std::time::Instant::now() < deadline,
            "did not become controller"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(daemon);
}
