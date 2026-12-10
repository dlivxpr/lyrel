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
    generations: [u64; 2],
    seeded: [bool; 2],
}

impl PanelSlides {
    pub(crate) fn any_active(&self) -> bool {
        self.active.iter().any(Option::is_some)
    }
}

impl LyrelApp {
    pub(crate) fn panel_slide(&self, boundary: PanelBoundary) -> Option<PanelSlide> {
        self.panel_slides.active[boundary.slot()]
    }

    /// Cancel slides whose settled state no longer matches their direction
    /// (for example after a layout fallback or reduced-motion change).
    pub(crate) fn reconcile_panel_slides(&mut self, left_shown: bool, right_shown: bool, cx: &App) {
        if crate::ui::motion::is_reduced(cx) {
            self.panel_slides.active = [None, None];
            return;
        }
        for (boundary, settled_open) in [
            (PanelBoundary::Left, left_shown),
            (PanelBoundary::Right, right_shown),
        ] {
            let Some(slide) = self.panel_slide(boundary) else {
                continue;
            };
            if settled_open != slide.opening {
                self.panel_slides.active[boundary.slot()] = None;
            }
        }
    }

    /// Starts (or reverses) a flanking panel slide after the caller has flipped
    /// the boundary's settled open/closed state.
    pub(crate) fn start_panel_slide(
        &mut self,
        boundary: PanelBoundary,
        opening: bool,
        cx: &mut Context<Self>,
    ) {
        let slot = boundary.slot();
        if crate::ui::motion::is_reduced(cx) {
            self.panel_slides.active[slot] = None;
            return;
        }
        let slide_duration = crate::ui::motion::duration_ms(PANEL_SLIDE_MS, cx);
        if slide_duration.is_zero() {
            self.panel_slides.active[slot] = None;
            return;
        }
        let generation = self.panel_slides.generations[slot].wrapping_add(1);
        self.panel_slides.generations[slot] = generation;
        self.panel_slides.active[slot] = Some(PanelSlide {
            opening,
            generation,
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(slide_duration).await;
            let _ = this.update(cx, |app, cx| {
                if app
                    .panel_slide(boundary)
                    .is_some_and(|slide| slide.generation == generation)
                {
                    app.panel_slides.active[slot] = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Sample the boundary's framework-owned keyed width transition on every
    /// render. While settled (`slide.is_none()`), a zero-duration policy snaps
    /// the stored state to the current settled width with zero scheduled
    /// frames, keeping startup restore, divider drags, and layout changes
    /// instantaneous. While a slide is in flight, the scaled `settle` policy
    /// smoothly interpolates — and automatically reverses from the currently
    /// sampled seam width when toggled mid-flight.
    pub(crate) fn sample_panel_boundary_width(
        &mut self,
        boundary: PanelBoundary,
        slide: Option<PanelSlide>,
        settled_open: bool,
        full_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> f32 {
        let slot = boundary.slot();
        let id = match boundary {
            PanelBoundary::Left => "left-panel-boundary-width",
            PanelBoundary::Right => "right-panel-boundary-width",
        };
        let target = if settled_open { full_width } else { 0.0 };
        if !self.panel_slides.seeded[slot] {
            self.panel_slides.seeded[slot] = true;
            if let Some(slide) = slide {
                let start = if slide.opening { 0.0 } else { full_width };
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
        slide: Option<PanelSlide>,
        seam_px: f32,
        settled_px: f32,
        sidebar: AnyElement,
    ) -> AnyElement {
        match slide {
            Some(_) => render_sliding_sidebar(seam_px, sidebar),
            None => settled_sidebar_mount(settled_px, sidebar),
        }
    }

    /// Mount the right boundary while the workbench is in the in-flight
    /// layout: the animated clip while its own slide runs, otherwise its
    /// settled width.
    pub(crate) fn render_right_boundary(
        slide: Option<PanelSlide>,
        seam_px: f32,
        settled_px: f32,
        panel: AnyElement,
    ) -> AnyElement {
        match slide {
            Some(_) => render_sliding_right_panel(seam_px, panel),
            None => settled_right_panel_mount(settled_px, panel),
        }
    }
}
