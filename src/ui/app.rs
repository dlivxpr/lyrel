//! Next-native desktop window shell (`LyrelApp`) backed by `lyrel-runtime`,
//! `NextTerminal`, `BlockView` / `RoamingWorkspace`, `ShellLayoutRuntime`, and
//! `WindowPluginRuntime`.

use std::path::PathBuf;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, Context, Entity, EntityId, FocusHandle, Focusable, IntoElement, Render, Window, div,
    prelude::*, px,
};
use lyrel_ui_base::config::Config;
use lyrel_ui_base::session::WorkspaceId;

use crate::ui::next_terminal::{self, NextTerminal, Route};
use crate::ui::surface_coordinator::SurfaceCoordinator;

/// Main Next desktop window entity.
pub struct LyrelApp {
    pub(crate) workspace: WorkspaceId,
    focus: FocusHandle,
    terminal: Entity<NextTerminal>,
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
        let launch = next_terminal::launch(cwd, None);
        let terminal =
            cx.new(|cx| NextTerminal::new(Route::Local, launch, None, font_size, window, cx));
        let focus = cx.focus_handle();
        Self {
            workspace,
            focus,
            terminal,
            surfaces: SurfaceCoordinator::default(),
            font_size,
        }
    }

    pub fn workspace_id(&self) -> WorkspaceId {
        self.workspace
    }

    pub fn apply_config(&mut self, config: &Config, cx: &mut Context<Self>) {
        self.font_size = config.font_size;
        cx.notify();
    }

    pub fn open_path(&mut self, _path: PathBuf, cx: &mut Context<Self>) {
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .id("lyrel-next-window")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(self.font_size))
            .child(self.terminal.clone())
    }
}
