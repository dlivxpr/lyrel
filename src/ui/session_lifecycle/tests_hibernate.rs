use gpui_kit::TestAppContext;

use crate::ui::app::test_window::harness_with_tabs;
use crate::ui::pane::Pane;
use lyrel_ui_base::session::SessionPane;

fn leaf_pane_id(pane: &SessionPane) -> Option<u64> {
    match pane {
        SessionPane::Leaf { pane_id, .. } => *pane_id,
        SessionPane::Split { .. } => None,
    }
}

/// Asleep, a tab holds nothing running and still holds its place: the
/// pane id the wake restores from, the name it had on screen, and a seat in
/// the sync that tells the machine it is asleep rather than gone.
#[gpui_kit::test]
fn a_sleeping_tab_keeps_its_place_its_pane_and_its_name(cx: &mut TestAppContext) {
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

    app.update_in(&mut vcx, |app, window, cx| {
        let pane_id = app.tabs[1]
            .pane
            .first_leaf()
            .and_then(|slot| slot.terminal().cloned())
            .expect("tab 1 has a pane")
            .read(cx)
            .pane_id;
        let (before, _) = app.tabs[1].label_view(Some(window), cx);

        app.put_to_sleep(1, window, cx);

        assert_eq!(app.tabs.len(), 2, "sleeping is not closing");
        let tab = &app.tabs[1];
        assert!(tab.is_asleep());
        assert!(matches!(tab.pane, Pane::Empty));
        assert!(tab.pane.terminals().is_empty(), "nothing is left running");
        assert_eq!(tab.asleep_layout().and_then(leaf_pane_id), Some(pane_id));
        let (after, _) = tab.label_view(Some(window), cx);
        assert_eq!(
            format!("{:?}", after.label()),
            format!("{:?}", before.label()),
            "it is called what it was called while awake"
        );
        assert!(!after.live);

        let (desired, _, held) = crate::ui::tree_sync::projection::desired_tabs(
            &app.tabs,
            app.tabs.active_index(),
            app.workspace,
            cx,
        );
        assert!(held.is_empty(), "a sleeping tab is not a tab gone missing");
        assert_eq!(desired.len(), 2);
        assert!(!desired[0].hibernated);
        assert!(desired[1].hibernated);
        match &desired[1].root {
            crate::ui::tree_sync::desired::DesiredNode::Leaf { pane, .. } => {
                assert_eq!(*pane, pane_id)
            }
            other => panic!("expected the one leaf, got {other:?}"),
        }
    });
}

/// Looking at a tab is what wakes it, so the window has to keep one awake
/// to look at; the tab shown in a sleeping one's place is the awake tab
/// used last.
#[gpui_kit::test]
fn the_last_awake_tab_has_nothing_to_hand_the_window_to(cx: &mut TestAppContext) {
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);

    app.update_in(&mut vcx, |app, window, cx| {
        app.activate(1, window, cx);
        app.tabs.touch_active();
        app.activate(2, window, cx);
        app.tabs.touch_active();
        app.activate(0, window, cx);
        app.tabs.touch_active();
        assert_eq!(app.tabs.awake_besides(0), Some(2), "the one used last");

        app.put_to_sleep(2, window, cx);
        assert_eq!(app.tabs.awake_besides(0), Some(1));

        app.put_to_sleep(1, window, cx);
        assert_eq!(app.tabs.awake_besides(0), None);
        assert!(
            !app.can_hibernate_tab(0, cx),
            "the last awake tab stays awake"
        );
        assert!(
            !app.can_hibernate_tab(1, cx),
            "nor is a sleeping tab put to sleep twice"
        );
    });
}

/// Closing a sleeping tab closes it like any other, and what Reopen Closed
/// Tab gets back is the layout it slept with — not the empty stand-in.
#[gpui_kit::test]
fn a_sleeping_tab_closes_into_what_it_would_have_woken_as(cx: &mut TestAppContext) {
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

    app.update_in(&mut vcx, |app, window, cx| {
        app.put_to_sleep(1, window, cx);
        let layout_id = app.tabs[1].asleep_layout().and_then(leaf_pane_id);
        assert!(layout_id.is_some());

        app.close_tab(1, window, cx);

        assert_eq!(app.tabs.len(), 1);
        let closed = app
            .session
            .newest_closed()
            .expect("the closed tab is remembered");
        assert_eq!(leaf_pane_id(&closed.pane), layout_id);
        assert!(!closed.hibernated, "reopening brings it back awake");
    });
}

