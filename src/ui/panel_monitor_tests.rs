//! Activity Monitor regressions through the production workbench and the
//! real per-pane procs query path: the pane's Host is asked for the tree
//! exactly the way a managed remote's daemon is (#371), with no network.

use std::collections::HashMap;
use std::io;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{TestAppContext, VisualTestContext};

use crate::daemon::control::{ControlClient, ControlHello};
use crate::daemon::protocol::{
    DaemonMsg, EndProcessOutcome, EndProcessPlan, HostProcEntry, HostProcs, PaneContext, PaneProcs,
    ProcEntry, ProcIdentity, RemoteContext, RemoteKind,
};
use crate::ui::app::test_window;
use lyrel_core::core::config::RightPanelTab;
use lyrel_core::host::remote::RemoteHost;
use lyrel_ui_base::host_ops::{Entry, Host, HostId, Meta, Output, SearchHit, WatchSub};
use lyrel_ui_base::host_registry::HostRegistry;
use lyrel_ui_base::i18n::{L10nKey, t};
use crate::legacy_terminal::route::PaneWorkspace;
use lyrel_ui_base::session::{RemoteTarget, WorkspaceId};

type HostSampleReply = mpsc::SyncSender<io::Result<HostProcs>>;

/// Per-pane canned answers; `None` is the host-could-not-answer state.
#[derive(Default, Clone)]
struct Fixture {
    procs: Arc<Mutex<HashMap<u64, Option<PaneProcs>>>>,
    /// The end-process seam: what was asked, and what to answer.
    plans: Arc<Mutex<Vec<(u64, u32, Option<u64>)>>>,
    plan_answer: Arc<Mutex<Option<Option<Result<EndProcessPlan, String>>>>>,
    executed: Arc<Mutex<Vec<(u64, Vec<ProcIdentity>)>>>,
    outcomes: Arc<Mutex<Option<Vec<EndProcessOutcome>>>>,
    host_samples: Option<mpsc::Sender<HostSampleReply>>,
    host_ends: Arc<Mutex<Vec<ProcIdentity>>>,
    verified_host_pid: Option<u32>,
}

/// A Host on the managed-remote path: the same `Host::pane_procs` seam the
/// real peer answers over, backed by canned trees instead of a network.
struct MonitorHost {
    id: HostId,
    inner: lyrel_ui_base::host_ops::SharedHost,
    fixture: Fixture,
}

impl Host for MonitorHost {
    fn id(&self) -> HostId {
        self.id
    }
    fn separator(&self) -> char {
        self.inner.separator()
    }
    fn is_absolute(&self, p: &Path) -> bool {
        self.inner.is_absolute(p)
    }
    fn read_dir(&self, dir: &Path, root: Option<&Path>) -> std::io::Result<Vec<Entry>> {
        self.inner.read_dir(dir, root)
    }
    fn stat(&self, p: &Path) -> std::io::Result<Meta> {
        self.inner.stat(p)
    }
    fn read_file(&self, p: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
        self.inner.read_file(p, max_bytes)
    }
    fn canonicalize(&self, p: &Path) -> std::io::Result<PathBuf> {
        self.inner.canonicalize(p)
    }
    fn search(
        &self,
        roots: &[PathBuf],
        query: &str,
        limit: usize,
        max_dirs: usize,
        show_hidden: bool,
    ) -> std::io::Result<Vec<SearchHit>> {
        self.inner
            .search(roots, query, limit, max_dirs, show_hidden)
    }
    fn search_content(
        &self,
        roots: &[PathBuf],
        query: &lyrel_core::host::ContentQuery,
        limits: &lyrel_core::host::ContentLimits,
    ) -> std::io::Result<lyrel_core::host::ContentResults> {
        self.inner.search_content(roots, query, limits)
    }
    fn write_file(&self, p: &Path, bytes: &[u8]) -> std::io::Result<Meta> {
        self.inner.write_file(p, bytes)
    }
    fn create_file_new(&self, p: &Path) -> std::io::Result<()> {
        self.inner.create_file_new(p)
    }
    fn create_dir(&self, p: &Path, recursive: bool) -> std::io::Result<()> {
        self.inner.create_dir(p, recursive)
    }
    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        self.inner.rename(from, to)
    }
    fn remove(&self, p: &Path, recursive: bool) -> std::io::Result<()> {
        self.inner.remove(p, recursive)
    }
    fn repo_root(&self, p: &Path) -> std::io::Result<Option<PathBuf>> {
        self.inner.repo_root(p)
    }
    fn git(&self, cwd: &Path, args: &[&str]) -> std::io::Result<Output> {
        self.inner.git(cwd, args)
    }
    fn shells(&self) -> std::io::Result<lyrel_core::host::ShellInventory> {
        self.inner.shells()
    }
    fn watch(&self, dirs: &[PathBuf]) -> std::io::Result<WatchSub> {
        self.inner.watch(dirs)
    }
    fn pane_procs(&self, pane_id: u64) -> Option<PaneProcs> {
        self.fixture.procs.lock().unwrap().get(&pane_id).cloned()?
    }

    fn pane_end_process_plan(
        &self,
        pane_id: u64,
        pid: u32,
        started: Option<u64>,
    ) -> Option<Result<EndProcessPlan, String>> {
        self.fixture
            .plans
            .lock()
            .unwrap()
            .push((pane_id, pid, started));
        self.fixture.plan_answer.lock().unwrap().clone()?
    }

    fn pane_end_process(
        &self,
        pane_id: u64,
        scope: &[ProcIdentity],
    ) -> Option<Vec<EndProcessOutcome>> {
        self.fixture
            .executed
            .lock()
            .unwrap()
            .push((pane_id, scope.to_vec()));
        self.fixture.outcomes.lock().unwrap().clone()
    }

    fn has_host_procs(&self) -> bool {
        self.fixture.host_samples.is_some()
    }

    fn host_procs(&self) -> io::Result<HostProcs> {
        let (reply, result) = mpsc::sync_channel(0);
        self.fixture
            .host_samples
            .as_ref()
            .expect("host process fixture")
            .send(reply)
            .map_err(io::Error::other)?;
        result
            .recv_timeout(Duration::from_secs(5))
            .map_err(io::Error::other)?
    }

    fn host_end_process(&self, target: ProcIdentity) -> io::Result<EndProcessOutcome> {
        self.fixture.host_ends.lock().unwrap().push(target);
        if self.fixture.verified_host_pid == Some(target.pid) {
            self.inner.host_end_process(target)
        } else {
            Err(io::Error::other(
                "an unexpected endpoint received End Process",
            ))
        }
    }
}

