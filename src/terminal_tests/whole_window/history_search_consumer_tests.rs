//! Whole-window consumer tests for Ctrl+R interactive fuzzy history search.

use gpui_kit::TestAppContext;

use super::boot_whole_window;

#[gpui_kit::test]
fn whole_window_history_search_filters_and_accepts_into_cmd_editor(cx: &mut TestAppContext) {
    let (_app, term, mut vcx) = boot_whole_window(cx);
    vcx.update(|_window, cx| {
        term.update(cx, |t, cx| {
            t.record_command_history("cargo build --release");
            t.record_command_history("git log --oneline -n 10");
            t.open_reverse_search(cx);
            for ch in ["g", "l", "o", "g"] {
                let mut ks = gpui_kit::Keystroke::parse(ch).unwrap();
                ks.key_char = Some(ch.into());
                assert!(t.handle_reverse_search_key(&ks, cx));
            }
            assert_eq!(t.reverse_search_selected(), Some("git log --oneline -n 10"));
            let enter = gpui_kit::Keystroke::parse("enter").unwrap();
            assert!(t.handle_reverse_search_key(&enter, cx));
            assert_eq!(t.cmd_editor_text(), "git log --oneline -n 10");
        });
    });
}
