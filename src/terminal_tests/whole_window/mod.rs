//! Whole-window GPUI consumer integration test suites migrated onto the Next
//! stack (`LyrelApp` + `RoamingWorkspace` + `NextTerminal` + `lyrel-runtime` +
//! `lyrel-host`), with zero dependency on `rio-vt` or retired legacy crates.

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use lyrel_ui_base::config::Config;
use lyrel_ui_base::session::WorkspaceId;

use crate::ui::app::LyrelApp;
use crate::ui::browser::HtmlPreviewService;
use crate::ui::caffeine::CaffeineState;
use crate::ui::next_terminal::{NextTerminal, Route};
use crate::ui::shell_layout::ShellLayoutRuntime;
use crate::ui::tray::TrayState;
use crate::ui::window_plugins::WindowPluginRuntime;

pub(super) fn boot_whole_window<'a>(
    cx: &'a mut TestAppContext,
) -> (
    Entity<LyrelApp>,
    Entity<NextTerminal>,
    &'a mut VisualTestContext,
) {
    lyrel_ui_base::config::pin_test_config_dir();
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(Config::default());
        ShellLayoutRuntime::install(cx, false);
        WindowPluginRuntime::install(cx);
        cx.set_global(HtmlPreviewService::default());
        CaffeineState::init(cx);
        TrayState::init(cx, true);
    });
    let (app, cx_win) = cx.add_window_view(|window, cx| {
        LyrelApp::for_workspace_at(WorkspaceId::new(), None, Route::Local, None, window, cx)
    });
    let term = app.read_with(cx_win, |this, cx| {
        this.roaming()
            .read(cx)
            .focused_terminal()
            .expect("initial LyrelApp window mounts a live NextTerminal")
    });
    (app, term, cx_win)
}

mod command_notification_consumer_tests;
mod go_to_directory_and_insert_consumer_tests;
mod history_search_consumer_tests;
mod history_search_pty_consumer_tests;
mod keyboard_boundary_consumer_tests;
mod program_attention_consumer_tests;
mod program_status_consumer_tests;
mod program_summary_consumer_tests;
mod progress_consumer_tests;
mod prompt_jump_consumer_tests;
mod remote_drag_drop_consumer_tests;
mod runtime_closure_consumer_tests;
mod tab_mute_unread_consumer_tests;
mod terminal_presentation_options_consumer_tests;
mod title_consumer_tests;
