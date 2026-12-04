//! Activity Monitor — whole-host processes and the context pane's process tree.
//!
//! The tree moved out of Info, which keeps its Session and Ports sections.
//! Both readers share the one `RightPanelState::procs` snapshot and its
//! poll; this module only owns what the monitor adds on top of it — the
//! filter field, sibling ordering, and the expanded/selected sets — all
//! keyed by process identity, never by list position.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, Entity, EntityId, IntoElement, MouseButton, Subscription, Task, Window,
    div, prelude::*, px, rems,
};

use crate::daemon::control::{ControlClient, ControlRequest, feature};
use crate::daemon::protocol::{
    HostProcEntry, HostProcs, PaneContext, PaneProcs, ProcEntry, ProcIdentity,
};
use crate::ui::app::LyrelApp;
use crate::ui::host_metrics::MetricsSource;
use crate::ui::proc_usage::{CPU_W, CpuTracker, MEM_W};
use crate::ui::right_panel::{
    HEADING, META, PROC_INDENT, PROC_ROW_H, ROW_FILL_RADIUS, ROW_INSET, SECTION_GAP, TEXT,
    TEXT_INSET,
};
use crate::ui::window_chrome::CONTENT_INSET;
use lyrel_core::host::HostId;
use lyrel_ui_base::host_ops::SharedHost;
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};
use lyrel_ui_base::scrollbar::with_vertical_scrollbar;
use lyrel_ui_base::session::WorkspaceStore;

const HOST_PROCS_INTERVAL: Duration = Duration::from_secs(2);

/// Which process list the Activity Monitor displays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum MonitorProcScope {
    /// Whole-host top processes (default).
    #[default]
    Host,
    /// Current context pane's shell process tree.
    Pane,
}

#[derive(Clone, Debug, PartialEq)]
enum HostProcsState {
    Waiting,
    Ready(Arc<HostProcs>),
    Unavailable,
}

struct HostProcsView {
    host: HostId,
    source: Option<MetricsSource>,
    state: HostProcsState,
    selected: Option<ProcKey>,
    _poll: Option<Task<()>>,
}

impl HostProcsView {
    fn new(host: HostId, source: Option<MetricsSource>, cx: &mut Context<Self>) -> Self {
        let connection = source.clone().filter(MetricsSource::supports_host_procs);
        let state = if connection.is_some() {
            HostProcsState::Waiting
        } else {
            HostProcsState::Unavailable
        };
        let poll = connection.map(|connection| {
            cx.spawn(async move |this, cx| {
                while cx.update(|cx| Self::is_current_source(host, &connection, cx)) {
                    let query = connection.clone();
                    let Some(result) =
                        lyrel_ui_base::host_ops::off_thread(move || query.host_procs()).await
                    else {
                        return;
                    };
                    let landed = this.update(cx, |view, cx| {
                        if !Self::is_current_source(host, &connection, cx) {
                            // Let the window pick up the replacement even when
                            // this was its last outstanding request.
                            cx.notify();
                            return false;
                        }
                        let next = match result {
                            Ok(procs) => HostProcsState::Ready(Arc::new(procs)),
                            Err(_) => HostProcsState::Unavailable,
                        };
                        if view.state != next {
                            view.state = next;
                            cx.notify();
                        }
                        true
                    });
                    if !matches!(landed, Ok(true)) {
                        return;
                    }
                    cx.background_executor().timer(HOST_PROCS_INTERVAL).await;
                }
                let _ = this.update(cx, |_, cx| cx.notify());
            })
        });
        Self {
            host,
            source,
            state,
            selected: None,
            _poll: poll,
        }
    }

    fn matches_source(&self, host: HostId, source: Option<&MetricsSource>) -> bool {
        self.host == host
            && match (&self.source, source) {
                (Some(previous), Some(current)) => previous.same_connection(current),
                (None, None) => true,
                _ => false,
            }
    }

    fn is_current_source(host: HostId, source: &MetricsSource, cx: &mut gpui_kit::App) -> bool {
        MetricsSource::get(host, cx)
            .is_some_and(|current| current.is_connected() && source.same_connection(&current))
    }
}

struct ProcessControlTarget {
    pane: u64,
    generation: u64,
    host: Option<SharedHost>,
    local_client: Option<Arc<ControlClient>>,
}

impl ProcessControlTarget {
    fn is_current(&self, app: &LyrelApp, window: &Window, cx: &mut gpui_kit::App) -> bool {
        let Some(active) = app.pane_forward_ctx(window, cx) else {
            return false;
        };
        self.generation == app.right_panel.procs_gen
            && active.pane_id == self.pane
            && match (&self.host, active.host) {
                (Some(planned), Some(current)) => Arc::ptr_eq(planned, &current),
                (None, None) => self.local_client.as_ref().is_some_and(|planned| {
                    crate::ui::local_link::LocalLink::client(cx)
                        .is_some_and(|current| Arc::ptr_eq(planned, &current))
                }),
                _ => false,
            }
    }
}

/// The trustworthy identity of one process row across snapshots.
///
/// The pid alone can be reused by whichever process the kernel assigns it
/// next, so the daemon's birth stamp (`ProcEntry::started`) is part of the
/// key: selection and expansion follow the process, never a reused pid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ProcKey {
    pub(crate) pid: u32,
    pub(crate) started: Option<u64>,
}

impl ProcKey {
    fn of(entry: &ProcEntry) -> Self {
        Self {
            pid: entry.pid,
            started: entry.started,
        }
    }
}

/// Sibling ordering for the tree. Sorting never crosses a parent boundary:
/// it re-orders one generation at a time, so parentage stays readable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum MonitorSort {
    /// The walk's own order — ascending pid within each generation.
    #[default]
    Tree,
    Cpu,
    Memory,
}

impl MonitorSort {
    /// What a click on `column`'s header selects: that column's order, or
    /// back to the tree when the tree already sorts by it.
    fn cycle(self, column: MonitorSort) -> MonitorSort {
        match self == column {
            true => MonitorSort::Tree,
            false => column,
        }
    }

    fn name(self) -> &'static str {
        match self {
            MonitorSort::Tree => "tree",
            MonitorSort::Cpu => "cpu",
            MonitorSort::Memory => "memory",
        }
    }
}

/// What the Activity Monitor adds to the shared process snapshot.
pub(crate) struct MonitorState {
    /// The name/PID filter field.
    pub(crate) input: gpui_kit::Entity<InputState>,
    pub(crate) scope: MonitorProcScope,
    pub(crate) sort: MonitorSort,
    pub(crate) host_sort: MonitorSort,
    /// The shared resource-trend window the CPU/RAM tiles chart.
    pub(crate) range: crate::ui::host_metrics::MetricsRange,
    /// Demand-driven snapshot and selection for the connection on screen.
    host_procs_view: Option<Entity<HostProcsView>>,
    /// Branches the user has opened. A node not in the set renders folded,
    /// with its descendant count — the Shell root included, so the first
    /// paint is one row.
    expanded: HashSet<ProcKey>,
    /// The row last selected, kept across refreshes as long as the pane
    /// stays the same.
    selected: Option<ProcKey>,
    /// The pane `expanded`/`selected` belong to. A pane switch resets both.
    pane: Option<u64>,
    /// Bumped on pane/owner changes so newly attached process trees start
    /// settled without animating against stale disclosure keys.
    disclosure_epoch: u64,
    _input_sub: Subscription,
}

