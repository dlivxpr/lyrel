//! Chrome for the small modal cards the app draws itself — the SSH sheet, the
//! worktree prompt — and the buttons and key hints the home page shares with
//! them.
//!
//! The workspace switcher is the reference: the same 12px card, 48px header
//! row with an `esc` cap, hairline-divided footer and faint keycaps. Each of
//! these cards used to spell its own padding, title weight and button variants
//! out a builder call at a time, and they had drifted — a 20px inset here, a
//! semibold title there, the accent-filled primary everywhere. One place now,
//! so two sheets on screen at once cannot disagree about what a dialog is.

use gpui_kit::component::input::Input;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnimationExt as _, AnyElement, App, Div, ElementId, Hsla, MouseButton, SharedString, Stateful,
    div, prelude::*, px, rems,
};

use crate::ui::right_panel::{HEADING, TEXT};
use lyrel_ui_base::presets::Surface;

// The shared card grid and button live in `lyrel-ui-base` so the workbench
// editor's overlays and this shell chrome cannot drift apart; the composed
// card helpers below build on them.
pub(crate) use lyrel_ui_base::dialog::{
    CARD_RADIUS, FIELD_H, FOOTER_H, HEADER_H, INSET, KEYCAP, Tone, button,
};

/// Space between a field's label and its well, and between one field and the
/// next. Four-pixel grid: tight inside a pair, a step wider between pairs.
const LABEL_GAP: f32 = 6.;
const FIELD_GAP: f32 = 14.;

/// The ladder a dialog's hovers are taken from. Cards sit on the popover
/// surface; the home page passes the window's own.
pub(crate) fn popover_rungs(cx: &App) -> Surface {
    cx.global::<lyrel_ui_base::presets::Surfaces>().popover
}

/// The card itself, opaque and occluding. Callers add the header, body and
/// footer as children, in that order.
///
/// `title` is what a screen reader announces the card as — a dialog, named
/// by the question it asks.
pub(crate) fn card(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    width: f32,
    cx: &App,
) -> Stateful<Div> {
    v_flex()
        .id(id)
        .relative()
        .role(gpui_kit::Role::Dialog)
        .aria_label(title)
        .occlude()
        // Clicks anywhere inside a dialog card — including while its entrance
        // transition is in flight — must never bubble to a dismissing scrim.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .w(px(width))
        .map(|panel| crate::ui::theme::floating_surface(panel, cx))
        .rounded(px(CARD_RADIUS))
        .overflow_hidden()
}

/// Applies the shared transient entrance (`TRANSIENT_MS = 190ms`, `-0.5rem`
/// vertical drop + opacity fade, `ease_out_quint`, scaled by
/// `motion::speed_scale`) to a unified modal dialog card. Under `Off` /
/// reduced motion the card renders at its final state in 0 animation frames.
pub(crate) fn enter<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    card: E,
    cx: &App,
) -> AnyElement {
    if crate::ui::motion::is_reduced(cx) {
        return card.into_any_element();
    }
    card.with_animation(id, crate::ui::motion::entrance(cx), |card, delta| {
        card.opacity(delta)
            .top(rems(crate::ui::motion::FLOAT_OFFSET * (delta - 1.0)))
    })
    .into_any_element()
}

/// The title row: the title at body size in medium, and the `esc` cap on the
/// right that says how to back out. Every card here answers Escape.
pub(crate) fn header(title: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .flex_none()
        .items_center()
        .gap(px(10.))
        .h(px(HEADER_H))
        .pl(px(INSET))
        .pr(px(14.))
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(rems(TEXT))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .child(title),
        )
        .child(keycap("esc", cx))
}

/// The card's content column.
pub(crate) fn body() -> Div {
    v_flex()
        .gap(px(FIELD_GAP))
        .px(px(INSET))
        .pt(px(16.))
        .pb(px(18.))
}

/// The button row: answers on the right, the action last, over a hairline.
pub(crate) fn footer(cx: &App) -> Div {
    h_flex()
        .flex_none()
        .items_center()
        .justify_end()
        .gap(px(6.))
        .h(px(FOOTER_H))
        .px(px(6.))
        .border_t_1()
        .border_color(cx.theme().border)
}

