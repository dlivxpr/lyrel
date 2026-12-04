use std::io::ErrorKind;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Focusable as _, MouseButton, TestAppContext, VisualTestContext, px, size};
use lyrel_core::core::config::{
    DOCUMENT_RATIO_HALF, DOCUMENT_RATIO_THIRD, DOCUMENT_RATIO_TWO_THIRDS, DiffViewMode,
    DocumentLayout, MotionPreference,
};
use lyrel_ui_base::config::Config;

use crate::daemon::protocol::ClientMsg;
use crate::ui::surface_coordinator::CoverSource;
use crate::ui::tab::OverlayTop;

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
fn document_open_close_mid_slide_reverses_resizes_once_and_holds_cover(cx: &mut TestAppContext) {
    let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1440.), px(900.)));
    settle(&mut vcx);
    resize_frames(&mut stream);
    set_motion(&mut vcx, MotionPreference::Allow);

    // Open the docked code document from closed.
    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_code_panel(window, cx);
    });
    let target_w = app
        .update_in(&mut vcx, |app, window, cx| app.document_dock_px(window, cx))
        .expect("1440px window docks the document");
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let seam = window.find("document-boundary-slide").bounds();
        assert_eq!(seam.size.width, px(0.), "opening starts at 0");
        assert!(
            lyrel_ui_base::native_surface::is_covered(window.window_handle().window_id(), cx),
            "cross-crate native surface cover (draw.io) is active during open slide"
        );
    });
    assert!(
        resize_frames(&mut stream).len() <= 1,
        "opening document sends at most one PTY resize"
    );
    app.read_with(&vcx, |app, _| {
        assert!(
            app.surface_coordinator
                .covers()
                .contains(&CoverSource::DocumentTransition),
            "surface cover is active while opening document"
        );
    });

    // Advance partway through the 260ms slide, then reverse mid-flight.
    vcx.executor().advance_clock(Duration::from_millis(80));
    let width_before_reverse = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("document-boundary-slide").bounds().size.width
    });
    assert!(
        width_before_reverse > px(0.) && width_before_reverse < px(target_w),
        "mid-flight document seam {width_before_reverse:?} must be strictly between 0 and {target_w}"
    );
    assert!(
        resize_frames(&mut stream).is_empty(),
        "intermediate document slide frames emit zero PTY resizes"
    );

    // Reverse to closed while still in flight.
    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_code_panel(window, cx);
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app.document_front()),
        None,
        "reversal flips settled state immediately"
    );
    let width_on_reverse = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("document-boundary-slide").bounds().size.width
    });
    assert!(
        (width_on_reverse - width_before_reverse).abs() < px(1.0),
        "reversal must continue smoothly from {width_before_reverse:?}, got {width_on_reverse:?}"
    );
    assert!(
        resize_frames(&mut stream).len() <= 1,
        "reversing document sends at most one PTY resize"
    );

    // Advance 60ms into reversal: seam retreats toward 0.
    vcx.executor().advance_clock(Duration::from_millis(60));
    let width_reversing = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("document-boundary-slide").bounds().size.width
    });
    assert!(
        width_reversing < width_before_reverse && width_reversing >= px(0.),
        "reversed seam {width_reversing:?} must retreat from {width_before_reverse:?} toward 0"
    );

    // Advance past full reversal duration: cover lifts, clip unmounts, 0 idle frames.
    vcx.executor().advance_clock(Duration::from_millis(260));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.try_find("document-boundary-slide").is_none(),
            "clip wrapper unmounts once reversed slide settles"
        );
        assert!(
            !lyrel_ui_base::native_surface::is_covered(window.window_handle().window_id(), cx),
            "cross-crate native surface cover lifts cleanly once settled"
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
                .contains(&CoverSource::DocumentTransition),
            "surface cover lifts cleanly once settled"
        );
    });
    assert!(
        resize_frames(&mut stream).is_empty(),
        "no trailing PTY resizes after reversal settles"
    );
}

