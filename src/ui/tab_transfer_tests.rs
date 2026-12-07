use gpui_kit::{Axis, TestAppContext};
use lyrel_ui_base::actions::{
    MoveTabToNewWindow, MoveTabToNextWorkspace, MoveTabToPreviousWorkspace,
};
use crate::legacy_terminal::route::PaneWorkspace;
use lyrel_ui_base::session::{
    RemoteRef, RemoteTarget, WindowView, WindowViews, WorkspaceId, WorkspaceStore,
};

use crate::ui::app::test_window;
use crate::ui::tab_transfer::{
    TabTransferIneligible, tab_new_window_eligibility, tab_workspace_eligibility,
    workspace_move_options,
};
use crate::ui::windows::WindowRegistry;

#[gpui_kit::test]
fn move_tab_to_new_window_preserves_running_pane_entity_and_scrollback(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 2);

    let (moving_tab_id, moving_entity_id, moving_pane_id, stay_tab_id) =
        app.update_in(&mut vcx, |app, window, cx| {
            app.activate(1, window, cx);
            let stay_tab_id = app.tabs[0].id();
            let tab = &app.tabs[1];
            let leaf = tab.pane.first_leaf().unwrap();
            let pane_id = leaf.terminal().unwrap().read(cx).pane_id;
            (tab.id(), leaf.entity_id(), pane_id, stay_tab_id)
        });

    let before_windows = vcx.update(|_, cx| WindowRegistry::count(cx));
    vcx.dispatch_action(MoveTabToNewWindow);
    vcx.run_until_parked();

    let (after_windows, new_app) = vcx.update(|_, cx| {
        let count = WindowRegistry::count(cx);
        let source_ws = app.read(cx).workspace;
        let new_app = WindowRegistry::open_windows(cx)
            .into_iter()
            .find(|(ws, _)| *ws != source_ws)
            .and_then(|(_, weak)| weak.upgrade());
        (count, new_app)
    });
    assert_eq!(after_windows, before_windows + 1);
    let new_app = new_app.expect("new window should be registered in WindowRegistry");

    app.update_in(&mut vcx, |app, _, cx| {
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.tabs[0].id(), stay_tab_id);
        // Single-tab window cannot move its sole tab to a new window.
        assert_eq!(
            tab_new_window_eligibility(app, 0, cx),
            Err(TabTransferIneligible::SingleTab),
        );
    });

    vcx.update(|_, cx| {
        let new_window_app = new_app.read(cx);
        assert_eq!(new_window_app.tabs.len(), 1);
        assert_eq!(new_window_app.tabs[0].id(), moving_tab_id);
        let moved_leaf = new_window_app.tabs[0].pane.first_leaf().unwrap();
        assert_eq!(moved_leaf.entity_id(), moving_entity_id);
        assert_eq!(
            moved_leaf.terminal().unwrap().read(cx).pane_id,
            moving_pane_id
        );
    });
}

#[gpui_kit::test]
fn move_pane_to_existing_tab_preserves_entity_and_removes_emptied_source_tab(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 3);

    let (pane_a, pane_b, pane_b_id, pane_c, tab1_id) =
        app.update_in(&mut vcx, |app, window, cx| {
            let pane_a = app.tabs[0].pane.first_leaf().unwrap();
            let pane_b = app.tabs.remove(2).pane.first_leaf().unwrap();
            let pane_b_id = pane_b.terminal().unwrap().read(cx).pane_id;
            app.tabs[0].pane.split_leaf(
                pane_a.entity_id(),
                Axis::Horizontal,
                false,
                pane_b.clone(),
            );
            let pane_c = app.tabs[1].pane.first_leaf().unwrap();
            let tab1_id = app.tabs[1].id();
            app.activate(0, window, cx);
            window.focus(&pane_b.focus_handle(cx), cx);
            cx.notify();
            (pane_a, pane_b, pane_b_id, pane_c, tab1_id)
        });

    // Move pane B from split tab 0 into existing tab 1.
    let moved = app.update_in(&mut vcx, |app, window, cx| {
        app.move_pane_to_existing_tab(pane_b.entity_id(), tab1_id, window, cx)
    });
    assert!(moved);

    app.update_in(&mut vcx, |app, window, cx| {
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.tabs[0].pane.leaves().len(), 1);
        assert_eq!(
            app.tabs[0].pane.first_leaf().unwrap().entity_id(),
            pane_a.entity_id()
        );
        assert_eq!(app.tabs.active_index(), 1);
        let tab1_leaves: Vec<_> = app.tabs[1]
            .pane
            .leaves()
            .into_iter()
            .map(|s| s.entity_id())
            .collect();
        assert_eq!(tab1_leaves, vec![pane_c.entity_id(), pane_b.entity_id()]);
        assert_eq!(
            app.tabs[1]
                .pane
                .leaves()
                .into_iter()
                .find(|s| s.entity_id() == pane_b.entity_id())
                .unwrap()
                .terminal()
                .unwrap()
                .read(cx)
                .pane_id,
            pane_b_id
        );
        assert!(pane_b.contains_focused(window, cx));
    });

    // Now move the sole remaining pane A from tab 0 into tab 1: source tab 0 is removed.
    let moved_sole = app.update_in(&mut vcx, |app, window, cx| {
        app.activate(0, window, cx);
        app.move_pane_to_existing_tab(pane_a.entity_id(), tab1_id, window, cx)
    });
    assert!(moved_sole);

    app.update_in(&mut vcx, |app, _, _| {
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.tabs[0].id(), tab1_id);
        assert_eq!(app.tabs[0].pane.leaves().len(), 3);
        assert!(
            app.tabs[0]
                .pane
                .leaves()
                .iter()
                .any(|s| s.entity_id() == pane_a.entity_id())
        );
    });
}

