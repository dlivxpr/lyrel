use std::io::ErrorKind;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Axis, TestAppContext, VisualTestContext, px, size};
use lyrel_core::core::config::MotionPreference;
use crate::legacy_terminal::lifecycle::displayed_for_test;
use crate::legacy_terminal::view::quiet_test_pane;
use lyrel_ui_base::config::Config;

use crate::daemon::protocol::ClientMsg;
use crate::ui::pane::{Dir, Pane, PaneSlot};
use crate::ui::pane_drag::DropZone;

fn settle(vcx: &mut VisualTestContext) {
    for _ in 0..4 {
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
        });
    }
    vcx.run_until_parked();
}

fn set_motion(vcx: &mut VisualTestContext, preference: MotionPreference) {
    vcx.update(|_, cx| {
        cx.global_mut::<Config>().motion_preference = preference;
        crate::ui::motion::apply(cx);
    });
    vcx.run_until_parked();
}

fn drain_resizes(stream: &mut crate::daemon::transport::Stream) -> Vec<(u16, u16)> {
    stream
        .set_read_timeout(Some(Duration::from_millis(120)))
        .expect("resize probe timeout");
    let mut frames = Vec::new();
    loop {
        match ClientMsg::read(stream) {
            Ok(ClientMsg::Resize(win)) => frames.push((win.cols, win.rows)),
            Ok(_) => {}
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                break;
            }
            Err(error) => panic!("pane connection failed: {error}"),
        }
    }
    frames
}

fn read_input(stream: &mut crate::daemon::transport::Stream) -> Option<Vec<u8>> {
    stream
        .set_read_timeout(Some(Duration::from_millis(200)))
        .expect("input probe timeout");
    loop {
        match ClientMsg::read(stream) {
            Ok(ClientMsg::Input(bytes)) => return Some(bytes),
            Ok(_) => continue,
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                return None;
            }
            Err(error) => panic!("pane connection failed: {error}"),
        }
    }
}

fn assert_settled_zero_frames(vcx: &mut VisualTestContext, context: &str) {
    vcx.update(|window, cx| {
        let _ = window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.try_find("pane-ghost-frame").is_none(),
            "{context}: Ghost Frame should be unmounted"
        );
        assert!(
            window.try_find("pane-drop-landing-pulse").is_none(),
            "{context}: drop-landing pulse should be unmounted"
        );
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "{context}: zero trailing animation frames after settlement"
        );
    });
}

