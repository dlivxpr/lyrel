//! Boundary slides for the two panels that flank the workbench.
//!
//! A toggle flips its boundary's settled state immediately — the terminal is
//! laid out at its final width in the same frame, so the PTY hears at most one
//! resize per toggle. What animates is only the painted seam: each panel's
//! edge-anchored clip width is driven by a framework keyed value transition
//! (`gpui_kit::base::transition`) over [`PANEL_SLIDE_MS`] on the shared
//! non-overshooting [`settle`] curve (scaled by the user's 5-tier motion
//! preference). Toggling a boundary mid-flight reverses smoothly from its
//! currently sampled width rather than dropping input or jumping to an
//! endpoint. Under reduced motion there is no slide at all: the settled layout
//! is already the final layout, and zero animation frames are scheduled.

use std::time::Duration;

use gpui_kit::base::Transition;
use gpui_kit::{AnyElement, App, Context, TestSupportExt as _, Window, div, prelude::*, px};

use crate::ui::app::LyrelApp;
pub(crate) use crate::ui::motion::PANEL_SLIDE_MS;
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use crate::ui::motion::settle;

/// Which panel boundary a slide belongs to. The two flanking panels animate
/// independently: a toggle on one is never blocked by the other's slide.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PanelBoundary {
    Left,
    Right,
}

impl PanelBoundary {
    fn slot(self) -> usize {
        match self {
            PanelBoundary::Left => 0,
            PanelBoundary::Right => 1,
        }
    }
}

/// One panel open/close in flight. The boundary's settled state flipped at
/// toggle time; the visual seam interpolates toward it. `generation` keeps a
/// late-ending cleanup from clearing a newer slide that replaced this one.
/// The boundary itself is implicit in the slot the slide is stored in.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PanelSlide {
    pub(crate) opening: bool,
    generation: u64,
}

/// The settled boundary mounted beside a sliding neighbour: identical geometry
/// to the ordinary flex sibling, but absolutely anchored so the pinned content
/// keeps the width the PTY was told.
fn settled_sidebar_mount(width: f32, sidebar: AnyElement) -> AnyElement {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left_0()
        .w(px(width))
        .child(sidebar)
        .into_any_element()
}

fn settled_right_panel_mount(width: f32, panel: AnyElement) -> AnyElement {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(px(width))
        .child(panel)
        .into_any_element()
}

fn render_sliding_sidebar(seam_px: f32, sidebar: AnyElement) -> AnyElement {
    div()
        .id("left-panel-slide")
        .test_support()
        .absolute()
        .top_0()
        .bottom_0()
        .left_0()
        .overflow_hidden()
        .w(px(seam_px))
        .child(sidebar)
        .into_any_element()
}

fn render_sliding_right_panel(seam_px: f32, panel: AnyElement) -> AnyElement {
    div()
        .id("right-panel-slide")
        .test_support()
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .overflow_hidden()
        .w(px(seam_px))
        .child(panel)
        .into_any_element()
}

#[derive(Default)]
pub(crate) struct PanelSlides {
    active: [Option<PanelSlide>; 2],
    // An older slide's timer must not clear its replacement.
    generations: [u64; 2],
    // Tracks whether each boundary's keyed transition has been initialized at
    // least once, so a toggle issued before the first render still starts from
    // the pre-toggle width instead of adopting the post-toggle target.
    seeded: [bool; 2],
}

impl LyrelApp {
    pub(crate) fn panel_slide(&self, boundary: PanelBoundary) -> Option<PanelSlide> {
        self.panel_slides.active[boundary.slot()]
    }

    /// Cancel slides whose settled state no longer matches their direction
    /// (for example after a narrow-window fallback or reduced-motion change).
    pub(crate) fn reconcile_panel_slides(&mut self, cx: &mut Context<Self>) {
        if cx.reduce_motion() {
            self.panel_slides.active = [None, None];
            self.surface_coordinator
                .uncover(crate::ui::surface_coordinator::CoverSource::SidePanelTransition);
            return;
        }
        for boundary in [PanelBoundary::Left, PanelBoundary::Right] {
            let Some(slide) = self.panel_slide(boundary) else {
                continue;
            };
            let settled_open = match boundary {
                PanelBoundary::Left => self.sidebar_open(cx),
                PanelBoundary::Right => self.right_panel_open(cx),
            };
            if settled_open != slide.opening {
                self.panel_slides.active[boundary.slot()] = None;
            }
        }
        if self.panel_slides.active.iter().all(Option::is_none) {
            self.surface_coordinator
                .uncover(crate::ui::surface_coordinator::CoverSource::SidePanelTransition);
        }
    }

