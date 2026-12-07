//! Whole-window GPUI consumer tests for cross-pane focus history (#560).

use crate::ui::pane::{Pane, PaneSlot};
use crate::ui::tab::Tab;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Axis, Entity, Focusable as _, TestAppContext, VisualContext as _, VisualTestContext, px, size,
};
use crate::legacy_terminal::view::{TerminalView, quiet_test_pane};
use lyrel_ui_base::actions::{EditorNavigateBack, NavigateFocusBack, NavigateFocusForward};

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
        });
    }
    cx.run_until_parked();
}

fn focus_pane(
    app: &Entity<crate::ui::app::LyrelApp>,
    pane: &Entity<TerminalView>,
    vcx: &mut VisualTestContext,
) {
    app.update_in(vcx, |app, window, cx| {
        app.focus_leaf(&PaneSlot::Ready(pane.clone()), window, cx);
    });
    settle(vcx);
}

fn is_pane_focused(pane: &Entity<TerminalView>, vcx: &mut VisualTestContext) -> bool {
    vcx.update(|window, cx| pane.read(cx).focus_handle(cx).is_focused(window))
}

#[gpui_kit::test]
fn navigate_back_and_forward_steps_across_panes_and_tabs(cx: &mut TestAppContext) {
    let (app, mut vcx, _initial_stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1000.), px(720.)));

    let (pane_a, pane_b, pane_c, _streams) = app.update_in(&mut vcx, |app, window, cx| {
        let pane_a = app.tabs[0]
            .pane
            .terminals()
            .into_iter()
            .next()
            .expect("initial pane");
        let (pane_b, stream_b) = quiet_test_pane(2, window, cx);
        let (pane_c, stream_c) = quiet_test_pane(3, window, cx);
        crate::ui::app::LyrelApp::watch_terminal(&pane_b, window, cx);
        crate::ui::app::LyrelApp::watch_terminal(&pane_c, window, cx);

        app.tabs[0] = Tab::new(Pane::split_node(
            Axis::Horizontal,
            0.5,
            Pane::leaf(PaneSlot::Ready(pane_a.clone())),
            Pane::leaf(PaneSlot::Ready(pane_b.clone())),
        ));
        app.tabs
            .push(Tab::new(Pane::leaf(PaneSlot::Ready(pane_c.clone()))));
        app.tabs.select(0);
        cx.notify();
        (pane_a, pane_b, pane_c, (stream_b, stream_c))
    });
    settle(&mut vcx);

    // Visit A (tab 0) -> B (tab 0) -> C (tab 1).
    focus_pane(&app, &pane_a, &mut vcx);
    assert!(is_pane_focused(&pane_a, &mut vcx));

    focus_pane(&app, &pane_b, &mut vcx);
    assert!(is_pane_focused(&pane_b, &mut vcx));

    app.update_in(&mut vcx, |app, window, cx| {
        app.activate(1, window, cx);
    });
    settle(&mut vcx);
    assert!(is_pane_focused(&pane_c, &mut vcx));

    // Step Back: C -> B (switches back to tab 0, focuses B).
    vcx.dispatch_action(NavigateFocusBack);
    settle(&mut vcx);
    assert_eq!(app.read_with(&vcx, |app, _| app.tabs.active_index()), 0);
    assert!(
        is_pane_focused(&pane_b, &mut vcx),
        "first Navigate Back should return from C (tab 1) to B (tab 0)"
    );

    // Step Back again: B -> A (same tab 0, focuses A).
    vcx.dispatch_action(NavigateFocusBack);
    settle(&mut vcx);
    assert!(
        is_pane_focused(&pane_a, &mut vcx),
        "second Navigate Back should return from B to A"
    );

    // At the start of history, another Back is a no-op.
    vcx.dispatch_action(NavigateFocusBack);
    settle(&mut vcx);
    assert!(is_pane_focused(&pane_a, &mut vcx));

    // Step Forward: A -> B.
    vcx.dispatch_action(NavigateFocusForward);
    settle(&mut vcx);
    assert!(
        is_pane_focused(&pane_b, &mut vcx),
        "first Navigate Forward should move from A to B"
    );

    // Step Forward again: B -> C (switches back to tab 1, focuses C).
    vcx.dispatch_action(NavigateFocusForward);
    settle(&mut vcx);
    assert_eq!(app.read_with(&vcx, |app, _| app.tabs.active_index()), 1);
    assert!(
        is_pane_focused(&pane_c, &mut vcx),
        "second Navigate Forward should move from B to C (tab 1)"
    );

    // At the tip of history, another Forward is a no-op.
    vcx.dispatch_action(NavigateFocusForward);
    settle(&mut vcx);
    assert!(is_pane_focused(&pane_c, &mut vcx));
}