#[gpui_kit::test]
fn dock_fill_toggle_slides_reversibly_with_single_pty_resize_and_cover(cx: &mut TestAppContext) {
    let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1440.), px(900.)));
    settle(&mut vcx);
    set_motion(&mut vcx, MotionPreference::Allow);

    // Open code panel and let it settle completely.
    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_code_panel(window, cx);
    });
    vcx.update(|window, cx| window.render_frame(cx));
    vcx.executor().advance_clock(Duration::from_millis(300));
    settle(&mut vcx);
    resize_frames(&mut stream);

    let dock_w = app
        .update_in(&mut vcx, |app, window, cx| app.document_dock_px(window, cx))
        .expect("docked width");
    let body_w = app.update_in(&mut vcx, |app, window, cx| app.document_body_px(window, cx));
    assert!(body_w > dock_w + 100.0);

    // Toggle Dock -> Fill.
    app.update_in(&mut vcx, |app, _, cx| app.toggle_document_fill(cx));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let seam = window.find("document-boundary-slide").bounds().size.width;
        assert!(
            (seam - px(dock_w)).abs() < px(1.0),
            "Dock -> Fill starts from docked width {dock_w}, got {seam:?}"
        );
    });
    assert!(
        resize_frames(&mut stream).len() <= 1,
        "Dock -> Fill sends at most one PTY resize"
    );
    app.read_with(&vcx, |app, _| {
        assert!(
            app.surface_coordinator
                .covers()
                .contains(&CoverSource::DocumentTransition),
            "surface cover active during Dock -> Fill"
        );
    });

    // Advance 80ms: seam grows strictly between dock_w and body_w.
    vcx.executor().advance_clock(Duration::from_millis(80));
    let mid_w = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("document-boundary-slide").bounds().size.width
    });
    assert!(
        mid_w > px(dock_w) && mid_w < px(body_w),
        "mid-flight Dock -> Fill seam {mid_w:?} must lie strictly between {dock_w} and {body_w}"
    );
    assert!(
        resize_frames(&mut stream).is_empty(),
        "intermediate Dock -> Fill frames emit zero PTY resizes"
    );

    // Reverse Fill -> Dock mid-flight.
    app.update_in(&mut vcx, |app, _, cx| app.toggle_document_fill(cx));
    let on_reverse_w = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("document-boundary-slide").bounds().size.width
    });
    assert!(
        (on_reverse_w - mid_w).abs() < px(1.0),
        "Fill -> Dock reversal continues smoothly from {mid_w:?}, got {on_reverse_w:?}"
    );
    assert!(
        resize_frames(&mut stream).len() <= 1,
        "Fill -> Dock reversal sends at most one PTY resize"
    );

    // Settle completely.
    vcx.executor().advance_clock(Duration::from_millis(300));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("document-boundary-slide").is_none());
        assert_eq!(window.simulate_next_frame(cx), 0);
    });
    app.read_with(&vcx, |app, _| {
        assert!(
            !app.surface_coordinator
                .covers()
                .contains(&CoverSource::DocumentTransition)
        );
    });
}