impl MonitorState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<LyrelApp>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(L10nKey::MonitorFilterPlaceholder))
        });
        let sub = cx.subscribe_in(&input, window, |_, _, ev, _, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            input,
            scope: MonitorProcScope::default(),
            sort: MonitorSort::Tree,
            host_sort: MonitorSort::Cpu,
            range: crate::ui::host_metrics::MetricsRange::default(),
            host_procs_view: None,
            expanded: HashSet::new(),
            selected: None,
            pane: None,
            disclosure_epoch: 0,
            _input_sub: sub,
        }
    }

    /// Point the per-pane state at `pane`, resetting expansion and selection
    /// when the pane changed. Called from the procs sync, the owner that
    /// already detects pane changes.
    pub(crate) fn pane_changed(&mut self, pane: u64) {
        if self.pane != Some(pane) {
            self.pane = Some(pane);
            self.expanded.clear();
            self.selected = None;
            self.disclosure_epoch = self.disclosure_epoch.wrapping_add(1);
        }
    }

    /// Drop expansion and selection while staying on the same pane: the tree
    /// changed owner (a different host instance answers for the pane id), so
    /// branch state from the previous owner is not trustworthy.
    pub(crate) fn reset_branches(&mut self) {
        self.expanded.clear();
        self.selected = None;
        self.disclosure_epoch = self.disclosure_epoch.wrapping_add(1);
    }

    /// A fresh snapshot landed; only keys that name a process, not just a
    /// pid, survive it — see [`prune_untrusted`].
    pub(crate) fn snapshot_landed(&mut self) {
        prune_untrusted(&mut self.selected, &mut self.expanded);
    }

    fn toggle(&mut self, key: ProcKey) {
        if !self.expanded.insert(key) {
            self.expanded.remove(&key);
        }
    }

    fn select(&mut self, key: ProcKey) {
        self.selected = Some(key);
    }

    fn filter(&self, cx: &gpui_kit::App) -> String {
        self.input.read(cx).value().to_string()
    }
}

/// One node of the pane's process tree, rebuilt from each snapshot. The
/// daemon sends a pre-order walk with depths, which is exactly what a
/// parent/child rebuild needs.
struct ProcNode {
    entry: ProcEntry,
    key: ProcKey,
    /// The node's position in the walk, so equal-sorting siblings keep their
    /// arrival order instead of flickering with the sort's instability.
    ord: usize,
    children: Vec<ProcNode>,
}

impl ProcNode {
    fn descendants(&self) -> usize {
        self.children
            .iter()
            .map(|child| 1 + child.descendants())
            .sum()
    }
}

fn build_tree(procs: &[ProcEntry]) -> Vec<ProcNode> {
    fn children_at(procs: &[ProcEntry], pos: &mut usize, depth: u8) -> Vec<ProcNode> {
        let mut out = Vec::new();
        while let Some(entry) = procs.get(*pos) {
            if entry.depth < depth {
                break;
            }
            let ord = *pos;
            *pos += 1;
            out.push(ProcNode {
                key: ProcKey::of(entry),
                children: children_at(procs, pos, entry.depth.saturating_add(1)),
                ord,
                entry: entry.clone(),
            });
        }
        out
    }
    let mut pos = 0;
    children_at(procs, &mut pos, 0)
}

/// Re-order siblings within each generation, parents first. `None` metrics
/// sort last — a number nobody reported is not a small number.
fn sort_tree(nodes: &mut [ProcNode], sort: MonitorSort, cpu: &CpuTracker) {
    if sort == MonitorSort::Tree {
        return;
    }
    for node in nodes.iter_mut() {
        sort_tree(&mut node.children, sort, cpu);
    }
    fn metric(node: &ProcNode, sort: MonitorSort, cpu: &CpuTracker) -> Option<f64> {
        match sort {
            MonitorSort::Tree => Some(node.ord as f64),
            MonitorSort::Cpu => cpu.percent(node.entry.pid),
            MonitorSort::Memory => node.entry.rss.map(|rss| rss as f64),
        }
    }
    fn cmp_desc(a: Option<f64>, b: Option<f64>) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (a, b) {
            (Some(a), Some(b)) => b.partial_cmp(&a).unwrap_or(Ordering::Equal),
            (None, None) => Ordering::Equal,
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
        }
    }
    nodes.sort_by(|a, b| {
        cmp_desc(metric(a, sort, cpu), metric(b, sort, cpu)).then(a.ord.cmp(&b.ord))
    });
}

/// Whether a row matches the filter: its name contains the text, or the
/// text is all digits and a prefix of its pid.
fn matches_filter(entry: &ProcEntry, filter: &str) -> bool {
    let filter = filter.trim().to_lowercase();
    if filter.is_empty() {
        return true;
    }
    if entry.name.to_lowercase().contains(&filter) {
        return true;
    }
    filter.chars().all(|c| c.is_ascii_digit()) && entry.pid.to_string().starts_with(&filter)
}

/// A row the tree renders this frame: the node, and — when the row hides a
/// folded branch — how many descendants sit under it.
struct VisibleRow<'a> {
    node: &'a ProcNode,
    folded: Option<usize>,
}

/// The rows to draw. With a filter, every match and every match's ancestor
/// shows, fully expanded — the filter owns expansion while it is set, and
/// the stored branch state is untouched, so clearing restores it. Without
/// one, the stored `expanded` set decides, and a folded branch reports its
/// descendant count.
fn visible_rows<'a>(
    roots: &'a [ProcNode],
    expanded: &HashSet<ProcKey>,
    filter: &str,
) -> Vec<VisibleRow<'a>> {
    let mut out = Vec::new();
    if filter.trim().is_empty() {
        fn walk<'a>(
            nodes: &'a [ProcNode],
            expanded: &HashSet<ProcKey>,
            out: &mut Vec<VisibleRow<'a>>,
        ) {
            for node in nodes {
                if node.children.is_empty() {
                    out.push(VisibleRow { node, folded: None });
                } else if expanded.contains(&node.key) {
                    out.push(VisibleRow { node, folded: None });
                    walk(&node.children, expanded, out);
                } else {
                    out.push(VisibleRow {
                        node,
                        folded: Some(node.descendants()),
                    });
                }
            }
        }
        walk(roots, expanded, &mut out);
        return out;
    }
    fn walk_filtered<'a>(
        nodes: &'a [ProcNode],
        filter: &str,
        out: &mut Vec<VisibleRow<'a>>,
    ) -> bool {
        let mut any = false;
        for node in nodes {
            let mut sub = Vec::new();
            let child_hit = walk_filtered(&node.children, filter, &mut sub);
            if matches_filter(&node.entry, filter) || child_hit {
                out.push(VisibleRow { node, folded: None });
                out.extend(sub);
                any = true;
            }
        }
        any
    }
    walk_filtered(roots, filter, &mut out);
    out
}

/// Counts visible rows under a parent process node given the current
/// `expanded` set, independent of whether the parent itself is expanded or
/// collapsing.
fn count_visible_monitor_children(nodes: &[ProcNode], expanded: &HashSet<ProcKey>) -> usize {
    nodes
        .iter()
        .map(|node| {
            1 + if !node.children.is_empty() && expanded.contains(&node.key) {
                count_visible_monitor_children(&node.children, expanded)
            } else {
                0
            }
        })
        .sum()
}

/// How much the process answer can be trusted, shown as an explicit marker
/// rather than letting a partial view read as the whole truth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcSource {
    /// The answering daemon named this machine as the pane's home: its walk
    /// is a verified picture of the pane's workload, and its End Process
    /// actions vouch for scopes and identities on it.
    Verified,
    /// Real processes, but not a verifiable picture of this pane's workload:
    /// either the near side of a connection the shell is running (`ssh` from
    /// a local shell), or the far-side sampling a native-SSH pane reports.
    Heuristic,
    /// A daemon from before `PaneContext` existed, which cannot say where the
    /// pane's session runs. Its processes are real, but without its vouch the
    /// actions stay read-only.
    Unconfirmed,
    /// The owning host could not be asked at all.
    Unavailable,
}

fn classify_source(unsupported: bool, procs: Option<&PaneProcs>) -> ProcSource {
    if unsupported {
        return ProcSource::Unavailable;
    }
    match procs.and_then(|p| p.context.as_ref()) {
        Some(PaneContext {
            local_pty: true,
            remote: None,
            ..
        }) => ProcSource::Verified,
        Some(_) => ProcSource::Heuristic,
        None => ProcSource::Unconfirmed,
    }
}

/// A key without a birth stamp names a pid, not a process — selection or an
/// open branch kept on one could follow a reused pid onto whatever replaced
/// it, which is exactly what the read-only heuristic sources cannot vouch
/// against. Only keys that carry `started` survive a refresh.
fn prune_untrusted(selected: &mut Option<ProcKey>, expanded: &mut HashSet<ProcKey>) {
    expanded.retain(|key| key.started.is_some());
    if selected.is_some_and(|key| key.started.is_none()) {
        *selected = None;
    }
}

/// Row geometry shared with the fixed header, so the sort controls sit over
/// the cells they order.
const CHEVRON_SLOT: f32 = 10.;
const CHEVRON_GAP: f32 = 6.;
const CELL_GAP: f32 = 6.;
const PID_W: f32 = 48.;