#[gpui_kit::test]
fn navigate_back_and_forward_skips_vanished_panes_and_tabs(cx: &mut TestAppContext) {
    let (app, mut vcx, _initial_stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1000.), px(720.)));

    let (pane_a, pane_b, pane_c, pane_d, _streams) = app.update_in(&mut vcx, |app, window, cx| {
        let pane_a = app.tabs[0]
            .pane
            .terminals()
            .into_iter()
            .next()
            .expect("initial pane");
        let (pane_b, stream_b) = quiet_test_pane(2, window, cx);
        let (pane_c, stream_c) = quiet_test_pane(3, window, cx);
        let (pane_d, stream_d) = quiet_test_pane(4, window, cx);
        crate::ui::app::LyrelApp::watch_terminal(&pane_b, window, cx);
        crate::ui::app::LyrelApp::watch_terminal(&pane_c, window, cx);
        crate::ui::app::LyrelApp::watch_terminal(&pane_d, window, cx);

        app.tabs[0] = Tab::new(Pane::split_node(
            Axis::Horizontal,
            0.5,
            Pane::leaf(PaneSlot::Ready(pane_a.clone())),
            Pane::leaf(PaneSlot::Ready(pane_b.clone())),
        ));
        app.tabs
            .push(Tab::new(Pane::leaf(PaneSlot::Ready(pane_c.clone()))));
        app.tabs
            .push(Tab::new(Pane::leaf(PaneSlot::Ready(pane_d.clone()))));
        app.tabs.select(0);
        cx.notify();
        (
            pane_a,
            pane_b,
            pane_c,
            pane_d,
            (stream_b, stream_c, stream_d),
        )
    });
    settle(&mut vcx);

    // Visit A (tab 0) -> B (tab 0) -> C (tab 1) -> D (tab 2).
    focus_pane(&app, &pane_a, &mut vcx);
    focus_pane(&app, &pane_b, &mut vcx);
    app.update_in(&mut vcx, |app, window, cx| app.activate(1, window, cx));
    settle(&mut vcx);
    assert!(is_pane_focused(&pane_c, &mut vcx));
    app.update_in(&mut vcx, |app, window, cx| app.activate(2, window, cx));
    settle(&mut vcx);
    assert!(is_pane_focused(&pane_d, &mut vcx));

    // Vanish both C (remove tab 1) and B (collapse leaf B in tab 0).
    app.update_in(&mut vcx, |app, _window, cx| {
        app.tabs[0].pane.close_leaf(pane_b.entity_id());
        app.tabs.remove(1);
        cx.notify();
    });
    settle(&mut vcx);

    // Navigate Back from D must skip vanished C and vanished B, landing on A.
    vcx.dispatch_action(NavigateFocusBack);
    settle(&mut vcx);
    assert_eq!(app.read_with(&vcx, |app, _| app.tabs.active_index()), 0);
    assert!(
        is_pane_focused(&pane_a, &mut vcx),
        "Navigate Back should skip vanished tab C and vanished pane B and land on A"
    );

    // Navigate Forward from A must skip the pruned targets and land on D.
    vcx.dispatch_action(NavigateFocusForward);
    settle(&mut vcx);
    assert_eq!(app.read_with(&vcx, |app, _| app.tabs.active_index()), 1);
    assert!(
        is_pane_focused(&pane_d, &mut vcx),
        "Navigate Forward should return directly to D"
    );
}