#[gpui_kit::test]
fn ratio_cycling_slides_across_stops_and_pointer_drag_is_zero_ms(cx: &mut TestAppContext) {
    let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1440.), px(900.)));
    settle(&mut vcx);
    set_motion(&mut vcx, MotionPreference::Allow);

    // Open code panel at 1/3 ratio and settle.
    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_code_panel(window, cx);
        app.set_document_ratio(DOCUMENT_RATIO_THIRD, cx);
    });
    vcx.update(|window, cx| window.render_frame(cx));
    vcx.executor().advance_clock(Duration::from_millis(300));
    settle(&mut vcx);
    resize_frames(&mut stream);

    let w_third = app
        .update_in(&mut vcx, |app, window, cx| app.document_dock_px(window, cx))
        .expect("1/3 width");

    // Cycle 1/3 -> 1/2 (220ms base on settle).
    app.update_in(&mut vcx, |app, _, cx| app.cycle_document_ratio(cx));
    assert_eq!(
        vcx.update(|_, cx| cx.global::<Config>().document_ratio),
        DOCUMENT_RATIO_HALF
    );
    let w_half = app
        .update_in(&mut vcx, |app, window, cx| app.document_dock_px(window, cx))
        .expect("1/2 width");
    assert!(w_half > w_third);

    vcx.update(|window, cx| {
        window.render_frame(cx);
        let seam = window.find("document-boundary-slide").bounds().size.width;
        assert!((seam - px(w_third)).abs() < px(1.0));
    });
    assert!(
        resize_frames(&mut stream).len() <= 1,
        "ratio cycle 1/3 -> 1/2 sends at most one PTY resize"
    );

    vcx.executor().advance_clock(Duration::from_millis(70));
    let mid_half = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("document-boundary-slide").bounds().size.width
    });
    assert!(
        mid_half > px(w_third) && mid_half < px(w_half),
        "ratio cycle seam {mid_half:?} must interpolate between {w_third} and {w_half}"
    );
    assert!(resize_frames(&mut stream).is_empty());

    // Settle 1/2, then cycle 1/2 -> 2/3.
    vcx.executor().advance_clock(Duration::from_millis(200));
    settle(&mut vcx);
    resize_frames(&mut stream);

    app.update_in(&mut vcx, |app, _, cx| app.cycle_document_ratio(cx));
    assert_eq!(
        vcx.update(|_, cx| cx.global::<Config>().document_ratio),
        DOCUMENT_RATIO_TWO_THIRDS
    );
    let w_two_thirds = app
        .update_in(&mut vcx, |app, window, cx| app.document_dock_px(window, cx))
        .expect("2/3 width");
    vcx.update(|window, cx| window.render_frame(cx));
    vcx.executor().advance_clock(Duration::from_millis(70));
    let mid_two_thirds = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("document-boundary-slide").bounds().size.width
    });
    assert!(
        mid_two_thirds > px(w_half) && mid_two_thirds < px(w_two_thirds),
        "ratio cycle seam {mid_two_thirds:?} must interpolate between {w_half} and {w_two_thirds}"
    );

    // Settle 2/3, then verify manual pointer drag updates at 0ms 1:1 with zero slide.
    vcx.executor().advance_clock(Duration::from_millis(200));
    settle(&mut vcx);

    let handle_bounds = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("document-resize").bounds()
    });
    let start = handle_bounds.center();
    let dragged = gpui_kit::point(start.x + px(80.), start.y);
    vcx.simulate_mouse_down(start, MouseButton::Left, gpui_kit::Modifiers::none());
    vcx.simulate_mouse_move(
        dragged,
        Some(MouseButton::Left),
        gpui_kit::Modifiers::none(),
    );
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("document-boundary-slide").is_none(),
            "manual pointer drag must stay 0ms 1:1 without launching a boundary slide"
        );
    });
    vcx.simulate_mouse_up(dragged, MouseButton::Left, gpui_kit::Modifiers::none());
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("document-boundary-slide").is_none());
        assert_eq!(window.simulate_next_frame(cx), 0);
    });
}

