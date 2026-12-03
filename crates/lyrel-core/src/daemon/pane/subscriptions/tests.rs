use super::super::test_support::{drain, test_state};
use super::super::{
    ObserveFeatures, attach_subscriber, attach_subscriber_with_permissions, fan_out_output, notify,
    observe_subscriber, observe_subscriber_with_features, record_output,
};
use super::*;
use std::path::PathBuf;
use std::sync::mpsc;

#[test]
fn gate_passes_below_high_water() {
    let gate = OutputGate::new();
    gate.add((OutputGate::HIGH_WATER - 1) as usize);
    let t0 = std::time::Instant::now();
    gate.wait_below_high_water();
    assert!(
        t0.elapsed() < Duration::from_millis(100),
        "no wait expected"
    );
}

#[test]
fn gate_parks_at_high_water_until_drained() {
    let gate = Arc::new(OutputGate::new());
    gate.add(OutputGate::HIGH_WATER as usize);

    let drainer = {
        let gate = gate.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            gate.sub(OutputGate::HIGH_WATER as usize);
        })
    };
    let t0 = std::time::Instant::now();
    gate.wait_below_high_water();
    let waited = t0.elapsed();
    drainer.join().unwrap();
    assert!(waited >= Duration::from_millis(40), "must park until sub()");
    assert!(
        waited < OutputGate::MAX_WAIT,
        "the drain, not the escape timeout, must unpark"
    );
}

#[test]
fn gate_reset_unparks_a_throttled_reader() {
    let gate = Arc::new(OutputGate::new());
    gate.add(OutputGate::HIGH_WATER as usize * 2);

    let resetter = {
        let gate = gate.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            gate.reset();
        })
    };
    let t0 = std::time::Instant::now();
    gate.wait_below_high_water();
    resetter.join().unwrap();
    assert!(t0.elapsed() < OutputGate::MAX_WAIT);
}

#[test]
fn gate_tolerates_negative_drift() {
    let gate = OutputGate::new();
    gate.sub(1024);
    gate.add(512);
    let t0 = std::time::Instant::now();
    gate.wait_below_high_water();
    assert!(t0.elapsed() < Duration::from_millis(100));
}

#[test]
fn attach_replays_state_in_order_and_installs_subscriber() {
    let mut st = test_state(true);
    st.ring.append(b"screen");
    st.facts = PaneFacts::new(Some(PathBuf::from("/work")), None, None, None);

    let (tx, rx) = mpsc::channel();
    let epoch = attach_subscriber(&mut st, tx);
    assert_eq!(epoch, 1);
    assert!(st.subscriptions.controller_epoch().is_some());
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(_))));
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"screen"));
    assert!(
        matches!(rx.try_recv(), Ok(DaemonMsg::Cwd(p)) if p.as_path() == std::path::Path::new("/work"))
    );
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Progress(None))));
    assert!(rx.try_recv().is_err());
}

#[test]
fn attach_replays_initial_cwd_even_before_shell_reports_osc7() {
    let mut st = test_state(true);
    st.facts = PaneFacts::new(
        Some(PathBuf::from("/Users/alice/clone/lyrel")),
        None,
        None,
        None,
    );

    let (tx, rx) = mpsc::channel();
    attach_subscriber(&mut st, tx);

    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(_))));
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(_))));
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Cwd(p)) if p == *"/Users/alice/clone/lyrel"));
}

/// Issue #774: `btop` sends its alternate-screen and mouse-reporting
/// prefix once, when it starts, and then refreshes for hours. The ring
/// holds the last few megabytes of those refreshes and nothing of the
/// prefix, so a client that rebuilt its terminal from replayed bytes alone
/// came back on the primary screen with reporting off — and its wheel,
/// reading those modes, scrolled the scrollback of a screen that has none.
#[test]
fn attach_restores_modes_whose_bytes_the_ring_has_dropped() {
    let mut st = test_state(true);
    record_output(&mut st, b"\x1b[?1049h\x1b[?1002h\x1b[?1006h");
    // A long enough run of refreshes to push the prefix out of the front.
    record_output(&mut st, &vec![b'.'; RING_CAP]);
    assert!(
        !st.ring.flatten().windows(8).any(|w| w == b"\x1b[?1049h"),
        "the point of the test is that the prefix is gone from the ring"
    );

    let (tx, rx) = mpsc::channel();
    attach_subscriber(&mut st, tx);

    // Ahead of the replayed screen, so the frames land in the buffer the
    // modes put the client on.
    assert!(
        matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"\x1b[?1049h\x1b[?1002h\x1b[?1006h"),
        "the modes the ring lost must be re-sent, in the order they were set"
    );
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(_))));
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(_))));
}

