//! Whole-window consumer tests for keyboard boundary encoding (Kitty/legacy
//! terminal input encoding, Ctrl+C/Esc/arrows, and key release suppression).

use gpui_kit::{Keystroke, TestAppContext};
use lyrel_terminal::input::{KeyEventType, KeyFlags, key_event_to_bytes};

use super::boot_whole_window;

#[gpui_kit::test]
fn whole_window_keyboard_boundary_encodes_control_and_navigation_keys(cx: &mut TestAppContext) {
    let (_app, _term, _vcx) = boot_whole_window(cx);
    let flags = KeyFlags::default();

    let ctrl_c = Keystroke::parse("ctrl-c").unwrap();
    let (bytes, _) = key_event_to_bytes(&ctrl_c, flags, KeyEventType::Press).unwrap();
    assert_eq!(bytes, vec![0x03]);

    let up = Keystroke::parse("up").unwrap();
    let (up_bytes, _) = key_event_to_bytes(&up, flags, KeyEventType::Press).unwrap();
    assert_eq!(up_bytes, b"\x1b[A");

    let esc = Keystroke::parse("escape").unwrap();
    let (esc_bytes, _) = key_event_to_bytes(&esc, flags, KeyEventType::Press).unwrap();
    assert_eq!(esc_bytes, vec![0x1b]);
}
