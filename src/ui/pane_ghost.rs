//! Four-state terminal pane Ghost Frame and split drop-landing outline pulse.
//!
//! When a terminal pane transitions between any two of its four spatial states
//! (split grid leaf, top-bar parked deck entry, PiP terminal pane slot, and
//! single-pane zoom), the real terminal mounts immediately at its final layout
//! bounds with zero glyph scaling/translation and at most one PTY resize. A
//! pointer-transparent Ghost Frame (`border` outline + pane header capsule
//! identity, transparent interior) interpolates from the source rectangle to
//! the destination rectangle over [`PANE_GHOST_MS`] on [`motion::settle`], then
//! unmounts cleanly with zero trailing frames.
//!
//! When a dragged split pane is released onto a valid swap, side-split, or
//! outer-band drop zone, a brief [`TRANSITION_MS`] accent border fade-out
//! pulses over the landed pane bounds.
//!
//! Both effects scale with [`motion::speed_scale`] and schedule `0` animation
//! frames under `Off` / reduced motion.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{MotionStatus, Transition};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AnyElement, App, Bounds, Context, EntityId, Pixels, TestSupportExt as _, Window, div, point,
    prelude::*, px, rems, size,
};
use lyrel_core::core::machine::TabId;

use crate::ui::app::LyrelApp;
use crate::ui::motion::{PANE_GHOST_MS, TRANSITION_MS};
use crate::ui::pane::PaneSlot;
use crate::ui::tab::Tab;

/// Minimum spatial delta (in pixels) required to trigger a Ghost Frame flight.
const MIN_TRAVEL_PX: f32 = 1.0;

#[derive(Clone, Debug)]
struct ActiveGhost {
    tab_id: TabId,
    pane: EntityId,
    from: Bounds<Pixels>,
    to: Bounds<Pixels>,
    label: String,
    generation: u64,
    seeded: bool,
}

#[derive(Clone, Copy, Debug)]
struct ActiveDropPulse {
    tab_id: TabId,
    bounds: Bounds<Pixels>,
    generation: u64,
    seeded: bool,
}

#[derive(Default)]
pub(crate) struct PaneGhostState {
    park_entry_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    active_ghost: Option<ActiveGhost>,
    ghost_gen: u64,
    last_ghost_bounds: Cell<Option<(EntityId, Bounds<Pixels>)>>,
    drop_pulse: Option<ActiveDropPulse>,
    pulse_gen: u64,
}

impl PaneGhostState {
    pub(crate) fn park_entry_bounds_cell(&self) -> Rc<Cell<Option<Bounds<Pixels>>>> {
        self.park_entry_bounds.clone()
    }

    fn clear_ghost(&mut self) {
        self.active_ghost = None;
        self.last_ghost_bounds.set(None);
    }

    fn clear_pulse(&mut self) {
        self.drop_pulse = None;
    }
}

fn bounds_approx_eq(a: Bounds<Pixels>, b: Bounds<Pixels>) -> bool {
    (a.origin.x - b.origin.x).abs().as_f32() < MIN_TRAVEL_PX
        && (a.origin.y - b.origin.y).abs().as_f32() < MIN_TRAVEL_PX
        && (a.size.width - b.size.width).abs().as_f32() < MIN_TRAVEL_PX
        && (a.size.height - b.size.height).abs().as_f32() < MIN_TRAVEL_PX
}

impl LyrelApp {
    fn park_entry_bounds(&self, window: &Window) -> Bounds<Pixels> {
        if let Some(bounds) = self.pane_ghost.park_entry_bounds.get() {
            return bounds;
        }
        let rem = window.rem_size().as_f32();
        let width = crate::ui::window_chrome::PARK_ENTRY_W * (rem / 16.);
        let height = rem * 2.;
        let x = (window.viewport_size().width.as_f32() - width) * 0.5;
        Bounds::new(point(px(x.max(0.)), px(6.)), size(px(width), px(height)))
    }

    fn pane_ghost_label(&self, pane: EntityId, cx: &App) -> String {
        let Some(tab) = self.tabs.get(self.tabs.active_index()) else {
            return "Terminal".to_owned();
        };
        let Some(slot) = tab
            .pane
            .leaves()
            .into_iter()
            .find(|slot| slot.entity_id() == pane)
        else {
            return "Terminal".to_owned();
        };
        match slot {
            PaneSlot::Ready(view) => {
                let view = view.read(cx);
                let cwd = view
                    .effective_cwd()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                let title = Self::parked_pane_title(view, &cwd);
                if title.trim().is_empty() {
                    "Terminal".to_owned()
                } else {
                    title
                }
            }
            PaneSlot::Connecting(_) => "Terminal".to_owned(),
        }
    }

