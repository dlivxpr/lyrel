use std::io::ErrorKind;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{TestAppContext, VisualTestContext, px, size};
use lyrel_core::core::config::MotionPreference;
use lyrel_ui_base::config::Config;

use crate::daemon::protocol::ClientMsg;
use crate::ui::surface_coordinator::CoverSource;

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

fn resize_frames(stream: &mut crate::daemon::transport::Stream) -> Vec<(u16, u16)> {
    stream
        .set_read_timeout(Some(Duration::from_millis(150)))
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

#[gpui_kit::test]
fn right_panel_mid_slide_toggle_reverses_from_sampled_width_and_holds_cover(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1000.), px(720.)));
    settle(&mut vcx);
    resize_frames(&mut stream);
    set_motion(&mut vcx, MotionPreference::Allow);

    let full = app.update_in(&mut vcx, |app, window, cx| {
        px(app.right_panel_px(window, cx))
    });
    assert!(full > px(0.));

    // Open the right panel from collapsed.
    app.update_in(&mut vcx, |app, _, cx| app.toggle_right_panel(cx));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let seam = window.find("right-panel-slide").bounds();
        assert_eq!(seam.size.width, px(0.), "opening starts at 0");
    });
    assert_eq!(
        resize_frames(&mut stream).len(),
        1,
        "opening toggle sends exactly one PTY resize"
    );
    app.read_with(&vcx, |app, _| {
        assert!(
            app.surface_coordinator
                .covers()
                .contains(&CoverSource::SidePanelTransition),
            "surface cover is active while opening"
        );
    });

    // Advance partway through the 260ms slide, then reverse mid-flight.
    vcx.executor().advance_clock(Duration::from_millis(80));
    let width_before_reverse = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("right-panel-slide").bounds().size.width
    });
    assert!(
        width_before_reverse > px(0.) && width_before_reverse < full,
        "mid-flight width {width_before_reverse:?} must be strictly between 0 and {full:?}"
    );
    assert!(
        resize_frames(&mut stream).is_empty(),
        "intermediate visual frames emit zero PTY resizes"
    );

    // Reverse to closed while still in flight.
    app.update_in(&mut vcx, |app, _, cx| app.toggle_right_panel(cx));
    assert!(
        !app.read_with(&vcx, |app, _| app.right_panel_visible),
        "reversal flips settled state immediately instead of dropping input"
    );
    let width_on_reverse = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("right-panel-slide").bounds().size.width
    });
    assert!(
        (width_on_reverse - width_before_reverse).abs() < px(1.0),
        "reversal must continue smoothly from sampled width {width_before_reverse:?}, got {width_on_reverse:?}"
    );
    assert_eq!(
        resize_frames(&mut stream).len(),
        1,
        "reversal toggle sends exactly one PTY resize"
    );

    // Advance past the original slide's 260ms mark (80 + 200 = 280ms from start,
    // 200ms into the reversal): the old timer must NOT have cleared the cover or
    // unmounted the reversed slide.
    vcx.executor().advance_clock(Duration::from_millis(60));
    let width_reversing = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("right-panel-slide").bounds().size.width
    });
    assert!(
        width_reversing < width_before_reverse && width_reversing >= px(0.),
        "reversed seam {width_reversing:?} must retreat from {width_before_reverse:?} toward 0"
    );

    vcx.executor().advance_clock(Duration::from_millis(140));
    vcx.run_until_parked();
    app.read_with(&vcx, |app, _| {
        assert!(
            app.surface_coordinator
                .covers()
                .contains(&CoverSource::SidePanelTransition),
            "old slide timer must not lift cover before reversed slide finishes"
        );
    });

    // Advance past the reversed slide's full duration: cover lifts, wrapper unmounts, 0 idle frames.
    vcx.executor().advance_clock(Duration::from_millis(120));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.try_find("right-panel-slide").is_none(),
            "clip wrapper unmounts once reversed slide settles"
        );
        assert!(
            window.try_find("right-panel-resize").is_none(),
            "settled closed right panel is not mounted"
        );
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "zero idle animation frames once settled"
        );
    });
    app.read_with(&vcx, |app, _| {
        assert!(
            !app.surface_coordinator
                .covers()
                .contains(&CoverSource::SidePanelTransition),
            "surface cover lifts cleanly once settled"
        );
    });
    assert!(
        resize_frames(&mut stream).is_empty(),
        "no trailing PTY resizes after reversal settles"
    );
}

