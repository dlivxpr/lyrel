//! Desktop window registry and workspace window lifecycle for Next `LyrelApp`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui_kit::component::Root;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, Global, WeakEntity, WindowBounds,
    WindowId, WindowOptions, px, size,
};
use lyrel_ui_base::session::{WorkspaceId, WorkspaceStore};

use crate::ui::app::LyrelApp;

struct WindowEntry {
    workspace: WorkspaceId,
    handle: AnyWindowHandle,
    app: WeakEntity<LyrelApp>,
}

#[derive(Default)]
pub struct WindowRegistry {
    windows: HashMap<WindowId, WindowEntry>,
    recent: Vec<WindowId>,
}

impl Global for WindowRegistry {}

impl WindowRegistry {
    pub fn init(cx: &mut App) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
    }

    pub fn count(cx: &mut App) -> usize {
        cx.try_global::<Self>().map_or(0, |reg| reg.windows.len())
    }

    pub fn most_recent(cx: &App) -> Option<WorkspaceId> {
        let reg = cx.try_global::<Self>()?;
        reg.recent
            .iter()
            .rev()
            .find_map(|id| reg.windows.get(id).map(|entry| entry.workspace))
    }

    pub fn open_windows(cx: &App) -> Vec<(WorkspaceId, WeakEntity<LyrelApp>)> {
        let Some(reg) = cx.try_global::<Self>() else {
            return Vec::new();
        };
        reg.windows
            .values()
            .map(|entry| (entry.workspace, entry.app.clone()))
            .collect()
    }

    pub fn window_for(cx: &App, workspace: WorkspaceId) -> Option<AnyWindowHandle> {
        let reg = cx.try_global::<Self>()?;
        reg.windows
            .values()
            .find(|entry| entry.workspace == workspace)
            .map(|entry| entry.handle)
    }

    pub fn app_for(cx: &App, workspace: WorkspaceId) -> Option<WeakEntity<LyrelApp>> {
        let reg = cx.try_global::<Self>()?;
        reg.windows
            .values()
            .find(|entry| entry.workspace == workspace)
            .map(|entry| entry.app.clone())
    }

    pub(crate) fn app_for_window(cx: &App, window: WindowId) -> Option<Entity<LyrelApp>> {
        cx.try_global::<Self>()?
            .windows
            .get(&window)
            .and_then(|entry| entry.app.upgrade())
    }

    pub(crate) fn live_apps(cx: &App) -> Vec<Entity<LyrelApp>> {
        let Some(reg) = cx.try_global::<Self>() else {
            return Vec::new();
        };
        reg.windows
            .values()
            .filter_map(|entry| entry.app.upgrade())
            .collect()
    }

    pub fn activate_workspace(cx: &mut App, workspace: WorkspaceId) -> bool {
        let handle = Self::window_for(cx, workspace);
        if let Some(handle) = handle {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
            return true;
        }
        false
    }

    pub fn refresh_locale(cx: &mut App, _skip: Option<WindowId>) {
        crate::ui::theme::set_menus(cx);
    }

    pub fn refresh_shells(_cx: &mut App) {}

    pub fn register(
        cx: &mut App,
        window_id: WindowId,
        workspace: WorkspaceId,
        handle: AnyWindowHandle,
        app: WeakEntity<LyrelApp>,
    ) {
        Self::init(cx);
        let reg = cx.global_mut::<Self>();
        reg.windows.insert(
            window_id,
            WindowEntry {
                workspace,
                handle,
                app,
            },
        );
        reg.recent.retain(|id| *id != window_id);
        reg.recent.push(window_id);
    }

    pub fn unregister(cx: &mut App, window_id: WindowId) {
        if cx.has_global::<Self>() {
            let reg = cx.global_mut::<Self>();
            reg.windows.remove(&window_id);
            reg.recent.retain(|id| *id != window_id);
        }
    }
}

pub fn restore_target(cx: &App, _open_path: Option<&Path>) -> Option<(WorkspaceId, bool)> {
    let store = WorkspaceStore::all(cx);
    store.views.first().map(|ws| (ws.id, false))
}

pub fn announce_detached_at_launch(_cx: &mut App, _reopen: Option<(WorkspaceId, bool)>) {}

pub fn open(cx: &mut App, workspace: Option<WorkspaceId>) {
    open_at(cx, workspace, None);
}

pub fn reopen(cx: &mut App) {
    if let Some(ws) = WindowRegistry::most_recent(cx) {
        WindowRegistry::activate_workspace(cx, ws);
    } else {
        open(cx, None);
    }
}

pub fn menu_order(cx: &App) -> Vec<(WorkspaceId, bool)> {
    let open: std::collections::HashSet<WorkspaceId> = WindowRegistry::open_windows(cx)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    let store = WorkspaceStore::all(cx);
    if store.views.is_empty() {
        return open.into_iter().map(|id| (id, true)).collect();
    }
    store
        .views
        .iter()
        .map(|ws| (ws.id, open.contains(&ws.id)))
        .collect()
}

pub fn open_at(cx: &mut App, workspace: Option<WorkspaceId>, open_path: Option<PathBuf>) {
    WindowRegistry::init(cx);
    let workspace = workspace.unwrap_or_else(WorkspaceId::new);
    let bounds = WindowBounds::Windowed(Bounds::centered(None, size(px(1100.0), px(720.0)), cx));
    let options = WindowOptions {
        window_bounds: Some(bounds),
        ..Default::default()
    };
    let mut created: Option<Entity<LyrelApp>> = None;
    let opened = cx.open_window(options, |window, cx| {
        let app = cx.new(|cx| LyrelApp::for_workspace_at(workspace, open_path, window, cx));
        created = Some(app.clone());
        cx.new(|cx| Root::new(app, window, cx))
    });
    match (opened, created) {
        (Ok(handle), Some(app)) => {
            WindowRegistry::register(
                cx,
                handle.window_id(),
                workspace,
                handle.into(),
                app.downgrade(),
            );
        }
        (Err(error), _) => {
            log::error!("failed to open Next window: {error}");
        }
        _ => {}
    }
}

pub fn open_from_cli(cx: &mut App, path: Option<PathBuf>) {
    deliver_open_path(cx, path);
}

pub fn open_named_workspace_from_cli(cx: &mut App, workspace: WorkspaceId) {
    if !WindowRegistry::activate_workspace(cx, workspace) {
        open_at(cx, Some(workspace), None);
    }
}

pub fn open_remote_workspace_from_cli(cx: &mut App, _machine: &str, workspace: WorkspaceId) {
    open_named_workspace_from_cli(cx, workspace);
}

pub fn run_local_command(cx: &mut App, _cwd: PathBuf, _command: String) {
    reopen(cx);
}

pub fn quick_connect_from_url(
    cx: &mut App,
    _ssh: lyrel_foundation::core::ssh_profile::QuickConnect,
) {
    reopen(cx);
}

pub fn deliver_open_path(cx: &mut App, path: Option<PathBuf>) {
    if let Some(ws) = WindowRegistry::most_recent(cx) {
        WindowRegistry::activate_workspace(cx, ws);
        if let Some(path) = path
            && let Some(app) = WindowRegistry::app_for(cx, ws).and_then(|w| w.upgrade())
        {
            app.update(cx, |app, cx| app.open_path(path, cx));
        }
    } else {
        open_at(cx, None, path);
    }
}
