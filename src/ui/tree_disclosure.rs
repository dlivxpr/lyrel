//! Shared performance-adaptive tree disclosure primitive.
//!
//! Drives chevron rotation (`0° → 90°`) and clipped child-container height
//! interpolation along `ease_out_cubic` for hierarchical workbench trees:
//! - side-panel file tree (`file_tree`)
//! - Git staged/unstaged change groups & directory nodes (`scm::panel`)
//! - Activity Monitor pane process tree (`panel_monitor`)
//!
//! Disclosures with `<= 20` visible child rows run `motion::DISCLOSURE_MS`
//! (`160ms`); disclosures with `> 20` visible child rows automatically step
//! down to `motion::DISCLOSURE_LARGE_MS` (`90ms`) with zero per-row stagger.
//! All durations scale through `motion::duration_ms` and settle in `0` frames
//! under `Off` / reduced motion.

use std::time::Duration;

use crate::ui::motion;
use gpui_kit::base::{MotionStatus, Transition, TransitionId, transition_with_status};
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, Hsla, IntoElement, Pixels, Transformation, Window, div, percentage,
    px,
};

/// Maximum visible child row count that uses the standard `160ms` disclosure
/// clip. Above this threshold, disclosures step down to `90ms` with zero
/// per-row stagger.
pub(crate) const ADAPTIVE_ROW_THRESHOLD: usize = 20;

/// Base millisecond duration before speed scaling: `160ms` for `<= 20` visible
/// child rows, `90ms` for `> 20` visible child rows.
pub(crate) fn base_duration_ms(visible_child_rows: usize) -> u64 {
    if visible_child_rows > ADAPTIVE_ROW_THRESHOLD {
        motion::DISCLOSURE_LARGE_MS
    } else {
        motion::DISCLOSURE_MS
    }
}

/// Speed-scaled disclosure duration for `visible_child_rows`.
/// Returns [`Duration::ZERO`] under `Off` / reduced motion.
pub(crate) fn duration(visible_child_rows: usize, cx: &App) -> Duration {
    motion::duration_ms(base_duration_ms(visible_child_rows), cx)
}

/// `gpui-kit` transition policy for an adaptive tree disclosure on
/// `ease_out_cubic`, scaled by the active motion speed tier.
pub(crate) fn transition(visible_child_rows: usize, cx: &App) -> Transition {
    Transition::new(duration(visible_child_rows, cx)).ease(motion::ease_out_cubic)
}

/// Sampled state of one tree disclosure for the current frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DisclosureState {
    /// Interpolated progress in `0.0..=1.0` (`0.0` = collapsed, `1.0` = expanded).
    pub(crate) progress: f32,
    /// Whether the transition is currently running (mid-flight).
    pub(crate) animating: bool,
    /// Whether child rows should be mounted this frame (`expanded` or still
    /// collapsing with `progress > 0`).
    pub(crate) show_children: bool,
    /// Whether the child container should apply height clipping this frame.
    /// Always `false` once settled so outward keyboard focus rings and dynamic
    /// height updates are never truncated.
    pub(crate) clip: bool,
}

/// Samples a keyed adaptive tree disclosure for the current render pass.
///
/// Key `id` by a stable domain identity (e.g. directory path, Git section/dir
/// identity, or Activity Monitor `ProcKey`) so scrolling, filtering, and
/// sibling updates never cross-wire animations.
pub(crate) fn sample(
    id: impl Into<TransitionId>,
    expanded: bool,
    visible_child_rows: usize,
    window: &mut Window,
    cx: &mut App,
) -> DisclosureState {
    let target = if expanded { 1.0_f32 } else { 0.0_f32 };
    let policy = transition(visible_child_rows, cx);
    let sampled = transition_with_status(id, target, policy, window, cx);
    let progress = sampled.value.clamp(0.0, 1.0);
    let animating = sampled.status != MotionStatus::Finished;
    let show_children = expanded || (animating && progress > 0.0);
    DisclosureState {
        progress,
        animating,
        show_children,
        clip: animating,
    }
}

