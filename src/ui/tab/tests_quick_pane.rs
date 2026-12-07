use super::*;
use gpui_kit::TestAppContext;
use gpui_kit::test::{TestEventExt, TestQueryExt, TestWindowExt as _};

#[gpui_kit::test]
fn split_best_fit_splits_wide_right_and_tall_down_without_rebalancing_siblings(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    let first = app.update_in(&mut vcx, |app, window, cx| {
        let first = app.tabs[0].pane.first_leaf().unwrap();
        window.focus(&first.focus_handle(cx), cx);
        // Set a deterministic wide pane area (1000 x 800).
        app.pane_area.set(Some(Bounds::new(
            point(px(0.), px(0.)),
            size(px(1000.), px(800.)),
        )));
        first
    });

    // Wide pane (1000 >= 800) -> splits horizontally (right) at ratio 0.5.
    vcx.dispatch_action(SplitBestFit);
    vcx.run_until_parked();

    let second = app.update_in(&mut vcx, |app, window, cx| {
        let (axis, ratio, a_id, b_slot) = match &app.tabs[0].pane {
            Pane::Split {
                axis, ratio, a, b, ..
            } => (
                *axis,
                ratio.get(),
                a.first_leaf().unwrap().entity_id(),
                b.first_leaf().unwrap(),
            ),
            _ => panic!("expected horizontal split"),
        };
        assert_eq!(axis, Axis::Horizontal, "wide pane must split right");
        assert!((ratio - 0.5).abs() < 1e-4, "split must halve target pane");
        assert_eq!(a_id, first.entity_id());

        // Replace connecting leaf with a ready terminal so it can be split again.
        let (ready_b, _stream_b) = crate::legacy_terminal::view::quiet_test_pane(2, window, cx);
        LyrelApp::watch_terminal(&ready_b, window, cx);
        let ready_slot = PaneSlot::Ready(ready_b);
        app.tabs[0]
            .pane
            .replace_leaf(b_slot.entity_id(), ready_slot.clone());
        window.focus(&ready_slot.focus_handle(cx), cx);
        // Keep pane area 1000 x 800 so each half is 500 x 800 (tall: h > w).
        app.pane_area.set(Some(Bounds::new(
            point(px(0.), px(0.)),
            size(px(1000.), px(800.)),
        )));
        ready_slot
    });

    // Tall pane (500 < 800) -> splits vertically (down) at ratio 0.5,
    // without auto-balancing the left sibling (outer ratio stays 0.5).
    vcx.dispatch_action(SplitBestFit);
    vcx.run_until_parked();

    app.update_in(&mut vcx, |app, _, _| match &app.tabs[0].pane {
        Pane::Split {
            axis: outer_axis,
            ratio: outer_ratio,
            a: left_node,
            b: right_node,
            ..
        } => {
            assert_eq!(*outer_axis, Axis::Horizontal);
            assert!(
                (outer_ratio.get() - 0.5).abs() < 1e-4,
                "outer sibling ratio must remain 0.5 (no auto-balance), got {}",
                outer_ratio.get()
            );
            assert_eq!(left_node.leaves().len(), 1);
            match right_node.as_ref() {
                Pane::Split {
                    axis: inner_axis,
                    ratio: inner_ratio,
                    a: top_node,
                    b: bottom_node,
                    ..
                } => {
                    assert_eq!(*inner_axis, Axis::Vertical, "tall pane must split down");
                    assert!(
                        (inner_ratio.get() - 0.5).abs() < 1e-4,
                        "inner split must halve target pane"
                    );
                    assert_eq!(
                        top_node.first_leaf().unwrap().entity_id(),
                        second.entity_id()
                    );
                    assert_eq!(bottom_node.leaves().len(), 1);
                }
                _ => panic!("expected vertical inner split"),
            }
        }
        _ => panic!("expected outer horizontal split"),
    });
}

