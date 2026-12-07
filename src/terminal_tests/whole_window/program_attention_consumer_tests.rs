//! Whole-window consumer tests for coding-agent attention & Caffeine
//! automatic WhileAgentsWork sleep hold coordination.

use gpui_kit::{BorrowAppContext as _, TestAppContext};

use crate::ui::caffeine::{CaffeineMode, CaffeineState};

use super::boot_whole_window;

#[gpui_kit::test]
fn whole_window_program_attention_coordinates_caffeine_while_agents_work(cx: &mut TestAppContext) {
    let (_app, _term, mut vcx) = boot_whole_window(cx);
    vcx.update(|_window, cx| {
        cx.update_global::<CaffeineState, _>(|c, _| {
            c.set_mode(CaffeineMode::WhileAgentsWork, false);
            assert!(!c.is_held(), "idle agent must not hold sleep assertion");
            c.reconcile(true);
            assert!(c.is_held(), "working agent must acquire idle-sleep hold");
            c.reconcile(false);
            assert!(!c.is_held(), "releasing working state must drop sleep hold");
            c.reset();
        });
    });
}
