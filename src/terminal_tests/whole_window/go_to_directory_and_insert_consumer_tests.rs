//! Whole-window consumer tests for Go-To-Directory / shell-quoted path insertion
//! into the focused NextTerminal.

use gpui_kit::TestAppContext;

use super::boot_whole_window;

#[gpui_kit::test]
fn whole_window_go_to_directory_and_insert_quotes_paths_into_cmd_editor(cx: &mut TestAppContext) {
    let (_app, term, mut vcx) = boot_whole_window(cx);
    let quoted =
        crate::core::shell_quote::quote_for_shell("/tmp/project dir/hello world", Some("bash"));
    vcx.update(|_window, cx| {
        term.update(cx, |t, cx| {
            t.toggle_cmd_editor(cx);
            t.cmd_editor_insert(&format!("cd {quoted}"), cx);
            assert!(t.cmd_editor_text().contains("cd "));
            assert!(t.cmd_editor_text().contains("hello world"));
        });
    });
}
