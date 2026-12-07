pub mod app;
pub mod assets;
#[cfg(target_os = "windows")]
pub mod backdrop;
pub(crate) mod block_view;
pub(crate) mod browser;
pub(crate) mod caffeine;
pub(crate) mod file_tree;
pub(crate) mod ime;
pub(crate) mod insights;
pub mod keymap;
pub(crate) mod motion;
pub(crate) mod next_terminal;
pub(crate) mod notification_history;
pub(crate) mod palette;
#[cfg(target_os = "macos")]
pub mod platform;
pub(crate) mod scm;
pub(crate) mod search;
pub(crate) mod settings;
pub(crate) mod sftp;
pub(crate) mod shell_layout;
pub(crate) mod ssh_connect;
pub(crate) mod surface_coordinator;
pub mod theme;
pub(crate) mod theme_transition;
pub(crate) mod tray;
mod window_chrome;
pub(crate) mod window_plugins;
pub mod windows;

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
