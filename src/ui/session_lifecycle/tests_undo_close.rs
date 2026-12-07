use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::TestAppContext;
use lyrel_core::core::config::ConfirmClose;
use lyrel_core::core::machine::{
    Axis, MACHINE_FILE, MachineStore, PaneSeed, PaneSplitSpec, PendingCloseKind,
};
use lyrel_core::daemon::control::{ControlClient, ControlHello};
use lyrel_core::host::server::{AttachRegistry, PaneDirectory, Services};
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, t};

use crate::ui::app::test_window::harness_with_tabs;

#[derive(Default)]
struct RecordingDirectory {
    hibernated: Mutex<Vec<u64>>,
    closed: Mutex<Vec<u64>>,
}

impl PaneDirectory for RecordingDirectory {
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

    fn hibernate_pane(&self, pane_id: u64) {
        self.hibernated.lock().unwrap().push(pane_id);
    }

    fn close_pane(&self, pane_id: u64) {
        self.closed.lock().unwrap().push(pane_id);
    }
}

fn attach_in_process_control(
    store: Arc<MachineStore>,
    directory: Arc<RecordingDirectory>,
) -> (Arc<ControlClient>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    let services = Services {
        machine: Some(store),
        attachments: Arc::new(AttachRegistry::default()),
        panes: Some(directory),
    };
    let handle = std::thread::spawn(move || {
        let _ =
            lyrel_core::host::server::serve_with(server, lyrel_core::host::local::new(), services);
    });
    let client = Arc::new(
        ControlClient::over_tcp(
            stream,
            &ControlHello::host_rpc("undo-close-gpui-test", "test-window"),
            Box::new(|_| {}),
        )
        .unwrap(),
    );
    (client, handle)
}

fn install_workspace_for_test(
    cx: &mut gpui_kit::App,
    workspace_id: lyrel_ui_base::session::WorkspaceId,
) {
    use lyrel_ui_base::session::{WindowView, WindowViews, WorkspaceStore};
    WorkspaceStore::install_for_test(
        cx,
        WindowViews {
            views: vec![WindowView {
                id: workspace_id,
                ..WindowView::default()
            }],
            active: None,
        },
    );
}

