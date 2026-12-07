pub mod app;
pub mod assets;
#[cfg(target_os = "windows")]
pub mod backdrop;
pub(crate) mod block_view;
pub(crate) mod caffeine;
pub(crate) mod ime;
pub mod keymap;
pub(crate) mod motion;
pub(crate) mod next_terminal;
pub mod notice;
pub(crate) mod notification_history;
#[cfg(target_os = "macos")]
pub mod platform;
pub(crate) mod shell_layout;
pub(crate) mod surface_coordinator;
pub mod theme;
pub(crate) mod theme_transition;
pub mod tray;
mod window_chrome;
pub(crate) mod window_plugins;
pub mod windows;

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
