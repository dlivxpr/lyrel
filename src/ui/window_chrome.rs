//! Shared window-chrome geometry constants used by macOS traffic-light
//! positioning and bundled icon grid tests.

#[cfg(target_os = "macos")]
use gpui_kit::{Pixels, Point, point, px};

#[cfg(target_os = "macos")]
const TITLE_BAR_HEIGHT: f32 = 48.;

#[cfg(target_os = "macos")]
const TITLE_BAR_BORDER: f32 = 1.;

#[cfg(target_os = "macos")]
const TITLE_STRIP_CENTRE: f32 = (TITLE_BAR_HEIGHT - TITLE_BAR_BORDER) / 2.;

#[cfg(target_os = "macos")]
const TRAFFIC_LIGHT_BUTTON_H: f32 = 14.;

#[cfg(target_os = "macos")]
const TRAFFIC_LIGHT_INSET: f32 = TITLE_STRIP_CENTRE - TRAFFIC_LIGHT_BUTTON_H / 2.;

#[cfg(test)]
pub(crate) const TILE_GLYPH: f32 = 16.;

/// Where macOS puts the window's traffic lights over the title bar.
#[cfg(target_os = "macos")]
pub(crate) fn traffic_light_position() -> Point<Pixels> {
    point(px(TRAFFIC_LIGHT_INSET), px(TRAFFIC_LIGHT_INSET))
}