/// #1074: an agent CLI pushes its kitty keyboard flags once at startup,
/// and a long session pushes that push out of the ring. A client that
/// reattached without it sent Escape as a bare `ESC`.
///
/// The stack goes back as it stood at the front of the ring, not as it
/// ends: the pop and push the ring still holds act on it from there, and
/// stacking them on the final state would leave the client a level deeper
/// than the program.
#[test]
fn attach_restores_kitty_keyboard_flags_the_ring_has_dropped() {
    let mut st = test_state(true);
    record_output(&mut st, b"\x1b[>1u");
    record_output(&mut st, &vec![b'.'; RING_CAP]);
    record_output(&mut st, b"\x1b[<u\x1b[>1u");

    let (tx, rx) = mpsc::channel();
    attach_subscriber(&mut st, tx);

    assert!(
        matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"\x1b[>1u"),
        "the push the ring lost must be re-sent ahead of it"
    );
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(_))));
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(_))));
}

#[test]
fn kitty_keyboard_flags_the_ring_still_holds_are_left_to_it() {
    let mut st = test_state(true);
    record_output(&mut st, b"\x1b[>1u");

    let (tx, rx) = mpsc::channel();
    attach_subscriber(&mut st, tx);

    assert!(
        matches!(rx.try_recv(), Ok(DaemonMsg::Size(_))),
        "nothing goes ahead of a ring that carries the push itself"
    );
}

#[test]
fn a_pane_that_left_the_alternate_screen_restores_no_modes() {
    let mut st = test_state(true);
    record_output(&mut st, b"\x1b[?1049h\x1b[?1002hvim\x1b[?1002l\x1b[?1049l");
    record_output(&mut st, b"$ ");

    let (tx, rx) = mpsc::channel();
    attach_subscriber(&mut st, tx);

    // Straight to the ring: a shell prompt is not owed a mode frame, and
    // sending one would put the pane on a screen it had left.
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(_))));
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(_))));
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Progress(None))));
    assert!(rx.try_recv().is_err());
}

/// The other side of the same coin, and the common case: reconnect a minute
/// after opening `vim` and the ring still holds the whole session, prefix
/// included. Re-sending the prefix then would turn the ring's own `?1049h`
/// into a no-op, so the shell scrollback the ring holds ahead of it would be
/// painted into the alternate screen — which keeps no history and is thrown
/// away when the program exits, leaving the user back on a blank primary
/// buffer instead of the prompt they left behind.
#[test]
fn a_prefix_the_ring_still_carries_is_left_to_the_ring() {
    let mut st = test_state(true);
    record_output(&mut st, b"$ vim notes.md\r\n");
    record_output(&mut st, b"\x1b[?1049h\x1b[?1002h\x1b[?1006hthe file\r\n");

    let (tx, rx) = mpsc::channel();
    attach_subscriber(&mut st, tx);

    assert!(
        matches!(rx.try_recv(), Ok(DaemonMsg::Size(_))),
        "the ring speaks for its own modes; nothing goes ahead of it"
    );
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(_))));
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Progress(None))));
    assert!(rx.try_recv().is_err());
}

/// A mode the cap falls through is a mode the ring cannot set: the front
/// evicts the rest of the sequence too rather than replay its tail as
/// text, so the mode has to come from the fold.
#[test]
fn a_prefix_the_ring_cut_in_half_is_restored() {
    let mut st = test_state(true);
    record_output(&mut st, b"\x1b[?1049h");
    // Four bytes over the cap, so the cap falls just after the `ESC [ ? 1`
    // the sequence opens with, and the `049h` after it goes as well.
    record_output(&mut st, &vec![b'.'; RING_CAP - 4]);
    assert!(st.ring.flatten().iter().all(|&b| b == b'.'));

    let (tx, rx) = mpsc::channel();
    attach_subscriber(&mut st, tx);
    assert!(
        matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"\x1b[?1049h"),
        "the bytes left in the ring put no client on the alternate screen"
    );
}