#[gpui_kit::test]
fn cross_workspace_eligibility_checks_every_panes_owning_daemon_including_native_ssh(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 3);

    let target_r1 = RemoteTarget::direct("alice", "build-1", 22);
    let target_r2 = RemoteTarget::direct("bob", "build-2", 22);
    let target_offline = RemoteTarget::direct("carol", "offline-host", 22);

    let local_ws1 = app.update_in(&mut vcx, |app, _, _| app.workspace);
    let local_ws2 = WorkspaceId::new();
    let remote_ws1 = WorkspaceId::new();
    let remote_ws2 = WorkspaceId::new();
    let remote_ws3 = WorkspaceId::new();
    let remote_ws_offline = WorkspaceId::new();

    vcx.update(|_, cx| {
        let mut views = WindowViews::default();
        views.views.push(WindowView {
            id: local_ws1,
            open: true,
            label: Some("Local 1".into()),
            ..WindowView::default()
        });
        views.views.push(WindowView {
            id: local_ws2,
            label: Some("Local 2".into()),
            ..WindowView::default()
        });
        let mut r1_a = WindowView::on_remote(RemoteRef::new(target_r1.clone(), WorkspaceId::new()));
        r1_a.id = remote_ws1;
        r1_a.label = Some("Remote R1 A".into());
        views.views.push(r1_a);

        let mut r1_b = WindowView::on_remote(RemoteRef::new(target_r1.clone(), WorkspaceId::new()));
        r1_b.id = remote_ws2;
        r1_b.label = Some("Remote R1 B".into());
        views.views.push(r1_b);

        let mut r2 = WindowView::on_remote(RemoteRef::new(target_r2.clone(), WorkspaceId::new()));
        r2.id = remote_ws3;
        r2.label = Some("Remote R2".into());
        views.views.push(r2);

        let mut r_off =
            WindowView::on_remote(RemoteRef::new(target_offline.clone(), WorkspaceId::new()));
        r_off.id = remote_ws_offline;
        r_off.label = Some("Offline".into());
        views.views.push(r_off);

        WorkspaceStore::install_for_test(cx, views);
        // Mark R1 and R2 as connected; leave R3 offline.
        lyrel_ui_base::desktop_lookups::publish_remote_home(
            cx,
            target_r1.host_id(),
            Some(std::path::PathBuf::from("/home/alice")),
        );
        lyrel_ui_base::desktop_lookups::publish_remote_home(
            cx,
            target_r2.host_id(),
            Some(std::path::PathBuf::from("/home/bob")),
        );
    });

    app.update_in(&mut vcx, |app, _, cx| {
        // 1. Pure local tab in local_ws1 -> local_ws2 ok, remote_ws1 HostMismatch.
        assert_eq!(
            tab_workspace_eligibility(&app.tabs[0], local_ws1, local_ws2, cx),
            Ok(())
        );
        assert_eq!(
            tab_workspace_eligibility(&app.tabs[0], local_ws1, remote_ws1, cx),
            Err(TabTransferIneligible::HostMismatch)
        );

        // 2. Pure remote tab (owned by R1) in remote_ws1:
        //    eligible for remote_ws2 (same host R1), ineligible for local_ws1, remote_ws3 (R2), offline.
        let r1_pane = app.tabs[1].pane.first_leaf().unwrap();
        r1_pane.terminal().unwrap().update(cx, |view, _| {
            view.set_workspace(Some(PaneWorkspace {
                workspace: remote_ws1,
                target: target_r1.clone(),
                spec: None,
                label: None,
                resize_echo: false,
            }));
        });
        assert_eq!(
            tab_workspace_eligibility(&app.tabs[1], remote_ws1, remote_ws2, cx),
            Ok(())
        );
        assert_eq!(
            tab_workspace_eligibility(&app.tabs[1], remote_ws1, local_ws1, cx),
            Err(TabTransferIneligible::HostMismatch)
        );
        assert_eq!(
            tab_workspace_eligibility(&app.tabs[1], remote_ws1, remote_ws3, cx),
            Err(TabTransferIneligible::HostMismatch)
        );
        assert_eq!(
            tab_workspace_eligibility(&app.tabs[1], remote_ws1, remote_ws_offline, cx),
            Err(TabTransferIneligible::HostMismatch)
        );

        // 3. Pure native SSH pane inside remote_ws1 (local route):
        //    MUST be ineligible for remote_ws2 (same remote host R1) because its
        //    actual owning daemon is HostId::LOCAL!
        assert_eq!(
            tab_workspace_eligibility(&app.tabs[2], remote_ws1, remote_ws2, cx),
            Err(TabTransferIneligible::LocalSshInRemote)
        );

        // 4. Mixed tab in remote_ws1 (1 remote pane on R1 + 1 local native SSH pane):
        //    MUST be ineligible for BOTH remote_ws2 AND local_ws1!
        let native_ssh_leaf = app.tabs.remove(2).pane.first_leaf().unwrap();
        app.tabs[1].pane.split_leaf(
            r1_pane.entity_id(),
            Axis::Horizontal,
            false,
            native_ssh_leaf,
        );
        assert_eq!(
            tab_workspace_eligibility(&app.tabs[1], remote_ws1, remote_ws2, cx),
            Err(TabTransferIneligible::MixedHosts)
        );
        assert_eq!(
            tab_workspace_eligibility(&app.tabs[1], remote_ws1, local_ws1, cx),
            Err(TabTransferIneligible::MixedHosts)
        );

        // Menu options expose disabled reasons for every ineligible target.
        let options = workspace_move_options(&app.tabs[1], remote_ws1, cx);
        assert!(!options.is_empty());
        for opt in options {
            let err = opt
                .eligibility
                .expect_err("mixed tab has no eligible workspace");
            assert!(!err.reason().is_empty());
        }
    });
}