fn entry(pid: u32, name: &str, depth: u8, started: u64, rss: u64, cpu_ns: u64) -> ProcEntry {
    ProcEntry {
        pid,
        name: name.into(),
        depth,
        foreground: pid == 102,
        rss: Some(rss),
        cpu_ns: Some(cpu_ns),
        started: Some(started),
    }
}

/// Pane 1's tree: bash → (make → cc), node.
fn tree_one() -> PaneProcs {
    PaneProcs {
        procs: vec![
            entry(100, "bash", 0, 1000, 80_000_000, 1_000_000_000),
            entry(101, "make", 1, 1001, 40_000_000, 9_000_000_000),
            entry(102, "cc", 2, 1002, 30_000_000, 3_000_000_000),
            entry(103, "node", 1, 1003, 90_000_000, 5_000_000_000),
        ],
        context: Some(PaneContext {
            local_pty: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Pane 2's tree: a different shell with one child — same directory as pane
/// 1, a different process tree.
fn tree_two() -> PaneProcs {
    PaneProcs {
        procs: vec![
            entry(200, "zsh", 0, 2000, 60_000_000, 2_000_000_000),
            entry(201, "python", 1, 2001, 120_000_000, 7_000_000_000),
        ],
        context: Some(PaneContext {
            local_pty: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn settle(vcx: &mut VisualTestContext) {
    vcx.run_until_parked();
    vcx.update(|window, cx| window.render_frame(cx));
    vcx.run_until_parked();
    // The poll lands after the frame that armed it; advance virtual clock
    // past the 160ms tree disclosure transition so expanded children are
    // fully revealed and collapsed subtrees unmounted before assertions.
    vcx.executor().advance_clock(Duration::from_millis(200));
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
    });
    vcx.run_until_parked();
}

/// Install the fixture host and point every harness pane at it as their
/// workspace, so `pane_forward_ctx` takes the `Host::pane_procs` path.
fn install_monitor_host(
    app: &gpui_kit::Entity<crate::ui::app::LyrelApp>,
    vcx: &mut VisualTestContext,
    fixture: &Fixture,
) {
    let target = RemoteTarget::Alias {
        alias: "monitor-fixture".into(),
    };
    let host = Arc::new(MonitorHost {
        id: target.host_id(),
        inner: lyrel_core::host::local::shared(),
        fixture: fixture.clone(),
    });
    vcx.update(|_, cx| {
        lyrel_ui_base::host_registry::HostRegistry::insert(cx, host);
    });
    point_monitor_panes(app, vcx, &target);
}

fn point_monitor_panes(
    app: &gpui_kit::Entity<crate::ui::app::LyrelApp>,
    vcx: &mut VisualTestContext,
    target: &RemoteTarget,
) {
    app.update_in(vcx, |app, window, cx| {
        for i in 0..app.tabs.len() {
            let Some(leaf) = app.tabs[i].detail_pane(window, cx) else {
                continue;
            };
            leaf.update(cx, |view, _| {
                view.set_workspace(Some(PaneWorkspace {
                    workspace: WorkspaceId::new(),
                    target: target.clone(),
                    spec: None,
                    label: Some("monitor-fixture".into()),
                    resize_echo: false,
                }));
            });
        }
    });
}

fn open_monitor(app: &gpui_kit::Entity<crate::ui::app::LyrelApp>, vcx: &mut VisualTestContext) {
    app.update_in(vcx, |app, window, cx| {
        app.monitor.scope = crate::ui::panel_monitor::MonitorProcScope::Pane;
        app.set_right_panel_tab(RightPanelTab::Monitor, window, cx);
    });
    settle(vcx);
}

#[gpui_kit::test]
fn monitor_defaults_to_host_scope_and_switches_to_pane(cx: &mut TestAppContext) {
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    app.update_in(&mut vcx, |app, window, cx| {
        app.set_right_panel_tab(RightPanelTab::Monitor, window, cx);
    });
    settle(&mut vcx);

    app.read_with(&vcx, |app, _| {
        assert_eq!(
            app.monitor.scope,
            crate::ui::panel_monitor::MonitorProcScope::Host
        );
    });
    vcx.update(|window, cx| {
        assert!(window.find("monitor-scope-host").visible());
        assert!(window.find("monitor-scope-pane").visible());
        window.click("monitor-scope-pane", cx);
    });
    settle(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert_eq!(
            app.monitor.scope,
            crate::ui::panel_monitor::MonitorProcScope::Pane
        );
    });
    vcx.update(|window, _| {
        assert!(window.find(row_id(1, 100, 1000)).visible());
    });
}

fn set_filter(
    app: &gpui_kit::Entity<crate::ui::app::LyrelApp>,
    vcx: &mut VisualTestContext,
    value: &str,
) {
    app.update_in(vcx, |app, window, cx| {
        app.monitor.input.update(cx, |input, cx| {
            input.set_value(value, window, cx);
        });
    });
    settle(vcx);
}

fn repoll(vcx: &mut VisualTestContext) {
    // The on-screen poll re-arms on a two-second timer; land the next
    // snapshot the way a later round would.
    vcx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    settle(vcx);
}

fn row_id(pane: u64, pid: u32, started: u64) -> String {
    format!("monitor-proc-{pane}-{pid}-s{started}")
}

#[gpui_kit::test]
fn monitor_opens_folded_and_info_keeps_session_and_ports(cx: &mut TestAppContext) {
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    app.update_in(&mut vcx, |app, _, _| app.right_panel_width.set(276.));
    open_monitor(&app, &mut vcx);

    let root_id = row_id(1, 100, 1000);
    let child_id = row_id(1, 101, 1001);
    vcx.update(|window, _| {
        // The tool is one of the host's tools.
        assert!(window.try_find("tool-tab-monitor").is_some());
        // Folded at the Shell root: the root is the whole first paint and
        // carries the descendant count of its three children.
        let root = window.find(root_id.clone());
        assert_eq!(root.expanded(), Some(false));
        let count_id = format!("{root_id}-count");
        assert_eq!(window.find(count_id.clone()).label(), Some("3"));
        let name = window.find(format!("{root_id}-name"));
        assert!(name.bounds().size.width >= gpui_kit::px(36.));
        assert!(window.try_find(child_id.clone()).is_none());
    });

    // Info still answers for the same pane: its rows render there and the
    // process tree does not.
    app.update_in(&mut vcx, |app, window, cx| {
        app.set_right_panel_tab(RightPanelTab::Info, window, cx);
    });
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert!(window.try_find("panel-info-row-0").is_some());
        assert!(window.try_find(root_id.clone()).is_none());
    });
}

#[gpui_kit::test]
fn expanding_filtering_and_sorting_drive_the_tree(cx: &mut TestAppContext) {
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);

    let root_id = row_id(1, 100, 1000);
    let make_id = row_id(1, 101, 1001);
    let cc_id = row_id(1, 102, 1002);
    let node_id = row_id(1, 103, 1003);

    // Expand the root: both children appear; the grandchild stays folded.
    let chevron_id = format!("{root_id}-chevron");
    vcx.update(|window, cx| window.click(chevron_id.clone(), cx));
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert_eq!(window.find(root_id.clone()).expanded(), Some(true));
        assert!(window.try_find(make_id.clone()).is_some());
        assert!(window.try_find(node_id.clone()).is_some());
        assert!(window.try_find(cc_id.clone()).is_none());
    });

    // Filter by name: only the matching path shows, ancestors revealed.
    set_filter(&app, &mut vcx, "cc");
    vcx.update(|window, _| {
        assert!(window.try_find(cc_id.clone()).is_some());
        assert!(window.try_find(make_id.clone()).is_some());
        assert!(window.try_find(node_id.clone()).is_none());
    });

    // Clear: the expansion stored before the filter is back.
    set_filter(&app, &mut vcx, "");
    vcx.update(|window, _| {
        assert!(window.try_find(node_id.clone()).is_some());
        assert!(
            window.try_find(cc_id.clone()).is_none(),
            "make still folded"
        );
    });

    // Sort by CPU: the header marks it; the second sample's percentages are
    // what the rows order by.
    vcx.update(|window, cx| window.click("monitor-sort-cpu", cx));
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert_eq!(window.find("monitor-sort-cpu").label(), Some("CPU ↓"));
    });
    repoll(&mut vcx);
    app.update_in(&mut vcx, |app, _window, _cx| {
        assert_eq!(app.monitor.sort, super::panel_monitor::MonitorSort::Cpu);
    });
}