/// A field's name: the compact section-heading step, medium, secondary ink.
pub(crate) fn label(text: impl IntoElement, cx: &App) -> Div {
    div()
        .text_size(rems(HEADING))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

/// The fill of a well on a card: one rung up the card's own ladder.
///
/// Not the theme's `muted`. That one is a step off the *window*, and a card
/// sits on the popover surface, which a dark theme lifts to about the same
/// value — so in the dark every field on a dialog lost its shape and the
/// labels floated over nothing.
pub(crate) fn well_fill(cx: &App) -> Hsla {
    gpui_kit::rgb(popover_rungs(cx).hover).into()
}

/// A text field in its well. The input loses its own border and fill — the
/// well is the shape — and keeps its padding, which is the text's inset.
pub(crate) fn field(input: Input, cx: &App) -> Div {
    h_flex()
        .items_center()
        .h(px(FIELD_H))
        .rounded(lyrel_ui_base::rounding::ROW_RADIUS)
        .bg(well_fill(cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(input.appearance(false).small()),
        )
}

/// A label over its field.
pub(crate) fn labelled(name: impl IntoElement, input: Input, cx: &App) -> Div {
    v_flex()
        .gap(px(LABEL_GAP))
        .child(label(name, cx))
        .child(field(input, cx))
}

/// A label over a control that is not a text field.
pub(crate) fn labelled_control(name: impl IntoElement, control: impl IntoElement, cx: &App) -> Div {
    v_flex()
        .gap(px(LABEL_GAP))
        .child(label(name, cx))
        .child(control)
}

/// A dropdown's closed face, in the same well as a text field, so a form of
/// fields and choices still reads as one column.
pub(crate) fn select_well(
    id: impl Into<gpui_kit::ElementId>,
    value: impl Into<gpui_kit::SharedString>,
    cx: &App,
) -> gpui_kit::Stateful<Div> {
    let tk = crate::ui::settings::kit::Tk::of(cx);
    h_flex()
        .id(id)
        .h(px(FIELD_H))
        .pl(px(10.))
        .pr(px(9.))
        .gap(px(8.))
        .items_center()
        .rounded(lyrel_ui_base::rounding::ROW_RADIUS)
        .bg(well_fill(cx))
        .cursor_pointer()
        .child(div().flex_1().min_w_0().truncate().child(value.into()))
        .child(crate::ui::settings::kit::chevron_down(&tk))
}

/// A block of read-only detail — a host and its key — set on the field's
/// fill, so it reads as a value to check rather than a line of prose.
pub(crate) fn well(cx: &App) -> Div {
    v_flex()
        .gap(px(4.))
        .px(px(10.))
        .py(px(8.))
        .rounded(lyrel_ui_base::rounding::ROW_RADIUS)
        .bg(well_fill(cx))
}

/// A key named in a hint: a small faint cap, never a button outline. The same
/// cap the switcher's header and footer draw.
pub(crate) fn keycap(label: impl Into<SharedString>, cx: &App) -> gpui_kit::AnyElement {
    let theme = cx.theme();
    div()
        .flex_shrink_0()
        .min_w(px(KEYCAP))
        .h(px(KEYCAP))
        .px(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .bg(well_fill(cx))
        .text_size(rems(11. / 16.))
        .text_color(theme.muted_foreground)
        .child(label.into())
        .into_any_element()
}

/// A key combination as one cap per key — `⌘` `T`, never `⌘T` in one. The
/// way Search Everywhere and the shortcut editor spell a chord; the home page
/// and the switcher's footer had each packed theirs into a single cap.
pub(crate) fn chord(tokens: impl IntoIterator<Item = impl Into<SharedString>>, cx: &App) -> Div {
    h_flex()
        .flex_shrink_0()
        .gap(px(3.))
        .children(tokens.into_iter().map(|t| keycap(t, cx)))
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Focusable as _, TestAppContext, point, px};
    use lyrel_core::core::config::MotionPreference;
    use lyrel_ui_base::config::Config;
    use std::io::ErrorKind;
    use std::path::PathBuf;
    use std::time::Duration;

    fn set_motion(vcx: &mut gpui_kit::VisualTestContext, preference: MotionPreference) {
        vcx.update(|_, cx| {
            cx.global_mut::<Config>().motion_preference = preference;
            crate::ui::motion::apply(cx);
        });
        vcx.run_until_parked();
    }

    fn open_sample_worktree_dialog(
        app: &gpui_kit::Entity<crate::ui::app::LyrelApp>,
        vcx: &mut gpui_kit::VisualTestContext,
    ) {
        let host = lyrel_core::host::local::LocalHost::new();
        let defaults = crate::core::worktree::WorktreeDefaults {
            dir: PathBuf::from("worktrees"),
            name: "feature".into(),
            base: "main".into(),
            has_setup: false,
            setup_hint: None,
        };
        app.update_in(vcx, |app, window, cx| {
            app.open_worktree_prompt(host, PathBuf::from("."), None, defaults, window, cx);
        });
        vcx.run_until_parked();
    }

    #[gpui_kit::test]
    fn modal_dialog_entrance_click_safety_escape_focus_speed_and_off_parity(
        cx: &mut TestAppContext,
    ) {
        let (app, mut vcx, mut daemon) = crate::ui::app::test_window::harness_with_pane(cx);
        let pane_focus = app.update_in(&mut vcx, |app, window, cx| {
            app.focus_active(window, cx);
            app.tabs[app.tabs.active_index()]
                .detail_pane(window, cx)
                .expect("harness has one pane")
                .read(cx)
                .focus_handle(cx)
        });

        // 1. Under Allow, opening a unified dialog card animates in from above (-0.5rem).
        set_motion(&mut vcx, MotionPreference::Allow);
        open_sample_worktree_dialog(&app, &mut vcx);
        let start_top = vcx.update(|window, cx| {
            window.render_frame(cx);
            let card = window.find("worktree-prompt-card");
            assert!(
                window.simulate_next_frame(cx) > 0,
                "dialog entrance schedules animation frames under Allow"
            );
            card.bounds().top()
        });

        // 2. Clicking inside the moving card mid-entrance never triggers backdrop dismissal.
        vcx.executor().advance_clock(Duration::from_millis(10));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.render_frame(cx);
            window.click_at("worktree-prompt-card", point(px(24.), px(8.)), cx);
            assert!(
                window.try_find("worktree-prompt-card").is_some(),
                "clicking inside an entering dialog card must not dismiss it"
            );
        });

        // Settle and verify card dropped down from above.
        vcx.executor().advance_clock(Duration::from_millis(300));
        vcx.run_until_parked();
        let settled_top = vcx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            let _ = window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert_eq!(window.simulate_next_frame(cx), 0);
            window.find("worktree-prompt-card").bounds().top()
        });
        assert!(
            start_top < settled_top,
            "dialog card should enter from above ({start_top:?} < {settled_top:?})"
        );

        // 3. Pressing Escape mid-entrance unmounts immediately, restores pane focus,
        // and delivers the very next keystroke directly to ClientMsg::Input.
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        open_sample_worktree_dialog(&app, &mut vcx);
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
        });
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("worktree-prompt-card").is_none(),
                "Escape unmounts modal dialog immediately"
            );
            assert_eq!(
                window.focused(cx),
                Some(pane_focus.clone()),
                "Escape immediately restores focus to the terminal pane"
            );
        });
        vcx.simulate_keystrokes("z");
        vcx.run_until_parked();
        daemon
            .set_read_timeout(Some(Duration::from_millis(250)))
            .unwrap();
        let mut received = None;
        loop {
            match crate::daemon::protocol::ClientMsg::read(&mut daemon) {
                Ok(crate::daemon::protocol::ClientMsg::Input(bytes)) => {
                    received = Some(bytes);
                    break;
                }
                Ok(_) => continue,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
                Err(e) => panic!("pane socket failed: {e}"),
            }
        }
        assert_eq!(
            received.as_deref(),
            Some(&b"z"[..]),
            "keystroke immediately after dialog Escape reaches ClientMsg::Input"
        );

        // 4. Snappy (0.5x = 95ms) settles by 120ms, whereas Allow (190ms) would still be mid-flight.
        set_motion(&mut vcx, MotionPreference::Snappy);
        open_sample_worktree_dialog(&app, &mut vcx);
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
        });
        vcx.executor().advance_clock(Duration::from_millis(120));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            let _ = window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert_eq!(
                window.simulate_next_frame(cx),
                0,
                "Snappy (0.5x) dialog entrance settles by 120ms"
            );
        });
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();

        // 5. Off / reduced motion renders the dialog at its final state in 0 animation frames.
        set_motion(&mut vcx, MotionPreference::Reduce);
        open_sample_worktree_dialog(&app, &mut vcx);
        vcx.update(|window, cx| {
            window.render_frame(cx);
            let _ = window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert!(window.find("worktree-prompt-card").visible());
            assert_eq!(
                window.simulate_next_frame(cx),
                0,
                "Off opens modal dialog in 0 animation frames"
            );
        });
    }
}
