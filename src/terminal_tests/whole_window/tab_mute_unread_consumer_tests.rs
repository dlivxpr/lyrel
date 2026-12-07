//! Whole-window consumer tests for tab mute / unread badge coordination with
//! `TrayState`.

use gpui_kit::{BorrowAppContext as _, TestAppContext};

use crate::ui::tray::TrayState;

use super::boot_whole_window;

#[gpui_kit::test]
fn whole_window_tab_mute_unread_updates_terminal_and_tray_badge(cx: &mut TestAppContext) {
    let (_app, term, mut vcx) = boot_whole_window(cx);
    vcx.update(|_window, cx| {
        term.update(cx, |t, cx| {
            t.mark_unread(cx);
            assert!(t.is_unread());
        });
        cx.update_global::<TrayState, _>(|tray, _| {
            tray.set_unread_count(1);
            assert!(tray.tooltip().contains("1 unread"));
        });
        term.update(cx, |t, cx| {
            t.set_muted(true, cx);
            t.clear_unread(cx);
            t.mark_unread(cx);
            assert!(!t.is_unread());
        });
    });
}