#[gpui_kit::test]
fn commit_time_recheck_leaves_entire_tab_intact_when_eligibility_is_lost(cx: &mut TestAppContext) {
    lyrel_ui_base::config::pin_test_config_dir();
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 2);

    let target_r1 = RemoteTarget::direct("alice", "build-1", 22);
    let remote_ws1 = WorkspaceId::new();
    let remote_ws2 = WorkspaceId::new();

    vcx.update(|_, cx| {
        let mut views = WindowViews::default();
        let mut r1_a = WindowView::on_remote(RemoteRef::new(target_r1.clone(), WorkspaceId::new()));
        r1_a.id = remote_ws1;
        views.views.push(r1_a);

        let mut r1_b = WindowView::on_remote(RemoteRef::new(target_r1.clone(), WorkspaceId::new()));
        r1_b.id = remote_ws2;
        views.views.push(r1_b);

        WorkspaceStore::install_for_test(cx, views);
        lyrel_ui_base::desktop_lookups::publish_remote_home(
            cx,
            target_r1.host_id(),
            Some(std::path::PathBuf::from("/home/alice")),
        );
    });

    let (tab0_id, r1_pane_id) = app.update_in(&mut vcx, |app, _, cx| {
        app.workspace = remote_ws1;
        let leaf = app.tabs[0].pane.first_leaf().unwrap();
        leaf.terminal().unwrap().update(cx, |view, _| {
            view.set_workspace(Some(PaneWorkspace {
                workspace: remote_ws1,
                target: target_r1.clone(),
                spec: None,
                label: None,
                resize_echo: false,
            }));
        });
        // Eligible at menu-open time:
        assert_eq!(
            tab_workspace_eligibility(&app.tabs[0], remote_ws1, remote_ws2, cx),
            Ok(())
        );
        (app.tabs[0].id(), leaf.entity_id())
    });

    // Before commit, a local native SSH pane joins tab 0, breaking eligibility.
    let committed = app.update_in(&mut vcx, |app, window, cx| {
        let native_ssh = app.tabs.remove(1).pane.first_leaf().unwrap();
        app.tabs[0]
            .pane
            .split_leaf(r1_pane_id, Axis::Horizontal, false, native_ssh);
        app.move_tab_to_workspace(0, remote_ws2, window, cx)
    });
    assert!(
        !committed,
        "commit-time recheck must refuse ineligible move"
    );

    app.update_in(&mut vcx, |app, _, _| {
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.tabs[0].id(), tab0_id);
        assert_eq!(
            app.tabs[0].pane.leaves().len(),
            2,
            "entire tab must stay in original workspace without partial moves"
        );
    });
}