impl LyrelApp {
    fn host_procs_visible(&self) -> bool {
        self.right_panel_visible
            && matches!(
                self.right_panel_tab,
                lyrel_core::core::config::RightPanelTab::Monitor
            )
            && self.right_panel.procs_pane.is_some()
            && self.monitor.scope == MonitorProcScope::Host
    }

    /// Keep one sampler alive for the current connection while Host scope is visible.
    pub(crate) fn sync_host_procs(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.host_procs_visible() {
            self.monitor.host_procs_view = None;
            return;
        }
        let host = self.metric_host(window, cx);
        let source = MetricsSource::get(host, cx).filter(MetricsSource::is_connected);
        if self
            .monitor
            .host_procs_view
            .as_ref()
            .is_none_or(|view| !view.read(cx).matches_source(host, source.as_ref()))
        {
            self.monitor.host_procs_view = Some(cx.new(|cx| HostProcsView::new(host, source, cx)));
        }
    }

    fn active_host_procs(
        &self,
        owner: EntityId,
        window: &Window,
        cx: &mut gpui_kit::App,
    ) -> Option<&Entity<HostProcsView>> {
        let view = self.monitor.host_procs_view.as_ref()?;
        if view.entity_id() != owner || !self.host_procs_visible() {
            return None;
        }
        let host = self.metric_host(window, cx);
        let source = MetricsSource::get(host, cx).filter(MetricsSource::is_connected)?;
        view.read(cx)
            .matches_source(host, Some(&source))
            .then_some(view)
    }

    fn select_host_process(
        &mut self,
        owner: EntityId,
        key: ProcKey,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.active_host_procs(owner, window, cx) {
            view.update(cx, |view, cx| {
                view.selected = Some(key);
                cx.notify();
            });
        }
    }

    pub(crate) fn render_panel_monitor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = self.panel_title(t(L10nKey::PanelMonitorTitle), None, None, window, cx);
        let Some(pane_id) = self.right_panel.procs_pane else {
            return self.panel_scroll(
                self.panel_empty(
                    t(L10nKey::MonitorNoPane),
                    Some(t(L10nKey::MonitorNoPaneHint)),
                    cx,
                ),
                title,
            );
        };

        let scope = self.monitor.scope;
        let source = classify_source(
            self.right_panel.procs_unsupported,
            self.right_panel.procs.as_ref(),
        );
        let filter = self.monitor.filter(cx);
        let mono = cx.theme().mono_font_family.clone();
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border.opacity(0.45);
        let theme_bg = cx.theme().background;
        let theme_fg = cx.theme().foreground;
        let theme_muted_bg = cx.theme().muted.opacity(0.35);