#[gpui_kit::test]
fn narrow_window_automatic_fill_fallback_does_not_animate(cx: &mut TestAppContext) {
    let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1440.), px(900.)));
    settle(&mut vcx);
    set_motion(&mut vcx, MotionPreference::Allow);

    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_code_panel(window, cx);
    });
    vcx.update(|window, cx| window.render_frame(cx));
    vcx.executor().advance_clock(Duration::from_millis(300));
    settle(&mut vcx);

    // Narrow below TERMINAL_MIN_W + DOCUMENT_MIN_W -> automatic Fill fallback must NOT animate.
    vcx.simulate_resize(size(px(560.), px(900.)));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("document-boundary-slide").is_none(),
            "narrow-window automatic Fill fallback must not animate"
        );
    });
    app.read_with(&vcx, |app, _| {
        assert!(app.document_boundary_slide().is_none());
        assert!(
            !app.surface_coordinator
                .covers()
                .contains(&CoverSource::DocumentTransition)
        );
    });
    assert_eq!(
        app.update_in(&mut vcx, |app, window, cx| app.document_dock_px(window, cx)),
        None
    );

    // Widening back re-docks immediately without animating.
    vcx.simulate_resize(size(px(1440.), px(900.)));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("document-boundary-slide").is_none(),
            "widening out of narrow fallback must not animate"
        );
    });
    app.read_with(&vcx, |app, _| {
        assert!(app.document_boundary_slide().is_none());
        assert!(
            !app.surface_coordinator
                .covers()
                .contains(&CoverSource::DocumentTransition)
        );
    });
    assert!(
        app.update_in(&mut vcx, |app, window, cx| app.document_dock_px(window, cx))
            .is_some()
    );
}

