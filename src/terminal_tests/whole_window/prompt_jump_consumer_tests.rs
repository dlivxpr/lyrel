//! Whole-window consumer tests for Jump to Previous / Next Prompt navigation.

use gpui_kit::TestAppContext;

use super::boot_whole_window;

#[gpui_kit::test]
fn whole_window_prompt_jump_moves_between_recorded_osc133_prompts(cx: &mut TestAppContext) {
    let (_app, term, mut vcx) = boot_whole_window(cx);
    vcx.update(|_window, cx| {
        term.update(cx, |t, cx| {
            t.record_prompt_row(12);
            t.record_prompt_row(40);
            t.record_prompt_row(85);
            assert_eq!(t.jump_to_previous_prompt(cx), Some(85));
            assert_eq!(t.jump_to_next_prompt(cx), Some(12));
            assert_eq!(t.jump_to_previous_prompt(cx), Some(85));
        });
    });
}
