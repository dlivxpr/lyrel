//! Whole-window consumer tests for OSC 9;4 progress bar state propagation.

use gpui_kit::TestAppContext;

use super::boot_whole_window;

#[gpui_kit::test]
fn whole_window_progress_clamps_and_clears_progress_percentage(cx: &mut TestAppContext) {
    let (_app, term, mut vcx) = boot_whole_window(cx);
    vcx.update(|_window, cx| {
        term.update(cx, |t, cx| {
            assert_eq!(t.progress_percent(), None);
            t.set_progress(Some(45), cx);
            assert_eq!(t.progress_percent(), Some(45));
            t.set_progress(Some(180), cx);
            assert_eq!(t.progress_percent(), Some(100));
            t.set_progress(None, cx);
            assert_eq!(t.progress_percent(), None);
        });
    });
}