#[gpui_kit::test]
fn dock_fill_and_split_unified_switch_thumbs_glide_and_preserve_state_and_focus(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1440.), px(900.)));
    settle(&mut vcx);
    set_motion(&mut vcx, MotionPreference::Allow);

    // Open a real file in the code editor and make an unsaved edit.
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("thumb-test.txt");
    std::fs::write(&path, "hello").unwrap();
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_file_in_editor(&path, window, cx);
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let editor = loop {
        vcx.run_until_parked();
        if let Some(file) = app.read_with(&vcx, |app, cx| app.editor_active_local_file(cx)) {
            break file.into_input();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "fixture file must load"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    vcx.executor().advance_clock(Duration::from_millis(300));
    settle(&mut vcx);
    vcx.simulate_keystrokes("end");
    vcx.simulate_keystrokes("!");
    vcx.run_until_parked();
    assert_eq!(
        editor.read_with(&vcx, |e, _| e.value().to_string()),
        "hello!"
    );

    let dock_thumb_x = vcx.update(|window, cx| {
        window.render_frame(cx);
        let track = window.find("document-layout-switch").bounds();
        let thumb = window.find("document-layout-switch-thumb").bounds();
        thumb.origin.x - track.origin.x
    });

    // Switch Dock -> Fill: thumb glides smoothly over 140ms ease_out_quint.
    app.update_in(&mut vcx, |app, _, cx| {
        app.set_document_layout(DocumentLayout::Fill, cx);
    });
    vcx.update(|window, cx| window.render_frame(cx));
    vcx.executor().advance_clock(Duration::from_millis(45));
    let mid_thumb_x = vcx.update(|window, cx| {
        window.render_frame(cx);
        let track = window.find("document-layout-switch").bounds();
        let thumb = window.find("document-layout-switch-thumb").bounds();
        thumb.origin.x - track.origin.x
    });
    vcx.executor().advance_clock(Duration::from_millis(260));
    settle(&mut vcx);
    let fill_thumb_x = vcx.update(|window, cx| {
        window.render_frame(cx);
        let track = window.find("document-layout-switch").bounds();
        let thumb = window.find("document-layout-switch-thumb").bounds();
        thumb.origin.x - track.origin.x
    });
    assert!(
        mid_thumb_x > dock_thumb_x && mid_thumb_x < fill_thumb_x,
        "Dock/Fill thumb must glide between {dock_thumb_x:?} and {fill_thumb_x:?}, got {mid_thumb_x:?}"
    );
    assert_eq!(
        editor.read_with(&vcx, |e, _| e.value().to_string()),
        "hello!",
        "unsaved buffer content is preserved across Dock/Fill thumb glide"
    );
    assert!(
        app.update_in(&mut vcx, |_, window, cx| {
            editor.read(cx).focus_handle(cx).is_focused(window)
        }),
        "editor focus is preserved across Dock/Fill thumb glide"
    );

    // Mount diff overlay and verify Split -> Unified thumb glides over 140ms.
    app.update_in(&mut vcx, |app, _, cx| {
        app.update_config(cx, |cfg| cfg.diff_view = DiffViewMode::Split);
        app.mount_test_diff_overlay(cx);
    });
    vcx.executor().advance_clock(Duration::from_millis(300));
    settle(&mut vcx);

    let split_thumb_x = vcx.update(|window, cx| {
        window.render_frame(cx);
        let track = window.find("diff-overlay-view").bounds();
        let thumb = window.find("diff-overlay-view-thumb").bounds();
        thumb.origin.x - track.origin.x
    });

    app.update_in(&mut vcx, |app, _, cx| {
        app.update_config(cx, |cfg| cfg.diff_view = DiffViewMode::Unified);
    });
    vcx.update(|window, cx| window.render_frame(cx));
    vcx.executor().advance_clock(Duration::from_millis(45));
    let mid_diff_thumb_x = vcx.update(|window, cx| {
        window.render_frame(cx);
        let track = window.find("diff-overlay-view").bounds();
        let thumb = window.find("diff-overlay-view-thumb").bounds();
        thumb.origin.x - track.origin.x
    });
    vcx.executor().advance_clock(Duration::from_millis(200));
    settle(&mut vcx);
    let unified_thumb_x = vcx.update(|window, cx| {
        window.render_frame(cx);
        let track = window.find("diff-overlay-view").bounds();
        let thumb = window.find("diff-overlay-view-thumb").bounds();
        thumb.origin.x - track.origin.x
    });
    assert!(
        mid_diff_thumb_x > split_thumb_x && mid_diff_thumb_x < unified_thumb_x,
        "Split/Unified thumb must glide between {split_thumb_x:?} and {unified_thumb_x:?}, got {mid_diff_thumb_x:?}"
    );
}

#[gpui_kit::test]
fn document_stack_depth_lifts_incoming_cover_and_recedes_outgoing_top(cx: &mut TestAppContext) {
    let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1440.), px(900.)));
    settle(&mut vcx);
    set_motion(&mut vcx, MotionPreference::Allow);

    // Open a real file in Code and make an unsaved edit.
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("stack-test.txt");
    std::fs::write(&path, "base").unwrap();
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_file_in_editor(&path, window, cx);
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let editor = loop {
        vcx.run_until_parked();
        if let Some(file) = app.read_with(&vcx, |app, cx| app.editor_active_local_file(cx)) {
            break file.into_input();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "fixture file must load"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    vcx.executor().advance_clock(Duration::from_millis(300));
    settle(&mut vcx);
    vcx.simulate_keystrokes("end");
    vcx.simulate_keystrokes("?");
    vcx.run_until_parked();
    assert_eq!(
        editor.read_with(&vcx, |e, _| e.value().to_string()),
        "base?"
    );

    // Stack Diff above open Code: mounts document-stack-cover with upward lift (0.375rem) over 160ms.
    app.update_in(&mut vcx, |app, _, cx| app.mount_test_diff_overlay(cx));
    assert_eq!(
        app.read_with(&vcx, |app, _| app.document_front()),
        Some(OverlayTop::Diff)
    );
    let cover_start_y = vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("document-boundary-slide").is_none(),
            "stacking over an already open document does not re-slide the outer boundary"
        );
        window.find("document-stack-cover").bounds().origin.y
    });
    vcx.executor().advance_clock(Duration::from_millis(60));
    let cover_mid_y = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("document-stack-cover").bounds().origin.y
    });
    assert!(
        cover_mid_y < cover_start_y,
        "incoming stacked Diff must lift upward ({cover_mid_y:?} < {cover_start_y:?})"
    );

    // Settle stack cover at 160ms.
    vcx.executor().advance_clock(Duration::from_millis(160));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("document-stack-cover").is_none());
        assert_eq!(window.simulate_next_frame(cx), 0);
    });

    // Close Diff to reveal underlying Code: mounts document-stack-recede over preserved Code.
    app.update_in(&mut vcx, |app, window, cx| {
        app.close_diff_overlay(window, cx);
    });
    assert_eq!(
        app.read_with(&vcx, |app, _| app.document_front()),
        Some(OverlayTop::Code)
    );
    let recede_start_x = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("document-stack-recede").bounds().origin.x
    });
    vcx.executor().advance_clock(Duration::from_millis(60));
    let recede_mid_x = vcx.update(|window, cx| {
        window.render_frame(cx);
        window.find("document-stack-recede").bounds().origin.x
    });
    assert!(
        recede_mid_x > recede_start_x,
        "closing top Diff must recede horizontally ({recede_mid_x:?} > {recede_start_x:?})"
    );
    assert_eq!(
        editor.read_with(&vcx, |e, _| e.value().to_string()),
        "base?",
        "underlying Code document state is untouched during recede"
    );

    // Settle recede at 160ms: veil unmounts, 0 idle frames, underlying Code intact.
    vcx.executor().advance_clock(Duration::from_millis(160));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("document-stack-recede").is_none());
        assert_eq!(window.simulate_next_frame(cx), 0);
    });
    assert_eq!(
        editor.read_with(&vcx, |e, _| e.value().to_string()),
        "base?"
    );
}

