//! Next-native desktop window shell (`LyrelApp`) backed by `lyrel-runtime`,
//! `NextTerminal`, `BlockView` / `RoamingWorkspace`, `ShellLayoutRuntime`, and
//! `WindowPluginRuntime`.

use std::path::PathBuf;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, Context, Entity, FocusHandle, Focusable, IntoElement, Render, Window, div, prelude::*, px,
};
use lyrel_ui_base::config::Config;
use lyrel_ui_base::session::WorkspaceId;
use uuid::Uuid;

use crate::ui::block_view::RoamingWorkspace;
use crate::ui::next_terminal::{self, NextTerminal, Route};
use crate::ui::surface_coordinator::SurfaceCoordinator;

/// Main Next desktop window entity backed by `RoamingWorkspace` + `BlockView`.
pub struct LyrelApp {
    pub(crate) workspace: WorkspaceId,
    focus: FocusHandle,
    roaming: Entity<RoamingWorkspace>,
    pending_open_paths: Vec<PathBuf>,
    pub(crate) surfaces: SurfaceCoordinator,
    font_size: f32,
}

impl LyrelApp {
    pub fn ensure_image_proxy_resolver(cx: &mut App) {
        let _ = cx;
    }

    pub fn for_workspace(
        workspace: WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::for_workspace_at(workspace, None, window, cx)
    }

    pub fn for_workspace_at(
        workspace: WorkspaceId,
        cwd: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = cx.global::<Config>().clone();
        let font_size = config.font_size;
        let launch_cwd = cwd.as_ref().and_then(|p| {
            if p.is_file() {
                p.parent().map(PathBuf::from)
            } else {
                Some(p.clone())
            }
        });
        let launch = next_terminal::launch(launch_cwd, None);
        let terminal =
            cx.new(|cx| NextTerminal::new(Route::Local, launch, None, font_size, window, cx));
        let state_dir =
            lyrel_foundation::core::config::config_dir_path().map(|dir| dir.join("next-terminal"));
        let roaming_workspace_id = Uuid::new_v4();
        let initial_block_id = Uuid::new_v4();
        let roaming = cx.new(|cx| {
            let mut ws = RoamingWorkspace::new(
                roaming_workspace_id,
                "local".into(),
                state_dir.clone(),
                Route::Local,
                font_size,
            );
            ws.mount_initial_terminal(initial_block_id, terminal, cx);
            ws
        });
        if let Some(dir) = state_dir
            && dir.is_dir()
        {
            RoamingWorkspace::start_roaming_subscription(
                &roaming,
                dir,
                roaming_workspace_id,
                window,
                cx,
            );
        }
        let mut pending_open_paths = Vec::new();
        if let Some(path) = cwd
            && path.is_file()
        {
            pending_open_paths.push(path);
        }
        let focus = cx.focus_handle();
        Self {
            workspace,
            focus,
            roaming,
            pending_open_paths,
            surfaces: SurfaceCoordinator::default(),
            font_size,
        }
    }

    pub fn workspace_id(&self) -> WorkspaceId {
        self.workspace
    }

    pub fn apply_config(&mut self, config: &Config, cx: &mut Context<Self>) {
        self.font_size = config.font_size;
        self.roaming
            .update(cx, |ws, cx| ws.set_font_size(config.font_size, cx));
        cx.notify();
    }

    pub fn open_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.pending_open_paths.push(path);
        cx.notify();
    }

    pub fn sync_browser_surfaces(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    pub(crate) fn agent_rows(&self, _cx: &App) -> Vec<crate::ui::tray::AgentRow> {
        Vec::new()
    }

    pub(crate) fn owns_leaf(&self, _leaf: u64) -> bool {
        false
    }

    pub(crate) fn handle_tray_action(
        &mut self,
        action: crate::ui::tray::TrayAction,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(action, crate::ui::tray::TrayAction::Quit) {
            cx.quit();
        }
    }
}

impl Focusable for LyrelApp {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for LyrelApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.pending_open_paths.is_empty() {
            let paths = std::mem::take(&mut self.pending_open_paths);
            self.roaming.update(cx, |ws, cx| {
                for path in paths {
                    ws.open_local_path(path, window, cx);
                }
            });
        }
        let theme = cx.theme();
        div()
            .id("lyrel-next-window")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(self.font_size))
            .child(self.roaming.clone())
    }
}