        // The host label names the pane's own machine, from the pane's
        // stable route — not from whether a live shared host object is
        // around. A managed remote pane whose link dropped still owns a
        // remote workspace, and its label must not switch to this client
        // while the tiles beside it say Disconnected.
        let pane = self.context_pane(window, cx);
        let pane_is_remote = pane.as_ref().is_some_and(|leaf| {
            let view = leaf.read(cx);
            !view.host_id().is_local() || view.ssh_spec().is_some()
        });
        let (host_label, host_remote) = match pane_is_remote {
            true => {
                let label = pane
                    .as_ref()
                    .and_then(|leaf| {
                        let view = leaf.read(cx);
                        view.workspace()
                            .map(|w| {
                                WorkspaceStore::remote_ref(cx, w.workspace)
                                    .map(|remote| {
                                        crate::ui::desktop_lookups::route_label(cx, &remote)
                                    })
                                    .or_else(|| w.label.clone())
                                    .unwrap_or_else(|| w.target.to_string())
                            })
                            .or_else(|| {
                                view.ssh_spec().map(|spec| {
                                    spec.display_name
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_string)
                                        .unwrap_or_else(|| {
                                            if spec.user.is_empty() {
                                                spec.host.clone()
                                            } else {
                                                format!("{}@{}", spec.user, spec.host)
                                            }
                                        })
                                })
                            })
                            .or_else(|| {
                                view.remote_context()
                                    .map(|rc| rc.target)
                                    .filter(|t| !t.trim().is_empty())
                            })
                    })
                    .unwrap_or_else(|| t(L10nKey::MonitorScopeCurrentPane).to_string());
                (label, true)
            }
            false => (crate::ui::remote_connect::client_hostname(), false),
        };

        let active_sort = match scope {
            MonitorProcScope::Host => self.monitor.host_sort,
            MonitorProcScope::Pane => self.monitor.sort,
        };
        let header = self.monitor_header(scope, active_sort, muted, cx);

        let scope_switcher = h_flex()
            .id("monitor-scope-selector")
            .test_support()
            .flex_none()
            .items_center()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(6.))
            .bg(theme_muted_bg)
            .child({
                let selected = scope == MonitorProcScope::Host;
                div()
                    .id("monitor-scope-host")
                    .aria_label(t(L10nKey::MonitorScopeHost))
                    .test_support()
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(rems(11. / 16.))
                    .when(selected, |b| {
                        b.bg(theme_bg).font_weight(gpui_kit::FontWeight::MEDIUM)
                    })
                    .text_color(if selected { theme_fg } else { muted })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.monitor.scope = MonitorProcScope::Host;
                        this.sync_host_procs(window, cx);
                        cx.notify();
                    }))
                    .child(t(L10nKey::MonitorScopeHost))
            })
            .child({
                let selected = scope == MonitorProcScope::Pane;
                div()
                    .id("monitor-scope-pane")
                    .aria_label(t(L10nKey::MonitorScopeCurrentPane))
                    .test_support()
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(rems(11. / 16.))
                    .when(selected, |b| {
                        b.bg(theme_bg).font_weight(gpui_kit::FontWeight::MEDIUM)
                    })
                    .text_color(if selected { theme_fg } else { muted })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.monitor.scope = MonitorProcScope::Pane;
                        this.sync_host_procs(window, cx);
                        cx.notify();
                    }))
                    .child(t(L10nKey::MonitorScopeCurrentPane))
            });

        let procs_heading = h_flex()
            .id("monitor-procs-heading")
            .test_support()
            .px(px(TEXT_INSET))
            .pt(px(8.))
            .pb(px(4.))
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .text_size(rems(HEADING))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(muted)
                    .child(t(L10nKey::MonitorProcsTitle)),
            )
            .child(scope_switcher)
            .into_any_element();

        let body = match scope {
            MonitorProcScope::Host => {
                let host = self.metric_host(window, cx);
                let source = MetricsSource::get(host, cx).filter(MetricsSource::is_connected);
                let snapshot = self
                    .monitor
                    .host_procs_view
                    .as_ref()
                    .filter(|view| view.read(cx).matches_source(host, source.as_ref()))
                    .map(|view| {
                        let data = view.read(cx);
                        (view.entity_id(), data.state.clone(), data.selected)
                    });
                match snapshot {
                    None | Some((_, HostProcsState::Waiting, _)) => v_flex().into_any_element(),
                    Some((_, HostProcsState::Unavailable, _)) => self.panel_empty(
                        t(L10nKey::MonitorHostProcsUnavailable),
                        Some(t(L10nKey::MonitorHostProcsUnavailableHint)),
                        cx,
                    ),
                    Some((owner, HostProcsState::Ready(host_procs), selected)) => {
                        let filter_lower = filter.trim().to_lowercase();
                        let mut rows: Vec<&HostProcEntry> = host_procs
                            .procs
                            .iter()
                            .filter(|entry| {
                                if filter_lower.is_empty() {
                                    return true;
                                }
                                entry.name.to_lowercase().contains(&filter_lower)
                                    || (filter_lower.chars().all(|c| c.is_ascii_digit())
                                        && entry.pid.to_string().starts_with(&filter_lower))
                            })
                            .collect();
                        match self.monitor.host_sort {
                            MonitorSort::Memory => rows.sort_by(|a, b| {
                                b.rss
                                    .cmp(&a.rss)
                                    .then_with(|| {
                                        b.cpu_percent
                                            .partial_cmp(&a.cpu_percent)
                                            .unwrap_or(std::cmp::Ordering::Equal)
                                    })
                                    .then_with(|| a.pid.cmp(&b.pid))
                            }),
                            MonitorSort::Cpu | MonitorSort::Tree => rows.sort_by(|a, b| {
                                b.cpu_percent
                                    .partial_cmp(&a.cpu_percent)
                                    .unwrap_or(std::cmp::Ordering::Equal)
                                    .then_with(|| b.rss.cmp(&a.rss))
                                    .then_with(|| a.pid.cmp(&b.pid))
                            }),
                        }
                        let mut list = v_flex().px(px(CONTENT_INSET)).pb(px(SECTION_GAP));
                        if rows.is_empty() {
                            list = list.child(self.panel_empty(
                                t(L10nKey::MonitorProcsEmpty),
                                Some(t(L10nKey::MonitorProcsEmptyHint)),
                                cx,
                            ));
                        } else {
                            for entry in rows {
                                list = list.child(self.monitor_host_row(
                                    owner,
                                    entry,
                                    selected,
                                    mono.clone(),
                                    cx,
                                ));
                            }
                        }
                        list.into_any_element()
                    }
                }
            }
            MonitorProcScope::Pane => match source {
                ProcSource::Unavailable => self.panel_empty(
                    t(L10nKey::MonitorProcsUnavailable),
                    Some(t(L10nKey::MonitorProcsUnavailableHint)),
                    cx,
                ),
                ProcSource::Verified | ProcSource::Heuristic | ProcSource::Unconfirmed => {
                    match self.right_panel.procs.as_ref() {
                        None => v_flex().into_any_element(),
                        Some(procs) if procs.procs.is_empty() => self.panel_empty(
                            t(L10nKey::MonitorProcsEmpty),
                            Some(t(L10nKey::MonitorProcsEmptyHint)),
                            cx,
                        ),
                        Some(procs) => {
                            let mut tree = build_tree(&procs.procs);
                            sort_tree(&mut tree, self.monitor.sort, &self.right_panel.cpu);
                            let mut list = v_flex().px(px(CONTENT_INSET)).pb(px(SECTION_GAP));
                            if !filter.trim().is_empty() {
                                let rows = visible_rows(&tree, &self.monitor.expanded, &filter);
                                if rows.is_empty() {
                                    list = list.child(self.panel_empty(
                                        t(L10nKey::MonitorProcsEmpty),
                                        Some(t(L10nKey::MonitorProcsEmptyHint)),
                                        cx,
                                    ));
                                } else {
                                    for row in rows {
                                        let progress =
                                            (!row.node.children.is_empty()).then_some(1.0_f32);
                                        list = list.child(self.monitor_row(
                                            pane_id,
                                            row,
                                            progress,
                                            mono.clone(),
                                            cx,
                                        ));
                                    }
                                }
                            } else if tree.is_empty() {
                                list = list.child(self.panel_empty(
                                    t(L10nKey::MonitorProcsEmpty),
                                    Some(t(L10nKey::MonitorProcsEmptyHint)),
                                    cx,
                                ));
                            } else {
                                for node in &tree {
                                    list = list.child(self.render_monitor_node(
                                        pane_id,
                                        node,
                                        mono.clone(),
                                        window,
                                        cx,
                                    ));
                                }
                            }
                            list.into_any_element()
                        }
                    }
                }
            },
        };

        let body = div()
            .id("right-panel-monitor-body")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.right_panel.scroll)
            .child(body);
        v_flex()
            .flex_1()
            .min_h_0()
            .child(title)
            .child(self.render_monitor_resources(host_label, host_remote, window, cx))
            .child(div().mx(px(CONTENT_INSET)).mt(px(8.)).h(px(1.)).bg(border))
            .child(procs_heading)
            .child(self.panel_search_with(&self.monitor.input, None, cx))
            .child(header)
            .children(match scope {
                MonitorProcScope::Pane => self.monitor_source_note(
                    source,
                    self.right_panel
                        .procs
                        .as_ref()
                        .and_then(|procs| procs.context.as_ref()),
                    muted,
                ),
                MonitorProcScope::Host => None,
            })
            .child(with_vertical_scrollbar(
                "right-panel-monitor-scrollbar",
                body,
                &self.right_panel.scroll,
            ))
            .into_any_element()
    }

    /// The marker over a partial or missing process answer, kept outside the
    /// scrolling list so it cannot scroll out of sight. The heuristic case
    /// names which side of the connection the list describes — this
    /// machine's, for a pane running `ssh`, or the far host's sampling, for
    /// a native-SSH pane — because "whose processes are these" is exactly
    /// what decides whether ending them can ever be offered here.
    fn monitor_source_note(
        &self,
        source: ProcSource,
        context: Option<&PaneContext>,
        muted: gpui_kit::Hsla,
    ) -> Option<AnyElement> {
        let (text, hint) = match source {
            ProcSource::Verified => return None,
            ProcSource::Heuristic => match context {
                Some(PaneContext {
                    local_pty: false, ..
                }) => (
                    t(L10nKey::MonitorProcsHeuristicRemote),
                    t(L10nKey::MonitorProcsHeuristicRemoteHint),
                ),
                _ => (
                    t(L10nKey::MonitorProcsHeuristic),
                    t(L10nKey::MonitorProcsHeuristicHint),
                ),
            },
            ProcSource::Unconfirmed => (
                t(L10nKey::MonitorProcsUnconfirmed),
                t(L10nKey::MonitorProcsUnconfirmedHint),
            ),
            ProcSource::Unavailable => (
                t(L10nKey::MonitorProcsUnavailable),
                t(L10nKey::MonitorProcsUnavailableHint),
            ),
        };
        Some(
            v_flex()
                .id("monitor-source-note")
                .aria_label(gpui_kit::SharedString::from(text))
                .test_support()
                .px(px(TEXT_INSET))
                .pb(px(6.))
                .gap(px(3.))
                .text_size(rems(META))
                .text_color(muted)
                .child(text.to_string())
                .child(hint.to_string())
                .into_any_element(),
        )
    }

    /// The process row's context menu acts on that row's identity.
    fn monitor_row_menu(
        menu: gpui_kit::component::menu::PopupMenu,
        app: &gpui_kit::WeakEntity<Self>,
        key: ProcKey,
        cx: &mut gpui_kit::App,
    ) -> gpui_kit::component::menu::PopupMenu {
        use gpui_kit::component::menu::PopupMenuItem;
        let Some(app) = app.upgrade() else {
            return menu;
        };
        let this = app.read(cx);
        let actionable = this.monitor_actionable_row(key);
        let request = |tree: bool| {
            let app = app.clone();
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                app.update(cx, |this, cx| {
                    this.monitor_request_end(key, tree, window, cx);
                });
            }
        };
        menu.item(
            PopupMenuItem::new(t(L10nKey::MonitorActionEndProcess))
                .danger()
                .disabled(!actionable)
                .on_click(request(false)),
        )
        .item(
            PopupMenuItem::new(t(L10nKey::MonitorActionEndProcessTree))
                .danger()
                .disabled(!actionable)
                .on_click(request(true)),
        )
    }

    fn monitor_actionable_row(&self, key: ProcKey) -> bool {
        if classify_source(
            self.right_panel.procs_unsupported,
            self.right_panel.procs.as_ref(),
        ) != ProcSource::Verified
        {
            return false;
        }
        self.monitor_entry(key)
            .is_some_and(|entry| entry.started.is_some())
    }

    /// The snapshot's entry for `key`, if the current snapshot still
    /// contains that identity.
    fn monitor_entry(&self, key: ProcKey) -> Option<ProcEntry> {
        self.right_panel
            .procs
            .as_ref()?
            .procs
            .iter()
            .find(|entry| ProcKey::of(entry) == key)
            .cloned()
    }

    /// Start the confirmed End Process flow for `key`: ask the owning daemon
    /// for the verified scope, then — only on a complete, confirmable scope —
    /// put the target and its extent in front of the user. Refusals land as
    /// notifications naming the daemon's reason.
    pub(crate) fn monitor_request_end(
        &mut self,
        key: ProcKey,
        tree: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.monitor_actionable_row(key) {
            return;
        }
        let Some(pane_id) = self.right_panel.procs_pane else {
            return;
        };
        let Some(target) = self.monitor_entry(key) else {
            return;
        };
        let pid = target.pid;
        let started = target.started;
        let owner = ProcessControlTarget {
            pane: pane_id,
            generation: self.right_panel.procs_gen,
            host: self.right_panel.procs_host.clone(),
            local_client: crate::ui::local_link::LocalLink::client(cx),
        };
        let host = owner.host.clone();
        let client = owner.local_client.clone();
        let local_supported =
            crate::ui::local_link::LocalLink::supports(cx, feature::PANE_END_PROCESS);
        let name = target.name;
        cx.spawn_in(window, async move |this, cx| {
            let plan = cx
                .background_executor()
                .spawn(async move {
                    monitor_plan(&host, client, local_supported, pane_id, pid, started)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match plan {
                None => this.monitor_notify(
                    lyrel_ui_base::notification_history::Notification::warning(t(
                        L10nKey::MonitorEndUnsupported,
                    )),
                    window,
                    cx,
                ),
                Some(Err(reason)) => this.monitor_notify(
                    lyrel_ui_base::notification_history::Notification::warning(t_fmt(
                        L10nKey::MonitorEndRefused,
                        &[("reason", reason.as_str())],
                    )),
                    window,
                    cx,
                ),
                Some(Ok(plan)) => {
                    if owner.is_current(this, window, cx) {
                        this.monitor_confirm_end(owner, name, pid, plan, tree, window, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// The plan landed: show the target and — for the tree action — the
    /// extent, and only on the user's confirmation send the execute request
    /// carrying the plan's exact identities. The single action covers only
    /// the selected identity and stays available while the subtree walk is
    /// incomplete, as long as the daemon could stamp the target itself; the
    /// tree action names every process it will cover, so an incomplete walk
    /// — or any row the daemon could not stamp — refuses it rather than
    /// guesses at the extent.
    #[allow(clippy::too_many_arguments)]
    fn monitor_confirm_end(
        &mut self,
        owner: ProcessControlTarget,
        name: String,
        pid: u32,
        plan: crate::daemon::protocol::EndProcessPlan,
        tree: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The identity the single action confirms is the daemon's stamp for
        // the selected pid itself — found by pid, never taken from the front
        // of the deepest-first list, which names a child whenever the target
        // has children.
        let target_started = plan
            .targets
            .iter()
            .find(|target| target.pid == pid)
            .and_then(|target| target.started);
        if (tree && (!plan.complete || plan.targets.iter().any(|target| target.started.is_none())))
            || target_started.is_none()
        {
            self.monitor_notify(
                lyrel_ui_base::notification_history::Notification::warning(t(
                    L10nKey::MonitorEndIncomplete,
                )),
                window,
                cx,
            );
            return;
        }
        let (title, body) = if tree {
            let under = plan.targets.len().saturating_sub(1);
            let scope = monitor_scope_line(&plan.targets);
            (
                t_fmt(L10nKey::MonitorConfirmEndTitle, &[("name", name.as_str())]),
                t_fmt(
                    L10nKey::MonitorConfirmEndTreeBody,
                    &[
                        ("name", name.as_str()),
                        ("pid", pid.to_string().as_str()),
                        ("count", under.to_string().as_str()),
                        ("scope", scope.as_str()),
                    ],
                ),
            )
        } else {
            (
                t_fmt(L10nKey::MonitorConfirmEndTitle, &[("name", name.as_str())]),
                t_fmt(
                    L10nKey::MonitorConfirmEndProcessBody,
                    &[("name", name.as_str()), ("pid", pid.to_string().as_str())],
                ),
            )
        };
        let answer = window.prompt(
            gpui_kit::PromptLevel::Warning,
            &title,
            Some(&body),
            &crate::ui::confirm_answers(
                t(L10nKey::MonitorActionEndProcess),
                t(lyrel_ui_base::i18n::L10nKey::Cancel),
            ),
            cx,
        );
        // The single action covers exactly the confirmed target identity —
        // the selected pid and the daemon's birth stamp for it, never a
        // deepest-first row that may name a child; the tree action covers
        // the whole confirmed scope, deepest first, and nothing the plan
        // did not name.
        let scope: Vec<ProcIdentity> = match tree {
            true => plan
                .targets
                .iter()
                .map(|target| ProcIdentity {
                    pid: target.pid,
                    started: target.started,
                })
                .collect(),
            false => vec![ProcIdentity {
                pid,
                started: target_started,
            }],
        };
        let local_supported =
            crate::ui::local_link::LocalLink::supports(cx, feature::PANE_END_PROCESS);
        cx.spawn_in(window, async move |this, cx| {
            if !matches!(answer.await, Ok(0)) {
                return;
            }
            let current = this.update_in(cx, |this, window, cx| {
                if owner.is_current(this, window, cx) {
                    return true;
                }
                this.monitor_notify(
                    lyrel_ui_base::notification_history::Notification::warning(t(
                        L10nKey::MonitorEndOwnerChanged,
                    )),
                    window,
                    cx,
                );
                false
            });
            if !matches!(current, Ok(true)) {
                return;
            }
            let outcomes = cx
                .background_executor()
                .spawn(async move {
                    monitor_execute(
                        &owner.host,
                        owner.local_client,
                        local_supported,
                        owner.pane,
                        scope,
                    )
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match outcomes {
                Some(outcomes) if !outcomes.is_empty() => {
                    this.monitor_report_end(outcomes, window, cx)
                }
                _ => this.monitor_notify(
                    lyrel_ui_base::notification_history::Notification::error(t(
                        L10nKey::MonitorEndOutcomeUnknown,
                    )),
                    window,
                    cx,
                ),
            });
        })
        .detach();
    }

    /// One notification for the whole batch: what ended, and — when anything
    /// was refused — which targets and how the batch came out partial.
    fn monitor_report_end(
        &mut self,
        outcomes: Vec<crate::daemon::protocol::EndProcessOutcome>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::daemon::protocol::EndProcessState as State;
        use lyrel_ui_base::notification_history::Notification;
        use std::fmt::Write as _;

        let mut ended = 0;
        let mut refused = false;
        let mut details = String::new();
        for outcome in outcomes {
            let label = match outcome.state {
                State::Ended => {
                    ended += 1;
                    continue;
                }
                State::Exited => L10nKey::MonitorEndAlreadyExited,
                State::Stale => L10nKey::MonitorEndStale,
                State::NotOwned => L10nKey::MonitorEndNotOwned,
                State::Unverifiable => L10nKey::MonitorEndUnverifiable,
                State::Failed => L10nKey::MonitorEndFailed,
            };
            refused |= outcome.state != State::Exited;
            let _ = writeln!(details, "{} ({}) — {}", outcome.name, outcome.pid, t(label));
        }
        let count = ended.to_string();
        let notification = if details.is_empty() {
            Notification::info(t_fmt(L10nKey::MonitorEndReport, &[("count", &count)]))
        } else {
            let summary = t_fmt(
                L10nKey::MonitorEndReportPartial,
                &[("count", &count), ("details", details.trim_end())],
            );
            match (refused, ended) {
                (true, 0) => Notification::error(summary),
                (true, _) => Notification::warning(summary),
                (false, _) => Notification::info(summary),
            }
        };
        self.monitor_notify(notification, window, cx);
        cx.notify();
    }

    fn monitor_notify(
        &mut self,
        notification: lyrel_ui_base::notification_history::Notification,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::notification_history::NotificationWindowExt as _;
        window.notify_app(notification, cx);
    }

    /// The fixed table header. CPU and Memory are the sort controls and the
    /// active one carries a descending marker and foreground highlight.
    fn monitor_header(
        &self,
        scope: MonitorProcScope,
        sort: MonitorSort,
        muted: gpui_kit::Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let heading = |label: gpui_kit::SharedString| {
            div()
                .text_size(rems(HEADING))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(muted)
                .child(label)
        };
        let left_pad = match scope {
            MonitorProcScope::Host => TEXT_INSET,
            MonitorProcScope::Pane => TEXT_INSET + CHEVRON_SLOT + CHEVRON_GAP,
        };
        h_flex()
            .pl(px(left_pad))
            .pr(px(TEXT_INSET))
            .pb(px(4.))
            .items_center()
            .gap(px(CELL_GAP))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(heading(t(L10nKey::MonitorColName).into())),
            )
            .child(
                div()
                    .w(px(PID_W))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .child(heading(t(L10nKey::MonitorColPid).into())),
            )
            .child(self.monitor_sort_header(
                scope,
                MonitorSort::Cpu,
                t(L10nKey::MonitorColCpu),
                sort,
                muted,
                cx,
            ))
            .child(self.monitor_sort_header(
                scope,
                MonitorSort::Memory,
                t(L10nKey::MonitorColMemory),
                sort,
                muted,
                cx,
            ))
            .into_any_element()
    }

    fn monitor_sort_header(
        &self,
        scope: MonitorProcScope,
        column: MonitorSort,
        label: &'static str,
        sort: MonitorSort,
        muted: gpui_kit::Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let width = match column {
            MonitorSort::Cpu => CPU_W,
            _ => MEM_W,
        };
        let active = sort == column;
        let title = match active {
            true => format!("{label} ↓"),
            false => label.to_string(),
        };
        let next = match scope {
            MonitorProcScope::Pane => sort.cycle(column),
            MonitorProcScope::Host => column,
        };
        let fg = cx.theme().foreground;
        h_flex()
            .id(format!("monitor-sort-{}", column.name()))
            .aria_label(gpui_kit::SharedString::from(title.clone()))
            .test_support()
            .w(px(width))
            .flex_none()
            .flex()
            .justify_end()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                match scope {
                    MonitorProcScope::Pane => this.monitor.sort = next,
                    MonitorProcScope::Host => this.monitor.host_sort = next,
                }
                cx.notify();
            }))
            .child(
                div()
                    .text_size(rems(HEADING))
                    .font_weight(if active {
                        gpui_kit::FontWeight::SEMIBOLD
                    } else {
                        gpui_kit::FontWeight::MEDIUM
                    })
                    .text_color(if active { fg } else { muted })
                    .child(gpui_kit::SharedString::from(title)),
            )
            .into_any_element()
    }

    fn monitor_host_row_menu(
        menu: gpui_kit::component::menu::PopupMenu,
        app: &gpui_kit::WeakEntity<Self>,
        owner: EntityId,
        key: ProcKey,
        name: String,
    ) -> gpui_kit::component::menu::PopupMenu {
        use gpui_kit::component::menu::PopupMenuItem;
        let Some(app) = app.upgrade() else {
            return menu;
        };
        let actionable = key.started.is_some();
        menu.item(
            PopupMenuItem::new(t(L10nKey::MonitorActionEndProcess))
                .danger()
                .disabled(!actionable)
                .on_click(move |_, window, cx| {
                    let name = name.clone();
                    app.update(cx, |this, cx| {
                        this.monitor_request_host_end(owner, key, name, window, cx);
                    });
                }),
        )
    }

    fn monitor_request_host_end(
        &mut self,
        owner: EntityId,
        key: ProcKey,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if key.started.is_none() {
            return;
        }
        if self.active_host_procs(owner, window, cx).is_none() {
            self.monitor_notify(
                lyrel_ui_base::notification_history::Notification::warning(t(
                    L10nKey::MonitorEndOwnerChanged,
                )),
                window,
                cx,
            );
            return;
        }
        let title = t_fmt(L10nKey::MonitorConfirmEndTitle, &[("name", name.as_str())]);
        let body = t_fmt(
            L10nKey::MonitorConfirmEndHostProcessBody,
            &[
                ("name", name.as_str()),
                ("pid", key.pid.to_string().as_str()),
            ],
        );
        let answer = window.prompt(
            gpui_kit::PromptLevel::Warning,
            &title,
            Some(&body),
            &crate::ui::confirm_answers(
                t(L10nKey::MonitorActionEndProcess),
                t(lyrel_ui_base::i18n::L10nKey::Cancel),
            ),
            cx,
        );
        let identity = ProcIdentity {
            pid: key.pid,
            started: key.started,
        };
        cx.spawn_in(window, async move |this, cx| {
            if !matches!(answer.await, Ok(0)) {
                return;
            }
            let Ok(Some(source)) = this.update_in(cx, |this, window, cx| {
                if let Some(view) = this.active_host_procs(owner, window, cx) {
                    return view.read(cx).source.clone();
                }
                this.monitor_notify(
                    lyrel_ui_base::notification_history::Notification::warning(t(
                        L10nKey::MonitorEndOwnerChanged,
                    )),
                    window,
                    cx,
                );
                None
            }) else {
                return;
            };
            let Some(outcome) =
                lyrel_ui_base::host_ops::off_thread(move || source.host_end_process(identity))
                    .await
            else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| match outcome {
                Ok(outcome) => this.monitor_report_end(vec![outcome], window, cx),
                Err(_) => this.monitor_notify(
                    lyrel_ui_base::notification_history::Notification::error(t(
                        L10nKey::MonitorEndOutcomeUnknown,
                    )),
                    window,
                    cx,
                ),
            });
        })
        .detach();
    }

    fn monitor_host_row(
        &self,
        owner: EntityId,
        entry: &HostProcEntry,
        selected: Option<ProcKey>,
        mono: gpui_kit::SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = ProcKey {
            pid: entry.pid,
            started: entry.started,
        };
        let selected = selected == Some(key);
        let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().sidebar;
        let muted = cx.theme().muted_foreground;
        let id = gpui_kit::SharedString::from(format!(
            "monitor-host-proc-{}-{}",
            key.pid,
            key.started
                .map(|s| format!("s{s}"))
                .unwrap_or_else(|| "x".into())
        ));
        let a11y = format!("{} {}", entry.name, entry.pid);
        let cpu_text = if entry.cpu_percent >= 100.0 {
            format!("{:.0}%", entry.cpu_percent)
        } else {
            format!("{:.1}%", entry.cpu_percent)
        };
        let mem_text = crate::core::proc::compact_bytes(entry.rss);
        let name_for_menu = entry.name.clone();

        use gpui_kit::component::menu::ContextMenuExt as _;
        let app = cx.entity().downgrade();
        h_flex()
            .id(id.clone())
            .test_support()
            .items_center()
            .gap(px(CELL_GAP))
            .h(px(PROC_ROW_H))
            .px(px(ROW_INSET))
            .rounded(ROW_FILL_RADIUS)
            .cursor_pointer()
            .aria_label(gpui_kit::SharedString::from(a11y))
            .aria_selected(selected)
            .when(selected, |r| r.bg(gpui_kit::rgb(sf.selected)))
            .when(!selected, |r| r.hover(|s| s.bg(gpui_kit::rgb(sf.hover))))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_host_process(owner, key, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    this.select_host_process(owner, key, window, cx);
                }),
            )
            .context_menu(move |menu, _, _| {
                Self::monitor_host_row_menu(menu, &app, owner, key, name_for_menu.clone())
            })
            .child(
                div()
                    .id(format!("{id}-name"))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(TEXT))
                    .text_color(match selected {
                        true => gpui_kit::rgb(sf.text_selected),
                        false => cx.theme().foreground.into(),
                    })
                    .child(entry.name.clone()),
            )
            .child(
                div()
                    .id(format!("{id}-pid"))
                    .test_support()
                    .flex_none()
                    .w(px(PID_W))
                    .flex()
                    .justify_end()
                    .text_size(rems(META))
                    .font_family(mono.clone())
                    .text_color(muted)
                    .child(entry.pid.to_string()),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(CPU_W))
                    .flex()
                    .justify_end()
                    .text_size(rems(META))
                    .font_family(mono.clone())
                    .text_color(muted)
                    .child(cpu_text),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(MEM_W))
                    .flex()
                    .justify_end()
                    .text_size(rems(META))
                    .font_family(mono)
                    .text_color(muted)
                    .child(mem_text),
            )
            .into_any_element()
    }

    fn render_monitor_node(
        &self,
        pane_id: u64,
        node: &ProcNode,
        mono: gpui_kit::SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if node.children.is_empty() {
            return self.monitor_row(pane_id, VisibleRow { node, folded: None }, None, mono, cx);
        }
        let expanded = self.monitor.expanded.contains(&node.key);
        let visible_child_rows =
            count_visible_monitor_children(&node.children, &self.monitor.expanded);
        let started_tag = node
            .key
            .started
            .map(|s| format!("s{s}"))
            .unwrap_or_else(|| "x".into());
        let disclosure_id = gpui_kit::SharedString::from(format!(
            "monitor-disclosure-{}-{pane_id}-{}-{started_tag}",
            self.monitor.disclosure_epoch, node.key.pid
        ));
        let state = crate::ui::tree_disclosure::sample(
            disclosure_id,
            expanded,
            visible_child_rows,
            window,
            cx,
        );
        let row_el = self.monitor_row(
            pane_id,
            VisibleRow {
                node,
                folded: (!expanded).then(|| node.descendants()),
            },
            Some(state.progress),
            mono.clone(),
            cx,
        );
        if !state.show_children {
            return row_el;
        }
        let mut children = v_flex();
        for child in &node.children {
            children =
                children.child(self.render_monitor_node(pane_id, child, mono.clone(), window, cx));
        }
        let subtree_id = gpui_kit::SharedString::from(format!(
            "monitor-subtree-{pane_id}-{}-{started_tag}",
            node.key.pid
        ));
        let wrapped = crate::ui::tree_disclosure::wrap_children(
            subtree_id,
            state,
            visible_child_rows as f32 * PROC_ROW_H,
            children,
        );
        v_flex().child(row_el).child(wrapped).into_any_element()
    }

    fn monitor_row(
        &self,
        pane_id: u64,
        row: VisibleRow,
        chevron_progress: Option<f32>,
        mono: gpui_kit::SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entry = &row.node.entry;
        let key = row.node.key;
        let selected = self.monitor.selected == Some(key);
        let has_children = !row.node.children.is_empty();
        let expanded = self.monitor.expanded.contains(&key);
        let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().sidebar;
        let muted = cx.theme().muted_foreground;
        let badge_bg = cx.theme().muted.opacity(0.6);
        let id = gpui_kit::SharedString::from(format!(
            "monitor-proc-{pane_id}-{}-{}",
            key.pid,
            key.started
                .map(|s| format!("s{s}"))
                .unwrap_or_else(|| "x".into())
        ));
        let a11y = format!("{} {}", entry.name, entry.pid);

        let chevron = chevron_progress
            .map(|progress| crate::ui::tree_disclosure::chevron(progress, px(CHEVRON_SLOT), muted));

        use gpui_kit::component::menu::ContextMenuExt as _;
        let app = cx.entity().downgrade();
        // Right-click selects the row. Ending it also requires a verified
        // source and a process identity that the owning daemon can re-check.
        h_flex()
            .id(id.clone())
            .test_support()
            .items_center()
            .gap(px(CHEVRON_GAP))
            .h(px(PROC_ROW_H))
            .pl(px(ROW_INSET + f32::from(entry.depth) * PROC_INDENT))
            .pr(px(ROW_INSET))
            .rounded(ROW_FILL_RADIUS)
            .cursor_pointer()
            .role(gpui_kit::Role::TreeItem)
            .aria_label(gpui_kit::SharedString::from(a11y))
            .aria_selected(selected)
            .when(has_children, |r| r.aria_expanded(expanded))
            .when(selected, |r| r.bg(gpui_kit::rgb(sf.selected)))
            .when(!selected, |r| r.hover(|s| s.bg(gpui_kit::rgb(sf.hover))))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.monitor.select(key);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    this.monitor.select(key);
                    cx.notify();
                }),
            )
            .context_menu(move |menu, _window, cx| Self::monitor_row_menu(menu, &app, key, cx))
            .child(
                div()
                    .id(format!("{id}-chevron"))
                    .test_support()
                    .flex_none()
                    .w(px(CHEVRON_SLOT))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(has_children, |c| c.cursor_pointer())
                    .children(chevron)
                    .when(has_children, |c| {
                        c.role(gpui_kit::Role::Button)
                            .aria_label(t(if expanded {
                                L10nKey::MonitorCollapse
                            } else {
                                L10nKey::MonitorExpand
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.monitor.toggle(key);
                                cx.notify();
                            }))
                    }),
            )
            .child(
                h_flex()
                    .id(format!("{id}-name"))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(rems(TEXT))
                            .text_color(match selected {
                                true => gpui_kit::rgb(sf.text_selected),
                                false => cx.theme().foreground.into(),
                            })
                            .when(entry.foreground, |d| {
                                d.font_weight(gpui_kit::FontWeight::MEDIUM)
                            })
                            .child(entry.name.clone()),
                    )
                    .when_some(row.folded, |name_col, count| {
                        let count_str = count.to_string();
                        let label = t_fmt(L10nKey::MonitorChildCount, &[("count", &count_str)]);
                        name_col.child(
                            div()
                                .id(format!("{id}-count"))
                                .aria_label(gpui_kit::SharedString::from(count_str.clone()))
                                .test_support()
                                .flex_none()
                                .px(px(4.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(badge_bg)
                                .text_size(rems(10. / 16.))
                                .text_color(muted)
                                .tooltip(move |window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(label.clone())
                                        .build(window, cx)
                                })
                                .child(format!("+{count_str}")),
                        )
                    }),
            )
            .child(
                div()
                    .id(format!("{id}-pid"))
                    .test_support()
                    .flex_none()
                    .w(px(PID_W))
                    .flex()
                    .justify_end()
                    .text_size(rems(META))
                    .font_family(mono.clone())
                    .text_color(muted)
                    .child(entry.pid.to_string()),
            )
            .child(crate::ui::proc_usage::row_cells(
                entry,
                &self.right_panel.cpu,
                mono,
                cx,
            ))
            .into_any_element()
    }
}