#[gpui_kit::test]
fn navigate_back_and_forward_steps_across_workspaces_without_takeover(cx: &mut TestAppContext) {
    let (app1, mut vcx1, _stream1) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx1.simulate_resize(size(px(1000.), px(720.)));

    let ws1 = app1.read_with(&vcx1, |app, _| app.workspace);
    let handle1 = vcx1.window_handle();
    cx.update(|cx| {
        crate::ui::windows::WindowRegistry::register(cx, ws1, handle1, app1.downgrade());
    });

    // Open a second workspace window and register it in WindowRegistry.
    let (app2, mut vcx2) = crate::ui::app::test_window::open_window_on(cx, None);
    vcx2.simulate_resize(size(px(1000.), px(720.)));
    let ws2 = app2.read_with(&vcx2, |app, _| app.workspace);
    assert_ne!(ws1, ws2);
    let handle2 = vcx2.window_handle();
    let (pane2, _stream2) = app2.update_in(&mut vcx2, |app, window, cx| {
        let (view, stream) = quiet_test_pane(20, window, cx);
        crate::ui::app::LyrelApp::watch_terminal(&view, window, cx);
        app.tabs
            .push(Tab::new(Pane::leaf(PaneSlot::Ready(view.clone()))));
        app.tabs.select(0);
        cx.notify();
        (view, stream)
    });
    cx.update(|cx| {
        crate::ui::windows::WindowRegistry::register(cx, ws2, handle2, app2.downgrade());
    });
    settle(&mut vcx1);
    settle(&mut vcx2);

    let pane1 = app1.read_with(&vcx1, |app, _| {
        app.tabs[0]
            .pane
            .terminals()
            .into_iter()
            .next()
            .expect("pane1")
    });

    // Mark workspace 2 as preempted (driven by another client) to verify
    // focus history navigation never triggers remote control takeover.
    cx.update(|cx| {
        lyrel_ui_base::session::WorkspaceStore::install_for_test(cx, Default::default());
        lyrel_ui_base::session::WorkspaceStore::claim(cx, Some(ws1));
        lyrel_ui_base::session::WorkspaceStore::claim(cx, Some(ws2));
        crate::ui::local_link::LocalLink::on_preempted(
            cx,
            &ws2.to_string(),
            "remote-laptop".into(),
        );
        assert!(
            crate::ui::remote_workspace::workspace_is_preempted(cx, ws2),
            "precondition: ws2 is preempted before focus navigation"
        );
    });

    // Focus pane1 in ws1, then pane2 in ws2.
    focus_pane(&app1, &pane1, &mut vcx1);
    assert!(is_pane_focused(&pane1, &mut vcx1));

    focus_pane(&app2, &pane2, &mut vcx2);
    assert!(is_pane_focused(&pane2, &mut vcx2));

    // Navigate Back from ws2 -> jumps to pane1 in ws1.
    vcx2.dispatch_action(NavigateFocusBack);
    settle(&mut vcx1);
    settle(&mut vcx2);
    assert!(
        is_pane_focused(&pane1, &mut vcx1),
        "Navigate Back across workspaces should focus pane1 in ws1"
    );

    // Navigate Forward from ws1 -> jumps back to pane2 in ws2 without taking over ws2.
    vcx1.dispatch_action(NavigateFocusForward);
    settle(&mut vcx1);
    settle(&mut vcx2);
    assert!(
        is_pane_focused(&pane2, &mut vcx2),
        "Navigate Forward across workspaces should focus pane2 in ws2"
    );
    cx.update(|cx| {
        assert!(
            crate::ui::remote_workspace::workspace_is_preempted(cx, ws2),
            "focus history navigation must never implicitly take over a preempted workspace"
        );
    });
}

#[gpui_kit::test]
fn focus_history_is_independent_of_editor_navigation_history(cx: &mut TestAppContext) {
    let (app, mut vcx, _initial_stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1000.), px(720.)));

    let (pane_a, pane_b, _stream_b) = app.update_in(&mut vcx, |app, window, cx| {
        let pane_a = app.tabs[0]
            .pane
            .terminals()
            .into_iter()
            .next()
            .expect("initial pane");
        let (pane_b, stream_b) = quiet_test_pane(2, window, cx);
        crate::ui::app::LyrelApp::watch_terminal(&pane_b, window, cx);
        app.tabs[0] = Tab::new(Pane::split_node(
            Axis::Horizontal,
            0.5,
            Pane::leaf(PaneSlot::Ready(pane_a.clone())),
            Pane::leaf(PaneSlot::Ready(pane_b.clone())),
        ));
        app.tabs.select(0);
        cx.notify();
        (pane_a, pane_b, stream_b)
    });
    settle(&mut vcx);

    // Build pane focus history: A -> B.
    focus_pane(&app, &pane_a, &mut vcx);
    focus_pane(&app, &pane_b, &mut vcx);
    assert!(is_pane_focused(&pane_b, &mut vcx));

    // Dispatching EditorNavigateBack must not move cross-pane focus history.
    vcx.dispatch_action(EditorNavigateBack);
    settle(&mut vcx);
    assert!(
        is_pane_focused(&pane_b, &mut vcx),
        "EditorNavigateBack must not alter cross-pane focus"
    );

    // Cross-pane NavigateFocusBack still steps from B to A cleanly.
    vcx.dispatch_action(NavigateFocusBack);
    settle(&mut vcx);
    assert!(
        is_pane_focused(&pane_a, &mut vcx),
        "NavigateFocusBack must remain intact after EditorNavigateBack"
    );
}

