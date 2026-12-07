//! The pill the app floats over the terminal when something about the
//! connection needs saying.
//!
//! There were two of these — `render_remote_input_notice` in `app.rs` and
//! `render_ssh_status_strip` in `forwards.rs` — written out a builder call at
//! a time in two files, identical down to the padding and differing only in
//! the border colour. Each also placed itself: both were
//! `absolute().left_0().right_0().bottom_4()`, centred, and both were children
//! of the same container in `body_area`, with nothing arbitrating between
//! them. A remote workspace whose ssh link had also dropped drew them on top
//! of each other.
//!
//! So the shell lives here and the notices no longer place themselves. The
//! anchor is a column: a second notice stacks above the first instead of
//! landing on it.

use std::time::Duration;

use gpui_kit::base::{MotionStatus, Transition};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::{
    AnimationExt as _, AnyElement, App, Context, Div, ElementId, FontWeight, Hsla, Pixels,
    TestSupportExt as _, Window, div, prelude::*, px,
};
use lyrel_foundation::core::config::NotificationPosition;

/// Retained visual snapshot of a floating connection notice used only during
/// its `NOTICE_EXIT_MS` downward fade-out after dismissal or resolution.
#[derive(Clone, Debug)]
pub(crate) struct NoticeExitSnapshot {
    pub(crate) accent: Hsla,
    pub(crate) headline: String,
    pub(crate) detail: Option<String>,
}

struct ExitingNotice {
    snapshot: NoticeExitSnapshot,
    generation: u64,
    seeded: bool,
}

/// Lifecycle state for one floating connection notice pill slot, coordinating
/// its `TRANSIENT_MS` rise-and-fade entrance with a non-blocking
/// `NOTICE_EXIT_MS` downward fade-out before unmounting.
#[derive(Default)]
pub(crate) struct NoticeSlot {
    last_active: Option<NoticeExitSnapshot>,
    exiting: Option<ExitingNotice>,
    exit_generation: u64,
    entrance_generation: u64,
}

impl NoticeSlot {
    /// Resolves this notice slot for the current frame.
    ///
    /// - When `live` is `Some((snapshot, build_live))`, any in-flight exit is
    ///   cancelled immediately and the live interactive pill is rendered (with
    ///   a fresh entrance key whenever the slot transitions from absent/exiting
    ///   to live).
    /// - When `live` is `None` after previously being live, starts a
    ///   `NOTICE_EXIT_MS` downward (`FLOAT_OFFSET`) fade-out unless reduced
    ///   motion is active (`0` frames).
    /// - Exiting pills never occlude or capture pointer/keyboard events and
    ///   unmount cleanly with `0` trailing frames once settled.
    pub(crate) fn render<V: 'static>(
        &mut self,
        exit_transition_id: &'static str,
        exiting_element_id: &'static str,
        live: Option<(
            NoticeExitSnapshot,
            impl FnOnce(u64, &mut Context<V>) -> AnyElement,
        )>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        if let Some((snapshot, build_live)) = live {
            if self.last_active.is_none() {
                self.entrance_generation = self.entrance_generation.wrapping_add(1);
            }
            self.exiting = None;
            self.last_active = Some(snapshot);
            return Some(build_live(self.entrance_generation, cx));
        }

        if let Some(snapshot) = self.last_active.take() {
            let duration = crate::ui::motion::duration_ms(crate::ui::motion::NOTICE_EXIT_MS, cx);
            if crate::ui::motion::is_reduced(cx) || duration.is_zero() {
                self.exiting = None;
                return None;
            }
            self.exit_generation = self.exit_generation.wrapping_add(1);
            self.exiting = Some(ExitingNotice {
                snapshot,
                generation: self.exit_generation,
                seeded: false,
            });
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(duration).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }

        if crate::ui::motion::is_reduced(cx) {
            self.exiting = None;
            return None;
        }

        let exiting = self.exiting.as_mut()?;
        let id = (exiting.generation as usize, exit_transition_id);
        if !exiting.seeded {
            exiting.seeded = true;
            let _ = gpui_kit::base::transition(
                id,
                0.0_f32,
                Transition::new(Duration::ZERO),
                window,
                cx,
            );
        }
        let motion_val = gpui_kit::base::transition_with_status(
            id,
            1.0_f32,
            crate::ui::motion::transition_quint(crate::ui::motion::NOTICE_EXIT_MS, cx),
            window,
            cx,
        );
        if motion_val.status == MotionStatus::Finished {
            self.exiting = None;
            return None;
        }

        let progress = motion_val.value.clamp(0.0, 1.0);
        let opacity = (1.0 - progress).clamp(0.0, 1.0);
        let drop_px = crate::ui::motion::rem_px(crate::ui::motion::FLOAT_OFFSET, window) * progress;
        Some(exiting_pill(
            exiting_element_id,
            &exiting.snapshot,
            opacity,
            drop_px,
            cx,
        ))
    }
}