fn wait_until(
    vcx: &mut gpui_kit::VisualTestContext,
    timeout: Duration,
    mut pred: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + timeout;
    loop {
        vcx.run_until_parked();
        if pred(vcx) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for condition");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Selecting "Terminate now" in the close confirmation bypasses the 60-second
/// pending-close retention window rather than holding the tab in `pending_closes`.
#[gpui_kit::test]
fn close_confirmation_terminate_now_bypasses_pending_close_window(cx: &mut TestAppContext) {
    let _cfg = lyrel_ui_base::config::pin_test_config_dir();
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
    vcx.update(|_, cx| {
        lyrel_ui_base::i18n::set_locale("en");
        cx.global_mut::<Config>().confirm_close = ConfirmClose::Always;
    });

    let (workspace_id, tab0_id, pane0, tab1_id, pane1) = app.read_with(&vcx, |app, cx| {
        (
            app.workspace,
            app.tabs[0].id(),
            app.tabs[0].pane.terminals()[0].read(cx).pane_id,
            app.tabs[1].id(),
            app.tabs[1].pane.terminals()[0].read(cx).pane_id,
        )
    });

    let dir = tempfile::tempdir().unwrap();
    let store = MachineStore::open(dir.path().join(MACHINE_FILE));
    store
        .workspace_create(Some(workspace_id), None, None)
        .unwrap();
    store
        .tab_create(
            workspace_id,
            None,
            PaneSeed::bare(pane0),
            Some(tab0_id),
            None,
        )
        .unwrap();
    store
        .tab_create(
            workspace_id,
            None,
            PaneSeed::bare(pane1),
            Some(tab1_id),
            None,
        )
        .unwrap();

    let directory = Arc::new(RecordingDirectory::default());
    let (client, _server) = attach_in_process_control(Arc::clone(&store), Arc::clone(&directory));
    vcx.update(|_, cx| {
        install_workspace_for_test(cx, workspace_id);
        crate::ui::local_link::LocalLink::install_client_for_test(cx, Arc::clone(&client));
        crate::ui::tree_sync::prime_ready_for_test(
            cx,
            workspace_id,
            store.machine().workspaces[0].tabs.clone(),
        );
    });

    app.update_in(&mut vcx, |app, window, cx| {
        app.close_tab(1, window, cx);
    });
    assert!(app.read_with(&vcx, |app, _| app.close_prompt_open));

    // Selecting "Terminate now" closes the tab immediately without entering pending_closes.
    vcx.simulate_prompt_answer(t(L10nKey::TerminateNow));
    wait_until(&mut vcx, Duration::from_secs(5), |_| {
        store.machine().workspaces[0].tabs.len() == 1
    });

    let ws = &store.machine().workspaces[0];
    assert!(
        ws.pending_closes.is_empty(),
        "Terminate now must bypass the 60s pending-close window"
    );
    assert!(
        ws.closed.is_empty(),
        "Terminate now must not retain the tab as a pending close"
    );
}

/// Normal tab close (confirming "Close") retains the tab in the daemon's
/// pending-close table without stopping its pane, and Undo restores it at its
/// original index.
#[gpui_kit::test]
fn normal_tab_close_retains_pending_close_without_stopping_pane(cx: &mut TestAppContext) {
    let _cfg = lyrel_ui_base::config::pin_test_config_dir();
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
    vcx.update(|_, cx| {
        lyrel_ui_base::i18n::set_locale("en");
        cx.global_mut::<Config>().confirm_close = ConfirmClose::Always;
    });

    let (workspace_id, tab0_id, pane0, tab1_id, pane1) = app.read_with(&vcx, |app, cx| {
        (
            app.workspace,
            app.tabs[0].id(),
            app.tabs[0].pane.terminals()[0].read(cx).pane_id,
            app.tabs[1].id(),
            app.tabs[1].pane.terminals()[0].read(cx).pane_id,
        )
    });

    let dir = tempfile::tempdir().unwrap();
    let store = MachineStore::open(dir.path().join(MACHINE_FILE));
    store
        .workspace_create(Some(workspace_id), None, None)
        .unwrap();
    store
        .tab_create(
            workspace_id,
            None,
            PaneSeed::bare(pane0),
            Some(tab0_id),
            None,
        )
        .unwrap();
    store
        .tab_create(
            workspace_id,
            None,
            PaneSeed::bare(pane1),
            Some(tab1_id),
            None,
        )
        .unwrap();

    let directory = Arc::new(RecordingDirectory::default());
    let (client, _server) = attach_in_process_control(Arc::clone(&store), Arc::clone(&directory));
    vcx.update(|_, cx| {
        install_workspace_for_test(cx, workspace_id);
        crate::ui::local_link::LocalLink::install_client_for_test(cx, Arc::clone(&client));
        crate::ui::tree_sync::prime_ready_for_test(
            cx,
            workspace_id,
            store.machine().workspaces[0].tabs.clone(),
        );
    });

    app.update_in(&mut vcx, |app, window, cx| {
        app.close_tab(1, window, cx);
    });
    vcx.simulate_prompt_answer(t(L10nKey::Close));

    wait_until(&mut vcx, Duration::from_secs(5), |_| {
        store.machine().workspaces[0].pending_closes.len() == 1
    });

    assert!(
        directory.hibernated.lock().unwrap().is_empty(),
        "normal close must not stop the pane during the 60s retention window"
    );
    assert!(
        directory.closed.lock().unwrap().is_empty(),
        "normal close must not kill the pane during the 60s retention window"
    );
    let entry = &store.machine().workspaces[0].pending_closes[0];
    assert_eq!(entry.pane_ids, vec![pane1]);
    assert!(matches!(
        entry.kind,
        PendingCloseKind::Tab { ref tab, tab_index: 1 } if tab.id == tab1_id
    ));
}

/// Normal split-pane close retains the pane in the daemon's pending-close table
/// without killing it, preserving its split layout position for Undo.
#[gpui_kit::test]
fn normal_split_pane_close_retains_pane_in_daemon_pending_close(cx: &mut TestAppContext) {
    let _cfg = lyrel_ui_base::config::pin_test_config_dir();
    let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
    vcx.update(|_, cx| {
        lyrel_ui_base::i18n::set_locale("en");
        cx.global_mut::<Config>().confirm_close = ConfirmClose::Never;
    });

    let (workspace_id, tab_id, pane_a, pane_b, _stream_b) =
        app.update_in(&mut vcx, |app, window, cx| {
            let pane_a = app.tabs[0].pane.terminals()[0].read(cx).pane_id;
            let pane_b = pane_a + 100;
            let (view_b, stream_b) = crate::legacy_terminal::view::quiet_test_pane(pane_b, window, cx);
            crate::ui::app::LyrelApp::watch_terminal(&view_b, window, cx);
            let first_leaf_id = app.tabs[0].pane.terminals()[0].entity_id();
            assert!(app.tabs[0].pane.split_leaf(
                first_leaf_id,
                gpui_kit::Axis::Vertical,
                false,
                crate::ui::pane::PaneSlot::Ready(view_b.clone()),
            ));
            app.focus_leaf(&crate::ui::pane::PaneSlot::Ready(view_b), window, cx);
            (app.workspace, app.tabs[0].id(), pane_a, pane_b, stream_b)
        });

    let dir = tempfile::tempdir().unwrap();
    let store = MachineStore::open(dir.path().join(MACHINE_FILE));
    store
        .workspace_create(Some(workspace_id), None, None)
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
                axis: Axis::Vertical,
                ratio: 0.5,
                new: PaneSeed::bare(pane_b),
                first: false,
                focus: true,
            },
            None,
        )
        .unwrap();

    let directory = Arc::new(RecordingDirectory::default());
    let (client, _server) = attach_in_process_control(Arc::clone(&store), Arc::clone(&directory));
    vcx.update(|_, cx| {
        install_workspace_for_test(cx, workspace_id);
        crate::ui::local_link::LocalLink::install_client_for_test(cx, Arc::clone(&client));
        crate::ui::tree_sync::prime_ready_for_test(
            cx,
            workspace_id,
            store.machine().workspaces[0].tabs.clone(),
        );
    });

    app.update_in(&mut vcx, |app, window, cx| {
        app.close_pane(window, cx);
    });

    wait_until(&mut vcx, Duration::from_secs(5), |_| {
        store.machine().workspaces[0].pending_closes.len() == 1
    });

    assert!(directory.closed.lock().unwrap().is_empty());
    let entry = &store.machine().workspaces[0].pending_closes[0];
    assert_eq!(entry.pane_ids, vec![pane_b]);
    assert!(matches!(
        entry.kind,
        PendingCloseKind::Pane {
            tab_id: t,
            pane_id: p,
            ..
        } if t == tab_id && p == pane_b
    ));
}