#[gpui_kit::test]
fn landing_pending_pane_preserves_focus_history_entry(cx: &mut TestAppContext) {
    use crate::ui::pending_pane::{PendingPane, PendingSpawn};
    use gpui_kit::AppContext as _;

    let (app, mut vcx, _initial_stream) = crate::ui::app::test_window::harness_with_pane(cx);
    vcx.simulate_resize(size(px(1000.), px(720.)));

    let (pending, pane_b, _stream_b) = app.update_in(&mut vcx, |app, window, cx| {
        let pending = cx.new(|cx| {
            PendingPane::new(
                "connecting",
                PendingSpawn {
                    workspace: None,
                    working_directory: None,
                    restore_pane: None,
                    shell: None,
                    agent: None,
                    agent_session_id: None,
                    agent_launch_argv: None,
                    agent_session_scope: None,
                    agent_title: None,
                    run_on_land: None,
                    owner: None,
                    font_size: 14.,
                },
                cx,
            )
        });
        crate::ui::app::LyrelApp::watch_pane_focus(
            &pending.read(cx).focus_handle(cx),
            pending.entity_id(),
            window,
            cx,
        );
        let (pane_b, stream_b) = quiet_test_pane(2, window, cx);
        crate::ui::app::LyrelApp::watch_terminal(&pane_b, window, cx);

        app.tabs[0] = Tab::new(Pane::split_node(
            Axis::Horizontal,
            0.5,
            Pane::leaf(PaneSlot::Connecting(pending.clone())),
            Pane::leaf(PaneSlot::Ready(pane_b.clone())),
        ));
        app.tabs.select(0);
        cx.notify();
        (pending, pane_b, stream_b)
    });
    settle(&mut vcx);

    // Focus the connecting pane first, then move focus to pane_b.
    app.update_in(&mut vcx, |app, window, cx| {
        app.focus_leaf(&PaneSlot::Connecting(pending.clone()), window, cx);
    });
    settle(&mut vcx);
    assert!(
        vcx.update(|window, cx| pending.read(cx).focus_handle(cx).is_focused(window)),
        "precondition: pending pane should hold focus before moving to pane_b"
    );
    focus_pane(&app, &pane_b, &mut vcx);
    assert!(is_pane_focused(&pane_b, &mut vcx));

    // Pending pane lands into a live TerminalView and replaces its slot while
    // focus remains in pane_b.
    let (landed, _landed_stream) = app.update_in(&mut vcx, |app, window, cx| {
        let (view, stream) = quiet_test_pane(3, window, cx);
        crate::ui::app::LyrelApp::watch_terminal(&view, window, cx);
        app.replace_pane_slot(pending.entity_id(), PaneSlot::Ready(view.clone()), cx);
        // `quiet_test_pane` focuses the new view; keep focus in pane_b as when
        // a background pending pane lands while the user is working elsewhere.
        app.focus_leaf(&PaneSlot::Ready(pane_b.clone()), window, cx);
        cx.notify();
        (view, stream)
    });
    settle(&mut vcx);

    // Navigate Back from pane_b should land on the newly landed TerminalView.
    vcx.dispatch_action(NavigateFocusBack);
    settle(&mut vcx);
    assert!(
        is_pane_focused(&landed, &mut vcx),
        "Navigate Back should follow a pending pane after it lands into a TerminalView"
    );
}