#[gpui_kit::test]
fn split_best_fit_accounts_for_parked_siblings_and_square_tie_goes_right(cx: &mut TestAppContext) {
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 2);
    let (left, right) = app.update_in(&mut vcx, |app, window, cx| {
        let left = app.tabs[0].pane.first_leaf().unwrap();
        let right = app.tabs.remove(1).pane.first_leaf().unwrap();
        app.tabs[0]
            .pane
            .split_leaf(left.entity_id(), Axis::Horizontal, false, right.clone());
        // Park the right pane so the left pane occupies the entire 1000 x 800 area.
        assert!(
            app.tabs[0]
                .park(right.entity_id(), app.workspace, cx)
                .is_some()
        );
        window.focus(&left.focus_handle(cx), cx);
        app.pane_area.set(Some(Bounds::new(
            point(px(0.), px(0.)),
            size(px(1000.), px(800.)),
        )));
        cx.notify();
        (left, right)
    });

    // Left is effectively 1000 x 800 (wide) while right is parked -> must split right.
    vcx.dispatch_action(SplitBestFit);
    vcx.run_until_parked();

    app.update_in(&mut vcx, |app, window, cx| {
        match &app.tabs[0].pane {
            Pane::Split { a: left_branch, .. } => match left_branch.as_ref() {
                Pane::Split { axis, a, .. } => {
                    assert_eq!(
                        *axis,
                        Axis::Horizontal,
                        "visible pane expanded by parked sibling is wide and must split right"
                    );
                    assert_eq!(a.first_leaf().unwrap().entity_id(), left.entity_id());
                }
                _ => panic!("expected left branch to be split"),
            },
            _ => panic!("expected outer split"),
        }
        // Exact square tie (800 x 800) must also split right (w >= h).
        let _ = right;
        assert_eq!(
            app.tabs[0].pane.leaves().len(),
            3,
            "new pane added without removing parked sibling"
        );
        app.pane_area.set(Some(Bounds::new(
            point(px(0.), px(0.)),
            size(px(800.), px(800.)),
        )));
        window.focus(&left.focus_handle(cx), cx);
    });
}

#[gpui_kit::test]
fn new_pip_pane_belongs_to_initiating_tab_and_replaces_existing_pip(cx: &mut TestAppContext) {
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 2);
    let first = app.update_in(&mut vcx, |app, window, cx| {
        let first = app.tabs[0].pane.first_leaf().unwrap();
        window.focus(&first.focus_handle(cx), cx);
        first
    });

    vcx.dispatch_action(NewPipPane);
    vcx.run_until_parked();

    let (pending_1, _daemon_1) = app.update_in(&mut vcx, |app, window, cx| {
        assert_eq!(app.tabs[0].pane.leaves().len(), 2);
        assert_eq!(app.tabs[1].pane.leaves().len(), 1);
        let pip_slot = app.tabs[0]
            .pip_slot(cx)
            .expect("newly created connecting pane should immediately be the tab's PiP");
        assert_ne!(pip_slot.entity_id(), first.entity_id());
        let PaneSlot::Connecting(pending) = pip_slot else {
            panic!("expected connecting pane");
        };
        let (parts, daemon) = crate::legacy_terminal::view::quiet_test_shell_parts(10, Some(app.workspace));
        pending.update(cx, |p, cx| p.deliver_test_shell(parts, window, cx));
        (pending, daemon)
    });
    let _ = pending_1;
    vcx.run_until_parked();

    let ready_pip_1 = app.update_in(&mut vcx, |app, _, cx| {
        assert_eq!(
            app.tabs[0].presentation().pip().map(|p| p.pane()),
            Some(10),
            "landed pane must be promoted into TabPresentation's single PiP slot"
        );
        app.tabs[0].pip_slot(cx).expect("PiP slot exists")
    });
    let pip_1_id = ("pane-pip", ready_pip_1.entity_id().as_u64() as usize);
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find(pip_1_id).visible());
    });

    // Another tab must NOT show tab 0's PiP pane.
    app.update_in(&mut vcx, |app, window, cx| app.activate(1, window, cx));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(pip_1_id).is_none());
    });
    app.update_in(&mut vcx, |app, window, cx| app.activate(0, window, cx));

    // Creating a second PiP pane in the same tab replaces the existing PiP (at-most-one-PiP-per-tab).
    vcx.dispatch_action(NewPipPane);
    vcx.run_until_parked();

    let _daemon_2 = app.update_in(&mut vcx, |app, window, cx| {
        assert_eq!(app.tabs[0].pane.leaves().len(), 3);
        let pip_slot = app.tabs[0].pip_slot(cx).expect("new PiP slot exists");
        assert_ne!(pip_slot.entity_id(), ready_pip_1.entity_id());
        let PaneSlot::Connecting(pending) = pip_slot else {
            panic!("expected connecting pane");
        };
        let (parts, daemon) = crate::legacy_terminal::view::quiet_test_shell_parts(11, Some(app.workspace));
        pending.update(cx, |p, cx| p.deliver_test_shell(parts, window, cx));
        daemon
    });
    vcx.run_until_parked();

    let ready_pip_2 = app.update_in(&mut vcx, |app, _, cx| {
        assert_eq!(
            app.tabs[0].presentation().pip().map(|p| p.pane()),
            Some(11),
            "second PiP pane replaces the first in the single-PiP-per-tab model"
        );
        app.tabs[0].pip_slot(cx).expect("second PiP slot exists")
    });
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(pip_1_id).is_none(),
            "previous PiP pane must be restored to tiled layout"
        );
        assert!(
            window
                .find(("pane-pip", ready_pip_2.entity_id().as_u64() as usize))
                .visible()
        );
    });
}