    /// Resolves `pane`'s current spatial rectangle in window coordinates across
    /// all four workbench states: single-pane zoom, top-bar parked deck entry,
    /// PiP terminal pane slot, and split grid leaf.
    pub(crate) fn pane_spatial_bounds(
        &self,
        pane: EntityId,
        window: &Window,
        cx: &App,
    ) -> Option<Bounds<Pixels>> {
        let tab = self.tabs.get(self.tabs.active_index())?;
        let area = self.pane_area.get()?;
        let leaves = tab.pane.leaves();
        let slot = leaves.iter().find(|slot| slot.entity_id() == pane)?;

        let is_parked = tab.is_parked_slot(slot, cx);
        if self
            .maximized
            .as_ref()
            .is_some_and(|leaf| leaf.entity_id() == pane)
            && !is_parked
        {
            return Some(area);
        }
        if is_parked {
            return Some(self.park_entry_bounds(window));
        }
        if tab.pip_slot(cx).is_some_and(|pip| pip.entity_id() == pane) {
            let intent = tab
                .scoped_presentation()
                .map_or(tab.presentation().pip_geometry(), |presentation| {
                    presentation.pip_geometry()
                })
                .unwrap_or_default();
            return Some(crate::ui::pip_geometry::resolve(
                intent,
                area,
                window.rem_size().as_f32(),
            ));
        }

        let hidden: Vec<EntityId> = leaves
            .iter()
            .filter(|s| tab.is_parked_slot(s, cx))
            .map(PaneSlot::entity_id)
            .chain(tab.pip_slot(cx).map(|pip| pip.entity_id()))
            .collect();
        tab.pane
            .leaf_rects_without(&|s| hidden.contains(&s.entity_id()))
            .into_iter()
            .find(|(s, _)| s.entity_id() == pane)
            .map(|(_, rect)| Bounds {
                origin: point(
                    area.origin.x + area.size.width * rect.x,
                    area.origin.y + area.size.height * rect.y,
                ),
                size: size(area.size.width * rect.w, area.size.height * rect.h),
            })
    }