#[gpui_kit::test]
fn selection_survives_refreshes_but_not_pid_reuse(cx: &mut TestAppContext) {
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);

    // Expand the root so the child row exists to select.
    let root_id = row_id(1, 100, 1000);
    let chevron_id = format!("{root_id}-chevron");
    vcx.update(|window, cx| window.click(chevron_id, cx));
    settle(&mut vcx);

    let node_id = row_id(1, 103, 1003);
    // Select `node`, then land a fresh snapshot of the same tree: the
    // selection holds by process identity.
    vcx.update(|window, cx| window.click(node_id.clone(), cx));
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert_eq!(window.find(node_id.clone()).selected(), Some(true));
    });
    repoll(&mut vcx);
    vcx.update(|window, _| {
        assert_eq!(window.find(node_id.clone()).selected(), Some(true));
    });

    // The pid is reused by another process (new birth stamp): the selection
    // must not follow it onto the newcomer.
    let mut reused = tree_one();
    for p in &mut reused.procs {
        if p.pid == 103 {
            p.started = Some(9999);
        }
    }
    fixture.procs.lock().unwrap().insert(1, Some(reused));
    repoll(&mut vcx);
    let newcomer_id = row_id(1, 103, 9999);
    vcx.update(|window, _| {
        assert_eq!(
            window.find(newcomer_id.clone()).selected(),
            Some(false),
            "a reused pid does not inherit the selection"
        );
    });
}

#[gpui_kit::test]
fn two_panes_sharing_a_directory_keep_separate_trees(cx: &mut TestAppContext) {
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    fixture.procs.lock().unwrap().insert(2, Some(tree_two()));
    let (app, mut vcx, mut streams) = test_window::harness_with_tabs(cx, 2);
    // Both panes report the same directory: the trees must still be per pane.
    let shared = PathBuf::from("/tmp/monitor-shared");
    for stream in streams.iter_mut() {
        DaemonMsg::Cwd(shared.clone()).encode(stream).unwrap();
    }
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);

    let one_root = row_id(1, 100, 1000);
    let two_root = row_id(2, 200, 2000);
    vcx.update(|window, _| {
        assert!(window.try_find(one_root.clone()).is_some());
        assert!(window.try_find(two_root.clone()).is_none());
    });

    vcx.dispatch_action(lyrel_ui_base::actions::SelectNextTab);
    settle(&mut vcx);
    vcx.update(|window, _| {
        assert!(window.try_find(two_root.clone()).is_some());
        assert!(window.try_find(one_root.clone()).is_none());
        // The host line names the fixture host for this pane too.
        assert!(window.find("monitor-host-line").label().is_some());
    });
}

/// A managed remote pane owns a remote workspace even when its link is
/// gone: the host line must keep naming that machine rather than falling
/// back to this client while the tiles say Disconnected.
#[gpui_kit::test]
fn a_disconnected_managed_remote_keeps_its_host_label(cx: &mut TestAppContext) {
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);
    let target = RemoteTarget::Alias {
        alias: "monitor-fixture".into(),
    };
    let local = crate::ui::remote_connect::client_hostname();
    vcx.update(|window, _| {
        let element = window.find("monitor-host-line");
        let label = element.label().unwrap();
        assert!(label.contains("monitor-fixture"));
        assert_ne!(label, local);
    });

    // Drop the link: the shared host object is gone, the workspace is not.
    vcx.update(|_, cx| {
        let _ = HostRegistry::remove(cx, target.host_id());
    });
    settle(&mut vcx);
    vcx.update(|window, _| {
        let element = window.find("monitor-host-line");
        let label = element.label().unwrap();
        assert!(
            label.contains("monitor-fixture"),
            "a dropped link must not relabel the pane as this client: {label}"
        );
        assert_ne!(label, local);
    });
}

#[gpui_kit::test]
fn sources_are_marked_heuristic_and_unavailable(cx: &mut TestAppContext) {
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);

    // A local-pty walk: no marker.
    vcx.update(|window, _| assert!(window.try_find("monitor-source-note").is_none()));

    // An ssh-from-shell pane: the list is near-side only and says so.
    let mut near_side = tree_one();
    near_side.context = Some(PaneContext {
        local_pty: true,
        remote: Some(RemoteContext {
            kind: RemoteKind::Ssh,
            argv: vec!["ssh".into(), "dev".into()],
            target: "dev".into(),
        }),
        ..Default::default()
    });
    fixture.procs.lock().unwrap().insert(1, Some(near_side));
    repoll(&mut vcx);
    vcx.update(|window, _| {
        let note = window.find("monitor-source-note");
        assert_eq!(note.label(), Some(t_heuristic()));
    });

    // The host stops answering: the unavailable marker replaces the list.
    fixture.procs.lock().unwrap().insert(1, None);
    repoll(&mut vcx);
    let root_id = row_id(1, 100, 1000);
    vcx.update(|window, _| {
        let note = window.find("monitor-source-note");
        assert_eq!(note.label(), Some(t_unavailable()));
        assert!(window.try_find(root_id.clone()).is_none());
    });
}

