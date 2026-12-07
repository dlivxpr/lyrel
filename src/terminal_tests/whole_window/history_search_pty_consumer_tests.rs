//! Whole-window consumer tests for history search submission & command dispatch.

use gpui_kit::TestAppContext;

use super::boot_whole_window;

#[gpui_kit::test]
fn whole_window_history_search_pty_submits_selected_command_and_clears_editor(
    cx: &mut TestAppContext,
) {
    let (_app, term, mut vcx) = boot_whole_window(cx);
    vcx.update(|_window, cx| {
        term.update(cx, |t, cx| {
            t.record_command_history("echo next-history-ok");
            t.toggle_cmd_editor(cx);
            t.cmd_editor_insert("echo next", cx);
            assert!(t.cmd_editor_accept_completion(cx));
            assert_eq!(t.cmd_editor_text(), "echo next-history-ok");
            let submitted = t.cmd_editor_submit(cx);
            assert_eq!(submitted.as_deref(), Some("echo next-history-ok"));
            assert!(t.cmd_editor_text().is_empty());
        });
    });
}