/// Ask the owning daemon for the verified scope of ending `pid` in
/// `pane_id`. `None` marks a peer that cannot answer at all — too old, or no
/// link — which the caller reports differently from a refusal.
fn monitor_plan(
    host: &Option<lyrel_ui_base::host_ops::SharedHost>,
    client: Option<std::sync::Arc<crate::daemon::control::ControlClient>>,
    local_supported: bool,
    pane_id: u64,
    pid: u32,
    started: Option<u64>,
) -> Option<Result<crate::daemon::protocol::EndProcessPlan, String>> {
    match host {
        Some(host) => host.pane_end_process_plan(pane_id, pid, started),
        None => {
            if !local_supported {
                return None;
            }
            let client = client?;
            match client.call(ControlRequest::PaneEndProcessPlan {
                pane_id,
                pid,
                started,
            }) {
                Ok(crate::daemon::control::ReplyOk::EndProcessPlan(plan)) => Some(Ok(plan)),
                Ok(other) => Some(Err(format!("unexpected reply to plan request: {other:?}"))),
                Err(e) => Some(Err(e.to_string())),
            }
        }
    }
}

/// Send the confirmed scope to the owning daemon and return one outcome per
/// identity. `None` when the request could not be sent at all.
fn monitor_execute(
    host: &Option<lyrel_ui_base::host_ops::SharedHost>,
    client: Option<std::sync::Arc<crate::daemon::control::ControlClient>>,
    local_supported: bool,
    pane_id: u64,
    scope: Vec<ProcIdentity>,
) -> Option<Vec<crate::daemon::protocol::EndProcessOutcome>> {
    match host {
        Some(host) => host.pane_end_process(pane_id, &scope),
        None => {
            if !local_supported {
                return None;
            }
            let client = client?;
            match client.call(ControlRequest::PaneEndProcess { pane_id, scope }) {
                Ok(crate::daemon::control::ReplyOk::EndProcessReport(outcomes)) => Some(outcomes),
                Ok(other) => {
                    log::warn!("unexpected reply to end-process request: {other:?}");
                    None
                }
                Err(e) => {
                    log::warn!("end-process request failed: {e}");
                    None
                }
            }
        }
    }
}