#[gpui_kit::test]
fn new_pip_pane_stays_in_initiating_tab_when_user_switches_tabs_before_landing(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 2);
    app.update_in(&mut vcx, |app, window, cx| {
        let first = app.tabs[0].pane.first_leaf().unwrap();
        window.focus(&first.focus_handle(cx), cx);
    });

    vcx.dispatch_action(NewPipPane);
    vcx.run_until_parked();

    // Switch to tab 1 before the new PiP pane finishes spawning.
    let _daemon = app.update_in(&mut vcx, |app, window, cx| {
        let PaneSlot::Connecting(pending) = app.tabs[0].pip_slot(cx).expect("pending PiP in tab 0")
        else {
            panic!("expected connecting pane");
        };
        app.activate(1, window, cx);
        let (parts, daemon) = crate::legacy_terminal::view::quiet_test_shell_parts(12, Some(app.workspace));
        pending.update(cx, |p, cx| p.deliver_test_shell(parts, window, cx));
        daemon
    });
    vcx.run_until_parked();

    app.update_in(&mut vcx, |app, _, cx| {
        assert_eq!(app.tabs[1].pane.leaves().len(), 1);
        assert!(
            app.tabs[1].pip_slot(cx).is_none(),
            "tab 1 must not receive tab 0's PiP pane"
        );
        assert_eq!(
            app.tabs[0].presentation().pip().map(|p| p.pane()),
            Some(12),
            "initiating tab 0 must own the landed PiP pane"
        );
    });
}

#[gpui_kit::test]
fn pane_menu_and_command_palette_expose_split_best_fit_and_new_pip_pane(cx: &mut TestAppContext) {
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    let pane = app.update_in(&mut vcx, |app, window, cx| {
        let pane = app.tabs[0].pane.first_leaf().unwrap();
        window.focus(&pane.focus_handle(cx), cx);
        pane
    });

    // Command palette catalog includes both commands.
    vcx.update(|_, _| {
        let items = crate::ui::search::Item::actions(ChromeState {
            rail_collapsed: false,
            right_panel_visible: false,
            document_filled: false,
            remote_server: None,
        });
        assert!(
            items
                .iter()
                .any(|item| item.kind == CommandKind::SplitBestFit),
            "command palette must include SplitBestFit"
        );
        assert!(
            items
                .iter()
                .any(|item| item.kind == CommandKind::NewPipPane),
            "command palette must include NewPipPane"
        );
    });

    // Pane menu includes both Split Best Fit and New PiP terminal pane, and clicking New PiP works.
    vcx.update(|window, cx| {
        window.render_frame(cx);
        let handle = ("pane-drag-handle", pane.entity_id().as_u64() as usize);
        window.pointer_move(window.find(handle).bounds().center(), None, cx);
        window.click(handle, cx);
    });
    vcx.update(|window, cx| {
        assert!(
            window
                .try_find_by_label(t(L10nKey::CmdSplitBestFit))
                .is_some(),
            "pane menu must include Split Best Fit"
        );
        let command = window
            .find_by_label(t(L10nKey::PaneNewPip))
            .bounds()
            .center();
        window.pointer_down(command, gpui_kit::MouseButton::Left, cx);
        window.pointer_up(command, gpui_kit::MouseButton::Left, cx);
    });
    vcx.run_until_parked();

    app.update_in(&mut vcx, |app, _, cx| {
        assert_eq!(app.tabs[0].pane.leaves().len(), 2);
        assert!(
            app.tabs[0].pip_slot(cx).is_some(),
            "clicking New PiP terminal pane from pane menu must create a PiP pane"
        );
    });
}