#[gpui_kit::test]
fn zoom_and_unzoom_fly_ghost_frame_with_single_resize_and_immediate_input(cx: &mut TestAppContext) {
    let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1000.), px(720.)));
    set_motion(&mut vcx, MotionPreference::Allow);

    // Split the active tab into two panes so zoom hides a sibling.
    let (primary, second, _second_stream) = app.update_in(&mut vcx, |app, window, cx| {
        let first = app.tabs[0].pane.first_leaf().expect("tab 0 has a pane");
        let (second_view, second_stream) = quiet_test_pane(5841, window, cx);
        let second = PaneSlot::Ready(second_view);
        app.tabs[0].pane = Pane::split_node(
            Axis::Horizontal,
            0.5,
            Pane::leaf(first.clone()),
            Pane::leaf(second.clone()),
        );
        window.focus(&first.focus_handle(cx), cx);
        (first, second, second_stream)
    });
    settle(&mut vcx);
    drain_resizes(&mut stream);

    // Zoom the left split pane.
    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_maximize(window, cx);
    });
    let (start_bounds, full_area) = vcx.update(|window, cx| {
        window.render_frame(cx);
        let ghost = window
            .try_find("pane-ghost-frame")
            .expect("zooming mounts the Ghost Frame");
        assert!(
            window.try_find("pane-ghost-capsule").is_some(),
            "Ghost Frame carries the pane header capsule identity"
        );
        let area = app.read(cx).pane_area.get().expect("pane_area captured");
        (ghost.bounds(), area)
    });
    assert!(
        start_bounds.size.width < full_area.size.width * 0.75,
        "Ghost Frame starts near the split leaf width, not full width: {start_bounds:?} vs {full_area:?}"
    );
    assert!(
        drain_resizes(&mut stream).len() <= 1,
        "zooming sends at most one PTY resize"
    );

    // Mid-flight: keyboard input and pointer clicks pass straight through to
    // the live workspace without waiting for the 180ms flight to finish.
    vcx.executor().advance_clock(Duration::from_millis(60));
    let mid_bounds = vcx.update(|window, cx| {
        window.render_frame(cx);
        let mid = window
            .try_find("pane-ghost-frame")
            .expect("Ghost Frame is still flying at 60ms")
            .bounds();
        assert!(
            primary.contains_focused(window, cx),
            "terminal keeps keyboard focus during Ghost Frame flight"
        );
        window.press("z", cx);
        mid
    });
    assert!(
        mid_bounds.size.width > start_bounds.size.width
            && mid_bounds.size.width < full_area.size.width,
        "Ghost Frame interpolates smoothly toward zoomed bounds: start={start_bounds:?}, mid={mid_bounds:?}, full={full_area:?}"
    );
    assert_eq!(
        read_input(&mut stream),
        Some(b"z".to_vec()),
        "keyboard input reaches the live terminal mid-flight"
    );
    assert!(
        drain_resizes(&mut stream).is_empty(),
        "Ghost Frame flight triggers zero additional PTY resizes"
    );

    // Finish the 180ms flight: Ghost Frame unmounts cleanly with 0 trailing frames.
    vcx.executor().advance_clock(Duration::from_millis(140));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "zoom settled");

    // Unzoom back to the split grid leaf: Ghost Frame flies in reverse, and a
    // pointer click passes straight through the Ghost Frame to focus the sibling.
    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_maximize(window, cx);
    });
    let unzoom_start = vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .try_find("pane-ghost-frame")
            .expect("unzooming mounts the Ghost Frame")
            .bounds()
    });
    assert!(
        (unzoom_start.size.width - full_area.size.width).abs() <= px(2.),
        "unzoom Ghost Frame starts from full zoomed bounds"
    );
    vcx.executor().advance_clock(Duration::from_millis(50));
    let right_center = vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pane-ghost-frame").is_some(),
            "unzoom Ghost Frame is mid-flight at 50ms"
        );
        app.read(cx)
            .pane_spatial_bounds(second.entity_id(), window, cx)
            .expect("second pane bounds")
            .center()
    });
    vcx.simulate_click(right_center, gpui_kit::Modifiers::none());
    vcx.update(|window, cx| {
        assert!(
            second.contains_focused(window, cx),
            "pointer click passes straight through Ghost Frame to focus sibling pane"
        );
    });

    vcx.executor().advance_clock(Duration::from_millis(160));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "unzoom settled");
}

#[gpui_kit::test]
fn park_and_restore_fly_ghost_frame_to_titlebar_and_preserve_output_gating(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1000.), px(720.)));
    set_motion(&mut vcx, MotionPreference::Allow);

    let (primary, parked, _second_stream) = app.update_in(&mut vcx, |app, window, cx| {
        let first = app.tabs[0].pane.first_leaf().expect("tab 0 has a pane");
        let (second_view, second_stream) = quiet_test_pane(5842, window, cx);
        let second = PaneSlot::Ready(second_view);
        app.tabs[0].pane = Pane::split_node(
            Axis::Horizontal,
            0.5,
            Pane::leaf(first.clone()),
            Pane::leaf(second.clone()),
        );
        window.focus(&first.focus_handle(cx), cx);
        (first, second, second_stream)
    });
    settle(&mut vcx);

    let park_entry_bounds = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("titlebar-park").bounds()
    });

    // Park the right split pane into the top-bar parked deck.
    app.update_in(&mut vcx, |app, window, cx| {
        app.park_pane(parked.entity_id(), window, cx);
    });
    let start_park = vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            displayed_for_test(cx, parked.entity_id()),
            Some(false),
            "parked pane retains hidden output notification gating during Ghost Frame flight"
        );
        assert_eq!(
            displayed_for_test(cx, primary.entity_id()),
            Some(true),
            "remaining visible pane stays displayed"
        );
        window
            .try_find("pane-ghost-frame")
            .expect("parking mounts Ghost Frame")
            .bounds()
    });

    vcx.executor().advance_clock(Duration::from_millis(70));
    let mid_park = vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .try_find("pane-ghost-frame")
            .expect("park Ghost Frame is mid-flight at 70ms")
            .bounds()
    });
    assert!(
        mid_park.origin.y < start_park.origin.y && mid_park.size.width < start_park.size.width,
        "park Ghost Frame travels up and shrinks toward titlebar-park: start={start_park:?}, mid={mid_park:?}, park={park_entry_bounds:?}"
    );

    vcx.executor().advance_clock(Duration::from_millis(140));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "park settled");

    // Restore the parked pane back to the split grid.
    app.update_in(&mut vcx, |app, window, cx| {
        app.restore_parked(parked.entity_id(), window, cx);
    });
    let start_restore = vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            displayed_for_test(cx, parked.entity_id()),
            Some(true),
            "restored pane becomes displayed immediately on frame 1"
        );
        window
            .try_find("pane-ghost-frame")
            .expect("restoring mounts Ghost Frame")
            .bounds()
    });
    assert!(
        (start_restore.origin.y - park_entry_bounds.origin.y).abs() <= px(4.),
        "restore Ghost Frame originates at titlebar-park: start={start_restore:?}, park={park_entry_bounds:?}"
    );

    vcx.executor().advance_clock(Duration::from_millis(200));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "restore settled");
}

