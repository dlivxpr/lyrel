//! Whole-window consumer tests for terminal title & CWD updates visible to the
//! workspace chrome and tab bar.

use std::path::PathBuf;

use gpui_kit::TestAppContext;

use super::boot_whole_window;

#[gpui_kit::test]
fn whole_window_title_and_cwd_updates_propagate_on_terminal_view(cx: &mut TestAppContext) {
    let (_app, term, vcx) = boot_whole_window(cx);
    vcx.update(|_window, cx| {
        term.update(cx, |t, cx| {
            t.set_title("cargo test · lyrel-runtime", cx);
            assert_eq!(t.title(), "cargo test · lyrel-runtime");
            let dir = PathBuf::from("/workspace/lyrel");
            t.set_cwd(Some(dir.clone()), cx);
            assert_eq!(t.cwd(), Some(&dir));
        });
    });
}