/// An observer joins mid-session too, and reads the same pane state.
#[test]
fn observers_are_told_the_pane_modes_as_well() {
    let mut st = test_state(true);
    record_output(&mut st, b"\x1b[?1049h");
    record_output(&mut st, &vec![b'.'; RING_CAP]);

    let (tx, rx) = mpsc::channel();
    observe_subscriber(&mut st, tx, Arc::new(OutputGate::new()), false, false);
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"\x1b[?1049h"));
}

#[test]
fn attach_to_a_dead_pane_replays_exited() {
    let mut st = test_state(false);
    st.ring.append(b"final screen");

    let (tx, rx) = mpsc::channel();
    attach_subscriber(&mut st, tx);
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(_))));
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(_))));
    assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Progress(None))));
    assert!(matches!(
        rx.try_recv(),
        Ok(DaemonMsg::Exited { code: None })
    ));
}

#[test]
fn opted_in_observer_receives_initial_exit_before_the_replay_boundary() {
    let mut st = test_state(false);
    st.ring.append(b"final screen");
    st.exit_code = Some(7);
    let (tx, rx) = mpsc::channel();
    observe_subscriber_with_features(
        &mut st,
        tx,
        Arc::new(OutputGate::new()),
        false,
        ObserveFeatures {
            replay_end: true,
            ..ObserveFeatures::default()
        },
    );
    let frames = drain(&rx);
    assert!(matches!(
        frames.as_slice(),
        [
            DaemonMsg::Size(_),
            DaemonMsg::Snapshot(_),
            DaemonMsg::Progress(None),
            DaemonMsg::Exited { code: Some(7) },
            DaemonMsg::ReplayEnd,
        ]
    ));
}

#[test]
fn text_observer_receives_complete_output_despite_graphics_transport_failure() {
    use crate::core::kitty_graphics::{Control, Image, WireFormat};

    let mut st = test_state(true);
    let graphics = st.graphics.as_mut().unwrap();
    graphics.apply(
        Control::parse(b"Ga=T,f=32,i=1,s=1,v=1,c=1,r=1").unwrap(),
        Some(Image {
            width: 1,
            height: 1,
            data: vec![1, 2, 3, 255],
            format: WireFormat::Rgba,
            compressed: false,
        }),
    );
    st.ring.append(b"retained text");
    let (graphics_tx, graphics_rx) = mpsc::channel();
    observe_subscriber(
        &mut st,
        graphics_tx,
        Arc::new(OutputGate::new()),
        false,
        false,
    );
    let image = drain(&graphics_rx)
        .into_iter()
        .find_map(|msg| match msg {
            DaemonMsg::Graphics(packet) => Some(packet),
            _ => None,
        })
        .expect("the legacy observer receives retained graphics");

    let (text_tx, text_rx) = mpsc::channel();
    observe_subscriber_with_features(
        &mut st,
        text_tx,
        Arc::new(OutputGate::new()),
        false,
        ObserveFeatures {
            replay_end: true,
            ..Default::default()
        },
    );
    assert!(matches!(
        drain(&text_rx).as_slice(),
        [DaemonMsg::Size(_), DaemonMsg::Snapshot(text), DaemonMsg::Progress(None), DaemonMsg::ReplayEnd]
            if text == b"retained text"
    ));

    fan_out_output(
        &mut st,
        b"live text",
        vec![
            GraphicsFrame::Graphics(image),
            GraphicsFrame::TransportFull,
            GraphicsFrame::Output(b"live text".to_vec()),
        ],
        &OutputGate::new(),
    );
    assert!(matches!(
        drain(&text_rx).as_slice(),
        [DaemonMsg::Output(text)] if text == b"live text"
    ));
    assert!(matches!(
        drain(&graphics_rx).as_slice(),
        [DaemonMsg::Graphics(_), DaemonMsg::Error(_)]
    ));
}

