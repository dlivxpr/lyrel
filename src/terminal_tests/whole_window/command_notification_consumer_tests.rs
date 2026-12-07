//! Whole-window consumer tests for command-completion notifications and unread
//! history persistence on Next windows.

use gpui_kit::TestAppContext;

use super::boot_whole_window;

#[gpui_kit::test]
fn whole_window_command_notification_respects_mute_and_marks_unread(cx: &mut TestAppContext) {
    let (_app, term, mut vcx) = boot_whole_window(cx);
    vcx.update(|_window, cx| {
        term.update(cx, |t, cx| {
            t.set_muted(false, cx);
            t.mark_unread(cx);
            assert!(t.is_unread());
            t.clear_unread(cx);
            assert!(!t.is_unread());

            // Muted terminal suppresses unread notification badges.
            t.set_muted(true, cx);
            t.mark_unread(cx);
            assert!(!t.is_unread());
        });
    });
}
