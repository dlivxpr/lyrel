//! Whole-window consumer tests for plain-text program summary sanitization.

use gpui_kit::TestAppContext;
use lyrel_foundation::core::program_status::plain_program_text;

use super::boot_whole_window;

#[gpui_kit::test]
fn whole_window_program_summary_neutralizes_bidi_and_control_characters(cx: &mut TestAppContext) {
    let (_app, _term, _vcx) = boot_whole_window(cx);
    let clean = plain_program_text("Building\u{202E}lyrel-runtime\x1b[0m");
    assert!(
        !clean.contains('\u{202E}'),
        "bidi override must be neutralized"
    );
    assert!(
        !clean.contains('\x1b'),
        "ESC control byte must be neutralized"
    );
    assert!(clean.contains('\u{FFFD}'));
    assert_eq!(
        plain_program_text("Building lyrel-runtime"),
        "Building lyrel-runtime"
    );
}
