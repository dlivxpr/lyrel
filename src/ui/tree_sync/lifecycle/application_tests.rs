use gpui_kit::VisualContext as _;

use super::super::*;
use super::*;

/// A real presentation action on an existing tab is new work too: the recovery
/// may refresh its machine baseline, but cannot replace the live terminal view.
#[gpui_kit::test]
fn a_late_recovery_keeps_the_users_new_pip_and_terminal_identity(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
    let handle = vcx.window_handle();
    let weak = app.downgrade();
    let (ws, epoch, machine, pane) = app.update_in(&mut vcx, |app, window, cx| {
        let view = lyrel_ui_base::session::WindowView {
            id: app.workspace,
            ..Default::default()
        };
        let ws = view.id;
        WorkspaceStore::install_for_test(
            cx,
            lyrel_ui_base::session::WindowViews {
                views: vec![view],
                active: Some(ws),
            },
        );
        crate::ui::windows::WindowRegistry::init(cx);
        crate::ui::windows::WindowRegistry::register(cx, ws, handle, weak);
        let tab = app.tabs[0].id();
        let mut machine_tab = TreeTab::leaf(1);
        machine_tab.id = tab;
        let machine = Machine {
            workspaces: vec![Workspace {
                id: ws,
                tabs: vec![machine_tab],
                active_tab: Some(tab),
                ..Default::default()
            }],
            panes: vec![PaneRecord::new(1)],
        };
        mark_window_informed(cx, ws);
        let (epoch, _) = cx
            .default_global::<TreeSync>()
            .windows
            .get_mut(&ws)
            .unwrap()
            .begin_hydration(Adopt::Replace, vec![tab]);
        let pane = app.tabs[0].pane.first_leaf().unwrap();
        window.focus(&pane.focus_handle(cx), cx);
        (ws, epoch, machine, pane)
    });

    vcx.dispatch_action(lyrel_ui_base::actions::TogglePanePip);
    vcx.update(|_, cx| {
        assert_eq!(
            app.read(cx).tabs[0].pip_slot(cx).unwrap().entity_id(),
            pane.entity_id()
        );
        let (machine, mirror, session) = layout_of(machine, ws).unwrap();
        finish_hydration(
            cx,
            ws,
            epoch,
            Adopt::Replace,
            Ok((machine, mirror, session, Arrival::Adopted)),
        );
    });
    vcx.update(|window, cx| {
        let app = app.read(cx);
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(
            app.tabs[0].pip_slot(cx).unwrap().entity_id(),
            pane.entity_id()
        );
        assert_eq!(
            app.tabs[0].pane.first_leaf().unwrap().entity_id(),
            pane.entity_id()
        );
        assert!(
            pane.contains_focused(window, cx),
            "recovery must not steal the user's pane focus"
        );
    });
}

