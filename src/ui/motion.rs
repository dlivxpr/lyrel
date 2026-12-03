//! The application's motion policy and centralized timing kernel.
//!
//! One persisted 5-tier [`MotionPreference`] governs both the framework's
//! reduced-motion channel (`App::reduce_motion`) and the workbench's unified
//! duration/spring speed scale (`0×` under `Off`/OS reduced motion, `0.5×` for
//! `Snappy`, `0.75×` for `Fast`, and `1.0×` for `Normal`/`Follow system`).
//!
//! Standard `with_animation` wrappers and Base transitions consult
//! `App::reduce_motion`, but GPUI never reads the platform into that flag. The
//! Base layer owns the platform read (NSWorkspace, `SPI_GETCLIENTAREAANIMATION`,
//! the XDG portal) and the override bookkeeping; this module translates Lyrel's
//! config value, decides when the system is re-read, and exports the shared
//! base durations, `rem`-based spatial offsets, easing curves, and scaling
//! helpers used across the workbench.

use gpui_kit::base::{
    ReduceMotionPreference, Transition, apply_system_reduce_motion, set_reduce_motion_preference,
};
use gpui_kit::{Animation, App, Pixels, SpringConfig, Window};
use lyrel_core::core::config::MotionPreference;
use lyrel_ui_base::config::Config;
use std::time::Duration;

// --- Shared base durations (milliseconds) ----------------------------------

/// Flanking panel and document boundary slide duration.
pub(crate) const PANEL_SLIDE_MS: u64 = 260;

/// One-shot `Working -> Waiting` coding-agent wake ripple duration.
#[allow(dead_code)]
pub(crate) const AGENT_WAKE_MS: u64 = 240;

/// Document divider double-click width ratio cycling (`1/3 -> 1/2 -> 2/3`).
#[allow(dead_code)]
pub(crate) const RATIO_CYCLE_MS: u64 = 220;

/// Side-panel row title -> document header bridge duration on first open.
#[allow(dead_code)]
pub(crate) const BRIDGE_MS: u64 = 220;

/// Settings theme-editor card disclosure and chart interpolation duration.
#[allow(dead_code)]
pub(crate) const CARD_EXPAND_MS: u64 = 200;

/// Entrance timing for transient floating feedback — toast pills, held-hint
/// badges, modal dialogs, Workspace Switcher, and Search Everywhere.
pub(crate) const TRANSIENT_MS: u64 = 190;

/// Four-state terminal pane Ghost Frame travel duration.
#[allow(dead_code)]
pub(crate) const PANE_GHOST_MS: u64 = 180;

/// Adaptive tree disclosure duration for `<= 20` visible child rows.
#[allow(dead_code)]
pub(crate) const DISCLOSURE_MS: u64 = 160;

/// Adaptive tree disclosure duration for `> 20` visible child rows.
#[allow(dead_code)]
pub(crate) const DISCLOSURE_LARGE_MS: u64 = 90;

/// Pending Pane -> live terminal handoff overlay fade-off duration.
#[allow(dead_code)]
pub(crate) const PENDING_FADE_MS: u64 = 160;

/// Document stack depth (`Code / GitHub / Diff`) cover/recede duration.
#[allow(dead_code)]
pub(crate) const STACK_COVER_MS: u64 = 160;

/// Floating connection notice dismiss fade-out duration.
#[allow(dead_code)]
pub(crate) const NOTICE_EXIT_MS: u64 = 150;

/// Shared micro-transition duration (home fade-in, selection pills, switches,
/// context-pane nudge, drop-landing outline pulse).
pub(crate) const TRANSITION_MS: u64 = 140;

/// Fast glide duration (pane/tab drop preview, Search Everywhere selection pill).
pub(crate) const GLIDE_MS: u64 = 110;

/// Multiplier applied to selection pill durations when triggered by keyboard
/// navigation so rapid key repeats stay tight.
#[allow(dead_code)]
pub(crate) const KEYBOARD_SCALE: f32 = 0.7;

// --- Shared `rem`-based spatial offsets ------------------------------------