#[gpui_kit::test]
fn left_panel_mid_slide_toggle_reverses_from_sampled_width(cx: &mut TestAppContext) {
    let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1000.), px(720.)));
    settle(&mut vcx);
    resize_frames(&mut stream);
    set_motion(&mut vcx, MotionPreference::Allow);

    let full = app.update_in(&mut vcx, |app, window, cx| px(app.sidebar_px(window, cx)));
    assert!(full > px(0.));

    // Close left sidebar from open.
    app.update_in(&mut vcx, |app, _, cx| app.toggle_left_panel(cx));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("left-panel-slide").bounds().size.width, full);
    });
    assert_eq!(resize_frames(&mut stream).len(), 1);

    // Mid-flight sample at 80ms.
    vcx.executor().advance_clock(Duration::from_millis(80));
    let width_before_reverse = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("left-panel-slide").bounds().size.width
    });
    assert!(
        width_before_reverse > px(0.) && width_before_reverse < full,
        "mid-flight left seam {width_before_reverse:?} must be strictly between 0 and {full:?}"
    );

    // Reverse back to open mid-flight.
    app.update_in(&mut vcx, |app, _, cx| app.toggle_left_panel(cx));
    assert!(
        !app.read_with(&vcx, |app, _| app.sidebar_collapsed),
        "left reversal flips settled state immediately"
    );
    let width_on_reverse = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("left-panel-slide").bounds().size.width
    });
    assert!(
        (width_on_reverse - width_before_reverse).abs() < px(1.0),
        "left reversal must continue from {width_before_reverse:?}, got {width_on_reverse:?}"
    );
    assert_eq!(resize_frames(&mut stream).len(), 1);

    // Advance 60ms into reversal: seam grows back toward full.
    vcx.executor().advance_clock(Duration::from_millis(60));
    let width_reversing = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("left-panel-slide").bounds().size.width
    });
    assert!(
        width_reversing > width_before_reverse && width_reversing <= full,
        "reversed left seam {width_reversing:?} must grow from {width_before_reverse:?} toward {full:?}"
    );

    // Settle completely.
    vcx.executor().advance_clock(Duration::from_millis(260));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("left-panel-slide").is_none());
        window.find("sidebar-resize");
        assert_eq!(window.simulate_next_frame(cx), 0);
    });
    assert!(resize_frames(&mut stream).is_empty());
}

#[gpui_kit::test]
fn direct_tool_open_from_collapsed_slides_right_boundary_and_resizes_once(cx: &mut TestAppContext) {
    use lyrel_core::core::config::RightPanelTab;
    use lyrel_ui_base::actions::{ShowRightPanelChanges, ShowRightPanelFiles};

    let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1000.), px(720.)));
    settle(&mut vcx);
    resize_frames(&mut stream);
    set_motion(&mut vcx, MotionPreference::Allow);

    assert!(
        !app.read_with(&vcx, |app, cx| app.right_panel_open(cx)),
        "starts collapsed"
    );
    let full = app.update_in(&mut vcx, |app, window, cx| {
        px(app.right_panel_px(window, cx))
    });

    // Dispatching ShowRightPanelChanges directly from collapsed slides the right boundary open.
    vcx.dispatch_action(ShowRightPanelChanges);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let seam = window.find("right-panel-slide").bounds();
        assert_eq!(
            seam.size.width,
            px(0.),
            "direct tool open from collapsed starts the right boundary slide at 0"
        );
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app.right_panel_tab),
        RightPanelTab::Scm
    );
    assert_eq!(
        resize_frames(&mut stream).len(),
        1,
        "direct tool open emits at most one PTY resize"
    );
    app.read_with(&vcx, |app, _| {
        assert!(
            app.surface_coordinator
                .covers()
                .contains(&CoverSource::SidePanelTransition),
            "direct tool open holds SidePanelTransition cover while sliding"
        );
    });

    vcx.executor().advance_clock(Duration::from_millis(130));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let seam = window.find("right-panel-slide").bounds();
        assert!(
            seam.size.width > full * 0.8 && seam.size.width < full,
            "mid-slide seam {seam:?} progresses along settle curve"
        );
    });

    vcx.executor().advance_clock(Duration::from_millis(200));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("right-panel-slide").is_none());
        window.find("right-panel-resize");
        assert_eq!(window.simulate_next_frame(cx), 0);
    });
    assert!(resize_frames(&mut stream).is_empty());

    // Switching to another tool while already open does NOT trigger a boundary slide.
    vcx.dispatch_action(ShowRightPanelFiles);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("right-panel-slide").is_none(),
            "switching tools while open must not replay the boundary slide"
        );
    });
    assert!(resize_frames(&mut stream).is_empty());
}