#[gpui_kit::test]
fn agent_split_without_focus_keeps_user_focus_and_explicit_focus_moves_it(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
    let (tab_id, user_pane) = app.update_in(&mut vcx, |app, window, cx| {
        let tab_id = app.tabs[0].id();
        let user_pane = app.tabs[0].pane.first_leaf().unwrap();
        window.focus(&user_pane.focus_handle(cx), cx);
        assert!(user_pane.contains_focused(window, cx));
        (tab_id, user_pane)
    });

    // 1. Agent opens a task pane alongside the user's pane with `focus: false`.
    let split_without_focus = TreeTab {
        id: tab_id,
        name: None,
        group: None,
        last_auto: None,
        presentation: Default::default(),
        root: PaneNode::Split {
            axis: TreeAxis::Horizontal,
            ratio: 0.5,
            a: Box::new(PaneNode::Leaf { pane: 1 }),
            b: Box::new(PaneNode::Leaf { pane: 2 }),
        },
        hibernated: false,
    };
    app.update_in(&mut vcx, |app, window, cx| {
        let applied = app.apply_layout_delta(
            &LayoutDelta::TabRestructured {
                tab: Box::new(split_without_focus),
                pane: Some(PaneRecord::new(2)),
                focus: false,
            },
            window,
            cx,
        );
        assert!(applied);
        assert_eq!(
            app.tabs[0].pane.leaves().len(),
            2,
            "task pane must be visible alongside the user's pane"
        );
        assert!(
            user_pane.contains_focused(window, cx),
            "non-focus-stealing task pane must leave keyboard focus in the user's current pane"
        );
    });

    // 2. Agent opens another task pane with explicit `focus: true`.
    let split_with_focus = TreeTab {
        id: tab_id,
        name: None,
        group: None,
        last_auto: None,
        presentation: Default::default(),
        root: PaneNode::Split {
            axis: TreeAxis::Horizontal,
            ratio: 0.5,
            a: Box::new(PaneNode::Leaf { pane: 1 }),
            b: Box::new(PaneNode::Split {
                axis: TreeAxis::Vertical,
                ratio: 0.5,
                a: Box::new(PaneNode::Leaf { pane: 2 }),
                b: Box::new(PaneNode::Leaf { pane: 3 }),
            }),
        },
        hibernated: false,
    };
    app.update_in(&mut vcx, |app, window, cx| {
        let applied = app.apply_layout_delta(
            &LayoutDelta::TabRestructured {
                tab: Box::new(split_with_focus),
                pane: Some(PaneRecord::new(3)),
                focus: true,
            },
            window,
            cx,
        );
        assert!(applied);
        assert_eq!(app.tabs[0].pane.leaves().len(), 3);
        assert!(
            !user_pane.contains_focused(window, cx),
            "explicit focus: true must move keyboard focus away from the user's original pane"
        );
        let new_slot = app.tabs[0]
            .pane
            .leaves()
            .into_iter()
            .find(|slot| match slot {
                PaneSlot::Ready(v) => v.read(cx).pane_id == 3,
                PaneSlot::Connecting(p) => p.read(cx).restore_pane() == Some(3),
                PaneSlot::Next(_) => false,
            })
            .expect("pane 3 must be present");
        assert!(
            new_slot.contains_focused(window, cx),
            "explicit focus: true must focus the newly created task pane"
        );
    });
}

#[gpui_kit::test]
fn agent_tab_create_without_focus_keeps_user_tab_and_focus_and_explicit_focus_moves_it(
    cx: &mut gpui_kit::TestAppContext,
) {
    let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
    let user_pane = app.update_in(&mut vcx, |app, window, cx| {
        let user_pane = app.tabs[0].pane.first_leaf().unwrap();
        window.focus(&user_pane.focus_handle(cx), cx);
        user_pane
    });

    // 1. Agent creates a tab with `focus: false`.
    app.update_in(&mut vcx, |app, window, cx| {
        let applied = app.apply_layout_delta(
            &LayoutDelta::TabCreated {
                at: 1,
                tab: TreeTab::leaf(10),
                focus: false,
            },
            window,
            cx,
        );
        assert!(applied);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.tabs.active_index(), 0, "active tab must not switch");
        assert!(
            user_pane.contains_focused(window, cx),
            "non-focus-stealing tab creation must keep focus in the user's pane"
        );
    });

    // 2. Agent creates a tab with explicit `focus: true`.
    app.update_in(&mut vcx, |app, window, cx| {
        let applied = app.apply_layout_delta(
            &LayoutDelta::TabCreated {
                at: 2,
                tab: TreeTab::leaf(11),
                focus: true,
            },
            window,
            cx,
        );
        assert!(applied);
        assert_eq!(app.tabs.len(), 3);
        assert_eq!(
            app.tabs.active_index(),
            2,
            "explicit focus: true must activate the newly created tab"
        );
        assert!(
            !user_pane.contains_focused(window, cx),
            "explicit focus: true must move focus away from the original pane"
        );
    });
}