/// Vertical travel (in `rem`) for floating notices, Search Everywhere, and
/// modal card entrances (`0.5rem` = 8px at 16px root font size).
pub(crate) const FLOAT_OFFSET: f32 = 0.5;

/// Horizontal directional bias (in `rem`) for pointer-triggered Search Everywhere.
#[allow(dead_code)]
pub(crate) const ANCHOR_BIAS_X: f32 = 0.75;

/// Horizontal slide travel (in `rem`) for detail drills and switcher paging.
#[allow(dead_code)]
pub(crate) const DETAIL_SLIDE: f32 = 0.625;

/// Vertical lift (in `rem`) for incoming stacked document surfaces.
#[allow(dead_code)]
pub(crate) const STACK_LIFT: f32 = 0.375;

/// Vertical refresh nudge (in `rem`) when the side-panel context pane shifts
/// across repositories or hosts.
#[allow(dead_code)]
pub(crate) const CONTEXT_NUDGE: f32 = 0.25;

/// Resolves a `rem`-proportional spatial offset into logical [`Pixels`] using
/// the window's active root `rem` size (`ui_font_size`).
#[allow(dead_code)]
pub(crate) fn rem_px(rems: f32, window: &Window) -> Pixels {
    window.rem_size() * rems
}

// --- Shared easing curves --------------------------------------------------

/// The shared non-overshooting transition curve: the normalized step response
/// of a critically damped spring (stiffness 7), divided through so it spans
/// exactly `0..=1`. It leaves fast and settles soft, and never crosses its
/// target — a boundary that overshot would drag its neighbour's layout back
/// and forth instead of reading as elasticity on one panel.
pub(crate) fn settle(delta: f32) -> f32 {
    const STIFFNESS: f32 = 7.0;
    let delta = delta.clamp(0.0, 1.0);
    let remaining = (1.0 + STIFFNESS * delta) * (-STIFFNESS * delta).exp();
    (1.0 - remaining) / (1.0 - (1.0 + STIFFNESS) * (-STIFFNESS).exp())
}

/// Standard quintic ease-out (`1 - (1 - t)^5`) for floating entrances, glides,
/// and selection pills.
#[allow(dead_code)]
pub(crate) fn ease_out_quint(delta: f32) -> f32 {
    let inv = 1.0 - delta.clamp(0.0, 1.0);
    1.0 - inv * inv * inv * inv * inv
}