    /// Begin or reverse the visual slide for a boundary whose settled state
    /// just flipped. Reduced motion takes no slide: the settled layout is
    /// final immediately and schedules zero frames.
    pub(crate) fn begin_panel_slide(
        &mut self,
        boundary: PanelBoundary,
        opening: bool,
        cx: &mut Context<Self>,
    ) {
        if cx.reduce_motion() {
            return;
        }
        let slot = boundary.slot();
        let generation = self.panel_slides.generations[slot] + 1;
        self.panel_slides.generations[slot] = generation;
        self.panel_slides.active[slot] = Some(PanelSlide {
            opening,
            generation,
        });
        // The native browser sits at the settled document bounds while a
        // sidebar's clip moves over them. Hold the cover across both slides.
        self.set_surface_cover(
            crate::ui::surface_coordinator::CoverSource::SidePanelTransition,
            true,
            cx,
        );
        let slide_duration = crate::ui::motion::duration_ms(PANEL_SLIDE_MS, cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(slide_duration).await;
            let _ = this.update(cx, |app, cx| {
                if app
                    .panel_slide(boundary)
                    .is_some_and(|slide| slide.generation == generation)
                {
                    app.panel_slides.active[slot] = None;
                    if app.panel_slides.active.iter().all(Option::is_none) {
                        app.set_surface_cover(
                            crate::ui::surface_coordinator::CoverSource::SidePanelTransition,
                            false,
                            cx,
                        );
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The settled width of the left boundary: what its seam settles at.
    pub(crate) fn sidebar_final_px(&self, window: &Window, cx: &App) -> f32 {
        if self.sidebar_open(cx) {
            self.sidebar_px(window, cx)
        } else {
            0.
        }
    }

    /// The settled width of the right boundary: what its seam settles at.
    pub(crate) fn right_panel_final_px(&self, window: &Window, cx: &App) -> f32 {
        if self.right_panel_open(cx) {
            self.right_panel_px(window, cx)
        } else {
            0.
        }
    }

    /// Sample the boundary's framework-owned keyed width transition on every
    /// render. While settled (`slide.is_none()`), a zero-duration policy snaps
    /// the stored state to the current settled width with zero scheduled
    /// frames, keeping startup restore, daemon resync, divider drags, and
    /// narrow-window fallbacks instantaneous. While a slide is in flight, the
    /// scaled `settle` policy smoothly interpolates — and automatically
    /// reverses from the currently sampled seam width when toggled mid-flight.
    pub(crate) fn sample_panel_boundary_width(
        &mut self,
        boundary: PanelBoundary,
        slide: Option<PanelSlide>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> f32 {
        let slot = boundary.slot();
        let id = match boundary {
            PanelBoundary::Left => "left-panel-boundary-width",
            PanelBoundary::Right => "right-panel-boundary-width",
        };
        let target = match boundary {
            PanelBoundary::Left => self.sidebar_final_px(window, cx),
            PanelBoundary::Right => self.right_panel_final_px(window, cx),
        };
        if !self.panel_slides.seeded[slot] {
            self.panel_slides.seeded[slot] = true;
            if let Some(slide) = slide {
                let full = match boundary {
                    PanelBoundary::Left => self.sidebar_px(window, cx),
                    PanelBoundary::Right => self.right_panel_px(window, cx),
                };
                let start = if slide.opening { 0.0 } else { full };
                let _ = gpui_kit::base::transition(
                    id,
                    start,
                    Transition::new(Duration::ZERO),
                    window,
                    cx,
                );
            }
        }
        let policy = if slide.is_some() {
            crate::ui::motion::transition(PANEL_SLIDE_MS, cx)
        } else {
            Transition::new(Duration::ZERO)
        };
        gpui_kit::base::transition(id, target, policy, window, cx).max(0.0)
    }

    /// Mount the left boundary while the workbench is in the in-flight layout:
    /// the animated clip while its own slide runs, otherwise its settled width.
    pub(crate) fn render_left_boundary(
        &self,
        slide: Option<PanelSlide>,
        seam_px: f32,
        sidebar: AnyElement,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        match slide {
            Some(_) => render_sliding_sidebar(seam_px, sidebar),
            None => settled_sidebar_mount(self.sidebar_final_px(window, cx), sidebar),
        }
    }

    /// Mount the right boundary while the workbench is in the in-flight
    /// layout: the animated clip while its own slide runs, otherwise its
    /// settled width.
    pub(crate) fn render_right_boundary(
        &self,
        slide: Option<PanelSlide>,
        seam_px: f32,
        panel: AnyElement,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        match slide {
            Some(_) => render_sliding_right_panel(seam_px, panel),
            None => settled_right_panel_mount(self.right_panel_final_px(window, cx), panel),
        }
    }
}

#[cfg(test)]
#[path = "panel_slide_tests.rs"]
mod tests;