fn t_heuristic() -> &'static str {
    lyrel_ui_base::i18n::t(lyrel_ui_base::i18n::L10nKey::MonitorProcsHeuristic)
}

fn t_unavailable() -> &'static str {
    lyrel_ui_base::i18n::t(lyrel_ui_base::i18n::L10nKey::MonitorProcsUnavailable)
}

fn end_target(pid: u32, name: &str, started: u64) -> crate::daemon::protocol::EndProcessTarget {
    crate::daemon::protocol::EndProcessTarget {
        pid,
        name: name.into(),
        started: Some(started),
    }
}

/// The verified scope for ending `make` (101) in tree_one: its child `cc`
/// (102) first, the target itself last — the order the daemon's complete
/// walk produces, and the order execute must carry.
fn make_plan() -> EndProcessPlan {
    EndProcessPlan {
        targets: vec![end_target(102, "cc", 1002), end_target(101, "make", 1001)],
        complete: true,
    }
}

fn request_end(
    app: &gpui_kit::Entity<crate::ui::app::LyrelApp>,
    vcx: &mut VisualTestContext,
    key: super::panel_monitor::ProcKey,
    tree: bool,
) {
    app.update_in(vcx, |app, window, cx| {
        app.monitor_request_end(key, tree, window, cx);
    });
    settle(vcx);
}

#[gpui_kit::test]
fn ending_a_process_confirms_the_verified_scope_then_executes_it(cx: &mut TestAppContext) {
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    *fixture.plan_answer.lock().unwrap() = Some(Some(Ok(make_plan())));
    *fixture.outcomes.lock().unwrap() = Some(vec![
        crate::daemon::protocol::EndProcessOutcome {
            pid: 102,
            name: "cc".into(),
            state: crate::daemon::protocol::EndProcessState::Ended,
        },
        crate::daemon::protocol::EndProcessOutcome {
            pid: 101,
            name: "make".into(),
            state: crate::daemon::protocol::EndProcessState::Ended,
        },
    ]);
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);

    // Expand the root, select `make`, and ask to end the tree.
    let root_id = row_id(1, 100, 1000);
    vcx.update(|window, cx| window.click(format!("{root_id}-chevron"), cx));
    settle(&mut vcx);
    let make_id = row_id(1, 101, 1001);
    vcx.update(|window, cx| window.click(make_id.clone(), cx));
    settle(&mut vcx);

    request_end(
        &app,
        &mut vcx,
        super::panel_monitor::ProcKey {
            pid: 101,
            started: Some(1001),
        },
        true,
    );

    // The plan went to the owning host with the row's exact identity.
    assert_eq!(
        fixture.plans.lock().unwrap().as_slice(),
        [(1, 101, Some(1001))],
        "the plan request names the pane, the pid, and the birth stamp"
    );
    // The confirmation names the target and the scope the daemon verified.
    let (msg, detail) = vcx
        .pending_prompt()
        .expect("the confirm dialog must be up before anything is signaled");
    assert!(msg.contains("make"), "the title names the target: {msg}");
    assert!(
        detail.contains("cc (102)") && detail.contains("make (101)"),
        "the body lists the scope the daemon verified: {detail}"
    );
    vcx.simulate_prompt_answer("End Process");
    settle(&mut vcx);

    let executed = fixture.executed.lock().unwrap();
    assert_eq!(executed.len(), 1, "exactly one execute request");
    let (pane, scope) = &executed[0];
    assert_eq!(*pane, 1);
    assert_eq!(
        scope.as_slice(),
        [
            ProcIdentity {
                pid: 102,
                started: Some(1002)
            },
            ProcIdentity {
                pid: 101,
                started: Some(1001)
            },
        ],
        "the tree action carries the whole confirmed scope, deepest first"
    );
}

#[gpui_kit::test]
fn ending_a_single_process_executes_only_the_target(cx: &mut TestAppContext) {
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    // The plan for `make` names its child `cc` first — the deepest-first
    // order a live walk produces. The single action must still confirm and
    // execute only `make`'s own identity: a scope built from the plan's
    // front row would name the child.
    *fixture.plan_answer.lock().unwrap() = Some(Some(Ok(make_plan())));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);

    let root_id = row_id(1, 100, 1000);
    vcx.update(|window, cx| window.click(format!("{root_id}-chevron"), cx));
    settle(&mut vcx);
    let make_id = row_id(1, 101, 1001);
    vcx.update(|window, cx| window.click(make_id.clone(), cx));
    settle(&mut vcx);

    request_end(
        &app,
        &mut vcx,
        super::panel_monitor::ProcKey {
            pid: 101,
            started: Some(1001),
        },
        false,
    );
    assert!(vcx.has_pending_prompt(), "the single action confirms too");
    vcx.simulate_prompt_answer("End Process");
    settle(&mut vcx);

    let executed = fixture.executed.lock().unwrap();
    assert_eq!(executed.len(), 1);
    assert_eq!(
        executed[0].1.as_slice(),
        [ProcIdentity {
            pid: 101,
            started: Some(1001)
        }],
        "the single action carries the target's own confirmed identity"
    );
    assert!(
        executed[0].1.iter().all(|id| id.pid != 102),
        "a child named by the deepest-first plan must never be executed by the single action"
    );
}

