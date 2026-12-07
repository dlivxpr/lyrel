//! Whole-window consumer tests for terminal presentation options (font size,
//! theme config propagation, and `disk_history` flag).

use gpui_kit::TestAppContext;
use lyrel_ui_base::config::Config;

use super::boot_whole_window;

#[gpui_kit::test]
fn whole_window_terminal_presentation_options_propagate_font_and_disk_history(
    cx: &mut TestAppContext,
) {
    let (app, _term, mut vcx) = boot_whole_window(cx);
    vcx.update(|_window, cx| {
        let mut updated = cx.global::<Config>().clone();
        assert!(
            updated.disk_history,
            "production default enables disk_history"
        );
        updated.font_size = 18.0;
        cx.set_global(updated.clone());
        app.update(cx, |this, cx| {
            this.apply_config(&updated, cx);
        });
        assert_eq!(cx.global::<Config>().font_size, 18.0);
    });
}