#[test]
fn observe_replays_state_without_displacing_the_controller() {
    let mut st = test_state(true);
    st.ring.append(b"screen");
    st.facts = PaneFacts::new(Some(PathBuf::from("/work")), None, None, None);

    let (controller_tx, controller_rx) = mpsc::channel();
    let epoch = attach_subscriber(&mut st, controller_tx);
    drain(&controller_rx);

    let (observer_tx, observer_rx) = mpsc::channel();
    let id = observe_subscriber(
        &mut st,
        observer_tx,
        Arc::new(OutputGate::new()),
        false,
        false,
    );
    assert_eq!(
        st.subscriptions.subscriber_epoch, epoch,
        "observing must not bump the controller epoch"
    );
    assert!(
        st.subscriptions.controller_epoch().is_some(),
        "the controller keeps its seat"
    );

    assert!(matches!(observer_rx.try_recv(), Ok(DaemonMsg::Size(_))));
    assert!(matches!(observer_rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"screen"));
    assert!(matches!(observer_rx.try_recv(), Ok(DaemonMsg::Cwd(p)) if p == *"/work"));
    assert!(matches!(
        observer_rx.try_recv(),
        Ok(DaemonMsg::Progress(None))
    ));
    assert!(
        controller_rx.try_recv().is_err(),
        "an observer joining must be invisible to the controller"
    );

    notify(&mut st, DaemonMsg::Output(b"tick".to_vec()));
    assert!(matches!(controller_rx.try_recv(), Ok(DaemonMsg::Output(b)) if b == b"tick"));
    assert!(matches!(observer_rx.try_recv(), Ok(DaemonMsg::Output(b)) if b == b"tick"));

    st.subscriptions.unobserve(id, &mut st.graphics);
    notify(&mut st, DaemonMsg::Output(b"tock".to_vec()));
    assert!(matches!(controller_rx.try_recv(), Ok(DaemonMsg::Output(_))));
    assert!(
        observer_rx.try_recv().is_err(),
        "a departed observer hears nothing"
    );
}

#[test]
fn a_new_controller_preempts_the_old_while_observers_survive() {
    let mut st = test_state(true);

    let (first_tx, first_rx) = mpsc::channel();
    let first_epoch = attach_subscriber(&mut st, first_tx);
    drain(&first_rx);

    let (observer_tx, observer_rx) = mpsc::channel();
    observe_subscriber(
        &mut st,
        observer_tx,
        Arc::new(OutputGate::new()),
        false,
        false,
    );
    drain(&observer_rx);

    let (second_tx, second_rx) = mpsc::channel();
    let second_epoch = attach_subscriber(&mut st, second_tx);
    assert!(second_epoch > first_epoch);
    drain(&second_rx);

    notify(&mut st, DaemonMsg::Output(b"live".to_vec()));
    assert!(
        matches!(first_rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)),
        "the preempted controller's channel must be gone, exactly as before"
    );
    assert!(matches!(second_rx.try_recv(), Ok(DaemonMsg::Output(b)) if b == b"live"));
    assert!(
        matches!(observer_rx.try_recv(), Ok(DaemonMsg::Output(b)) if b == b"live"),
        "a controller handover must not evict read-only observers"
    );

    st.subscriptions
        .detach(first_epoch, &OutputGate::new(), &mut st.graphics);
    assert!(
        st.subscriptions.controller_epoch().is_some(),
        "a stale epoch's detach must not unseat the new controller"
    );
}

#[test]
fn a_gone_observer_is_pruned_on_the_next_broadcast() {
    let mut st = test_state(true);
    let (observer_tx, observer_rx) = mpsc::channel();
    observe_subscriber(
        &mut st,
        observer_tx,
        Arc::new(OutputGate::new()),
        false,
        false,
    );
    drop(observer_rx);

    notify(&mut st, DaemonMsg::Output(b"x".to_vec()));
    assert!(
        st.subscriptions.observers.is_empty(),
        "a dead observer must not accumulate"
    );
}

#[test]
fn a_stalled_observer_is_dropped_at_its_budget_while_the_controller_streams_on() {
    let mut st = test_state(true);
    let (controller_tx, controller_rx) = mpsc::channel();
    attach_subscriber(&mut st, controller_tx);
    drain(&controller_rx);

    let (observer_tx, observer_rx) = mpsc::channel();
    observe_subscriber(
        &mut st,
        observer_tx,
        Arc::new(OutputGate::new()),
        false,
        false,
    );
    drain(&observer_rx);

    let pane_gate = OutputGate::new();
    let chunk = vec![b'x'; 1024 * 1024];
    let sends = (OBSERVER_BUDGET / chunk.len() as i64) as usize + 2;
    for _ in 0..sends {
        fan_out_output(&mut st, &chunk, Vec::new(), &pane_gate);
        pane_gate.sub(chunk.len());
    }

    assert!(
        st.subscriptions.observers.is_empty(),
        "an observer past its budget must be pruned"
    );
    let mut controller_bytes = 0usize;
    while let Ok(DaemonMsg::Output(b)) = controller_rx.try_recv() {
        controller_bytes += b.len();
    }
    assert_eq!(
        controller_bytes,
        sends * chunk.len(),
        "the controller stream must stay complete"
    );
    let mut observer_bytes = 0i64;
    while let Ok(DaemonMsg::Output(b)) = observer_rx.try_recv() {
        observer_bytes += b.len() as i64;
    }
    assert!(
        observer_bytes <= OBSERVER_BUDGET,
        "a stalled observer must never hold more than its budget, held {observer_bytes}"
    );
}