#[gpui_kit::test]
fn a_refused_or_incomplete_plan_executes_nothing(cx: &mut TestAppContext) {
    // Refused: the daemon answered, and its answer was "this row is stale".
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    *fixture.plan_answer.lock().unwrap() = Some(Some(Err(
        "process 101 no longer matches the confirmed identity".into(),
    )));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);
    request_end(
        &app,
        &mut vcx,
        super::panel_monitor::ProcKey {
            pid: 101,
            started: Some(1001),
        },
        false,
    );
    assert_eq!(fixture.executed.lock().unwrap().len(), 0);
    drop(app);

    // Incomplete, tree: the walk never finished, so the tree scope cannot be
    // confirmed — refused, nothing executes.
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    *fixture.plan_answer.lock().unwrap() = Some(Some(Ok(EndProcessPlan {
        complete: false,
        ..make_plan()
    })));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);
    request_end(
        &app,
        &mut vcx,
        super::panel_monitor::ProcKey {
            pid: 101,
            started: Some(1001),
        },
        true,
    );
    assert_eq!(fixture.executed.lock().unwrap().len(), 0);
    drop(app);

    // Incomplete, single: the walk never finished, but the single action
    // covers only the target's own identity, which the daemon did stamp —
    // it stays available and executes exactly that identity.
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    *fixture.plan_answer.lock().unwrap() = Some(Some(Ok(EndProcessPlan {
        complete: false,
        ..make_plan()
    })));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);
    request_end(
        &app,
        &mut vcx,
        super::panel_monitor::ProcKey {
            pid: 101,
            started: Some(1001),
        },
        false,
    );
    assert!(vcx.has_pending_prompt(), "the single action still confirms");
    vcx.simulate_prompt_answer("End Process");
    settle(&mut vcx);
    assert_eq!(
        fixture.executed.lock().unwrap().as_slice(),
        [(
            1,
            vec![ProcIdentity {
                pid: 101,
                started: Some(1001)
            }]
        )],
        "the single action stays available on an incomplete subtree"
    );
    drop(app);

    // A child row the daemon could not stamp: the tree action still cannot
    // name its whole extent, while the single action on the stamped target
    // remains available.
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    *fixture.plan_answer.lock().unwrap() = Some(Some(Ok(EndProcessPlan {
        targets: vec![
            crate::daemon::protocol::EndProcessTarget {
                pid: 102,
                name: "cc".into(),
                started: None,
            },
            end_target(101, "make", 1001),
        ],
        ..make_plan()
    })));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);
    request_end(
        &app,
        &mut vcx,
        super::panel_monitor::ProcKey {
            pid: 101,
            started: Some(1001),
        },
        true,
    );
    assert_eq!(fixture.executed.lock().unwrap().len(), 0);
    request_end(
        &app,
        &mut vcx,
        super::panel_monitor::ProcKey {
            pid: 101,
            started: Some(1001),
        },
        false,
    );
    assert!(vcx.has_pending_prompt(), "the single action still confirms");
    vcx.simulate_prompt_answer("End Process");
    settle(&mut vcx);
    assert_eq!(
        fixture.executed.lock().unwrap().as_slice(),
        [(
            1,
            vec![ProcIdentity {
                pid: 101,
                started: Some(1001)
            }]
        )],
        "an unstamped child never blocks the single action on its stamped target"
    );
    drop(app);

    // Unsupported: the host seam answers `None` — a peer too old for the
    // request. The UI asked; the answer produced no execute and no crash.
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);
    request_end(
        &app,
        &mut vcx,
        super::panel_monitor::ProcKey {
            pid: 101,
            started: Some(1001),
        },
        false,
    );
    assert_eq!(fixture.executed.lock().unwrap().len(), 0);
}

#[gpui_kit::test]
fn read_only_sources_send_no_end_process_request(cx: &mut TestAppContext) {
    // The pane's shell is running ssh: real rows, no vouch, no action.
    let fixture = Fixture::default();
    let mut near_side = tree_one();
    near_side.context = Some(PaneContext {
        local_pty: true,
        remote: Some(RemoteContext {
            kind: RemoteKind::Ssh,
            argv: vec!["ssh".into(), "dev".into()],
            target: "dev".into(),
        }),
        ..Default::default()
    });
    fixture.procs.lock().unwrap().insert(1, Some(near_side));
    *fixture.plan_answer.lock().unwrap() = Some(Some(Ok(make_plan())));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);
    request_end(
        &app,
        &mut vcx,
        super::panel_monitor::ProcKey {
            pid: 101,
            started: Some(1001),
        },
        false,
    );
    assert!(fixture.plans.lock().unwrap().is_empty());
    assert!(fixture.executed.lock().unwrap().is_empty());
    drop(app);

    // A row without a birth stamp names a pid, not a process: no action
    // either, whatever the source says.
    let fixture = Fixture::default();
    let mut unstamped = tree_one();
    unstamped.procs[1].started = None;
    fixture.procs.lock().unwrap().insert(1, Some(unstamped));
    *fixture.plan_answer.lock().unwrap() = Some(Some(Ok(make_plan())));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);
    request_end(
        &app,
        &mut vcx,
        super::panel_monitor::ProcKey {
            pid: 101,
            started: None,
        },
        false,
    );
    assert!(fixture.plans.lock().unwrap().is_empty());
    assert!(fixture.executed.lock().unwrap().is_empty());
}

#[gpui_kit::test]
fn two_panes_sharing_a_directory_scope_the_request_to_the_context_pane(cx: &mut TestAppContext) {
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    fixture.procs.lock().unwrap().insert(2, Some(tree_two()));
    *fixture.plan_answer.lock().unwrap() = Some(Some(Ok(EndProcessPlan {
        targets: vec![end_target(201, "python", 2001)],
        complete: true,
    })));
    let (app, mut vcx, mut streams) = test_window::harness_with_tabs(cx, 2);
    let shared = PathBuf::from("/tmp/monitor-shared");
    for stream in streams.iter_mut() {
        DaemonMsg::Cwd(shared.clone()).encode(stream).unwrap();
    }
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);

    // Pane 2 shows its own tree; ending its process asks about pane 2, and
    // pane 1's fixture answer is never touched.
    vcx.dispatch_action(lyrel_ui_base::actions::SelectNextTab);
    settle(&mut vcx);
    // The root renders folded: expand it so the `python` row exists to click.
    let root_id = row_id(2, 200, 2000);
    vcx.update(|window, cx| window.click(format!("{root_id}-chevron"), cx));
    settle(&mut vcx);
    let py_id = row_id(2, 201, 2001);
    vcx.update(|window, cx| window.click(py_id.clone(), cx));
    settle(&mut vcx);
    request_end(
        &app,
        &mut vcx,
        super::panel_monitor::ProcKey {
            pid: 201,
            started: Some(2001),
        },
        false,
    );
    assert!(vcx.has_pending_prompt());
    vcx.simulate_prompt_answer("End Process");
    settle(&mut vcx);
    assert_eq!(
        fixture.plans.lock().unwrap().as_slice(),
        [(2, 201, Some(2001))],
        "the request names the context pane, never a same-directory neighbor"
    );
    assert_eq!(
        fixture.executed.lock().unwrap().as_slice(),
        [(
            2,
            vec![ProcIdentity {
                pid: 201,
                started: Some(2001)
            }]
        )],
    );
}