/// Samples a keyed adaptive tree disclosure when the caller only samples
/// active/toggled keys (such as a virtualized list). If `previous_expanded !=
/// expanded`, seeds the key at `previous_expanded` on first observation before
/// transitioning to `expanded`, while preserving in-flight mid-flight reversal
/// when the key is already animating.
pub(crate) fn sample_from(
    id: impl Into<TransitionId> + Clone,
    previous_expanded: bool,
    expanded: bool,
    visible_child_rows: usize,
    window: &mut Window,
    cx: &mut App,
) -> DisclosureState {
    if previous_expanded != expanded {
        let prev_target = if previous_expanded { 1.0_f32 } else { 0.0_f32 };
        let policy = transition(visible_child_rows, cx);
        let _ = transition_with_status(id.clone(), prev_target, policy, window, cx);
    }
    sample(id, expanded, visible_child_rows, window, cx)
}

/// Renders a disclosure chevron rotated smoothly from `0°` (collapsed, right)
/// to `90°` (expanded, down) along `progress`.
pub(crate) fn chevron(progress: f32, size: Pixels, color: Hsla) -> impl IntoElement {
    Icon::new(IconName::ChevronRight)
        .size(size)
        .text_color(color)
        .transform(Transformation::rotate(percentage(
            0.25 * progress.clamp(0.0, 1.0),
        )))
}

/// Clipped child container height in logical pixels for the current progress.
pub(crate) fn clipped_height(natural_height: f32, progress: f32) -> Pixels {
    px((natural_height * progress.clamp(0.0, 1.0)).max(0.0))
}