/// A phone opening a pane with a long history: the replay is a full ring,
/// which is the whole observer budget. Once the writer has put it on the
/// wire, live output must still reach the observer.
/// The pane keeps printing while a full ring's replay is still going out
/// to the phone; that output is the observer's too.
#[test]
fn an_observer_still_reading_a_full_ring_replay_gets_live_output() {
    let mut st = test_state(true);
    st.ring.append(&vec![b'h'; RING_CAP]);
    let (observer_tx, observer_rx) = mpsc::channel();
    observe_subscriber(
        &mut st,
        observer_tx,
        Arc::new(OutputGate::new()),
        false,
        false,
    );

    fan_out_output(&mut st, b"tick", Vec::new(), &OutputGate::new());
    assert_eq!(
        st.subscriptions.observers.len(),
        1,
        "the observer is still subscribed"
    );
    assert!(
        observer_rx
            .try_iter()
            .any(|m| matches!(m, DaemonMsg::Output(b) if b == b"tick"))
    );
}

/// One dropped at its budget hears why, and then its channel closes, so
/// its stream ends rather than going quiet for good.
#[test]
fn an_observer_dropped_at_its_budget_is_told_and_let_go() {
    let mut st = test_state(true);
    let (observer_tx, observer_rx) = mpsc::channel();
    observe_subscriber(
        &mut st,
        observer_tx,
        Arc::new(OutputGate::new()),
        false,
        false,
    );
    drain(&observer_rx);

    let chunk = vec![b'x'; 1024 * 1024];
    while !st.subscriptions.observers.is_empty() {
        fan_out_output(&mut st, &chunk, Vec::new(), &OutputGate::new());
    }
    let last = observer_rx.try_iter().last();
    assert!(matches!(last, Some(DaemonMsg::Error(m)) if m == OBSERVER_BEHIND));
    assert!(matches!(
        observer_rx.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));
}

