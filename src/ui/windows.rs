//! Desktop window registry, geometry persistence, and workspace window lifecycle for Next `LyrelApp`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::{Root, TitleBar};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Global, TitlebarOptions, WeakEntity,
    WindowBounds, WindowDecorations, WindowId, WindowOptions, point, px, size,
};
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::current_language_code;
use lyrel_ui_base::notification_history::{Notification, NotificationWindowExt as _};
use lyrel_ui_base::session::{WindowState, WorkspaceId, WorkspaceStore};
use lyrel_wire::terminal::{ManagedSsh, SshHost};

use crate::ui::app::{LyrelApp, WorkbenchTab};
use crate::ui::terminal_view::Route;

const DEFAULT_SIZE: (f32, f32) = (1440.0, 900.0);
const MIN_SIZE: (f32, f32) = (720.0, 520.0);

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

    pub fn activate_workspace(cx: &mut App, workspace: WorkspaceId) -> bool {
        let handle = Self::window_for(cx, workspace);
        if let Some(handle) = handle {
            WorkspaceStore::focus(cx, workspace);
            let _ = handle.update(cx, |_, window, _| window.activate_window());
            return true;
        }
        false
    }

    pub fn close_workspace_window(cx: &mut App, workspace: WorkspaceId) -> bool {
        if let Some(handle) = Self::window_for(cx, workspace) {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            WorkspaceStore::close_window(cx, workspace);
            return true;
        }
        false
    }

    pub fn refresh_locale(cx: &mut App, _skip: Option<WindowId>) {
        crate::ui::theme::set_menus(cx);
    }

    pub fn refresh_shells(cx: &mut App) {
        for (_, weak_app) in Self::open_windows(cx) {
            if let Some(app) = weak_app.upgrade() {
                app.update(cx, |app, cx| app.refresh_shells(cx));
            }
        }
    }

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

pub fn restore_target(cx: &mut App, _open_path: Option<&Path>) -> Option<(WorkspaceId, usize)> {
    let restore_enabled = cx.try_global::<Config>().is_none_or(|c| c.restore_session);
    if !restore_enabled {
        return None;
    }
    WorkspaceStore::restore_one(cx)
}

pub fn announce_detached_at_launch(cx: &mut App, reopen: Option<(WorkspaceId, usize)>) {
    let Some((ws, detached)) = reopen else {
        return;
    };
    if detached == 0 {
        return;
    }
    if let Some(handle) = WindowRegistry::window_for(cx, ws) {
        let is_zh = current_language_code() == "zh-CN";
        let msg = if is_zh {
            format!("另有 {detached} 个工作区在后台保留，可通过工作区切换器重新打开")
        } else {
            format!("{detached} other workspace(s) remain saved in Workspace Switcher")
        };
        let _ = handle.update(cx, |_, window, cx| {
            window.notify_app(Notification::info(msg), cx);
        });
    }
}

pub fn open(cx: &mut App, workspace: Option<WorkspaceId>) {
    open_at(cx, workspace, None);
}

pub fn reopen(cx: &mut App) {
    if let Some(ws) = WindowRegistry::most_recent(cx) {
        WindowRegistry::activate_workspace(cx, ws);
    } else {
        let target = WorkspaceStore::restore_one(cx).map(|(id, _)| id);
        open(cx, target);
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
    open_with_route(cx, workspace, open_path, Route::Local, None);
}

pub fn open_at_with_callback(
    cx: &mut App,
    workspace: Option<WorkspaceId>,
    open_path: Option<PathBuf>,
    on_open: impl FnOnce(&mut App) + 'static,
) {
    open_full(
        cx,
        workspace,
        None,
        open_path,
        Route::Local,
        None,
        None,
        Some(Box::new(on_open)),
    );
}

fn resolved_window_bounds(workspace: WorkspaceId, cx: &App) -> WindowBounds {
    let saved = WorkspaceStore::all(cx)
        .get(workspace)
        .and_then(|v| v.window)
        .or_else(WindowState::load);
    if let Some(st) = saved {
        let w = st.width.max(MIN_SIZE.0);
        let h = st.height.max(MIN_SIZE.1);
        WindowBounds::Windowed(Bounds::new(point(px(st.x), px(st.y)), size(px(w), px(h))))
    } else {
        WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1)),
            cx,
        ))
    }
}

pub(crate) fn open_with_route(
    cx: &mut App,
    workspace: Option<WorkspaceId>,
    open_path: Option<PathBuf>,
    route: Route,
    initial_command: Option<String>,
) {
    open_full(
        cx,
        workspace,
        None,
        open_path,
        route,
        initial_command,
        None,
        None,
    );
}

pub(crate) fn open_named_with_route(
    cx: &mut App,
    workspace: Option<WorkspaceId>,
    custom_name: Option<String>,
    open_path: Option<PathBuf>,
    route: Route,
) {
    open_full(
        cx,
        workspace,
        custom_name,
        open_path,
        route,
        None,
        None,
        None,
    );
}

pub(crate) fn open_with_transferred_tab(cx: &mut App, tab: WorkbenchTab, route: Route) {
    let cwd = tab.cwd.clone();
    open_full(cx, None, None, Some(cwd), route, None, Some(tab), None);
}