#[gpui_kit::test]
fn document_motion_scales_with_speed_tiers_and_settles_in_zero_frames_under_off(
    cx: &mut TestAppContext,
) {
    let measure_open_at_60ms = |preference: MotionPreference, cx: &mut TestAppContext| -> f32 {
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.simulate_resize(size(px(1440.), px(900.)));
        settle(&mut vcx);
        set_motion(&mut vcx, preference);
        app.update_in(&mut vcx, |app, window, cx| {
            app.toggle_code_panel(window, cx);
        });
        vcx.update(|window, cx| window.render_frame(cx));
        vcx.executor().advance_clock(Duration::from_millis(60));
        vcx.update(|window, cx| {
            window.render_frame(cx);
            window
                .find("document-boundary-slide")
                .bounds()
                .size
                .width
                .as_f32()
        })
    };

    let snappy_w = measure_open_at_60ms(MotionPreference::Snappy, cx);
    let fast_w = measure_open_at_60ms(MotionPreference::Fast, cx);
    let normal_w = measure_open_at_60ms(MotionPreference::Allow, cx);
    assert!(
        snappy_w > fast_w && fast_w > normal_w,
        "at 60ms, Snappy ({snappy_w}) > Fast ({fast_w}) > Normal ({normal_w})"
    );

    // Off (Reduce): 0-frame settlement, no boundary clip, no cover, no stack animation.
    let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1440.), px(900.)));
    settle(&mut vcx);
    set_motion(&mut vcx, MotionPreference::Reduce);

    app.update_in(&mut vcx, |app, window, cx| {
        app.toggle_code_panel(window, cx);
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("document-boundary-slide").is_none());
        assert_eq!(window.simulate_next_frame(cx), 0);
    });
    app.read_with(&vcx, |app, _| {
        assert!(
            !app.surface_coordinator
                .covers()
                .contains(&CoverSource::DocumentTransition)
        );
    });

    app.update_in(&mut vcx, |app, _, cx| app.toggle_document_fill(cx));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("document-boundary-slide").is_none());
        assert_eq!(window.simulate_next_frame(cx), 0);
    });

    app.update_in(&mut vcx, |app, _, cx| app.mount_test_diff_overlay(cx));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("document-stack-cover").is_none());
        assert_eq!(window.simulate_next_frame(cx), 0);
    });

    app.update_in(&mut vcx, |app, window, cx| {
        app.close_diff_overlay(window, cx);
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("document-stack-recede").is_none());
        assert_eq!(window.simulate_next_frame(cx), 0);
    });
}