#[gpui_kit::test]
fn pip_cross_state_transitions_and_rapid_retargeting_clean_up_without_stranding(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1000.), px(720.)));
    set_motion(&mut vcx, MotionPreference::Allow);

    let (primary, _second_stream) = app.update_in(&mut vcx, |app, window, cx| {
        let first = app.tabs[0].pane.first_leaf().expect("tab 0 has a pane");
        let (second_view, second_stream) = quiet_test_pane(5843, window, cx);
        app.tabs[0].pane = Pane::split_node(
            Axis::Horizontal,
            0.5,
            Pane::leaf(first.clone()),
            Pane::leaf(PaneSlot::Ready(second_view)),
        );
        window.focus(&first.focus_handle(cx), cx);
        (first, second_stream)
    });
    settle(&mut vcx);

    // 1. Split -> PiP
    let split_bounds = vcx.update(|window, cx| {
        app.read(cx)
            .pane_spatial_bounds(primary.entity_id(), window, cx)
            .expect("split bounds")
    });
    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_pane_pip(window, cx);
    });
    let pip_target = vcx.update(|window, cx| {
        window.render_frame(cx);
        let ghost = window
            .try_find("pane-ghost-frame")
            .expect("promoting to PiP mounts Ghost Frame")
            .bounds();
        assert!(
            (ghost.size.width - split_bounds.size.width).abs() <= px(2.),
            "Split->PiP Ghost Frame starts at split bounds"
        );
        app.read(cx)
            .pane_spatial_bounds(primary.entity_id(), window, cx)
            .expect("PiP bounds")
    });
    vcx.executor().advance_clock(Duration::from_millis(200));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "Split->PiP settled");

    // 2. PiP -> Zoom
    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_maximize(window, cx);
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let ghost = window
            .try_find("pane-ghost-frame")
            .expect("PiP->Zoom mounts Ghost Frame")
            .bounds();
        assert!(
            (ghost.size.width - pip_target.size.width).abs() <= px(2.),
            "PiP->Zoom Ghost Frame starts from PiP bounds"
        );
    });

    // 3. Rapid back-to-back retargeting mid-flight: at 50ms into PiP->Zoom,
    // immediately unzoom back to PiP. Must retarget from mid-flight bounds
    // without jumping to full area or stranding overlays.
    vcx.executor().advance_clock(Duration::from_millis(50));
    let mid_before_retarget = vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .try_find("pane-ghost-frame")
            .expect("PiP->Zoom mid-flight at 50ms")
            .bounds()
    });
    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_maximize(window, cx);
    });
    let after_retarget = vcx.update(|window, cx| {
        window.render_frame(cx);
        window
            .try_find("pane-ghost-frame")
            .expect("retargeted Ghost Frame stays active")
            .bounds()
    });
    assert!(
        (after_retarget.size.width - mid_before_retarget.size.width).abs() <= px(4.),
        "rapid retargeting continues from mid-flight bounds: before={mid_before_retarget:?}, after={after_retarget:?}"
    );
    vcx.executor().advance_clock(Duration::from_millis(200));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "retargeted Zoom->PiP settled");

    // 4. PiP -> Split via restore_pane_pip
    app.update_in(&mut vcx, |app, window, cx| {
        app.restore_pane_pip(window, cx);
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pane-ghost-frame").is_some(),
            "PiP->Split mounts Ghost Frame"
        );
    });
    vcx.executor().advance_clock(Duration::from_millis(200));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "PiP->Split settled");
}

