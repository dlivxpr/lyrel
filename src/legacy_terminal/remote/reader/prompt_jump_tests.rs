use super::super::test_support::socket_pair;
use super::*;
use lyrel_core::daemon::protocol::{
    ClientMsg, DaemonMsg, HistoryPage, HistorySegment, ViewportCheckpoint, WinSize,
};
use crate::legacy_terminal::route::PaneRoute;
use rio_vt::crosswords::pos::{Column, Line};

fn ws(cols: u16, rows: u16) -> WinSize {
    WinSize {
        cols,
        rows,
        cell_w: 8,
        cell_h: 17,
    }
}

fn echoing_route() -> PaneRoute {
    PaneRoute::Remote {
        header: Box::new(lyrel_core::daemon::router::RouteHeader::wsl("Ubuntu-22.04")),
        resize_echo: true,
    }
}

fn viewport_top_text(term: &RemoteTerminal) -> String {
    let t = term.term.lock();
    let line = Line(-(t.display_offset() as i32));
    let mut s = String::new();
    for col in 0..t.columns() {
        let c = t.grid[line][Column(col)].c();
        s.push(if c == '\0' { ' ' } else { c });
    }
    s.trim_end().to_string()
}

fn wait_for_marks(term: &RemoteTerminal, expected: usize) -> Vec<i64> {
    for _ in 0..600 {
        let marks = term.prompt_marks_snapshot();
        if marks.len() == expected {
            return marks;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    term.prompt_marks_snapshot()
}

fn make_prompt_block(idx: usize, lines: usize, body: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(
        format!("\x1b]133;A\x07PROMPT-{idx}$ \x1b]133;B\x07cmd-{idx}\x1b]133;C\x07\r\n").as_bytes(),
    );
    for l in 0..lines {
        out.extend_from_slice(format!("{body}-{idx}-{l}\r\n").as_bytes());
    }
    out.extend_from_slice(b"\x1b]133;D;0\x07");
    out
}

#[test]
fn prompt_jump_tracks_background_history_paging() {
    lyrel_ui_base::config::pin_test_config_dir();
    let (client_side, mut daemon) = socket_pair();
    let term = RemoteTerminal::from_stream(client_side, TermSize::new(80, 10)).unwrap();

    let mut older_bytes = Vec::new();
    older_bytes.extend_from_slice(&make_prompt_block(1, 10, "hist"));
    older_bytes.extend_from_slice(&make_prompt_block(2, 10, "hist"));
    older_bytes.extend_from_slice(&make_prompt_block(3, 10, "hist"));

    let mut checkpoint_bytes = Vec::new();
    checkpoint_bytes.extend_from_slice(&make_prompt_block(4, 10, "live"));
    checkpoint_bytes.extend_from_slice(b"\x1b]133;A\x07PROMPT-5$ \x1b]133;B\x07");

    let older_len = older_bytes.len() as u64;
    let total_len = older_len + checkpoint_bytes.len() as u64;

    DaemonMsg::ViewportCheckpoint(ViewportCheckpoint {
        checkpoint_seq: total_len,
        viewport_start_seq: older_len,
        oldest_seq: 0,
        size: ws(80, 10),
        prelude: None,
        segments: vec![HistorySegment {
            size: ws(80, 10),
            bytes: checkpoint_bytes,
        }],
        has_history: true,
    })
    .encode(&mut daemon)
    .unwrap();

    // Immediately usable on the viewport checkpoint before history arrives.
    assert_eq!(wait_for_marks(&term, 2).len(), 2);

    // Reader requests the background history page.
    let _ = daemon.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    match ClientMsg::read(&mut daemon) {
        Ok(ClientMsg::HistoryPageRequest { before_seq, .. }) => {
            assert_eq!(before_seq, older_len);
        }
        other => panic!("expected HistoryPageRequest, got {other:?}"),
    }

    DaemonMsg::HistoryPage(HistoryPage {
        start_seq: 0,
        end_seq: older_len,
        oldest_seq: 0,
        prelude: None,
        segments: vec![HistorySegment {
            size: ws(80, 10),
            bytes: older_bytes,
        }],
        has_more: false,
    })
    .encode(&mut daemon)
    .unwrap();

    // After background paging finishes, all 5 prompts are indexed accurately.
    assert_eq!(wait_for_marks(&term, 5).len(), 5);

    for expected in (1..=4).rev() {
        assert!(
            term.jump_to_prompt_direction(true),
            "should jump to PROMPT-{expected}"
        );
        let top = viewport_top_text(&term);
        assert!(
            top.starts_with(&format!("PROMPT-{expected}$")),
            "expected PROMPT-{expected}$, got {top:?}"
        );
    }
    assert!(!term.jump_to_prompt_direction(true));

    // Step forward through PROMPT-2 .. PROMPT-4 and back to live bottom (PROMPT-5).
    for expected in 2..=4 {
        assert!(term.jump_to_prompt_direction(false));
        let top = viewport_top_text(&term);
        assert!(
            top.starts_with(&format!("PROMPT-{expected}$")),
            "expected PROMPT-{expected}$, got {top:?}"
        );
    }
    assert!(term.jump_to_prompt_direction(false));
    assert_eq!(term.term.lock().display_offset(), 0);
    assert!(!term.jump_to_prompt_direction(false));
}

#[test]
fn prompt_jump_survives_local_speculative_reflow_and_confirmed_echo() {
    lyrel_ui_base::config::pin_test_config_dir();
    let (client_side, mut daemon) = socket_pair();
    let mut term = RemoteTerminal::from_stream(client_side, TermSize::new(80, 10)).unwrap();
    term.connection.finish_spawn(echoing_route(), None);

    let long_body = "W".repeat(70);
    let mut bytes = Vec::new();
    for p in 1..=4 {
        bytes.extend_from_slice(&make_prompt_block(p, 4, &long_body));
    }
    bytes.extend_from_slice(b"\x1b]133;A\x07PROMPT-5$ \x1b]133;B\x07");

    DaemonMsg::Size(ws(80, 10)).encode(&mut daemon).unwrap();
    DaemonMsg::Output(bytes).encode(&mut daemon).unwrap();
    assert_eq!(wait_for_marks(&term, 5).len(), 5);

    // Local speculative narrow reflow (80 -> 30) before daemon echoes Size.
    term.resize(TermSize::new(30, 10), 8, 17);
    assert_eq!(term.term.lock().columns(), 30);

    // Jumps must already land on the exact reflowed prompt rows!
    for expected in (1..=4).rev() {
        assert!(term.jump_to_prompt_direction(true));
        let top = viewport_top_text(&term);
        assert!(
            top.starts_with(&format!("PROMPT-{expected}$")),
            "speculative narrow: expected PROMPT-{expected}$, got {top:?}"
        );
    }

    // Confirm the resize echo from the daemon and jump back forward.
    DaemonMsg::Size(ws(30, 10)).encode(&mut daemon).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));

    for expected in 2..=4 {
        assert!(term.jump_to_prompt_direction(false));
        let top = viewport_top_text(&term);
        assert!(
            top.starts_with(&format!("PROMPT-{expected}$")),
            "after confirmed narrow: expected PROMPT-{expected}$, got {top:?}"
        );
    }
    assert!(term.jump_to_prompt_direction(false));
    assert_eq!(term.term.lock().display_offset(), 0);
}