#[derive(Debug, PartialEq, Eq)]
enum HibernateOp {
    Save(u64),
    Stop(u64),
}

struct TwoPhaseDirectory {
    fail_pane: std::sync::Mutex<Option<(u64, String)>>,
    ops: std::sync::Mutex<Vec<HibernateOp>>,
}

impl lyrel_core::host::server::PaneDirectory for TwoPhaseDirectory {
    fn pane_count(&self) -> u64 {
        0
    }

    fn panes(&self) -> Vec<lyrel_core::daemon::protocol::PaneInfo> {
        Vec::new()
    }

    fn pane_procs(&self, _pane_id: u64) -> lyrel_core::daemon::protocol::PaneProcs {
        Default::default()
    }

    fn agent_states(&self) -> Vec<lyrel_core::daemon::control::PaneAgentState> {
        Vec::new()
    }

    fn save_pane_scrollback(&self, pane_id: u64) -> std::io::Result<()> {
        self.ops.lock().unwrap().push(HibernateOp::Save(pane_id));
        if let Some((target, reason)) = self.fail_pane.lock().unwrap().as_ref()
            && *target == pane_id
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                reason.clone(),
            ));
        }
        Ok(())
    }

    fn stop_hibernated_pane(&self, pane_id: u64) {
        self.ops.lock().unwrap().push(HibernateOp::Stop(pane_id));
    }

    fn hibernate_pane(&self, pane_id: u64) {
        self.stop_hibernated_pane(pane_id);
    }

    fn close_pane(&self, _pane_id: u64) {}
}