#[gpui_kit::test]
fn reveal_browser_page_from_collapsed_slides_right_boundary(cx: &mut TestAppContext) {
    let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1000.), px(720.)));
    settle(&mut vcx);
    set_motion(&mut vcx, MotionPreference::Allow);

    // Create a browser page and collapse the right panel so it can be revealed from collapsed.
    let tab_id = app.update_in(&mut vcx, |app, _window, cx| {
        app.open_web_page("https://example.test/slide-check", None, cx);
        app.active_browser_detail()
            .map(str::to_string)
            .expect("browser detail active")
    });
    vcx.executor().advance_clock(Duration::from_millis(300));
    settle(&mut vcx);
    app.update_in(&mut vcx, |app, _, cx| app.toggle_right_panel(cx));
    vcx.executor().advance_clock(Duration::from_millis(300));
    settle(&mut vcx);
    resize_frames(&mut stream);
    assert!(!app.read_with(&vcx, |app, cx| app.right_panel_open(cx)));

    app.update_in(&mut vcx, |app, window, cx| {
        app.reveal_browser_page(&tab_id, window, cx);
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("right-panel-slide").bounds().size.width,
            px(0.),
            "reveal_browser_page from collapsed slides the right boundary open"
        );
    });
    assert_eq!(resize_frames(&mut stream).len(), 1);

    vcx.executor().advance_clock(Duration::from_millis(300));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("right-panel-slide").is_none());
        assert_eq!(window.simulate_next_frame(cx), 0);
    });
}

#[gpui_kit::test]
fn panel_slide_scales_across_speed_tiers_and_direct_open_snaps_under_off(cx: &mut TestAppContext) {
    use lyrel_ui_base::actions::ShowRightPanelChanges;

    let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1000.), px(720.)));
    settle(&mut vcx);
    resize_frames(&mut stream);

    // Measure seam width at 65ms across Snappy (0.5x = 130ms), Fast (0.75x = 195ms),
    // and Normal (1.0x = 260ms): faster tiers must travel strictly further at the same instant.
    let mut widths = Vec::new();
    for pref in [
        MotionPreference::Snappy,
        MotionPreference::Fast,
        MotionPreference::Allow,
    ] {
        set_motion(&mut vcx, pref);
        app.update_in(&mut vcx, |app, _, cx| app.toggle_right_panel(cx));
        vcx.update(|window, cx| window.render_frame(cx));
        vcx.executor().advance_clock(Duration::from_millis(65));
        let w = vcx.update(|window, cx| {
            window.render_frame(cx);
            window.find("right-panel-slide").bounds().size.width
        });
        widths.push(w);
        vcx.executor().advance_clock(Duration::from_millis(300));
        vcx.run_until_parked();
        vcx.update(|window, cx| window.render_frame(cx));
        // Close instantaneously under Reduce before next tier.
        set_motion(&mut vcx, MotionPreference::Reduce);
        app.update_in(&mut vcx, |app, _, cx| app.toggle_right_panel(cx));
        vcx.update(|window, cx| window.render_frame(cx));
    }
    assert!(
        widths[0] > widths[1] && widths[1] > widths[2],
        "expected Snappy ({:?}) > Fast ({:?}) > Normal ({:?}) at 65ms",
        widths[0],
        widths[1],
        widths[2]
    );

    // Under Off (Reduce), direct tool-open snaps in 0 animation frames with no slide wrapper.
    set_motion(&mut vcx, MotionPreference::Reduce);
    settle(&mut vcx);
    resize_frames(&mut stream);
    vcx.dispatch_action(ShowRightPanelChanges);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("right-panel-slide").is_none(),
            "Off never mounts right-panel-slide for direct tool open"
        );
        window.find("right-panel-resize");
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "Off settles direct tool open in 0 animation frames"
        );
    });
    app.read_with(&vcx, |app, _| {
        assert!(
            !app.surface_coordinator
                .covers()
                .contains(&CoverSource::SidePanelTransition),
            "Off raises no SidePanelTransition cover"
        );
    });
    assert_eq!(resize_frames(&mut stream).len(), 1);
}

#[gpui_kit::test]
fn non_command_visibility_restore_does_not_animate(cx: &mut TestAppContext) {
    let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1000.), px(720.)));
    settle(&mut vcx);
    set_motion(&mut vcx, MotionPreference::Allow);

    // Simulates startup restoration / daemon reconnect sync writing visibility
    // directly without a user toggle or direct tool-open command.
    app.update_in(&mut vcx, |app, _, cx| {
        app.right_panel_visible = true;
        cx.notify();
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("right-panel-slide").is_none(),
            "non-command visibility sync must not animate"
        );
        window.find("right-panel-resize");
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "non-command visibility sync schedules 0 animation frames"
        );
    });
}
