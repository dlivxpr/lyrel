//! Shell-owned remote links and read-only foundation lookups.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gpui_kit::{App, Global};
use lyrel_core::host::{Host as _, HostId, remote::RemoteHost};
use crate::legacy_terminal::route::PaneRoute;
use lyrel_ui_base::desktop_lookups::publish_remote_home;
use lyrel_ui_base::host_registry::HostRegistry;
use lyrel_ui_base::session::WorkspaceId;

pub use lyrel_ui_base::desktop_lookups::{
    HostChoice, WorkspaceMirror, available_hosts, filter_hosts, home_for_host,
    install_accepts_input, install_pane_muted, label_from_hosts, local_home, pane_ids,
    publish_host_mirror, route_label, sweep_wsl, target_label,
};

static PANE_ROUTE: Mutex<Option<fn(&App, WorkspaceId) -> PaneRoute>> = Mutex::new(None);

/// Install the pane-route rule. Called once, at startup, by the workbench.
pub fn install_pane_route_for(rule: fn(&App, WorkspaceId) -> PaneRoute) {
    if let Ok(mut slot) = PANE_ROUTE.lock() {
        *slot = Some(rule);
    }
}

/// The route a workspace's panes would attach over, or `Local` when no rule
/// has been installed (a headless test, an early probe).
pub fn pane_route_for(cx: &App, workspace: WorkspaceId) -> PaneRoute {
    PANE_ROUTE
        .lock()
        .ok()
        .and_then(|rule| rule.map(|rule| rule(cx, workspace)))
        .unwrap_or_default()
}
// Consumed by this package's own tests (the machine mirror suite and the
// whole-window terminal consumers), never by production code.
#[cfg(test)]
pub use lyrel_ui_base::desktop_lookups::display_name_for;

/// A live control link to a remote machine, and the home that machine
/// reported when the link came up.
///
/// The connection logic — establishing, dropping and supervising links —
/// stays in `crate::ui::remote_connect`; this table is only what those
/// transitions publish. Read through `try_global` (never `default_global`)
/// on render paths: an absent table and an empty one are the same answer,
/// and installing a global as a side effect of reading one is not.
#[derive(Default)]
pub struct HostLinks {
    hosts: HashMap<HostId, Arc<RemoteHost>>,
    targets: HashMap<HostId, lyrel_ui_base::session::RemoteTarget>,
}

impl Global for HostLinks {}

impl HostLinks {
    pub fn get(cx: &mut App, id: HostId) -> Option<Arc<RemoteHost>> {
        cx.default_global::<HostLinks>().hosts.get(&id).cloned()
    }

    pub fn note_target(cx: &mut App, id: HostId, target: lyrel_ui_base::session::RemoteTarget) {
        cx.default_global::<HostLinks>().targets.insert(id, target);
    }

    pub fn target(cx: &App, id: HostId) -> Option<lyrel_ui_base::session::RemoteTarget> {
        cx.try_global::<HostLinks>()?.targets.get(&id).cloned()
    }

    pub fn connected_targets(cx: &App) -> Vec<(HostId, lyrel_ui_base::session::RemoteTarget)> {
        let Some(links) = cx.try_global::<HostLinks>() else {
            return Vec::new();
        };
        links
            .hosts
            .iter()
            .filter(|(id, host)| !id.is_local() && host.client().is_connected())
            .filter_map(|(id, _)| links.targets.get(id).cloned().map(|target| (*id, target)))
            .collect()
    }

    /// Snapshot of every live control link (`HostId`, display label, and
    /// cached [`ControlHelloOk`]), sorted with local first and remotes by label (#567).
    pub fn connected_peers(
        cx: &App,
    ) -> Vec<(HostId, String, lyrel_core::daemon::control::ControlHelloOk)> {
        let Some(links) = cx.try_global::<HostLinks>() else {
            return Vec::new();
        };
        let mut out: Vec<_> = links
            .hosts
            .iter()
            .filter(|(_, host)| host.client().is_connected())
            .map(|(id, host)| {
                let label = if id.is_local() {
                    "local".to_string()
                } else {
                    links
                        .targets
                        .get(id)
                        .map(|t| target_label(cx, t))
                        .unwrap_or_else(|| format!("remote-{:x}", id.0))
                };
                (*id, label, host.peer().clone())
            })
            .collect();
        out.sort_by(|a, b| {
            a.0.is_local()
                .cmp(&b.0.is_local())
                .reverse()
                .then_with(|| a.1.cmp(&b.1))
        });
        out
    }

    /// The home directory the host reported when the link came up — the only
    /// thing that can say what a `~` in one of its paths means (#580). Read
    /// through `try_global` rather than `default_global` so a caller holding
    /// nothing but `&App` (every renderer that draws a path) can ask; an
    /// absent table and an empty one are the same answer here.
    pub fn home(cx: &App, id: HostId) -> Option<PathBuf> {
        if id.is_local() {
            None
        } else {
            home_for_host(cx, id)
        }
    }

    /// Whether the daemon behind this host's link advertised `feature` on its
    /// control hello — the per-host sibling of `local_daemon_supports`. `false`
    /// while no link is up: a caller that cannot see the hello must assume
    /// nothing of the far end, and every feature is gated so that "assume
    /// nothing" degrades to the old behavior rather than breaking.
    pub fn peer_supports(cx: &App, id: HostId, feature: &str) -> bool {
        cx.try_global::<HostLinks>()
            .and_then(|table| table.hosts.get(&id))
            .is_some_and(|host| host.peer().has_feature(feature))
    }

    pub fn insert(cx: &mut App, host: Arc<RemoteHost>, home: PathBuf) {
        let id = host.id();
        HostRegistry::insert(cx, Arc::clone(&host).into_shared());
        cx.default_global::<HostLinks>().hosts.insert(id, host);
        publish_remote_home(cx, id, Some(home));
    }

    pub fn remove(cx: &mut App, id: HostId) {
        let links = cx.default_global::<HostLinks>();
        links.hosts.remove(&id);
        links.targets.remove(&id);
        publish_remote_home(cx, id, None);
        HostRegistry::remove(cx, id);
        if let Some(service) =
            cx.try_global::<crate::ui::browser::html_preview::HtmlPreviewService>()
        {
            service.purge_host(id);
        }
        if !id.is_local() && cx.has_global::<crate::ui::windows::WindowRegistry>() {
            // Defer window fan-out so callers already holding a mutable lease
            // on `LyrelApp` (e.g. `server_replaced -> reconnect_after_restart`)
            // do not panic on a re-entrant double lease.
            cx.defer(move |cx| {
                if !cx.has_global::<crate::ui::windows::WindowRegistry>() {
                    return;
                }
                for (_, weak_app) in crate::ui::windows::WindowRegistry::open_windows(cx) {
                    if let Some(app) = weak_app.upgrade() {
                        app.update(cx, |app, cx| {
                            app.on_html_host_disconnected(id, cx);
                        });
                    }
                }
            });
        }
    }

    pub fn len(cx: &mut App) -> usize {
        cx.default_global::<HostLinks>().hosts.len()
    }
}