/// Wraps a disclosure's child container.
///
/// While animating (`state.clip == true`), constrains height to
/// `natural_height * state.progress` with `overflow_hidden()`. Once settled
/// expanded (`state.clip == false`), drops both the fixed height and
/// `overflow_hidden()` so zero residual clip truncation remains.
pub(crate) fn wrap_children(
    id: impl Into<ElementId>,
    state: DisclosureState,
    natural_height: f32,
    content: impl IntoElement,
) -> AnyElement {
    let container = div()
        .id(id)
        .map(|el| {
            #[cfg(test)]
            {
                use gpui_kit::test::TestSupportExt as _;
                el.test_support()
            }
            #[cfg(not(test))]
            {
                el
            }
        })
        .w_full();
    if state.clip {
        container
            .h(clipped_height(natural_height, state.progress))
            .overflow_hidden()
            .child(content)
            .into_any_element()
    } else {
        container.child(content).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Context, Render, TestAppContext, VisualTestContext};
    use lyrel_core::core::config::MotionPreference;
    use lyrel_ui_base::config::Config;

    struct DisclosureProbe {
        expanded: bool,
        child_rows: usize,
        last_state: Option<DisclosureState>,
    }

    impl DisclosureProbe {
        fn new(expanded: bool, child_rows: usize) -> Self {
            Self {
                expanded,
                child_rows,
                last_state: None,
            }
        }
    }

    impl Render for DisclosureProbe {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let state = sample(
                "probe-disclosure",
                self.expanded,
                self.child_rows,
                window,
                cx,
            );
            self.last_state = Some(state);
            let natural_h = self.child_rows as f32 * 24.0;
            div()
                .size_full()
                .child(chevron(
                    state.progress,
                    px(10.),
                    cx.theme().muted_foreground,
                ))
                .when(state.show_children, |el| {
                    el.child(wrap_children(
                        "probe-children",
                        state,
                        natural_h,
                        div().h(px(natural_h)),
                    ))
                })
        }
    }

    fn setup(
        cx: &mut TestAppContext,
        expanded: bool,
        child_rows: usize,
        pref: MotionPreference,
    ) -> (gpui_kit::Entity<DisclosureProbe>, VisualTestContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            let mut cfg = Config::default();
            cfg.motion_preference = pref;
            cx.set_global(cfg);
            crate::ui::motion::apply(cx);
            lyrel_ui_base::presets::load_registry(cx);
            crate::ui::theme::apply_theme(None, cx);
        });
        let window = cx.add_window(move |_, _| DisclosureProbe::new(expanded, child_rows));
        let view = window.root(cx).expect("probe root");
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.render_frame(cx);
        });
        (view, vcx)
    }

    #[gpui_kit::test]
    fn adaptive_duration_threshold_steps_down_above_twenty_rows(cx: &mut TestAppContext) {
        assert_eq!(base_duration_ms(0), 160);
        assert_eq!(base_duration_ms(20), 160);
        assert_eq!(base_duration_ms(21), 90);
        assert_eq!(base_duration_ms(500), 90);

        // <= 20 rows: still animating at 100ms, settled at 160ms.
        let (small, mut vcx_small) = setup(cx, false, 20, MotionPreference::Allow);
        small.update(&mut vcx_small, |p, cx| {
            p.expanded = true;
            cx.notify();
        });
        vcx_small.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
        });
        vcx_small
            .executor()
            .advance_clock(Duration::from_millis(100));
        vcx_small.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
        });
        let small_mid = small.read_with(&vcx_small, |p, _| p.last_state.unwrap());
        assert!(small_mid.animating, "20 rows should still animate at 100ms");
        assert!(small_mid.progress > 0.0 && small_mid.progress < 1.0);
        assert!(small_mid.clip);

        // > 20 rows: already settled at 100ms (90ms duration).
        let (large, mut vcx_large) = setup(cx, false, 21, MotionPreference::Allow);
        large.update(&mut vcx_large, |p, cx| {
            p.expanded = true;
            cx.notify();
        });
        vcx_large.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
        });
        vcx_large
            .executor()
            .advance_clock(Duration::from_millis(100));
        vcx_large.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert_eq!(window.simulate_next_frame(cx), 0, "21 rows settles by 90ms");
        });
        let large_done = large.read_with(&vcx_large, |p, _| p.last_state.unwrap());
        assert!(!large_done.animating);
        assert_eq!(large_done.progress, 1.0);
        assert!(!large_done.clip, "settled disclosure drops overflow clip");
    }

    #[gpui_kit::test]
    fn mid_flight_reversal_reverses_from_sampled_progress(cx: &mut TestAppContext) {
        let (view, mut vcx) = setup(cx, false, 10, MotionPreference::Allow);
        view.update(&mut vcx, |p, cx| {
            p.expanded = true;
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.render_frame(cx);
        });
        // Advance 40ms into the 160ms expand (~0.578 progress on ease_out_cubic).
        vcx.executor().advance_clock(Duration::from_millis(40));
        vcx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
        });
        let peak = view.read_with(&vcx, |p, _| p.last_state.unwrap());
        assert!(peak.animating);
        assert!(peak.progress > 0.4 && peak.progress < 0.8);

        // Toggle back to collapsed mid-flight.
        view.update(&mut vcx, |p, cx| {
            p.expanded = false;
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.render_frame(cx);
        });
        let on_reverse = view.read_with(&vcx, |p, _| p.last_state.unwrap());
        assert!(on_reverse.animating);
        assert!(on_reverse.show_children);
        assert!(
            (on_reverse.progress - peak.progress).abs() < 0.05,
            "reversal starts from sampled progress ({} vs {})",
            on_reverse.progress,
            peak.progress
        );

        // Advance past completion: settles cleanly at 0 with children unmounted.
        vcx.executor().advance_clock(Duration::from_millis(200));
        vcx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert_eq!(window.simulate_next_frame(cx), 0);
        });
        let settled = view.read_with(&vcx, |p, _| p.last_state.unwrap());
        assert!(!settled.animating);
        assert_eq!(settled.progress, 0.0);
        assert!(!settled.show_children);
    }

    #[gpui_kit::test]
    fn speed_tiers_scale_disclosure_and_off_uses_zero_frames(cx: &mut TestAppContext) {
        // Snappy (0.5x): 160ms -> 80ms, so 90ms is already settled.
        let (snappy, mut vcx_snappy) = setup(cx, false, 10, MotionPreference::Snappy);
        snappy.update(&mut vcx_snappy, |p, cx| {
            p.expanded = true;
            cx.notify();
        });
        vcx_snappy.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
        });
        vcx_snappy
            .executor()
            .advance_clock(Duration::from_millis(90));
        vcx_snappy.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert_eq!(
                window.simulate_next_frame(cx),
                0,
                "Snappy 0.5x settles by 80ms"
            );
        });

        // Off (Reduce): 0 animation frames immediately on toggle.
        let (off, mut vcx_off) = setup(cx, false, 10, MotionPreference::Reduce);
        off.update(&mut vcx_off, |p, cx| {
            p.expanded = true;
            cx.notify();
        });
        vcx_off.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.simulate_next_frame(cx),
                0,
                "Off must schedule 0 frames on disclosure toggle"
            );
        });
        let state = off.read_with(&vcx_off, |p, _| p.last_state.unwrap());
        assert!(!state.animating);
        assert_eq!(state.progress, 1.0);
        assert!(!state.clip);
    }
}