/// Standard cubic ease-out (`1 - (1 - t)^3`) for tree and group disclosures.
#[allow(dead_code)]
pub(crate) fn ease_out_cubic(delta: f32) -> f32 {
    let inv = 1.0 - delta.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

// --- Speed scaling & animation builders ------------------------------------

/// Spring driving the held-hint badge fades. Critically damped (`ζ = 1`), so
/// the badges settle without overshoot, and an interrupted fade (release, then
/// hold again) reverses from the sampled value instead of restarting.
pub(crate) const HINT_FADE: SpringConfig = SpringConfig::new(400., 40., 1.);

/// Returns the active motion duration multiplier:
/// - `0.0` when reduced motion is active (`Off` or OS reduced motion under `Follow system`)
/// - `0.5` for `Snappy`
/// - `0.75` for `Fast`
/// - `1.0` for `Allow` (`Normal`) or `System` when OS motion is enabled
pub(crate) fn speed_scale(cx: &App) -> f32 {
    if cx.reduce_motion() {
        return 0.0;
    }
    match cx
        .try_global::<Config>()
        .map(|cfg| cfg.motion_preference)
        .unwrap_or_default()
    {
        MotionPreference::Reduce => 0.0,
        MotionPreference::Snappy => 0.5,
        MotionPreference::Fast => 0.75,
        MotionPreference::Allow | MotionPreference::System => 1.0,
    }
}

/// Scales a base millisecond duration by [`speed_scale`]. Returns
/// [`Duration::ZERO`] when reduced motion is active; otherwise enforces a `1ms`
/// floor so enabled transitions never collapse to zero.
pub(crate) fn duration_ms(base_ms: u64, cx: &App) -> Duration {
    let scale = speed_scale(cx);
    if scale <= 0.0 || base_ms == 0 {
        Duration::ZERO
    } else {
        Duration::from_millis((base_ms as f32 * scale).round().max(1.0) as u64)
    }
}

/// Scales a [`Duration`] by [`speed_scale`], preserving the `1ms` floor when
/// motion is enabled.
pub(crate) fn duration(base: Duration, cx: &App) -> Duration {
    duration_ms(base.as_millis() as u64, cx)
}

/// Scales a base duration in seconds by [`speed_scale`]. Returns `0.0` when
/// reduced motion is active.
#[allow(dead_code)]
pub(crate) fn duration_secs(base_secs: f32, cx: &App) -> f32 {
    let scale = speed_scale(cx);
    if scale <= 0.0 || base_secs <= 0.0 {
        0.0
    } else {
        (base_secs * scale).max(0.001)
    }
}

/// Time-scales a critically damped [`SpringConfig`] by speed scale `s`:
/// `stiffness' = stiffness / s²`, `damping' = damping / s`, preserving the
/// damping ratio `ζ = damping / (2 * sqrt(stiffness * mass))` (zero overshoot)
/// across every speed tier.
pub(crate) fn spring(base: SpringConfig, cx: &App) -> SpringConfig {
    let scale = speed_scale(cx);
    if scale <= 0.0 || (scale - 1.0).abs() < f32::EPSILON {
        return base;
    }
    SpringConfig::new(
        base.stiffness / (scale * scale),
        base.damping / scale,
        base.mass,
    )
}

/// Builds a `gpui_kit::base::Transition` scaled by [`speed_scale`] on the
/// non-overshooting [`settle`] curve.
#[allow(dead_code)]
pub(crate) fn transition(base_ms: u64, cx: &App) -> Transition {
    Transition::new(duration_ms(base_ms, cx)).ease(settle)
}

/// Builds a `gpui_kit::base::Transition` scaled by [`speed_scale`] on
/// [`ease_out_quint`].
pub(crate) fn transition_quint(base_ms: u64, cx: &App) -> Transition {
    Transition::new(duration_ms(base_ms, cx)).ease(gpui_kit::ease_out_quint())
}

/// One-shot entrance animation shared by transient feedback surfaces (notices,
/// Search Everywhere, Workspace Switcher, modal dialogs).
/// `with_animation` consults `App::reduce_motion`: under `Off`/reduced motion
/// the element renders at the end state and schedules no frames.
pub(crate) fn entrance(cx: &App) -> Animation {
    Animation::new(duration_ms(TRANSIENT_MS, cx)).with_easing(gpui_kit::ease_out_quint())
}

// --- Framework reduced-motion channel mapping ------------------------------

fn framework_preference(preference: MotionPreference) -> ReduceMotionPreference {
    match preference {
        MotionPreference::System => ReduceMotionPreference::System,
        MotionPreference::Reduce => ReduceMotionPreference::Reduce,
        MotionPreference::Snappy | MotionPreference::Fast | MotionPreference::Allow => {
            ReduceMotionPreference::Allow
        }
    }
}

/// Applies the preference currently held in the global [`Config`].
///
/// `System` releases any application override and re-reads the platform
/// preference. `Reduce`, `Snappy`, `Fast`, and `Allow` take ownership so later
/// system readings cannot silently change the choice.
pub(crate) fn apply(cx: &mut App) {
    let preference = cx.global::<Config>().motion_preference;
    set_reduce_motion_preference(framework_preference(preference), cx);
}

/// Re-reads the platform preference when the user follows the system.
///
/// Windows and macOS report the value only when asked, so a window becoming
/// active is the event that notices a change made in the OS. An explicit
/// override deliberately does nothing here: activation must not erase it.
pub(crate) fn refresh_system(cx: &mut App) {
    if cx.global::<Config>().motion_preference == MotionPreference::System {
        apply_system_reduce_motion(cx);
    }
}

#[cfg(test)]
#[path = "motion_tests.rs"]
mod tests;