#[gpui_kit::test]
fn split_drop_landing_pulse_fires_on_valid_drop_and_not_on_cancel_or_noop(cx: &mut TestAppContext) {
    let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1000.), px(720.)));
    set_motion(&mut vcx, MotionPreference::Allow);

    let (left, right, _second_stream) = app.update_in(&mut vcx, |app, window, cx| {
        let first = app.tabs[0].pane.first_leaf().expect("tab 0 has a pane");
        let (second_view, second_stream) = quiet_test_pane(5844, window, cx);
        let second = PaneSlot::Ready(second_view);
        app.tabs[0].pane = Pane::split_node(
            Axis::Horizontal,
            0.5,
            Pane::leaf(first.clone()),
            Pane::leaf(second.clone()),
        );
        window.focus(&first.focus_handle(cx), cx);
        (first, second, second_stream)
    });
    settle(&mut vcx);

    // 1. Valid swap drop triggers the 140ms accent border fade-out on the landed pane bounds.
    app.update_in(&mut vcx, |app, window, cx| {
        app.drop_pane(
            left.entity_id(),
            DropZone::Swap(right.entity_id()),
            window,
            cx,
        );
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let pulse = window
            .try_find("pane-drop-landing-pulse")
            .expect("valid swap drop mounts drop-landing pulse")
            .bounds();
        let landed = app
            .read(cx)
            .pane_spatial_bounds(left.entity_id(), window, cx)
            .expect("landed pane bounds");
        assert!(
            (pulse.origin.x - landed.origin.x).abs() <= px(1.)
                && (pulse.size.width - landed.size.width).abs() <= px(1.),
            "pulse aligns with landed pane bounds: pulse={pulse:?}, landed={landed:?}"
        );
    });
    vcx.executor().advance_clock(Duration::from_millis(60));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pane-drop-landing-pulse").is_some(),
            "drop-landing pulse is still active at 60ms of 140ms"
        );
    });
    vcx.executor().advance_clock(Duration::from_millis(100));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "swap drop-landing pulse settled");

    // 2. Valid side-split / outer-edge drop also triggers the pulse.
    app.update_in(&mut vcx, |app, window, cx| {
        app.drop_pane(left.entity_id(), DropZone::Edge(Dir::Up), window, cx);
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pane-drop-landing-pulse").is_some(),
            "outer-band drop mounts drop-landing pulse"
        );
    });
    vcx.executor().advance_clock(Duration::from_millis(160));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "edge drop-landing pulse settled");

    // 3. No-op drop zone produces no pulse and 0 frames.
    app.update_in(&mut vcx, |app, window, cx| {
        app.drop_pane(left.entity_id(), DropZone::Edge(Dir::Up), window, cx);
    });
    assert_settled_zero_frames(&mut vcx, "no-op drop produces no pulse");

    // 4. Cancelled drag (Escape) produces no pulse and 0 frames.
    app.update_in(&mut vcx, |app, _, _| {
        crate::ui::pane_drag::begin(&app.pane_drag, left.entity_id());
    });
    vcx.update(|window, cx| {
        window.press("escape", cx);
    });
    assert_settled_zero_frames(&mut vcx, "cancelled drag produces no pulse");
}