#[allow(clippy::too_many_arguments)]
fn open_full(
    cx: &mut App,
    workspace: Option<WorkspaceId>,
    custom_name: Option<String>,
    open_path: Option<PathBuf>,
    route: Route,
    initial_command: Option<String>,
    transferred_tab: Option<WorkbenchTab>,
    on_open: Option<Box<dyn FnOnce(&mut App)>>,
) {
    WindowRegistry::init(cx);
    let workspace = if cx.has_global::<WorkspaceStore>() {
        WorkspaceStore::claim(cx, workspace)
    } else {
        workspace.unwrap_or_default()
    };
    let bounds = resolved_window_bounds(workspace, cx);
    let options = WindowOptions {
        window_bounds: Some(bounds),
        app_id: Some("io.github.dlivxpr.lyrel".to_owned()),
        titlebar: Some(TitlebarOptions {
            title: Some("lyrel".into()),
            traffic_light_position: Some(crate::ui::window_chrome::traffic_light_position()),
            ..TitleBar::title_bar_options()
        }),
        window_decorations: Some(WindowDecorations::Client),
        window_background: crate::ui::theme::background_appearance(cx),
        window_min_size: Some(size(px(MIN_SIZE.0), px(MIN_SIZE.1))),
        ..Default::default()
    };
    let created = Rc::new(RefCell::new(None));
    let created_in_window = created.clone();
    let opened = cx.open_window(options, move |window, cx| {
        crate::ui::theme::apply_theme(Some(window), cx);
        let window_id = window.window_handle().window_id();
        let app = cx.new(|cx| {
            let mut instance = LyrelApp::for_workspace_with_options(
                workspace,
                custom_name,
                open_path,
                route,
                initial_command,
                transferred_tab,
                window,
                cx,
            );
            instance.install_window_lifecycle_hooks(window, cx);
            instance
        });
        cx.observe_release(&app, move |_, cx| {
            WindowRegistry::unregister(cx, window_id);
        })
        .detach();
        created_in_window.borrow_mut().replace(app.clone());
        cx.new(|cx| Root::new(app, window, cx))
    });
    cx.spawn(async move |cx| match opened.await {
        Ok(handle) => {
            let app = created.borrow_mut().take();
            let Some(app) = app else {
                log::error!("opened Next window without its application");
                return;
            };
            cx.update(|cx| {
                WindowRegistry::register(
                    cx,
                    handle.window_id(),
                    workspace,
                    handle.into(),
                    app.downgrade(),
                );
                if let Some(on_open) = on_open {
                    on_open(cx);
                }
            });
        }
        Err(error) => log::error!("failed to open Next window: {error}"),
    })
    .detach();
}

pub fn open_from_cli(cx: &mut App, path: Option<PathBuf>) {
    deliver_open_path(cx, path);
}

pub fn open_named_workspace_from_cli(cx: &mut App, workspace: WorkspaceId) {
    if !WindowRegistry::activate_workspace(cx, workspace) {
        open_at(cx, Some(workspace), None);
    }
}

pub fn open_remote_workspace_from_cli(cx: &mut App, machine: &str, workspace: WorkspaceId) {
    if WindowRegistry::activate_workspace(cx, workspace) {
        return;
    }
    let profiles = cx
        .try_global::<Config>()
        .map(|c| c.ssh_profiles.clone())
        .unwrap_or_else(|| lyrel_foundation::core::config::Config::load().ssh_profiles);
    let known_hosts = lyrel_foundation::core::config::config_dir_path()
        .map(|d| d.join("known_hosts"))
        .unwrap_or_default();
    if let Some(profile) = profiles
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(machine) || p.host.eq_ignore_ascii_case(machine))
    {
        let identity = profile
            .expanded_identity_files()
            .into_iter()
            .next()
            .map(PathBuf::from)
            .unwrap_or_default();
        let route = Route::Managed(ManagedSsh {
            host: SshHost {
                host: profile.host.clone(),
                port: profile.port,
                user: lyrel_foundation::core::ssh_profile::login_user(&profile.user),
                identity,
                known_hosts,
                passphrase: None,
                password: None,
            },
            runtime: String::new(),
            state: String::new(),
        });
        open_with_route(cx, Some(workspace), None, route, None);
    } else {
        log::warn!("remote machine '{machine}' not found in ssh_profiles; opening local workspace");
        open_at(cx, Some(workspace), None);
    }
}

pub fn run_local_command(cx: &mut App, cwd: PathBuf, command: String) {
    open_with_route(cx, None, Some(cwd), Route::Local, Some(command));
}

pub fn quick_connect_from_url(
    cx: &mut App,
    ssh: lyrel_foundation::core::ssh_profile::QuickConnect,
) {
    let known_hosts = lyrel_foundation::core::config::config_dir_path()
        .map(|d| d.join("known_hosts"))
        .unwrap_or_default();
    let user = ssh
        .user
        .as_deref()
        .map(lyrel_foundation::core::ssh_profile::login_user)
        .unwrap_or_else(|| lyrel_foundation::core::ssh_profile::login_user(""));
    let route = Route::BareSsh(SshHost {
        host: ssh.host.clone(),
        port: ssh.port_or_default(),
        user,
        identity: PathBuf::new(),
        known_hosts,
        passphrase: None,
        password: None,
    });
    open_with_route(cx, None, None, route, None);
}

pub fn open_browser_url(cx: &mut App, url: String) {
    if let Some(ws) = WindowRegistry::most_recent(cx) {
        WindowRegistry::activate_workspace(cx, ws);
        if let Some(app) = WindowRegistry::app_for(cx, ws).and_then(|w| w.upgrade()) {
            app.update(cx, |app, cx| app.open_url(url, None, cx));
            return;
        }
    }
    open_at_with_callback(cx, None, None, move |cx| {
        if let Some(ws) = WindowRegistry::most_recent(cx)
            && let Some(app) = WindowRegistry::app_for(cx, ws).and_then(|w| w.upgrade())
        {
            app.update(cx, |app, cx| app.open_url(url, None, cx));
        }
    });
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