#[cfg(unix)]
#[test]
fn an_observer_that_drained_a_full_ring_replay_keeps_getting_output() {
    use std::os::unix::net::UnixStream;
    let mut st = test_state(true);
    st.ring.append(&vec![b'h'; RING_CAP]);
    let (observer_tx, observer_rx) = mpsc::channel();
    let observer_gate = Arc::new(OutputGate::new());
    observe_subscriber(&mut st, observer_tx, observer_gate.clone(), false, false);

    // The daemon's own writer puts the replay on the wire, as for a phone.
    let (mut client, server) = UnixStream::pair().unwrap();
    let writer = crate::daemon::server::spawn_writer(observer_rx, server, observer_gate.clone());
    let mut replayed = 0;
    while replayed < RING_CAP {
        if let DaemonMsg::Snapshot(b) = DaemonMsg::read(&mut client).unwrap() {
            replayed += b.len();
        }
    }
    assert_eq!(
        DaemonMsg::read(&mut client).unwrap(),
        DaemonMsg::Progress(None),
        "the replay ends with the authoritative progress baseline"
    );
    let paid = std::time::Instant::now() + Duration::from_secs(5);
    while observer_gate.queued_bytes() > 0 && std::time::Instant::now() < paid {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(observer_gate.queued_bytes(), 0, "the replay is paid off");

    let pane_gate = OutputGate::new();
    fan_out_output(&mut st, b"live", Vec::new(), &pane_gate);
    assert_eq!(
        st.subscriptions.observers.len(),
        1,
        "the observer is still subscribed"
    );
    assert_eq!(
        DaemonMsg::read(&mut client).unwrap(),
        DaemonMsg::Output(b"live".to_vec())
    );
    st.subscriptions.observers.clear();
    writer.join().unwrap();
}

/// A controller's gate starts at its replay, so crediting that replay as
/// it is written brings the gate back to zero rather than below it.
#[test]
fn a_controller_gate_is_charged_for_its_replay() {
    let mut st = test_state(true);
    st.ring.append(b"screen");
    let gate = OutputGate::new();
    gate.add(123);
    let (tx, rx) = mpsc::channel();
    attach_subscriber_with_permissions(&mut st, tx, &gate, false, false, false);
    assert_eq!(gate.queued_bytes(), b"screen".len() as i64);
    while let Ok(msg) = rx.try_recv() {
        gate.sub(gated_len(&msg));
    }
    assert_eq!(gate.queued_bytes(), 0);
}

#[test]
fn a_draining_observer_under_the_cap_stays_subscribed() {
    let mut st = test_state(true);
    let (observer_tx, observer_rx) = mpsc::channel();
    let observer_gate = Arc::new(OutputGate::new());
    observe_subscriber(&mut st, observer_tx, observer_gate.clone(), false, false);
    drain(&observer_rx);

    let pane_gate = OutputGate::new();
    let chunk = vec![b'y'; 1024 * 1024];
    let sends = (OBSERVER_BUDGET / chunk.len() as i64) as usize * 3;
    let mut got = 0usize;
    for _ in 0..sends {
        fan_out_output(&mut st, &chunk, Vec::new(), &pane_gate);
        pane_gate.sub(chunk.len());
        while let Ok(DaemonMsg::Output(b)) = observer_rx.try_recv() {
            observer_gate.sub(b.len());
            got += b.len();
        }
    }
    assert_eq!(
        st.subscriptions.observers.len(),
        1,
        "an observer that keeps draining must stay subscribed"
    );
    assert_eq!(got, sends * chunk.len(), "and must miss no bytes");
}

/// The colour layer is session state, not a copy of the replay ring: a
/// consumer that opts in gets a snapshot even when the ring no longer holds
/// the OSC that set it, and an older set inside the ring cannot resurrect a
/// slot that was reset later because replay never mutates the layer.
#[test]
fn a_colour_snapshot_is_replayed_without_its_original_ring_bytes() {
    use crate::core::pane_colors::{ColorFrame, PaneColors};

    let mut st = test_state(true);
    st.graphics
        .as_mut()
        .unwrap()
        .restore_colors(PaneColors::from_sparse([
            (1, [0x11, 0x22, 0x33]),
            (crate::core::pane_colors::DEFAULT_BG, [0x10, 0x11, 0x12]),
        ]));
    record_output(&mut st, b"a ring that never carried the OSC set");

    let (tx, rx) = mpsc::channel();
    attach_subscriber_with_permissions(&mut st, tx, &OutputGate::new(), false, false, true);
    let messages = drain(&rx);
    let frame = messages
        .iter()
        .find_map(|msg| match msg {
            DaemonMsg::Colors(bytes) => Some(ColorFrame::decode(bytes).expect("decodable frame")),
            _ => None,
        })
        .expect("an opted-in attach receives the colour projection");
    assert!(frame.is_snapshot());
    let mut colors = PaneColors::default();
    frame.apply(&mut colors);
    assert_eq!(colors.get(1), Some([0x11, 0x22, 0x33]));
    assert_eq!(
        colors.get(crate::core::pane_colors::DEFAULT_BG),
        Some([0x10, 0x11, 0x12])
    );
}

#[test]
fn viewport_attach_subscriber_receives_checkpoint_and_sequenced_output_while_legacy_observer_keeps_snapshot()
 {
    let mut st = test_state(true);
    let mut initial = Vec::new();
    for i in 0..2000 {
        initial.extend_from_slice(format!("history-line-{i:04}\r\n").as_bytes());
    }
    record_output(&mut st, &initial);

    let (ctrl_tx, ctrl_rx) = mpsc::channel();
    let ctrl_gate = OutputGate::new();
    let epoch = super::super::attach_subscriber_with_features(
        &mut st,
        ctrl_tx,
        &ctrl_gate,
        false,
        super::super::AttachFeatures {
            viewport_attach: true,
            ..Default::default()
        },
    );

    let (obs_tx, obs_rx) = mpsc::channel();
    let obs_gate = Arc::new(OutputGate::new());
    observe_subscriber(&mut st, obs_tx, obs_gate, false, false);

    let ctrl_msgs = drain(&ctrl_rx);
    let cp = ctrl_msgs
        .iter()
        .find_map(|m| match m {
            DaemonMsg::ViewportCheckpoint(cp) => Some(cp.clone()),
            _ => None,
        })
        .expect("viewport-attach controller receives ViewportCheckpoint");
    assert!(cp.has_history);
    assert_eq!(cp.checkpoint_seq, initial.len() as u64);
    assert!(cp.byte_len() < initial.len());
    assert!(
        !ctrl_msgs
            .iter()
            .any(|m| matches!(m, DaemonMsg::Snapshot(_))),
        "viewport-attach controller does not receive legacy Snapshot"
    );

    let obs_msgs = drain(&obs_rx);
    assert!(
        obs_msgs.iter().any(|m| matches!(m, DaemonMsg::Snapshot(_))),
        "legacy observer still receives full Snapshot"
    );
    assert!(
        !obs_msgs
            .iter()
            .any(|m| matches!(m, DaemonMsg::ViewportCheckpoint(_))),
        "legacy observer never receives ViewportCheckpoint"
    );

    // Live output fans out as OutputSeq to controller and Output to legacy observer.
    let live = b"live-after-checkpoint\r\n";
    record_output(&mut st, live);
    fan_out_output(&mut st, live, Vec::new(), &ctrl_gate);

    let ctrl_live = drain(&ctrl_rx);
    assert!(matches!(
        ctrl_live.as_slice(),
        [DaemonMsg::OutputSeq { seq, bytes }]
            if *seq == (initial.len() + live.len()) as u64 && bytes == live
    ));
    let obs_live = drain(&obs_rx);
    assert!(matches!(
        obs_live.as_slice(),
        [DaemonMsg::Output(bytes)] if bytes == live
    ));

    // History page request serves older pages newest-first and charges gate.
    let before_gate = ctrl_gate.queued_bytes();
    let page = st.ring.history_page(cp.viewport_start_seq, 8192, &st.modes);
    assert!(
        st.subscriptions
            .send_controller_history_page(epoch, page.clone(), &ctrl_gate)
    );
    assert_eq!(
        ctrl_gate.queued_bytes(),
        before_gate + super::gated_len(&DaemonMsg::HistoryPage(page.clone())) as i64
    );
    let page_msgs = drain(&ctrl_rx);
    assert_eq!(page_msgs, vec![DaemonMsg::HistoryPage(page)]);
}

#[test]
fn controller_disconnect_never_auto_promotes_observers_and_takeover_transfers_control() {
    let mut st = test_state(true);
    let default_gate = OutputGate::new();

    // Controller A attaches with multi_client.
    let (a_tx, a_rx) = mpsc::channel();
    let a_gate = Arc::new(OutputGate::new());
    let epoch_a = super::super::attach_subscriber_with_features_and_gate(
        &mut st,
        a_tx,
        &default_gate,
        Some(a_gate),
        false,
        super::super::AttachFeatures {
            viewport_attach: true,
            multi_client: true,
            ..Default::default()
        },
    );
    let conn_a = st.subscriptions.last_conn_id();
    let a_init = drain(&a_rx);
    assert!(a_init.contains(&DaemonMsg::ControlRole {
        controlling: true,
        epoch: epoch_a,
    }));

    // Observers B and C attach read-only.
    let (b_tx, b_rx) = mpsc::channel();
    let b_gate = Arc::new(OutputGate::new());
    super::super::observe_subscriber_with_features(
        &mut st,
        b_tx,
        b_gate,
        false,
        ObserveFeatures {
            viewport_attach: true,
            multi_client: true,
            ..Default::default()
        },
    );
    let conn_b = st.subscriptions.last_conn_id();
    assert!(drain(&b_rx).contains(&DaemonMsg::ControlRole {
        controlling: false,
        epoch: epoch_a,
    }));

    let (c_tx, c_rx) = mpsc::channel();
    let c_gate = Arc::new(OutputGate::new());
    super::super::observe_subscriber_with_features(
        &mut st,
        c_tx,
        c_gate,
        false,
        ObserveFeatures {
            viewport_attach: true,
            multi_client: true,
            ..Default::default()
        },
    );
    let conn_c = st.subscriptions.last_conn_id();
    drain(&c_rx);

    // Controller A disconnects: B and C MUST stay read-only (never auto-promote).
    st.subscriptions
        .detach_conn(conn_a, &default_gate, &mut st.graphics);
    assert_eq!(st.subscriptions.controller_epoch(), None);
    assert!(matches!(
        st.subscriptions.role_of_conn(conn_b),
        Some(super::SessionRole::Observer(_))
    ));
    assert!(matches!(
        st.subscriptions.role_of_conn(conn_c),
        Some(super::SessionRole::Observer(_))
    ));
    assert!(drain(&b_rx).is_empty());
    assert!(drain(&c_rx).is_empty());

    // B explicitly takes control.
    let epoch_b = st
        .subscriptions
        .take_control_by_conn(conn_b, false, &default_gate, &mut st.graphics)
        .expect("B promotes");
    assert_eq!(
        st.subscriptions.role_of_conn(conn_b),
        Some(super::SessionRole::Controller(epoch_b))
    );
    assert!(matches!(
        st.subscriptions.role_of_conn(conn_c),
        Some(super::SessionRole::Observer(_))
    ));
    assert_eq!(
        drain(&b_rx),
        vec![DaemonMsg::ControlRole {
            controlling: true,
            epoch: epoch_b,
        }]
    );

    // C explicitly takes control while B is still connected -> B is demoted in-place.
    let epoch_c = st
        .subscriptions
        .take_control_by_conn(conn_c, true, &default_gate, &mut st.graphics)
        .expect("C promotes");
    assert_eq!(
        st.subscriptions.role_of_conn(conn_c),
        Some(super::SessionRole::Controller(epoch_c))
    );
    assert!(matches!(
        st.subscriptions.role_of_conn(conn_b),
        Some(super::SessionRole::Observer(_))
    ));
    assert_eq!(
        drain(&b_rx),
        vec![DaemonMsg::ControlRole {
            controlling: false,
            epoch: epoch_c,
        }]
    );
    assert_eq!(
        drain(&c_rx),
        vec![DaemonMsg::ControlRole {
            controlling: true,
            epoch: epoch_c,
        }]
    );
}

#[test]
fn observe_since_sends_catch_up_when_in_ring_and_checkpoint_when_expired() {
    let mut st = test_state(true);
    st.ring.set_capacity(64 * 1024);
    record_output(&mut st, b"before-disconnect\r\n");
    let seq_at_disconnect = st.ring.current_seq();
    record_output(&mut st, b"missed-during-short-drop\r\n");
    let head = st.ring.current_seq();

    // Short disconnect: ObserveSince receives CatchUp with exact missed bytes.
    let (obs_tx, obs_rx) = mpsc::channel();
    super::super::observe_subscriber_with_features(
        &mut st,
        obs_tx,
        Arc::new(OutputGate::new()),
        false,
        ObserveFeatures {
            viewport_attach: true,
            multi_client: true,
            since_seq: Some(seq_at_disconnect),
            ..Default::default()
        },
    );
    let msgs = drain(&obs_rx);
    let cu = msgs
        .iter()
        .find_map(|m| match m {
            DaemonMsg::CatchUp(cu) => Some(cu.clone()),
            _ => None,
        })
        .expect("short disconnect delivers CatchUp");
    assert_eq!(cu.from_seq, seq_at_disconnect);
    assert_eq!(cu.to_seq, head);
    let bytes: Vec<u8> = cu.segments.into_iter().flat_map(|s| s.bytes).collect();
    assert_eq!(bytes, b"missed-during-short-drop\r\n");
    assert!(
        !msgs
            .iter()
            .any(|m| matches!(m, DaemonMsg::ViewportCheckpoint(_))),
        "CatchUp must not also send ViewportCheckpoint"
    );

    // Overflow the 64 KiB ring so `seq_at_disconnect` expires.
    record_output(&mut st, &vec![b'Z'; 80 * 1024]);
    let (obs2_tx, obs2_rx) = mpsc::channel();
    super::super::observe_subscriber_with_features(
        &mut st,
        obs2_tx,
        Arc::new(OutputGate::new()),
        false,
        ObserveFeatures {
            viewport_attach: true,
            multi_client: true,
            since_seq: Some(seq_at_disconnect),
            ..Default::default()
        },
    );
    let msgs2 = drain(&obs2_rx);
    assert!(
        msgs2
            .iter()
            .any(|m| matches!(m, DaemonMsg::ViewportCheckpoint(_))),
        "expired gap must fall back to full ViewportCheckpoint resync"
    );
    assert!(
        !msgs2.iter().any(|m| matches!(m, DaemonMsg::CatchUp(_))),
        "expired gap must not send CatchUp"
    );
}