#[gpui_kit::test]
fn process_confirmation_cannot_move_to_a_replacement_host(cx: &mut TestAppContext) {
    let original = Fixture::default();
    original.procs.lock().unwrap().insert(1, Some(tree_one()));
    *original.plan_answer.lock().unwrap() = Some(Some(Ok(make_plan())));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &original);
    open_monitor(&app, &mut vcx);
    request_end(
        &app,
        &mut vcx,
        super::panel_monitor::ProcKey {
            pid: 101,
            started: Some(1001),
        },
        false,
    );
    assert!(vcx.has_pending_prompt());

    let replacement = Fixture::default();
    replacement
        .procs
        .lock()
        .unwrap()
        .insert(1, Some(tree_one()));
    install_monitor_host(&app, &mut vcx, &replacement);
    settle(&mut vcx);
    vcx.simulate_prompt_answer("End Process");
    settle(&mut vcx);

    assert!(original.executed.lock().unwrap().is_empty());
    assert!(replacement.executed.lock().unwrap().is_empty());
}

#[gpui_kit::test]
fn context_menu_end_process_renders_and_triggers_confirmation(cx: &mut TestAppContext) {
    lyrel_ui_base::i18n::set_locale("en");
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(1, Some(tree_one()));
    *fixture.plan_answer.lock().unwrap() = Some(Some(Ok(EndProcessPlan {
        targets: vec![end_target(101, "make", 1001)],
        complete: true,
    })));
    *fixture.outcomes.lock().unwrap() = Some(vec![EndProcessOutcome {
        pid: 101,
        name: "make".into(),
        state: crate::daemon::protocol::EndProcessState::Ended,
    }]);

    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);

    let root_id = row_id(1, 100, 1000);
    vcx.update(|window, cx| window.click(format!("{root_id}-chevron"), cx));
    settle(&mut vcx);

    let make_id = row_id(1, 101, 1001);
    vcx.update(|window, cx| {
        let pos = window.find(make_id.clone()).bounds().center();
        window.pointer_down(pos, gpui_kit::MouseButton::Right, cx);
        window.pointer_up(pos, gpui_kit::MouseButton::Right, cx);
    });
    settle(&mut vcx);

    let end_center = vcx.update(|window, _| {
        let end_item = window.find_by_label(lyrel_ui_base::i18n::t(
            lyrel_ui_base::i18n::L10nKey::MonitorActionEndProcess,
        ));
        assert_eq!(end_item.role(), Some(gpui_kit::Role::MenuItem));
        let tree_item = window.find_by_label(lyrel_ui_base::i18n::t(
            lyrel_ui_base::i18n::L10nKey::MonitorActionEndProcessTree,
        ));
        assert_eq!(tree_item.role(), Some(gpui_kit::Role::MenuItem));
        end_item.bounds().center()
    });

    vcx.update(|window, cx| {
        window.pointer_down(end_center, gpui_kit::MouseButton::Left, cx);
        window.pointer_up(end_center, gpui_kit::MouseButton::Left, cx);
    });
    settle(&mut vcx);

    assert!(
        vcx.has_pending_prompt(),
        "clicking End Process in the context menu must open the confirmation prompt"
    );
    vcx.simulate_prompt_answer("End Process");
    settle(&mut vcx);

    assert_eq!(
        fixture.executed.lock().unwrap().as_slice(),
        [(
            1,
            vec![ProcIdentity {
                pid: 101,
                started: Some(1001)
            }]
        )]
    );
}

#[gpui_kit::test]
fn native_ssh_pane_displays_ssh_host_label_in_monitor_header(cx: &mut TestAppContext) {
    lyrel_ui_base::i18n::set_locale("en");
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);

    let mut named_spec: crate::daemon::protocol::NativeSshSpec = serde_json::from_str(
        r#"{"host":"10.0.0.42","port":22,"user":"deploy","auth_mode":"auto"}"#,
    )
    .expect("minimal NativeSshSpec");
    named_spec.display_name = Some("prod-web".into());

    app.update_in(&mut vcx, |app, window, cx| {
        let leaf = app.tabs[0].detail_pane(window, cx).unwrap();
        leaf.update(cx, |view, _| {
            view.set_restored_ssh_spec(Some(Box::new(named_spec)));
        });
        app.right_panel.procs_pane = Some(1);
        app.set_right_panel_tab(RightPanelTab::Monitor, window, cx);
    });
    settle(&mut vcx);

    vcx.update(|window, _| {
        let element = window.find("monitor-host-line");
        let label = element.label().unwrap();
        assert_eq!(label, "prod-web");
        assert_ne!(
            label,
            lyrel_ui_base::i18n::t(lyrel_ui_base::i18n::L10nKey::MonitorScopeCurrentPane)
        );
    });

    // Without display_name, fall back to user@host.
    let unnamed_spec: crate::daemon::protocol::NativeSshSpec = serde_json::from_str(
        r#"{"host":"staging.internal","port":22,"user":"dev","auth_mode":"auto"}"#,
    )
    .expect("minimal NativeSshSpec");
    app.update_in(&mut vcx, |app, window, cx| {
        let leaf = app.tabs[0].detail_pane(window, cx).unwrap();
        leaf.update(cx, |view, _| {
            view.set_restored_ssh_spec(Some(Box::new(unnamed_spec)));
        });
        cx.notify();
    });
    settle(&mut vcx);

    vcx.update(|window, _| {
        let element = window.find("monitor-host-line");
        let label = element.label().unwrap();
        assert_eq!(label, "dev@staging.internal");
        assert_ne!(
            label,
            lyrel_ui_base::i18n::t(lyrel_ui_base::i18n::L10nKey::MonitorScopeCurrentPane)
        );
    });
}