#[gpui_kit::test]
fn speed_tiers_scale_ghost_and_drop_pulse_and_off_schedules_zero_frames(cx: &mut TestAppContext) {
    let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1000.), px(720.)));

    let (left, right, _second_stream) = app.update_in(&mut vcx, |app, window, cx| {
        let first = app.tabs[0].pane.first_leaf().expect("tab 0 has a pane");
        let (second_view, second_stream) = quiet_test_pane(5845, window, cx);
        let second = PaneSlot::Ready(second_view);
        app.tabs[0].pane = Pane::split_node(
            Axis::Horizontal,
            0.5,
            Pane::leaf(first.clone()),
            Pane::leaf(second.clone()),
        );
        window.focus(&first.focus_handle(cx), cx);
        (first, second, second_stream)
    });
    settle(&mut vcx);

    // Snappy (0.5x): Ghost Frame = 90ms, Drop Pulse = 70ms.
    set_motion(&mut vcx, MotionPreference::Snappy);
    app.update_in(&mut vcx, |app, window, cx| app.toggle_maximize(window, cx));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pane-ghost-frame").is_some());
    });
    vcx.executor().advance_clock(Duration::from_millis(45));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pane-ghost-frame").is_some(),
            "Snappy Ghost Frame is active at 45ms of 90ms"
        );
    });
    vcx.executor().advance_clock(Duration::from_millis(55));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "Snappy Ghost Frame settles by 100ms");

    // Fast (0.75x): Ghost Frame = 135ms (still running past Snappy's 100ms!).
    set_motion(&mut vcx, MotionPreference::Fast);
    app.update_in(&mut vcx, |app, window, cx| app.toggle_maximize(window, cx));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pane-ghost-frame").is_some());
    });
    vcx.executor().advance_clock(Duration::from_millis(100));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pane-ghost-frame").is_some(),
            "Fast Ghost Frame (135ms) is still active at 100ms"
        );
    });
    vcx.executor().advance_clock(Duration::from_millis(50));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "Fast Ghost Frame settles by 150ms");

    // Snappy drop-landing pulse (70ms) vs Normal (140ms).
    set_motion(&mut vcx, MotionPreference::Snappy);
    app.update_in(&mut vcx, |app, window, cx| {
        app.drop_pane(
            left.entity_id(),
            DropZone::Swap(right.entity_id()),
            window,
            cx,
        );
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pane-drop-landing-pulse").is_some());
    });
    vcx.executor().advance_clock(Duration::from_millis(80));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "Snappy drop pulse settles by 80ms");

    set_motion(&mut vcx, MotionPreference::Allow);
    app.update_in(&mut vcx, |app, window, cx| {
        app.drop_pane(
            left.entity_id(),
            DropZone::Swap(right.entity_id()),
            window,
            cx,
        );
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pane-drop-landing-pulse").is_some());
    });
    vcx.executor().advance_clock(Duration::from_millis(80));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pane-drop-landing-pulse").is_some(),
            "Normal drop pulse (140ms) is still active at 80ms"
        );
    });
    vcx.executor().advance_clock(Duration::from_millis(75));
    vcx.run_until_parked();
    assert_settled_zero_frames(&mut vcx, "Normal drop pulse settles by 155ms");

    // Off / Reduced motion: 0 frames on frame 1 for every Ghost Frame and drop pulse.
    set_motion(&mut vcx, MotionPreference::Reduce);
    app.update_in(&mut vcx, |app, window, cx| app.toggle_maximize(window, cx));
    assert_settled_zero_frames(&mut vcx, "Off zoom schedules 0 frames");

    app.update_in(&mut vcx, |app, window, cx| app.toggle_maximize(window, cx));
    assert_settled_zero_frames(&mut vcx, "Off unzoom schedules 0 frames");

    app.update_in(&mut vcx, |app, window, cx| app.toggle_pane_pip(window, cx));
    assert_settled_zero_frames(&mut vcx, "Off PiP schedules 0 frames");

    app.update_in(&mut vcx, |app, window, cx| {
        app.park_pane(left.entity_id(), window, cx);
    });
    assert_settled_zero_frames(&mut vcx, "Off park schedules 0 frames");

    app.update_in(&mut vcx, |app, window, cx| {
        app.restore_parked(left.entity_id(), window, cx);
    });
    assert_settled_zero_frames(&mut vcx, "Off restore schedules 0 frames");

    app.update_in(&mut vcx, |app, window, cx| {
        app.drop_pane(
            left.entity_id(),
            DropZone::Swap(right.entity_id()),
            window,
            cx,
        );
    });
    assert_settled_zero_frames(&mut vcx, "Off drop pulse schedules 0 frames");
}
