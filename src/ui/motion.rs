//! The application's motion policy and duration scaling helpers.
//!
//! One persisted 5-tier [`MotionPreference`] governs both the framework's
//! reduced-motion channel (`App::reduce_motion`) and the workbench's unified
//! duration speed scale (`0×` under `Off`/OS reduced motion, `0.5×` for
//! `Snappy`, `0.75×` for `Fast`, and `1.0×` for `Normal`/`Follow system`).

use gpui_kit::App;
use gpui_kit::base::{ReduceMotionPreference, set_reduce_motion_preference};
use lyrel_foundation::core::config::MotionPreference;
use lyrel_ui_base::config::Config;
use std::time::Duration;

/// Returns `true` when reduced motion is active — either on the framework
/// channel (`App::reduce_motion`) or in [`Config::motion_preference`] (even
/// before [`apply`] has synchronized the framework flag).
pub(crate) fn is_reduced(cx: &App) -> bool {
    cx.reduce_motion()
        || matches!(
            cx.try_global::<Config>().map(|cfg| cfg.motion_preference),
            Some(MotionPreference::Reduce)
        )
}

/// Returns the active motion duration multiplier:
/// - `0.0` when reduced motion is active (`Off` or OS reduced motion under `Follow system`)
/// - `0.5` for `Snappy`
/// - `0.75` for `Fast`
/// - `1.0` for `Allow` (`Normal`) or `System` when OS motion is enabled
pub(crate) fn speed_scale(cx: &App) -> f32 {
    if is_reduced(cx) {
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