#[gpui_kit::test]
fn move_tab_to_next_and_previous_workspace_transfers_live_tab_between_open_windows(
    cx: &mut TestAppContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    let (app1, mut vcx1, _streams1) = test_window::harness_with_tabs(cx, 2);

    // Register app1 in WindowRegistry & WorkspaceStore just like a real opened window.
    let ws1 = app1.update_in(&mut vcx1, |app, window, cx| {
        let ws1 = app.workspace;
        WorkspaceStore::claim(cx, Some(ws1));
        let weak = cx.entity().downgrade();
        WindowRegistry::register(cx, ws1, window.window_handle(), weak);
        ws1
    });

    // Open a second local window by moving tab 1 to a new window first, giving
    // us two live open local windows registered in WindowRegistry.
    let (tab1_id, tab1_entity, tab1_pane_id) = app1.update_in(&mut vcx1, |app, window, cx| {
        app.activate(1, window, cx);
        let leaf = app.tabs[1].pane.first_leaf().unwrap();
        let pid = leaf.terminal().unwrap().read(cx).pane_id;
        (app.tabs[1].id(), leaf.entity_id(), pid)
    });
    vcx1.dispatch_action(MoveTabToNewWindow);
    vcx1.run_until_parked();

    let (ws2, app2) = vcx1.update(|_, cx| {
        let (ws2, weak2) = WindowRegistry::open_windows(cx)
            .into_iter()
            .find(|(ws, _)| *ws != ws1)
            .expect("second window should be open");
        (ws2, weak2.upgrade().unwrap())
    });

    // Move tab 0 from ws1 -> next workspace (ws2).
    let (tab0_id, tab0_entity, tab0_pane_id) = app1.update_in(&mut vcx1, |app, window, cx| {
        app.focus_active(window, cx);
        let leaf = app.tabs[0].pane.first_leaf().unwrap();
        let pid = leaf.terminal().unwrap().read(cx).pane_id;
        (app.tabs[0].id(), leaf.entity_id(), pid)
    });
    vcx1.dispatch_action(MoveTabToNextWorkspace);
    vcx1.run_until_parked();

    vcx1.update(|_, cx| {
        assert!(app1.read(cx).tabs.is_empty());
        let target = app2.read(cx);
        assert_eq!(target.workspace, ws2);
        assert_eq!(target.tabs.len(), 2);
        assert_eq!(target.tabs[0].id(), tab1_id);
        assert_eq!(target.tabs[1].id(), tab0_id);
        let moved_leaf = target.tabs[1].pane.first_leaf().unwrap();
        assert_eq!(moved_leaf.entity_id(), tab0_entity);
        assert_eq!(
            moved_leaf.terminal().unwrap().read(cx).pane_id,
            tab0_pane_id
        );
        let kept_leaf = target.tabs[0].pane.first_leaf().unwrap();
        assert_eq!(kept_leaf.entity_id(), tab1_entity);
        assert_eq!(kept_leaf.terminal().unwrap().read(cx).pane_id, tab1_pane_id);
    });

    // Now move the active tab (tab0) from ws2 back to previous workspace (ws1).
    let ws2_handle = vcx1.update(|_, cx| WindowRegistry::window_for(cx, ws2).unwrap());
    vcx1.update(|_, cx| {
        let _ = ws2_handle.update(cx, |_, window, cx| {
            window.dispatch_action(Box::new(MoveTabToPreviousWorkspace), cx);
        });
    });
    vcx1.run_until_parked();

    vcx1.update(|_, cx| {
        assert_eq!(app1.read(cx).workspace, ws1);
        assert_eq!(app1.read(cx).tabs.len(), 1);
        assert_eq!(app1.read(cx).tabs[0].id(), tab0_id);
        assert_eq!(
            app1.read(cx).tabs[0].pane.first_leaf().unwrap().entity_id(),
            tab0_entity
        );
        assert_eq!(app2.read(cx).tabs.len(), 1);
        assert_eq!(app2.read(cx).tabs[0].id(), tab1_id);
    });
}