/// A real control client and Host server with an explicit release for each
/// whole-host sample. The local and remote fixtures use the same daemon identity.
struct HostProcessServer {
    client: Arc<ControlClient>,
    remote: Option<Arc<RemoteHost>>,
    samples: mpsc::Receiver<HostSampleReply>,
    ends: Arc<Mutex<Vec<ProcIdentity>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl HostProcessServer {
    fn new(remote: Option<&RemoteTarget>, verified_host_pid: Option<u32>) -> Self {
        let (notify, samples) = mpsc::channel();
        let fixture = Fixture {
            host_samples: Some(notify),
            verified_host_pid,
            ..Fixture::default()
        };
        let ends = fixture.host_ends.clone();
        let host = Arc::new(MonitorHost {
            id: remote.map_or(HostId::LOCAL, RemoteTarget::host_id),
            inner: lyrel_core::host::local::shared(),
            fixture,
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        let thread = std::thread::spawn(move || {
            lyrel_core::host::server::serve(server, host).unwrap();
        });
        let hello = ControlHello::host_rpc("monitor-test", "test-window");
        let (client, remote) = match remote {
            Some(target) => {
                let host = RemoteHost::over_tcp(stream, &target.connection_key(), &hello).unwrap();
                (host.client().clone(), Some(host))
            }
            None => (
                Arc::new(ControlClient::over_tcp(stream, &hello, Box::new(|_| {})).unwrap()),
                None,
            ),
        };
        Self {
            client,
            remote,
            samples,
            ends,
            thread: Some(thread),
        }
    }

    fn install(&self, vcx: &mut VisualTestContext) {
        vcx.update(|_, cx| match &self.remote {
            Some(host) => {
                crate::ui::desktop_lookups::HostLinks::insert(cx, host.clone(), host.home());
            }
            None => {
                crate::ui::local_link::LocalLink::install_client_for_test(cx, self.client.clone());
            }
        });
        settle(vcx);
    }

    fn next_sample(&self) -> HostSampleReply {
        self.samples
            .recv_timeout(Duration::from_secs(3))
            .expect("expected a host process poll")
    }
}

impl Drop for HostProcessServer {
    fn drop(&mut self) {
        self.client.close();
        self.thread.take().unwrap().join().unwrap();
    }
}

fn host_process_sample(pid: u32, name: &str) -> HostProcs {
    // Both connections can report the same process key. Its selection must
    // still be retired, even when a connection to the same daemon is replaced.
    HostProcs {
        procs: vec![HostProcEntry {
            pid,
            name: name.into(),
            cpu_percent: 5.,
            rss: 4000,
            started: Some(12),
        }],
    }
}

fn wait_for_monitor(
    vcx: &mut VisualTestContext,
    mut ready: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        settle(vcx);
        if ready(vcx) {
            return;
        }
        assert!(Instant::now() < deadline, "Activity Monitor did not settle");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn wait_for_host_row(vcx: &mut VisualTestContext, label: &str) {
    wait_for_monitor(vcx, |vcx| {
        vcx.update(|window, _| {
            window
                .try_find_by_label(label)
                .is_some_and(|row| row.visible())
        })
    });
}

fn wait_for_monitor_notification(vcx: &mut VisualTestContext, message: &str) {
    wait_for_monitor(vcx, |vcx| {
        vcx.update(|_, cx| {
            crate::ui::notification_history::history(cx)
                .read(cx)
                .records()
                .any(|record| record.message().contains(message))
        })
    });
}

fn open_host_end_prompt(vcx: &mut VisualTestContext, label: &str) {
    vcx.update(|window, cx| {
        let pos = window.find_by_label(label).bounds().center();
        window.pointer_down(pos, gpui_kit::MouseButton::Right, cx);
        window.pointer_up(pos, gpui_kit::MouseButton::Right, cx);
    });
    settle(vcx);
    vcx.update(|window, cx| {
        let pos = window
            .find_by_label(t(L10nKey::MonitorActionEndProcess))
            .bounds()
            .center();
        window.pointer_down(pos, gpui_kit::MouseButton::Left, cx);
        window.pointer_up(pos, gpui_kit::MouseButton::Left, cx);
    });
    settle(vcx);
    let (title, body) = vcx.pending_prompt().expect("End Process prompt");
    let (name, pid) = label.rsplit_once(' ').unwrap();
    assert!(title.contains(name));
    assert!(body.contains(pid));
}

fn host_process_connection_replaced(
    cx: &mut TestAppContext,
    remote: Option<RemoteTarget>,
    late: io::Result<HostProcs>,
) {
    let a = HostProcessServer::new(remote.as_ref(), None);
    let b = HostProcessServer::new(remote.as_ref(), None);
    assert_eq!(a.client.hello().instance, b.client.hello().instance);
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1200.), gpui_kit::px(900.)));
    if let Some(target) = &remote {
        point_monitor_panes(&app, &mut vcx, target);
    }
    a.install(&mut vcx);
    app.update_in(&mut vcx, |app, window, cx| {
        app.set_right_panel_tab(RightPanelTab::Monitor, window, cx);
    });
    settle(&mut vcx);
    a.next_sample()
        .send(Ok(host_process_sample(321, "original")))
        .unwrap();
    wait_for_host_row(&mut vcx, "original 321");
    open_host_end_prompt(&mut vcx, "original 321");
    vcx.update(|window, _| assert_eq!(window.find_by_label("original 321").selected(), Some(true)));

    repoll(&mut vcx);
    let from_a = a.next_sample();
    b.install(&mut vcx);
    vcx.update(|window, _| assert!(window.try_find_by_label("original 321").is_none()));
    b.next_sample()
        .send(Ok(host_process_sample(321, "replacement")))
        .unwrap();
    wait_for_host_row(&mut vcx, "replacement 321");
    from_a.send(late).unwrap();
    vcx.simulate_prompt_answer(t(L10nKey::MonitorActionEndProcess));
    wait_for_monitor_notification(&mut vcx, t(L10nKey::MonitorEndOwnerChanged));

    vcx.update(|window, _| {
        let row = window.find_by_label("replacement 321");
        assert!(row.visible());
        assert_ne!(row.selected(), Some(true));
        assert!(window.try_find_by_label("retired 321").is_none());
    });
    assert!(a.ends.lock().unwrap().is_empty());
    assert!(b.ends.lock().unwrap().is_empty());
}

#[gpui_kit::test]
fn host_process_rows_and_confirmation_retire_with_the_local_connection(cx: &mut TestAppContext) {
    host_process_connection_replaced(cx, None, Ok(host_process_sample(321, "retired")));
}

#[gpui_kit::test]
fn host_process_rows_and_confirmation_retire_with_the_remote_connection(cx: &mut TestAppContext) {
    host_process_connection_replaced(
        cx,
        Some(RemoteTarget::Alias {
            alias: "monitor-process-replacement".into(),
        }),
        Err(io::Error::other("retired host process query failed")),
    );
}

#[cfg(windows)]
#[gpui_kit::test]
fn host_process_confirmation_rejects_a_stale_birth_stamp(cx: &mut TestAppContext) {
    use std::os::windows::process::CommandExt as _;
    use std::process::{Child, Command, Stdio};

    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let mut child = ChildGuard(
        Command::new("cmd.exe")
            .args(["/d", "/c", "pause"])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let pid = child.0.id();
    let server = HostProcessServer::new(None, Some(pid));
    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1200.), gpui_kit::px(900.)));
    server.install(&mut vcx);
    app.update_in(&mut vcx, |app, window, cx| {
        app.set_right_panel_tab(RightPanelTab::Monitor, window, cx);
    });
    settle(&mut vcx);
    server
        .next_sample()
        .send(Ok(host_process_sample(pid, "stale-sample")))
        .unwrap();
    let label = format!("stale-sample {pid}");
    wait_for_host_row(&mut vcx, &label);
    open_host_end_prompt(&mut vcx, &label);
    vcx.simulate_prompt_answer(t(L10nKey::MonitorActionEndProcess));
    wait_for_monitor_notification(&mut vcx, t(L10nKey::MonitorEndStale));
    assert!(child.0.try_wait().unwrap().is_none());
    assert_eq!(
        *server.ends.lock().unwrap(),
        [ProcIdentity {
            pid,
            started: Some(12),
        }]
    );

    // Hide the Host view through the actual scope control and advance past
    // the next scheduled whole-host poll.
    vcx.update(|window, cx| window.click("monitor-scope-pane", cx));
    settle(&mut vcx);
    repoll(&mut vcx);
    assert!(matches!(
        server.samples.recv_timeout(Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
}

#[gpui_kit::test]
fn adaptive_tree_disclosure_animates_reverses_steps_down_and_respects_off(cx: &mut TestAppContext) {
    use lyrel_core::core::config::MotionPreference;
    use lyrel_ui_base::config::Config;

    let set_motion = |vcx: &mut VisualTestContext, pref: MotionPreference| {
        vcx.update(|_, cx| {
            cx.global_mut::<Config>().motion_preference = pref;
            crate::ui::motion::apply(cx);
        });
        vcx.run_until_parked();
    };

    // Build a tree with two shell roots:
    // - pid 100 ("small-sh") with 4 direct children (<= 20 -> 160ms base)
    // - pid 200 ("large-sh") with 25 direct children (> 20 -> 90ms base)
    let mut procs = vec![entry(100, "small-sh", 0, 1000, 50_000_000, 1_000_000_000)];
    for i in 0..4u32 {
        procs.push(entry(
            110 + i,
            &format!("worker-{i}"),
            1,
            1010 + u64::from(i),
            10_000_000,
            100_000_000,
        ));
    }
    procs.push(entry(200, "large-sh", 0, 2000, 60_000_000, 1_000_000_000));
    for i in 0..25u32 {
        procs.push(entry(
            210 + i,
            &format!("job-{i}"),
            1,
            2010 + u64::from(i),
            10_000_000,
            100_000_000,
        ));
    }
    let fixture = Fixture::default();
    fixture.procs.lock().unwrap().insert(
        1,
        Some(PaneProcs {
            procs,
            context: Some(PaneContext {
                local_pty: true,
                ..Default::default()
            }),
            ..Default::default()
        }),
    );

    let (app, mut vcx, _streams) = test_window::harness_with_tabs(cx, 1);
    vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1200.), gpui_kit::px(900.)));
    set_motion(&mut vcx, MotionPreference::Allow);
    install_monitor_host(&app, &mut vcx, &fixture);
    open_monitor(&app, &mut vcx);

    let small_chevron = format!("{}-chevron", row_id(1, 100, 1000));
    let small_subtree = "monitor-subtree-1-100-s1000";
    let large_chevron = format!("{}-chevron", row_id(1, 200, 2000));
    let large_subtree = "monitor-subtree-1-200-s2000";

    // 1. Expand small root (<= 20 rows -> 160ms): animates smoothly, intermediate height at 40ms.
    vcx.update(|window, cx| window.click(small_chevron.clone(), cx));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.simulate_next_frame(cx) > 0,
            "small monitor subtree must schedule animation frames on expand"
        );
    });
    vcx.executor().advance_clock(Duration::from_millis(40));
    let mid_h = vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        f32::from(window.find(small_subtree).bounds().size.height)
    });
    let full_small_h = 4.0 * crate::ui::right_panel::PROC_ROW_H;
    assert!(
        mid_h > 1.0 && mid_h < full_small_h - 1.0,
        "small subtree height at 40ms should be strictly intermediate (got {mid_h}, full {full_small_h})"
    );

    // 2. Mid-flight reversal: collapse again at 40ms -> reverses smoothly from sampled height and settles to 0 frames.
    vcx.update(|window, cx| window.click(small_chevron.clone(), cx));
    let rev_h = vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.simulate_next_frame(cx) > 0,
            "mid-flight reversal must remain animated"
        );
        f32::from(window.find(small_subtree).bounds().size.height)
    });
    assert!(
        (rev_h - mid_h).abs() < 4.0,
        "reversal should start near sampled height ({rev_h} vs {mid_h})"
    );
    vcx.executor().advance_clock(Duration::from_millis(200));
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "reversed collapse must settle with 0 idle frames"
        );
        assert!(
            window.try_find(small_subtree).is_none(),
            "collapsed subtree must unmount once settled"
        );
    });

    // 3. Re-expand small root (<= 20 rows): still animating at 100ms, settled by 170ms.
    vcx.update(|window, cx| window.click(small_chevron.clone(), cx));
    vcx.update(|window, cx| {
        window.render_frame(cx);
    });
    vcx.executor().advance_clock(Duration::from_millis(100));
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert!(
            window.simulate_next_frame(cx) > 0,
            "<= 20 rows (160ms) must still be animating at 100ms"
        );
    });
    vcx.executor().advance_clock(Duration::from_millis(80));
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "<= 20 rows must settle by 180ms with 0 idle frames"
        );
    });

    // 4. Expand large root (> 20 rows -> 90ms adaptive step-down): already settled at 100ms.
    vcx.update(|window, cx| window.click(large_chevron.clone(), cx));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.simulate_next_frame(cx) > 0);
    });
    vcx.executor().advance_clock(Duration::from_millis(100));
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "> 20 rows (90ms adaptive step-down) must already be settled at 100ms"
        );
        assert!(window.try_find(large_subtree).is_some());
    });

    // 5. Under Off (Reduce), toggling settles in 0 animation frames immediately.
    set_motion(&mut vcx, MotionPreference::Reduce);
    vcx.update(|window, cx| window.click(small_chevron.clone(), cx));
    vcx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.simulate_next_frame(cx),
            0,
            "Off must schedule 0 frames on monitor disclosure collapse"
        );
        assert!(window.try_find(small_subtree).is_none());
    });
}