#[test]
fn prompt_jump_rebuilds_cleanly_after_reconnect() {
    lyrel_ui_base::config::pin_test_config_dir();
    let (client_side, mut daemon1) = socket_pair();
    let mut term = RemoteTerminal::from_stream(client_side, TermSize::new(80, 10)).unwrap();

    let mut initial = Vec::new();
    initial.extend_from_slice(&make_prompt_block(1, 10, "old"));
    initial.extend_from_slice(b"\x1b]133;A\x07PROMPT-2$ \x1b]133;B\x07");
    DaemonMsg::Output(initial).encode(&mut daemon1).unwrap();
    assert_eq!(wait_for_marks(&term, 2).len(), 2);

    // Simulate reconnect onto a fresh stream with a new replay.
    let (client_side2, mut daemon2) = socket_pair();
    term.adopt_relink(
        client_side2,
        Vec::new(),
        &PaneRoute::Local,
        TermSize::new(80, 10),
        8,
        17,
    )
    .unwrap();
    drop(daemon1);

    let mut replayed = Vec::new();
    replayed.extend_from_slice(&make_prompt_block(10, 10, "new"));
    replayed.extend_from_slice(&make_prompt_block(11, 10, "new"));
    replayed.extend_from_slice(b"\x1b]133;A\x07PROMPT-12$ \x1b]133;B\x07");
    DaemonMsg::Size(ws(80, 10)).encode(&mut daemon2).unwrap();
    DaemonMsg::Snapshot(replayed).encode(&mut daemon2).unwrap();

    assert_eq!(wait_for_marks(&term, 3).len(), 3);
    assert!(term.jump_to_prompt_direction(true));
    assert!(viewport_top_text(&term).starts_with("PROMPT-11$"));
    assert!(term.jump_to_prompt_direction(true));
    assert!(viewport_top_text(&term).starts_with("PROMPT-10$"));
    assert!(!term.jump_to_prompt_direction(true));
}
