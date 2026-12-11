pub mod app;
pub mod assets;
#[cfg(target_os = "windows")]
pub mod backdrop;
pub(crate) mod block_diff;
pub(crate) mod block_view;
pub(crate) mod browser;
pub(crate) mod caffeine;
pub(crate) mod file_tree;
pub(crate) mod forwards;
pub(crate) mod home;
pub(crate) mod host_metrics;
pub(crate) mod ime;
pub(crate) mod insights;
pub mod keymap;
pub(crate) mod markdown_safety;
pub(crate) mod motion;
pub(crate) mod notification_history;
pub(crate) mod palette;
pub(crate) mod panel_slide;
#[cfg(target_os = "macos")]
pub mod platform;
pub(crate) mod right_panel;
pub(crate) mod roaming;
pub(crate) mod scm;
pub(crate) mod search;
pub(crate) mod settings;
pub(crate) mod settings_window;
pub(crate) mod sftp;
pub(crate) mod shell_layout;
pub(crate) mod ssh_connect;
pub(crate) mod ssh_prompt;
pub(crate) mod status_bar;
pub(crate) mod surface_coordinator;
pub(crate) mod switcher;
pub(crate) mod system_badge;
pub(crate) mod tab_sidebar;
pub(crate) mod terminal_view;
pub mod theme;
pub(crate) mod theme_transition;
pub(crate) mod tray;
pub(crate) mod tree_disclosure;
mod window_chrome;
pub(crate) mod window_plugins;
pub mod windows;
pub(crate) mod worktree_picker;
pub(crate) mod worktree_prompt;

/// Runs a `SharedHost` call off the GPUI UI thread so `guard_off_ui()` is always honored.
pub(crate) fn off_ui_thread<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    if lyrel_foundation::host::is_ui_thread() {
        std::thread::scope(|s| s.spawn(f).join().expect("host worker thread panicked"))
    } else {
        f()
    }
}

/// Opens a local file or directory in the operating system's default handler / file manager.
pub(crate) fn open_external_path(path: &std::path::Path) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        let _ = std::process::Command::new("explorer")
            .arg(path)
            .creation_flags(0x0800_0000)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

#[cfg(test)]
pub(crate) use lyrel_ui_base::dialog::confirm_answers;

#[cfg(test)]
mod tests {
    #[test]
    fn the_action_answers_return_and_the_safe_one_answers_escape() {
        let [action, keep] = super::confirm_answers("Delete", "Cancel");
        assert_eq!(action.label(), "Delete");
        assert!(!action.is_cancel(), "answer 0 has to keep Return");
        assert_eq!(keep.label(), "Cancel");
        assert!(keep.is_cancel(), "only a cancel answer is given Escape");
    }
}