/// All identities the native confirmation includes. The prompt scrolls its body.
fn monitor_scope_line(targets: &[crate::daemon::protocol::EndProcessTarget]) -> String {
    use std::fmt::Write as _;

    let mut lines = String::new();
    for target in targets {
        let _ = writeln!(lines, "{} ({})", target.name, target.pid);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// A walk the way the daemon sends it: pre-order, depth-first, depths on
    /// the rows. `bash` is the shell root with two children, one of them a
    /// grandparent.
    fn walk() -> Vec<ProcEntry> {
        fn entry(
            pid: u32,
            name: &str,
            depth: u8,
            started: u64,
            rss: u64,
            cpu_ns: u64,
        ) -> ProcEntry {
            ProcEntry {
                pid,
                name: name.into(),
                depth,
                foreground: pid == 3,
                rss: Some(rss),
                cpu_ns: Some(cpu_ns),
                started: Some(started),
            }
        }
        vec![
            entry(10, "bash", 0, 100, 80_000_000, 1_000_000_000),
            entry(11, "make", 1, 101, 40_000_000, 9_000_000_000),
            entry(12, "cc", 2, 102, 30_000_000, 3_000_000_000),
            entry(13, "node", 1, 103, 90_000_000, 5_000_000_000),
        ]
    }

    fn keys(rows: &[VisibleRow]) -> Vec<u32> {
        rows.iter().map(|r| r.node.entry.pid).collect()
    }

    #[test]
    fn the_tree_rebuilds_parentage_from_the_walk() {
        let tree = build_tree(&walk());
        assert_eq!(tree.len(), 1, "one shell root");
        let root = &tree[0];
        assert_eq!(root.entry.pid, 10);
        assert_eq!(root.children.len(), 2);
        assert_eq!(root.children[0].entry.pid, 11);
        assert_eq!(root.children[0].children[0].entry.pid, 12, "grandchild");
        assert_eq!(root.children[1].entry.pid, 13);
    }

    #[test]
    fn the_root_starts_folded_with_its_descendant_count() {
        let tree = build_tree(&walk());
        let rows = visible_rows(&tree, &HashSet::new(), "");
        assert_eq!(
            rows.len(),
            1,
            "the folded shell root is the whole first paint"
        );
        assert_eq!(rows[0].node.entry.pid, 10);
        assert_eq!(rows[0].folded, Some(3), "three descendants hide under it");
    }

    #[test]
    fn expanding_reveals_children_and_refolding_hides_them_again() {
        let tree = build_tree(&walk());
        let root_key = ProcKey::of(&tree[0].entry);
        let mut expanded = HashSet::new();
        expanded.insert(root_key);
        let rows = visible_rows(&tree, &expanded, "");
        assert_eq!(keys(&rows), [10, 11, 13]);
        assert!(
            rows.iter()
                .all(|r| r.folded.is_none() || r.node.entry.pid == 11)
        );
        assert_eq!(rows[1].folded, Some(1), "make still folds cc");
        expanded.remove(&root_key);
        assert_eq!(
            visible_rows(&tree, &expanded, "").len(),
            1,
            "refold restores"
        );
    }

    #[test]
    fn a_filter_reveals_matches_and_their_ancestors() {
        let tree = build_tree(&walk());
        let rows = visible_rows(&tree, &HashSet::new(), "cc");
        assert_eq!(keys(&rows), [10, 11, 12], "ancestor path shows even folded");
        assert!(rows.iter().all(|r| r.folded.is_none()));

        let by_pid = visible_rows(&tree, &HashSet::new(), "13");
        assert_eq!(keys(&by_pid), [10, 13], "a numeric filter prefixes on pid");
    }

    #[test]
    fn clearing_a_filter_restores_the_branch_state() {
        let tree = build_tree(&walk());
        let root_key = ProcKey::of(&tree[0].entry);
        let mut expanded = HashSet::new();
        expanded.insert(root_key);
        // While the filter is set it owns expansion; the stored set is unread.
        assert_eq!(keys(&visible_rows(&tree, &expanded, "node")), [10, 13]);
        // Clearing gives the stored state back, untouched.
        assert_eq!(keys(&visible_rows(&tree, &expanded, "")), [10, 11, 13]);
    }

    /// Two samples one second apart with `deltas_ns` of CPU time gained per
    /// pid, so `CpuTracker` has real percentages to sort by.
    fn tracker(deltas_ns: &[(u32, u64)]) -> CpuTracker {
        let t0 = std::time::Instant::now();
        let mut first = walk();
        for entry in &mut first {
            entry.cpu_ns = Some(0);
        }
        let mut second = first.clone();
        for (pid, delta) in deltas_ns {
            second.iter_mut().find(|e| e.pid == *pid).unwrap().cpu_ns = Some(*delta);
        }
        let mut cpu = CpuTracker::default();
        cpu.sample(&first, t0);
        cpu.sample(&second, t0 + std::time::Duration::from_secs(1));
        assert!(
            cpu.percent(11).is_some(),
            "the fixture must yield percentages"
        );
        cpu
    }

    #[test]
    fn sorting_reorders_siblings_only() {
        // node gains more CPU than make, so the two children swap; cc, the
        // grandchild, stays under make no matter how its generation sorts.
        let cpu = tracker(&[
            (11, 3_000_000_000),
            (12, 9_000_000_000),
            (13, 5_000_000_000),
        ]);
        let mut sorted = build_tree(&walk());
        sort_tree(&mut sorted, MonitorSort::Cpu, &cpu);
        let children: Vec<u32> = sorted[0].children.iter().map(|n| n.entry.pid).collect();
        assert_eq!(children, [13, 11], "cpu desc: node 500% before make 300%");
        let make = sorted[0]
            .children
            .iter()
            .find(|n| n.entry.pid == 11)
            .unwrap();
        assert_eq!(make.children[0].entry.pid, 12, "parentage intact");

        let root_key = ProcKey::of(&walk()[0]);
        let mut expanded = HashSet::new();
        expanded.insert(root_key);
        let rows = visible_rows(&sorted, &expanded, "");
        assert_eq!(
            keys(&rows),
            [10, 13, 11],
            "both children visible, make folded over cc"
        );
        assert_eq!(rows[2].folded, Some(1));
    }

    #[test]
    fn sorting_by_memory_puts_unreported_rows_last() {
        let mut walk = walk();
        walk[1].rss = None;
        let mut tree = build_tree(&walk);
        sort_tree(&mut tree, MonitorSort::Memory, &CpuTracker::default());
        let children: Vec<u32> = tree[0].children.iter().map(|n| n.entry.pid).collect();
        assert_eq!(
            children,
            [13, 11],
            "node 90 MB before make with no reported rss"
        );
    }

    #[test]
    fn a_reused_pid_is_a_different_identity() {
        let first = ProcKey::of(&walk()[0]);
        let mut reused = walk();
        reused[0].started = Some(999);
        let second = ProcKey::of(&reused[0]);
        assert_ne!(first, second, "selection never follows a reused pid");
        assert_eq!(first.pid, second.pid);
    }

    #[test]
    fn sources_are_classified_explicitly() {
        assert_eq!(classify_source(true, None), ProcSource::Unavailable);
        // No context at all — a daemon from before the field existed: real
        // processes, but nothing it can vouch for, so never Verified.
        assert_eq!(classify_source(false, None), ProcSource::Unconfirmed);

        let mut procs = PaneProcs::default();
        assert_eq!(
            classify_source(false, Some(&procs)),
            ProcSource::Unconfirmed
        );
        // The positive ownership statement: the answering daemon names this
        // machine as the pane's home, with no connection on top.
        procs.context = Some(PaneContext {
            local_pty: true,
            ..Default::default()
        });
        assert_eq!(classify_source(false, Some(&procs)), ProcSource::Verified);
        // A native-SSH pane: the far side's sampling, unverifiable here.
        procs.context = Some(PaneContext {
            local_pty: false,
            ..Default::default()
        });
        assert_eq!(classify_source(false, Some(&procs)), ProcSource::Heuristic);
        // The pane's shell is running a connection: this machine's side of it.
        procs.context = Some(PaneContext {
            local_pty: true,
            remote: Some(crate::daemon::protocol::RemoteContext {
                kind: crate::daemon::protocol::RemoteKind::Ssh,
                argv: vec!["ssh".into(), "dev".into()],
                target: "dev".into(),
            }),
            ..Default::default()
        });
        assert_eq!(classify_source(false, Some(&procs)), ProcSource::Heuristic);
    }

    #[test]
    fn a_filter_matching_nothing_empties_the_tree() {
        let tree = build_tree(&walk());
        assert!(visible_rows(&tree, &HashSet::new(), "zzz").is_empty());
    }

    #[test]
    fn keys_without_a_birth_stamp_do_not_survive_a_refresh() {
        let mut expanded = HashSet::from([
            ProcKey {
                pid: 1,
                started: None,
            },
            ProcKey {
                pid: 2,
                started: Some(9),
            },
        ]);
        let mut selected = Some(ProcKey {
            pid: 3,
            started: None,
        });
        prune_untrusted(&mut selected, &mut expanded);
        assert_eq!(
            expanded,
            HashSet::from([ProcKey {
                pid: 2,
                started: Some(9)
            }])
        );
        assert_eq!(selected, None);
    }
}