#[gpui_kit::test]
fn two_phase_hibernate_keeps_two_pane_tab_alive_on_save_failure_and_retry_completes(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    use lyrel_core::core::machine::{Axis, MachineStore, PaneSeed, PaneSplitSpec};
    use lyrel_core::daemon::control::{ControlClient, ControlHello};
    use lyrel_core::host::server::{AttachRegistry, Services};
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
    let notif_dir = tempfile::tempdir().unwrap();
    vcx.update(|_, cx| {
        lyrel_ui_base::i18n::set_locale("en");
        crate::ui::notification_history::install(cx, notif_dir.path().join("notifications.json"));
    });

    // Split tab 1 into two live panes so hibernation must save both before stopping either.
    let (workspace_id, tab_id, pane_a, pane_b, _stream_b) =
        app.update_in(&mut vcx, |app, window, cx| {
            let pane_a = app.tabs[1].pane.terminals()[0].read(cx).pane_id;
            let pane_b_id = pane_a + 100;
            let (view_b, stream_b) = crate::legacy_terminal::view::quiet_test_pane(pane_b_id, window, cx);
            crate::ui::app::LyrelApp::watch_terminal(&view_b, window, cx);
            let first_leaf_id = app.tabs[1].pane.terminals()[0].entity_id();
            assert!(app.tabs[1].pane.split_leaf(
                first_leaf_id,
                gpui_kit::Axis::Horizontal,
                false,
                crate::ui::pane::PaneSlot::Ready(view_b),
            ));
            (app.workspace, app.tabs[1].id(), pane_a, pane_b_id, stream_b)
        });

    // Spin up an in-process control server with MachineStore and controllable PaneDirectory.
    let machine_dir = tempfile::tempdir().unwrap();
    let store = MachineStore::open(
        machine_dir
            .path()
            .join(lyrel_core::core::machine::MACHINE_FILE),
    );
    store
        .workspace_create(Some(workspace_id), None, None)
        .unwrap();
    let tab0_id = app.read_with(&vcx, |app, _| app.tabs[0].id());
    let tab0_pane = app.read_with(&vcx, |app, cx| {
        app.tabs[0].pane.terminals()[0].read(cx).pane_id
    });
    store
        .tab_create(
            workspace_id,
            None,
            PaneSeed::bare(tab0_pane),
            Some(tab0_id),
            None,
        )
        .unwrap();
    store
        .tab_create(
            workspace_id,
            None,
            PaneSeed::bare(pane_a),
            Some(tab_id),
            None,
        )
        .unwrap();
    store
        .pane_split(
            workspace_id,
            pane_a,
            PaneSplitSpec {
                axis: Axis::Horizontal,
                ratio: 0.5,
                new: PaneSeed::bare(pane_b),
                first: false,
                focus: false,
            },
            None,
        )
        .unwrap();

    let directory = Arc::new(TwoPhaseDirectory {
        fail_pane: std::sync::Mutex::new(Some((pane_b, "scrollback disk full".into()))),
        ops: std::sync::Mutex::new(Vec::new()),
    });
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    let services = Services {
        machine: Some(Arc::clone(&store)),
        attachments: Arc::new(AttachRegistry::default()),
        panes: Some(directory.clone()),
    };
    let server_thread = std::thread::spawn(move || {
        lyrel_core::host::server::serve_with(server, lyrel_core::host::local::new(), services)
            .unwrap();
    });
    let client = Arc::new(
        ControlClient::over_tcp(
            stream,
            &ControlHello::host_rpc("hibernate-gpui-test", "test-window"),
            Box::new(|_| {}),
        )
        .unwrap(),
    );
    vcx.update(|_, cx| {
        crate::ui::local_link::LocalLink::install_client_for_test(cx, Arc::clone(&client));
    });

    // Phase 1 fails on pane_b: both panes must stay live, tab stays awake,
    // concrete error is shown, and Retry hibernate is offered.
    app.update_in(&mut vcx, |app, window, cx| {
        app.hibernate_tab(1, window, cx);
    });

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.render_frame(cx);
            window.simulate_next_frame(cx);
        });
        vcx.run_until_parked();
        let has_notice = vcx.read(|cx| {
            crate::ui::notification_history::history(cx)
                .read(cx)
                .records()
                .any(|r| r.message().contains("scrollback disk full"))
        });
        if has_notice {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expected hibernation failure notification with concrete reason"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    assert_eq!(
        *directory.ops.lock().unwrap(),
        vec![HibernateOp::Save(pane_a), HibernateOp::Save(pane_b)],
        "no pane may be stopped when saving the second pane fails"
    );
    app.read_with(&vcx, |app, _| {
        assert!(
            !app.tabs[1].is_asleep(),
            "tab must remain awake on save failure"
        );
        assert_eq!(
            app.tabs[1].pane.terminals().len(),
            2,
            "both original panes must remain live and interactive"
        );
    });
    assert!(
        !store.machine().workspaces[0]
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .unwrap()
            .hibernated,
        "machine tree must not mark tab hibernated on failure"
    );
    assert!(
        vcx.update(|window, _| window.try_find("retry-hibernate-tab").is_some()),
        "Retry hibernate action button must be offered"
    );

    // Clear the save fault and click Retry hibernate (advance virtual clock so
    // the toast's enter animation finishes and the action button is visible).
    vcx.executor().advance_clock(Duration::from_millis(500));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        window.simulate_next_frame(cx);
    });
    vcx.run_until_parked();

    *directory.fail_pane.lock().unwrap() = None;
    directory.ops.lock().unwrap().clear();
    vcx.update(|window, cx| window.click("retry-hibernate-tab", cx));

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.render_frame(cx);
            window.simulate_next_frame(cx);
        });
        vcx.run_until_parked();
        if app.read_with(&vcx, |app, _| app.tabs[1].is_asleep()) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "tab did not finish hibernating after clicking Retry hibernate"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    assert_eq!(
        *directory.ops.lock().unwrap(),
        vec![
            HibernateOp::Save(pane_a),
            HibernateOp::Save(pane_b),
            HibernateOp::Stop(pane_a),
            HibernateOp::Stop(pane_b),
        ],
        "retry must save all panes before stopping any pane"
    );
    app.read_with(&vcx, |app, _| {
        assert!(app.tabs[1].is_asleep());
        assert!(app.tabs[1].pane.terminals().is_empty());
    });
    assert!(
        store.machine().workspaces[0]
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .unwrap()
            .hibernated
    );

    client.close();
    server_thread.join().unwrap();
}