/// Non-interactive, non-occluding visual clone of a dismissed notice pill
/// fading out downward over `NOTICE_EXIT_MS`.
fn exiting_pill(
    element_id: &'static str,
    snapshot: &NoticeExitSnapshot,
    opacity: f32,
    drop_px: Pixels,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .id(element_id)
        .test_support()
        .relative()
        .top(drop_px)
        .opacity(opacity)
        .items_center()
        .gap(px(8.))
        .min_h(px(PILL_H))
        .pl(px(12.))
        .pr(px(14.))
        .py(px(6.))
        .map(|panel| crate::ui::theme::floating_surface(panel, cx))
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(
            div()
                .flex_none()
                .size(px(DOT))
                .rounded_full()
                .bg(snapshot.accent),
        )
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(snapshot.headline.clone()),
        )
        .when_some(snapshot.detail.clone(), |pill, detail| {
            pill.child(
                div()
                    .max_w(px(360.))
                    .truncate()
                    .text_color(snapshot.accent)
                    .child(detail),
            )
        })
        .into_any_element()
}

/// Chrome for one floating notice. `accent` is the leading dot, and is the
/// only thing that says how bad this one is; the rest of the pill is the same
/// whatever went wrong.
///
/// The severity used to tint the pill's whole edge. A coloured outline is
/// chrome wearing a status, and at 40% it was too faint to read as one — a
/// dot is the shape the rail and the switcher already use for "this state,
/// in this colour", and it leaves the edge the same hairline every other
/// floating surface has.
///
/// `entrance_id` keys the toast's short translation-plus-fade entrance. It
/// must be unique per pill instance: two stacked notices share the anchor,
/// and animation state is keyed by element id. Under Reduce the pill renders
/// at its final state and schedules no frames.
pub(crate) fn pill(
    entrance_id: impl Into<ElementId>,
    accent: Hsla,
    cx: &App,
    build: impl FnOnce(Div) -> Div,
) -> AnyElement {
    let theme = cx.theme();
    let pill = build(
        h_flex()
            .occlude()
            .items_center()
            .gap(px(8.))
            .min_h(px(PILL_H))
            .pl(px(12.))
            .pr(px(14.))
            .py(px(6.))
            .map(|panel| crate::ui::theme::floating_surface(panel, cx))
            // Off the right panel's ramp on purpose: these float over the
            // terminal, not inside a panel, and are sized against the terminal's
            // own text.
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().flex_none().size(px(DOT)).rounded_full().bg(accent)),
    );
    if crate::ui::motion::is_reduced(cx) {
        return pill.into_any_element();
    }
    pill.with_animation(
        entrance_id,
        crate::ui::motion::entrance(cx),
        |pill, delta| {
            // Short translation plus fade: a negative margin-bottom dips
            // the pill below its settled slot in the bottom-anchored
            // stack, and it rises into place as the margin releases.
            pill.opacity(delta).mb(gpui_kit::rems(
                -crate::ui::motion::FLOAT_OFFSET * (1.0 - delta),
            ))
        },
    )
    .into_any_element()
}

/// A one-line pill's floor. A longer reason still wraps it taller; this only
/// stops a short one from shrinking to a sliver around 12px text.
const PILL_H: f32 = 32.;

/// The severity dot, the rail's status-dot size.
const DOT: f32 = 6.;

/// Anchors whatever notices are up as one column at the user's chosen
/// 6-position grid slot, so two of them stack rather than collide. `None` when
/// there is nothing to show, which is what lets the caller keep using
/// `when_some`.
pub(crate) fn anchor(items: Vec<AnyElement>, position: NotificationPosition) -> Option<AnyElement> {
    if items.is_empty() {
        return None;
    }
    let stack = match position {
        NotificationPosition::TopLeft | NotificationPosition::BottomLeft => v_flex().items_start(),
        NotificationPosition::TopCenter | NotificationPosition::BottomCenter => {
            v_flex().items_center()
        }
        NotificationPosition::TopRight | NotificationPosition::BottomRight => v_flex().items_end(),
    }
    .id("notice-anchor")
    .test_support()
    .gap_2()
    .children(items);

    let positioned = match position {
        NotificationPosition::TopLeft => div().absolute().top_4().left_4().child(stack),
        NotificationPosition::TopCenter => div()
            .absolute()
            .top_4()
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(stack),
        NotificationPosition::TopRight => div().absolute().top_4().right_4().child(stack),
        NotificationPosition::BottomLeft => div().absolute().bottom_4().left_4().child(stack),
        NotificationPosition::BottomCenter => div()
            .absolute()
            .bottom_4()
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(stack),
        NotificationPosition::BottomRight => div().absolute().bottom_4().right_4().child(stack),
    };

    Some(positioned.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_up_means_no_anchor() {
        assert!(anchor(Vec::new(), NotificationPosition::BottomRight).is_none());
    }

    #[test]
    fn every_grid_position_produces_an_anchor() {
        for pos in [
            NotificationPosition::TopLeft,
            NotificationPosition::TopCenter,
            NotificationPosition::TopRight,
            NotificationPosition::BottomLeft,
            NotificationPosition::BottomCenter,
            NotificationPosition::BottomRight,
        ] {
            assert!(anchor(vec![div().into_any_element()], pos).is_some());
        }
    }

    #[test]
    fn two_notices_share_one_anchor() {
        // The bug this module exists for: two live notices must come back as a
        // single stacked element, not as two things each claiming `bottom_4`.
        let stacked = anchor(
            vec![div().into_any_element(), div().into_any_element()],
            NotificationPosition::BottomRight,
        );
        assert!(stacked.is_some());
    }
}