    /// Launches (or retargets) the pointer-transparent Ghost Frame for `pane`
    /// from its pre-transition bounds `from` to its newly settled bounds.
    /// Under `Off` / reduced motion, schedules zero timers and zero frames.
    pub(crate) fn finish_pane_ghost(
        &mut self,
        pane: EntityId,
        from: Option<Bounds<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let duration = crate::ui::motion::duration_ms(PANE_GHOST_MS, cx);
        if cx.reduce_motion() || duration.is_zero() {
            self.pane_ghost.clear_ghost();
            return;
        }
        let Some(tab_id) = self.tabs.get(self.tabs.active_index()).map(Tab::id) else {
            self.pane_ghost.clear_ghost();
            return;
        };
        let Some(to) = self.pane_spatial_bounds(pane, window, cx) else {
            return;
        };
        let start = if self
            .pane_ghost
            .active_ghost
            .as_ref()
            .is_some_and(|ghost| ghost.pane == pane && ghost.tab_id == tab_id)
            && let Some((last_pane, last_bounds)) = self.pane_ghost.last_ghost_bounds.get()
            && last_pane == pane
        {
            last_bounds
        } else {
            let Some(from) = from else {
                return;
            };
            from
        };
        if bounds_approx_eq(start, to) {
            return;
        }

        let label = self.pane_ghost_label(pane, cx);
        self.pane_ghost.ghost_gen = self.pane_ghost.ghost_gen.wrapping_add(1);
        let generation = self.pane_ghost.ghost_gen;
        self.pane_ghost.active_ghost = Some(ActiveGhost {
            tab_id,
            pane,
            from: start,
            to,
            label,
            generation,
            seeded: false,
        });
        self.pane_ghost.last_ghost_bounds.set(Some((pane, start)));

        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |app, cx| {
                if app
                    .pane_ghost
                    .active_ghost
                    .as_ref()
                    .is_some_and(|ghost| ghost.generation == generation)
                {
                    app.pane_ghost.clear_ghost();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Triggers a brief accent border fade-out pulse on the landed split pane
    /// bounds after a completed drag-drop rearrangement.
    pub(crate) fn begin_drop_landing_pulse(
        &mut self,
        pane: EntityId,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let duration = crate::ui::motion::duration_ms(TRANSITION_MS, cx);
        if cx.reduce_motion() || duration.is_zero() {
            self.pane_ghost.clear_pulse();
            return;
        }
        let Some(tab_id) = self.tabs.get(self.tabs.active_index()).map(Tab::id) else {
            self.pane_ghost.clear_pulse();
            return;
        };
        let Some(bounds) = self.pane_spatial_bounds(pane, window, cx) else {
            return;
        };
        self.pane_ghost.pulse_gen = self.pane_ghost.pulse_gen.wrapping_add(1);
        let generation = self.pane_ghost.pulse_gen;
        self.pane_ghost.drop_pulse = Some(ActiveDropPulse {
            tab_id,
            bounds,
            generation,
            seeded: false,
        });

        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |app, cx| {
                if app
                    .pane_ghost
                    .drop_pulse
                    .as_ref()
                    .is_some_and(|pulse| pulse.generation == generation)
                {
                    app.pane_ghost.clear_pulse();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Renders any active pointer-transparent Ghost Frame and/or split
    /// drop-landing outline pulse in window coordinates.
    pub(crate) fn render_pane_ghost_layer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if cx.reduce_motion() {
            self.pane_ghost.clear_ghost();
            self.pane_ghost.clear_pulse();
            return Vec::new();
        }
        let active_tab_id = self.tabs.get(self.tabs.active_index()).map(Tab::id);
        let mut layers = Vec::new();

        // --- Four-state Ghost Frame ----------------------------------------
        if let Some(ghost) = self.pane_ghost.active_ghost.as_mut() {
            if Some(ghost.tab_id) != active_tab_id {
                self.pane_ghost.clear_ghost();
            } else {
                let id = (ghost.generation as usize, "pane-ghost-frame-bounds");
                if !ghost.seeded {
                    ghost.seeded = true;
                    let _ = gpui_kit::base::transition(
                        id,
                        ghost.from,
                        Transition::new(Duration::ZERO),
                        window,
                        cx,
                    );
                }
                let motion_val = gpui_kit::base::transition_with_status(
                    id,
                    ghost.to,
                    crate::ui::motion::transition(PANE_GHOST_MS, cx),
                    window,
                    cx,
                );
                if motion_val.status == MotionStatus::Finished {
                    self.pane_ghost.clear_ghost();
                } else {
                    let shown = motion_val.value;
                    let pane = ghost.pane;
                    let label = ghost.label.clone();
                    self.pane_ghost.last_ghost_bounds.set(Some((pane, shown)));

                    let theme = cx.theme();
                    let accent = theme.drag_border;
                    let capsule_max_w = (shown.size.width - px(16.)).max(px(0.));
                    layers.push(
                        div()
                            .id("pane-ghost-frame")
                            .test_support()
                            .absolute()
                            .left(shown.origin.x)
                            .top(shown.origin.y)
                            .w(shown.size.width)
                            .h(shown.size.height)
                            .overflow_hidden()
                            .rounded(px(6.))
                            .border_2()
                            .border_color(accent.opacity(0.85))
                            .child(
                                div()
                                    .w_full()
                                    .pt(rems(0.375))
                                    .flex()
                                    .justify_center()
                                    .child(
                                        div()
                                            .id("pane-ghost-capsule")
                                            .test_support()
                                            .max_w(capsule_max_w)
                                            .px_2()
                                            .py_0p5()
                                            .rounded_full()
                                            .border_1()
                                            .border_color(theme.border)
                                            .bg(theme.popover.opacity(0.92))
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .truncate()
                                            .child(label),
                                    ),
                            )
                            .into_any_element(),
                    );
                }
            }
        }

        // --- Split drop-landing accent outline pulse -----------------------
        if let Some(pulse) = self.pane_ghost.drop_pulse.as_mut() {
            if Some(pulse.tab_id) != active_tab_id {
                self.pane_ghost.clear_pulse();
            } else {
                let id = (pulse.generation as usize, "pane-drop-landing-pulse-alpha");
                if !pulse.seeded {
                    pulse.seeded = true;
                    let _ = gpui_kit::base::transition(
                        id,
                        1.0_f32,
                        Transition::new(Duration::ZERO),
                        window,
                        cx,
                    );
                }
                let motion_val = gpui_kit::base::transition_with_status(
                    id,
                    0.0_f32,
                    crate::ui::motion::transition(TRANSITION_MS, cx),
                    window,
                    cx,
                );
                let alpha = motion_val.value.clamp(0.0, 1.0);
                if motion_val.status == MotionStatus::Finished || alpha <= 0.001 {
                    self.pane_ghost.clear_pulse();
                } else {
                    let bounds = pulse.bounds;
                    let accent = cx.theme().drag_border;
                    layers.push(
                        div()
                            .id("pane-drop-landing-pulse")
                            .test_support()
                            .absolute()
                            .left(bounds.origin.x)
                            .top(bounds.origin.y)
                            .w(bounds.size.width)
                            .h(bounds.size.height)
                            .rounded(px(6.))
                            .border_2()
                            .border_color(accent.opacity(alpha))
                            .into_any_element(),
                    );
                }
            }
        }

        layers
    }
}

#[cfg(test)]
#[path = "pane_ghost_tests.rs"]
mod tests;
