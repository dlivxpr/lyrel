//! The slot the code panel and the diff overlay are drawn in.
//!
//! Both surfaces used to be full-workspace overlays — `absolute`, `inset_0`,
//! `occlude` — so opening a file to read it hid the agent that told you to read
//! it, and reviewing one turned into a toggle loop. They now dock as a column
//! beside the terminal instead, on the same pattern the right panel has always
//! used: a flex sibling with a drag handle and a persisted share of the width.
//!
//! A sibling column, rather than a narrower overlay, is the whole point: the
//! terminal element's laid-out bounds are what drive `set_grid_size`, so a
//! column takes width *away* from the grid and the PTY reflows to what is left.
//! An overlay painted over half the workspace would leave the grid full width
//! with half of it under a card.
//!
//! The overlay is not gone — [`DocumentLayout::Fill`] is exactly the old paint,
//! one command away, and a window too narrow to seat both a terminal and a
//! document falls back to it for that frame without touching what the user
//! saved.

use gpui_kit::base::Transition;
use gpui_kit::component::{ActiveTheme as _, InteractiveElementExt as _, h_flex, v_flex};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, Context, FontWeight, TestSupportExt as _,
    Window, div, prelude::*, px, rems,
};
use std::cell::Cell as StdCell;
use std::rc::Rc;
use std::time::Duration;

use crate::core::machine::TabId;
use crate::ui::app::{DOCUMENT_MIN_W, LyrelApp, TERMINAL_MIN_W, document_column_px};
use crate::ui::right_panel::RESIZE_HANDLE_WIDTH;
use crate::ui::surface_coordinator::CoverSource;
use crate::ui::tab::OverlayTop;
use lyrel_core::core::config::{
    DOCUMENT_RATIO_MAX, DOCUMENT_RATIO_MIN, DOCUMENT_RATIO_STOPS, DocumentLayout,
};
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, t};
use lyrel_ui_base::native_surface::NativeSurfaceCoverGuard;

/// Which wrapper a document surface is being asked to paint itself in.
///
/// The document content is identical in both layouts; each keeps its own
/// header below the independent window chrome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DocumentChrome {
    /// The historical full-workspace overlay.
    Fill,
    /// A column beside the terminal, carrying its own header as its first row.
    Dock,
}

impl DocumentChrome {
    /// Whether the document is a column beside the terminal.
    pub(crate) fn is_dock(self) -> bool {
        !matches!(self, DocumentChrome::Fill)
    }
}

/// Document header cells share the editor file strip's dimensions, so the
/// terminal button looks the same beside file tabs and a diff's subject.
/// Height of a header cell — a file, the `+N` button, the terminal pill.
pub(crate) use lyrel_ui_base::document_column::HEADER_CELL_H;
/// The widest a name may make its cell before it is elided.
pub(crate) use lyrel_ui_base::document_column::HEADER_CELL_MAX_W;
/// Their corner.
pub(crate) use lyrel_ui_base::document_column::HEADER_CELL_RADIUS;
/// Header text: a half step under the body size, like the rail's rows.
pub(crate) use lyrel_ui_base::document_column::HEADER_CELL_TEXT;

/// The two-cell icon switch a document header carries.
///
/// One builder for the two switches the headers hold — Dock / Fill for the box a
/// document sits in, and Split / Unified for how a diff lays out — because they
/// stand side by side in the same row, and a cell size, track fill or raised
/// shadow that differs between them reads as one of the two being drawn wrong.
const SWITCH_CELL_W: f32 = 24.;
const SWITCH_CELL_H: f32 = 22.;
/// The window every glyph is drawn inside. 14 × 11 is the frame the Dock / Fill
/// pair has always used, so a new glyph joins that family rather than starting a
/// second one beside it.
const SWITCH_FRAME_W: f32 = 14.;
const SWITCH_FRAME_H: f32 = 11.;
const SWITCH_EDGE: f32 = 2.;
const SWITCH_GAP: f32 = 2.;
const SWITCH_LEAD: f32 = 8.;
const SWITCH_CELL_RADIUS: f32 = 5.;
const SWITCH_TRACK_RADIUS: f32 = 7.;

/// Which cell a document's layout switch raises: the box the surface is
/// actually in, which a window too narrow to seat a column decides rather than
/// the config does. A switch that raised what was *asked* would have the raised
/// cell and the screen disagree, and the cell it pointed at would be the one
/// clicking cannot reach.
pub(crate) fn layout_switch_cell(chrome: DocumentChrome) -> DocumentLayout {
    match chrome.is_dock() {
        true => DocumentLayout::Dock,
        false => DocumentLayout::Fill,
    }
}

/// The ink a cell's glyph is drawn in: the live one in body ink, the rest one
/// rung down, so the raised cell is the only dark mark on the track.
pub(crate) fn switch_ink(live: bool, cx: &gpui_kit::App) -> gpui_kit::Hsla {
    let theme = cx.theme();
    match live {
        true => theme.foreground,
        false => theme.muted_foreground,
    }
}

/// The frame of a switch glyph, empty.
fn switch_frame(ink: gpui_kit::Hsla) -> gpui_kit::Div {
    div()
        .relative()
        .w(px(SWITCH_FRAME_W))
        .h(px(SWITCH_FRAME_H))
        .border_1()
        .border_color(ink)
        .rounded(px(2.))
}

/// Dock: the window with the column the document takes beside the terminal.
pub(crate) fn glyph_dock(ink: gpui_kit::Hsla) -> gpui_kit::AnyElement {
    switch_frame(ink)
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(4.))
                .w(px(1.))
                .bg(ink),
        )
        .into_any_element()
}

/// Fill: the window, filled — the document is the whole workspace.
pub(crate) fn glyph_fill(ink: gpui_kit::Hsla) -> gpui_kit::AnyElement {
    switch_frame(ink)
        .child(
            div()
                .absolute()
                .top(px(1.5))
                .bottom(px(1.5))
                .left(px(1.5))
                .right(px(1.5))
                .rounded(px(0.8))
                .bg(ink),
        )
        .into_any_element()
}

/// Split / Unified: the patch's two sides as two frames, side by side or
/// stacked.
///
/// Two separate frames rather than one frame with a stroke through it: Dock is
/// already a frame with a vertical stroke, and the two switches stand next to
/// each other in the diff header, so a divided frame read as Dock drawn twice.
fn glyph_two_panes(ink: gpui_kit::Hsla, side_by_side: bool) -> gpui_kit::AnyElement {
    const GAP: f32 = 2.;
    let (w, h) = match side_by_side {
        true => ((SWITCH_FRAME_W - GAP) / 2., SWITCH_FRAME_H),
        false => (SWITCH_FRAME_W, (SWITCH_FRAME_H - GAP) / 2.),
    };
    let pane = || {
        div()
            .w(px(w))
            .h(px(h))
            .border_1()
            .border_color(ink)
            .rounded(px(1.5))
    };
    div()
        .flex()
        .when(!side_by_side, |d| d.flex_col())
        .w(px(SWITCH_FRAME_W))
        .h(px(SWITCH_FRAME_H))
        .gap(px(GAP))
        .child(pane())
        .child(pane())
        .into_any_element()
}

/// Split: the two sides next to each other.
pub(crate) fn glyph_split(ink: gpui_kit::Hsla) -> gpui_kit::AnyElement {
    glyph_two_panes(ink, true)
}

/// Unified: the two sides stacked, one above the other.
pub(crate) fn glyph_unified(ink: gpui_kit::Hsla) -> gpui_kit::AnyElement {
    glyph_two_panes(ink, false)
}

/// Content-aware: blocks of structure — a wide, a short and a wide bar. Bars
/// rather than panes, because this view is about what the file is made of
/// rather than which side of it a line sits on.
pub(crate) fn glyph_content(ink: gpui_kit::Hsla) -> gpui_kit::AnyElement {
    let bar = |width: f32| div().w(px(width)).h(px(1.5)).rounded(px(0.75)).bg(ink);
    div()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(2.))
        .w(px(SWITCH_FRAME_W))
        .h(px(SWITCH_FRAME_H))
        .child(bar(SWITCH_FRAME_W))
        .child(bar(SWITCH_FRAME_W * 0.55))
        .child(bar(SWITCH_FRAME_W * 0.8))
        .into_any_element()
}

/// The sunken track the two cells sit on.
pub(crate) fn switch_track(
    id: &'static str,
    cells: Vec<gpui_kit::AnyElement>,
    cx: &gpui_kit::App,
) -> gpui_kit::AnyElement {
    let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().window;
    h_flex()
        .id(id)
        .test_support()
        .when(cfg!(test), |track| track.debug_selector(move || id.into()))
        .occlude()
        .flex_none()
        .ml(px(SWITCH_LEAD))
        .p(px(SWITCH_EDGE))
        .gap(px(SWITCH_GAP))
        .rounded(px(SWITCH_TRACK_RADIUS))
        .bg(gpui_kit::rgb(sf.hover))
        .children(cells)
        .into_any_element()
}

/// The sunken track with a gliding raised thumb behind fixed-width
/// [`switch_cell_sliding`] cells (`Dock / Fill` and `Split / Unified`).
///
/// The thumb position is driven by a keyed `gpui_kit::base::transition` over
/// [`crate::ui::motion::TRANSITION_MS`] (`140ms` base `ease_out_quint`, scaled
/// by the 5-tier motion preference, `0`-frame settlement under `Off`).
pub(crate) fn switch_track_sliding(
    id: &'static str,
    active_index: usize,
    cells: Vec<gpui_kit::AnyElement>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> gpui_kit::AnyElement {
    let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().window;
    let target_x = SWITCH_EDGE + active_index as f32 * (SWITCH_CELL_W + SWITCH_GAP);
    let thumb_id = format!("{id}-thumb");
    let thumb_x = gpui_kit::base::transition(
        gpui_kit::ElementId::from(thumb_id.clone()),
        target_x,
        crate::ui::motion::transition_quint(crate::ui::motion::TRANSITION_MS, cx),
        window,
        cx,
    );
    let thumb_bg = match cx.theme().mode.is_dark() {
        true => gpui_kit::rgb(sf.selected).into(),
        false => cx.theme().background,
    };
    let thumb = div()
        .id(gpui_kit::ElementId::from(thumb_id.clone()))
        .test_support()
        .when(cfg!(test), move |el| {
            let sel = thumb_id.clone();
            el.debug_selector(move || sel.clone())
        })
        .absolute()
        .top(px(SWITCH_EDGE))
        .left(px(thumb_x))
        .w(px(SWITCH_CELL_W))
        .h(px(SWITCH_CELL_H))
        .rounded(px(SWITCH_CELL_RADIUS))
        .bg(thumb_bg)
        .shadow_xs();
    h_flex()
        .id(id)
        .test_support()
        .when(cfg!(test), |track| track.debug_selector(move || id.into()))
        .relative()
        .occlude()
        .flex_none()
        .ml(px(SWITCH_LEAD))
        .p(px(SWITCH_EDGE))
        .gap(px(SWITCH_GAP))
        .rounded(px(SWITCH_TRACK_RADIUS))
        .bg(gpui_kit::rgb(sf.hover))
        .child(thumb)
        .children(cells)
        .into_any_element()
}

/// One cell of a [`switch_track_sliding`]: identical geometry, tooltip, and
/// accessibility semantics to [`switch_cell`], without painting a static raised
/// background so the shared sliding thumb provides the raised plate underneath.
pub(crate) fn switch_cell_sliding<H>(
    id: impl Into<gpui_kit::ElementId>,
    glyph: gpui_kit::AnyElement,
    live: bool,
    tip: L10nKey,
    on_pick: H,
) -> gpui_kit::AnyElement
where
    H: Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
{
    div()
        .id(id)
        .test_support()
        .when(cfg!(test), |cell| {
            cell.debug_selector(move || t(tip).into())
        })
        .relative()
        .role(gpui_kit::Role::Button)
        .aria_label(t(tip))
        .aria_toggled(if live {
            gpui_kit::Toggled::True
        } else {
            gpui_kit::Toggled::False
        })
        .w(px(SWITCH_CELL_W))
        .h(px(SWITCH_CELL_H))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(SWITCH_CELL_RADIUS))
        .cursor_pointer()
        .child(glyph)
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(t(tip)).build(window, cx)
        })
        .on_click(on_pick)
        .into_any_element()
}

/// One document boundary slide in flight (open/close, `Dock <-> Fill`, or
/// double-click / named ratio cycling).
#[derive(Clone, Copy, Debug)]
pub(crate) struct DocumentBoundarySlide {
    pub(crate) duration_ms: u64,
    pub(crate) generation: u64,
    pub(crate) anchor_left: bool,
    body_width: Option<f32>,
}

/// Which stack-depth animation is playing across `Code / GitHub / Diff`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StackMotionKind {
    /// A higher-priority surface mounted over an already open document:
    /// subtle upward lift (`STACK_LIFT`) + fade over `STACK_COVER_MS`.
    Cover { surface: OverlayTop },
    /// The top surface closed to reveal an underlying open document:
    /// outgoing surface veil recedes horizontally (`DETAIL_SLIDE`) + fade.
    Recede,
}

/// One in-flight document stack depth transition.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DocumentStackMotion {
    pub(crate) kind: StackMotionKind,
    pub(crate) generation: u64,
}

/// Window-scoped continuity motion state for the document area:
/// - reversible keyed boundary slides (`open/close`, `Dock <-> Fill`, ratio cycling)
/// - `Code / GitHub / Diff` stack depth cover/recede
/// - native WebView cover guard (pairs with `CoverSource::DocumentTransition`)
#[derive(Default)]
pub(crate) struct DocumentMotion {
    slide: Option<DocumentBoundarySlide>,
    slide_generation: u64,
    stack: Option<DocumentStackMotion>,
    stack_generation: u64,
    seeded: bool,
    last_tab_id: Option<TabId>,
    last_front: Option<OverlayTop>,
    last_settled_width: f32,
    last_body_width: Option<f32>,
    native_cover: Option<NativeSurfaceCoverGuard>,
}

impl LyrelApp {
    pub(crate) fn document_boundary_slide(&self) -> Option<DocumentBoundarySlide> {
        self.document_motion.slide
    }

    pub(crate) fn document_stack_motion(&self) -> Option<DocumentStackMotion> {
        self.document_motion.stack
    }

    /// The settled visual width of the document area within `body`:
    /// - `0` when closed (`document_front().is_none()`)
    /// - `w` when docked (`document_dock_px == Some(w)`)
    /// - `body` when filled (either explicit `Fill` or narrow-window fallback)
    pub(crate) fn document_settled_width_px(&self, window: &Window, cx: &App) -> f32 {
        if self.document_front().is_none() {
            0.0
        } else {
            self.document_dock_px(window, cx)
                .unwrap_or_else(|| self.document_body_px(window, cx).max(0.0))
        }
    }

    /// Cancel any active document boundary slide and release its WebView covers.
    pub(crate) fn cancel_document_boundary_slide(&mut self, cx: &mut Context<Self>) {
        if self.document_motion.slide.take().is_some() {
            self.surface_coordinator
                .uncover(CoverSource::DocumentTransition);
            self.sync_browser_surfaces(cx);
        }
        if let Some(guard) = self.document_motion.native_cover.take() {
            guard.release(cx);
        }
    }

    /// Begin or reverse a document boundary slide from a user layout/ratio
    /// command (`Dock <-> Fill` or ratio cycling).
    pub(crate) fn begin_document_boundary_slide(
        &mut self,
        duration_ms: u64,
        anchor_left: bool,
        cx: &mut Context<Self>,
    ) {
        if cx.reduce_motion() {
            self.cancel_document_boundary_slide(cx);
            return;
        }
        let generation = self.document_motion.slide_generation + 1;
        self.document_motion.slide_generation = generation;
        self.document_motion.slide = Some(DocumentBoundarySlide {
            duration_ms,
            generation,
            anchor_left,
            body_width: None,
        });
        self.set_surface_cover(CoverSource::DocumentTransition, true, cx);
        self.spawn_document_slide_cleanup(generation, duration_ms, cx);
    }

    fn begin_document_boundary_slide_in_render(
        &mut self,
        duration_ms: u64,
        anchor_left: bool,
        body_width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if cx.reduce_motion() {
            return;
        }
        let generation = self.document_motion.slide_generation + 1;
        self.document_motion.slide_generation = generation;
        self.document_motion.slide = Some(DocumentBoundarySlide {
            duration_ms,
            generation,
            anchor_left,
            body_width: Some(body_width),
        });
        self.surface_coordinator
            .cover(CoverSource::DocumentTransition);
        self.sync_browser_surfaces(cx);
        if self.document_motion.native_cover.is_none() {
            self.document_motion.native_cover =
                Some(lyrel_ui_base::native_surface::cover(window, cx));
        }
        self.spawn_document_slide_cleanup(generation, duration_ms, cx);
    }

    fn spawn_document_slide_cleanup(
        &mut self,
        generation: u64,
        base_duration_ms: u64,
        cx: &mut Context<Self>,
    ) {
        let slide_duration = crate::ui::motion::duration_ms(base_duration_ms, cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(slide_duration).await;
            let _ = this.update(cx, |app, cx| {
                if app
                    .document_motion
                    .slide
                    .is_some_and(|slide| slide.generation == generation)
                {
                    app.document_motion.slide = None;
                    app.set_surface_cover(CoverSource::DocumentTransition, false, cx);
                    if let Some(guard) = app.document_motion.native_cover.take() {
                        guard.release(cx);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn begin_document_stack_motion(&mut self, kind: StackMotionKind, cx: &mut Context<Self>) {
        if cx.reduce_motion() {
            self.document_motion.stack = None;
            return;
        }
        let generation = self.document_motion.stack_generation + 1;
        self.document_motion.stack_generation = generation;
        self.document_motion.stack = Some(DocumentStackMotion { kind, generation });
        let duration = crate::ui::motion::duration_ms(crate::ui::motion::STACK_COVER_MS, cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |app, cx| {
                if app
                    .document_motion
                    .stack
                    .is_some_and(|stack| stack.generation == generation)
                {
                    app.document_motion.stack = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Observe document surface open/close, stack changes, tab switches,
    /// divider drags, window resizes, and reduced-motion changes once per
    /// render pass before layout.
    pub(crate) fn observe_document_motion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab_id = self.tabs.get(self.tabs.active_index()).map(|t| t.id());
        let front = self.document_front();
        let body_width = self.document_body_px(window, cx).max(0.0);
        let settled_w = self.document_settled_width_px(window, cx);

        if cx.reduce_motion() {
            self.cancel_document_boundary_slide(cx);
            self.document_motion.stack = None;
            self.document_motion.last_tab_id = tab_id;
            self.document_motion.last_front = front;
            self.document_motion.last_settled_width = settled_w;
            self.document_motion.last_body_width = Some(body_width);
            return;
        }

        if self.document_dragging.get() {
            self.cancel_document_boundary_slide(cx);
            self.document_motion.last_tab_id = tab_id;
            self.document_motion.last_front = front;
            self.document_motion.last_settled_width = settled_w;
            self.document_motion.last_body_width = Some(body_width);
            return;
        }

        if self.document_motion.last_tab_id != tab_id {
            self.cancel_document_boundary_slide(cx);
            self.document_motion.stack = None;
            self.document_motion.seeded = false;
            self.document_motion.last_tab_id = tab_id;
            self.document_motion.last_front = front;
            self.document_motion.last_settled_width = settled_w;
            self.document_motion.last_body_width = Some(body_width);
            return;
        }

        // Window resize (including narrow-window automatic Fill fallback) snaps
        // immediately instead of animating stale geometry.
        let body_resized = self
            .document_motion
            .last_body_width
            .is_some_and(|prev| (prev - body_width).abs() > 0.5);
        if body_resized {
            if let Some(slide) = self.document_motion.slide
                && slide
                    .body_width
                    .is_none_or(|w| (w - body_width).abs() > 0.5)
            {
                self.cancel_document_boundary_slide(cx);
            }
            self.document_motion.last_body_width = Some(body_width);
        }

        let prev_front = self.document_motion.last_front;
        match (prev_front, front) {
            (None, Some(_)) | (Some(_), None) => {
                // Closing or opening the document column: slide the seam.
                self.document_motion.stack = None;
                self.begin_document_boundary_slide_in_render(
                    crate::ui::motion::PANEL_SLIDE_MS,
                    true,
                    body_width,
                    window,
                    cx,
                );
            }
            (Some(old), Some(new)) if old != new => {
                let is_stackable = |s: OverlayTop| {
                    matches!(s, OverlayTop::Code | OverlayTop::Github | OverlayTop::Diff)
                };
                if is_stackable(old) && is_stackable(new) {
                    let old_still_open = self
                        .tabs
                        .get(self.tabs.active_index())
                        .is_some_and(|tab| tab.is_document_surface_open(old));
                    if old_still_open {
                        // Never apply opacity/lift to a live native draw.io WebView.
                        if !(new == OverlayTop::Code && self.drawio_document_active(cx)) {
                            self.begin_document_stack_motion(
                                StackMotionKind::Cover { surface: new },
                                cx,
                            );
                        }
                    } else {
                        self.begin_document_stack_motion(StackMotionKind::Recede, cx);
                    }
                }
            }
            _ => {}
        }

        if let Some(slide) = self.document_motion.slide.as_mut() {
            let freshly_armed = slide.body_width.is_none();
            slide.body_width.get_or_insert(body_width);
            if freshly_armed && (settled_w - self.document_motion.last_settled_width).abs() < 0.5 {
                // Narrow-window fallback kept Fill both before and after the
                // command: nothing moved, so cancel instead of holding a cover.
                self.cancel_document_boundary_slide(cx);
            } else if self.document_motion.native_cover.is_none() {
                self.document_motion.native_cover =
                    Some(lyrel_ui_base::native_surface::cover(window, cx));
            }
        }

        self.document_motion.last_front = front;
        self.document_motion.last_settled_width = settled_w;
        self.document_motion.last_body_width = Some(body_width);
    }

    /// Sample the keyed `gpui_kit::base::transition` for the document seam
    /// width on every render. While settled (`slide.is_none()`), a zero-duration
    /// policy snaps instantaneously with zero scheduled frames (keeping pointer
    /// drags, narrow-window fallback, and tab switches at `0ms`). While a slide
    /// is active, the scaled `settle` policy smoothly interpolates and
    /// automatically reverses mid-flight from the currently sampled seam width.
    pub(crate) fn sample_document_boundary_width(
        &mut self,
        slide: Option<DocumentBoundarySlide>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> f32 {
        const ID: &str = "document-boundary-width";
        let target = self.document_settled_width_px(window, cx);
        if !self.document_motion.seeded {
            self.document_motion.seeded = true;
            if slide.is_some() {
                let start = self.document_motion.last_settled_width;
                let _ = gpui_kit::base::transition(
                    ID,
                    start,
                    Transition::new(Duration::ZERO),
                    window,
                    cx,
                );
            }
        }
        let policy = match slide {
            Some(active) => crate::ui::motion::transition(active.duration_ms, cx),
            None => Transition::new(Duration::ZERO),
        };
        gpui_kit::base::transition(ID, target, policy, window, cx).max(0.0)
    }

    /// Apply any active `Code / GitHub / Diff` stack depth animation around the
    /// rendered document surface without disturbing underlying state or focus.
    pub(crate) fn wrap_document_stack_surface(
        &self,
        surface: OverlayTop,
        element: AnyElement,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        if crate::ui::motion::is_reduced(cx) {
            return element;
        }
        let Some(stack) = self.document_stack_motion() else {
            return element;
        };
        match stack.kind {
            StackMotionKind::Cover {
                surface: active_surface,
            } if active_surface == surface => {
                let lift = crate::ui::motion::rem_px(crate::ui::motion::STACK_LIFT, window);
                let duration =
                    crate::ui::motion::animation_duration_ms(crate::ui::motion::STACK_COVER_MS, cx);
                div()
                    .id("document-stack-cover")
                    .test_support()
                    .when(cfg!(test), |el| {
                        el.debug_selector(|| "document-stack-cover".into())
                    })
                    .size_full()
                    .relative()
                    .child(element)
                    .with_animation(
                        ("document-stack-cover-anim", stack.generation),
                        Animation::new(duration).with_easing(gpui_kit::ease_out_quint()),
                        move |el, delta| el.opacity(delta).mt(lift * (1.0 - delta)),
                    )
                    .into_any_element()
            }
            StackMotionKind::Recede if self.document_front() == Some(surface) => {
                let slide = crate::ui::motion::rem_px(crate::ui::motion::DETAIL_SLIDE, window);
                let duration =
                    crate::ui::motion::animation_duration_ms(crate::ui::motion::STACK_COVER_MS, cx);
                let veil = div()
                    .id("document-stack-recede")
                    .test_support()
                    .when(cfg!(test), |el| {
                        el.debug_selector(|| "document-stack-recede".into())
                    })
                    .absolute()
                    .inset_0()
                    .bg(crate::ui::theme::workspace_surface_color(cx))
                    .border_l_1()
                    .border_color(cx.theme().sidebar_border)
                    .with_animation(
                        ("document-stack-recede-anim", stack.generation),
                        Animation::new(duration).with_easing(gpui_kit::ease_out_quint()),
                        move |el, delta| el.opacity(1.0 - delta).ml(slide * delta),
                    );
                div()
                    .size_full()
                    .relative()
                    .overflow_hidden()
                    .child(element)
                    .child(veil)
                    .into_any_element()
            }
            _ => element,
        }
    }

    /// A filled document's lead: the terminal it covers, by name, and a way
    /// back that keeps the file or diff open beside it. Both surfaces use this
    /// button so returning to the terminal never depends on which document is
    /// in front. A docked header already has the terminal beside it.
    pub(crate) fn render_document_terminal_button(
        &self,
        chrome: DocumentChrome,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if chrome != DocumentChrome::Fill {
            return None;
        }
        let theme = cx.theme();
        let name = self
            .tabs
            .get(self.tabs.active_index())
            .map(|tab| self.tab_label(tab, self.tabs.active_index(), Some(window), cx))
            .unwrap_or_default();
        let badge_bg = gpui_kit::rgb(
            cx.global::<lyrel_ui_base::presets::Surfaces>()
                .window
                .selected,
        );
        Some(
            h_flex()
                .flex_none()
                .items_center()
                .child(
                    h_flex()
                        .id("document-back-to-terminal")
                        .when(cfg!(test), |button| {
                            button.debug_selector(|| "document-back-to-terminal".into())
                        })
                        .role(gpui_kit::Role::Button)
                        .aria_label(format!("{}: {name}", t(L10nKey::DocumentDock)))
                        .occlude()
                        .h(px(HEADER_CELL_H))
                        .pl(px(8.))
                        .pr(px(10.))
                        .gap(px(7.))
                        .items_center()
                        .rounded(px(HEADER_CELL_RADIUS))
                        .text_size(rems(HEADER_CELL_TEXT))
                        .text_color(theme.muted_foreground)
                        .hover(|s| s.bg(theme.sidebar_accent).text_color(theme.foreground))
                        .child(
                            div()
                                .flex_none()
                                .size(px(16.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(badge_bg)
                                .font_family(theme.mono_font_family.clone())
                                .text_size(px(9.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(">_"),
                        )
                        .child(
                            div()
                                .max_w(px(HEADER_CELL_MAX_W))
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .overflow_hidden()
                                .child(name),
                        )
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(t(L10nKey::DocumentDock))
                                .build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_document_layout(DocumentLayout::Dock, cx);
                        })),
                )
                .child(
                    div()
                        .flex_none()
                        .w(crate::ui::theme::hairline(window))
                        .h(px(16.))
                        .mx(px(6.))
                        .bg(theme.border),
                )
                .into_any_element(),
        )
    }

    /// The layout the active tab's document was asked for, which is not always
    /// the one it gets — see [`LyrelApp::document_dock_px`].
    ///
    /// A tab that has never been told follows the config, which holds the last
    /// explicit choice anyone made and is therefore what a fresh tab starts
    /// from. Telling one tab never moves another.
    pub(crate) fn document_layout(&self, cx: &gpui_kit::App) -> DocumentLayout {
        self.tabs
            .get(self.tabs.active_index())
            .and_then(|tab| tab.document_layout())
            .unwrap_or_else(|| cx.global::<Config>().document_layout)
    }

    /// Which of the two surfaces the docked column shows.
    ///
    /// `overlay_top` orders a *pair* of overlays in fill mode, where both are
    /// painted and the front one wins on paint order. A column has one child,
    /// so the ordering has to become a choice: the surface on top, unless it is
    /// closed, in which case there is no front and the survivor is it.
    pub(crate) fn document_front(&self) -> Option<OverlayTop> {
        self.tabs.get(self.tabs.active_index())?.document_front()
    }

    pub(crate) fn active_browser_detail(&self) -> Option<&str> {
        self.tabs.get(self.tabs.active_index())?.browser_detail()
    }

    pub(crate) fn reveal_browser_detail(&mut self, id: String, cx: &mut Context<Self>) {
        self.title_bridge.clear_origin();
        if let Some(tab) = self.tabs.active_mut() {
            tab.reveal_browser_detail(id);
            self.hide_inactive_browser_surfaces(cx);
            cx.notify();
        }
    }

    pub(crate) fn close_browser_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .tabs
            .active_mut()
            .is_some_and(|tab| tab.dismiss_browser_detail())
        {
            self.maybe_begin_close_title_bridge(OverlayTop::Browser, cx);
            self.hide_inactive_browser_surfaces(cx);
            self.focus_content(self.document_front(), window, cx);
            cx.notify();
        }
    }

    pub(crate) fn remove_browser_detail(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_visible = self.active_browser_detail() == Some(id);
        for tab in self.tabs.iter_mut() {
            if tab.browser_detail() == Some(id) {
                tab.dismiss_browser_detail();
            }
        }
        if was_visible {
            self.maybe_begin_close_title_bridge(OverlayTop::Browser, cx);
            self.hide_inactive_browser_surfaces(cx);
            self.focus_content(self.document_front(), window, cx);
        }
        cx.notify();
    }

    /// What the document column has reserved, from a side panel's point of
    /// view.
    ///
    /// Read from the user's intent and from whether a surface is open — never
    /// from the *effective* layout, which is derived from the widths this feeds
    /// and would close the loop on itself.
    pub(crate) fn document_floor(&self, cx: &gpui_kit::App) -> f32 {
        if self.document_layout(cx) == DocumentLayout::Dock && self.document_front().is_some() {
            DOCUMENT_MIN_W
        } else {
            0.
        }
    }

    /// The width the terminal and a docked document share: the window less
    /// whichever side panels are open, at the widths they are actually drawn
    /// at rather than at their floors. A sidebar someone dragged wider is width
    /// the terminal no longer has.
    pub(crate) fn document_body_px(&self, window: &Window, cx: &gpui_kit::App) -> f32 {
        let viewport = window.viewport_size().width.as_f32();
        let sidebar = if self.sidebar_open(cx) {
            self.sidebar_px(window, cx)
        } else {
            0.
        };
        let panel = if self.right_panel_open(cx) {
            self.right_panel_px(window, cx)
        } else {
            0.
        };
        viewport - sidebar - panel
    }

    /// How wide the document column is drawn this frame, or `None` when the
    /// surface is closed, the user chose fill, or the window is too narrow to
    /// seat both.
    pub(crate) fn document_dock_px(&self, window: &Window, cx: &gpui_kit::App) -> Option<f32> {
        if self.document_front() == Some(OverlayTop::Diff)
            && self
                .tabs
                .get(self.tabs.active_index())
                .and_then(|tab| tab.diff_overlay.as_ref())
                .is_some_and(|diff| diff.block.is_some())
        {
            let body = self.document_body_px(window, cx);
            return Some(
                document_column_px(body, self.document_ratio.get())
                    .unwrap_or_else(|| (body * 0.75).max(0.)),
            );
        }
        if self.document_layout(cx) != DocumentLayout::Dock || self.document_front().is_none() {
            return None;
        }
        document_column_px(self.document_body_px(window, cx), self.document_ratio.get())
    }

    /// Fill ↔ dock, for the active tab. One of the two writers of the layout;
    /// the narrow window fallback is not, on purpose — running this while the
    /// fallback is showing is the user saying they meant the overlay, and that
    /// is worth keeping.
    pub(crate) fn toggle_document_fill(&mut self, cx: &mut Context<Self>) {
        let next = match self.document_layout(cx) {
            DocumentLayout::Dock => DocumentLayout::Fill,
            DocumentLayout::Fill => DocumentLayout::Dock,
        };
        self.set_document_layout(next, cx);
    }

    /// Snap the column to a named share of the terminal column. Docks first if
    /// the surface is filling the window: asking for a third of the width is
    /// asking for a column.
    pub(crate) fn set_document_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        let prev_ratio = self.document_ratio.get();
        let was_dock = self.document_layout(cx) == DocumentLayout::Dock;
        self.document_ratio.set(ratio);
        self.update_config(cx, |cfg| cfg.document_ratio = ratio);
        if let Some(tab) = self.tabs.active_mut() {
            tab.choose_document_layout(DocumentLayout::Dock);
        }
        if self.document_front().is_some()
            && (!was_dock || (prev_ratio - ratio).abs() > f32::EPSILON)
        {
            let duration_ms = if was_dock {
                crate::ui::motion::RATIO_CYCLE_MS
            } else {
                crate::ui::motion::PANEL_SLIDE_MS
            };
            self.begin_document_boundary_slide(duration_ms, false, cx);
        }
        cx.notify();
    }

    /// Third → half → two thirds → third, the double-click on the divider.
    /// Starts from whichever named width the current one is nearest, so a
    /// dragged column joins the cycle where it looks like it is.
    pub(crate) fn cycle_document_ratio(&mut self, cx: &mut Context<Self>) {
        let current = self.document_ratio.get();
        let nearest = next_ratio_stop(current);
        self.set_document_ratio(nearest, cx);
    }

    /// Point the active tab at a layout, and only that tab.
    ///
    /// Deliberately not written back to `document_layout` in the config: that
    /// key is the value a tab starts from, and a tab that has not been told is
    /// still reading it. Writing it here would reach every one of those at
    /// once, which is the window-wide switch this is not.
    ///
    /// The narrow-window fallback does not come through here either — it is
    /// derived at render time and stored nowhere.
    pub(crate) fn set_document_layout(&mut self, layout: DocumentLayout, cx: &mut Context<Self>) {
        let prev = self.document_layout(cx);
        if let Some(tab) = self.tabs.active_mut() {
            tab.choose_document_layout(layout);
        }
        if prev != layout && self.document_front().is_some() {
            self.begin_document_boundary_slide(crate::ui::motion::PANEL_SLIDE_MS, false, cx);
        }
        cx.notify();
    }

    /// Dock / Fill, as a two-cell icon switch: a raised cell on a sunken track.
    ///
    /// On the header rather than in Settings because this is where the question
    /// comes up — the moment a file covers the terminal is the moment you want it
    /// not to, and a preference three pages into a settings panel is not an answer
    /// to that.
    ///
    /// It used to be a right-click menu, which only answered for someone who
    /// already knew the menu was there: the code panel's switch was the one anyone
    /// found, so the diff panel — which had the menu and nothing else — looked to
    /// have no say in the matter at all. Both headers now carry this one.
    pub(crate) fn document_layout_switch(
        &self,
        chrome: DocumentChrome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = layout_switch_cell(chrome);
        let active_index = match current {
            DocumentLayout::Dock => 0,
            DocumentLayout::Fill => 1,
        };
        let cell = |i: usize,
                    layout: DocumentLayout,
                    glyph: fn(gpui_kit::Hsla) -> AnyElement,
                    tip: L10nKey| {
            let live = layout == current;
            let ink = switch_ink(live, cx);
            switch_cell_sliding(
                ("document-layout", i),
                glyph(ink),
                live,
                tip,
                cx.listener(move |this, _, _, cx| this.set_document_layout(layout, cx)),
            )
        };
        switch_track_sliding(
            "document-layout-switch",
            active_index,
            vec![
                cell(0, DocumentLayout::Dock, glyph_dock, L10nKey::DocumentDock),
                cell(1, DocumentLayout::Fill, glyph_fill, L10nKey::DocumentFill),
            ],
            window,
            cx,
        )
    }

    /// The column itself: the surface `overlay_top` selects, sized, bordered,
    /// and given the divider on its left edge.
    pub(crate) fn render_document_column(
        &mut self,
        width: f32,
        chrome: DocumentChrome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let body = self.document_body_px(window, cx);
        let front = self.document_front()?;
        let pair = matches!(front, OverlayTop::Code | OverlayTop::Diff)
            .then(|| {
                let tab = self.tabs.get(self.tabs.active_index())?;
                let block = tab.diff_overlay.as_ref()?.block?;
                let (_, before) = self.workbench_diff_position(block)?;
                (tab.code
                    .as_ref()
                    .is_some_and(|code| code.visible && code.active_id().is_some()))
                .then_some(before)
            })
            .flatten();
        let surface = if let Some(diff_first) = pair {
            let diff = self.render_diff_overlay(chrome, width / 2., window, cx)?;
            let code = self.render_code_overlay(chrome, window, cx)?;
            let code = self.wrap_document_stack_surface(OverlayTop::Code, code, window, cx);
            let diff = self.wrap_document_stack_surface(OverlayTop::Diff, diff, window, cx);
            let (left, right) = if diff_first {
                (diff, code)
            } else {
                (code, diff)
            };
            div()
                .size_full()
                .flex()
                .flex_row()
                .child(div().flex_1().min_w_0().overflow_hidden().child(left))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .border_l_1()
                        .border_color(cx.theme().sidebar_border)
                        .child(right),
                )
                .into_any_element()
        } else {
            let surface = match front {
                OverlayTop::Code => self.render_code_overlay(chrome, window, cx),
                OverlayTop::Diff => self.render_diff_overlay(chrome, width, window, cx),
                OverlayTop::Github => self.render_github_detail_document(chrome, window, cx),
                OverlayTop::Browser => self.render_browser_document(chrome, window, cx),
            }?;
            self.wrap_document_stack_surface(front, surface, window, cx)
        };
        let (backing, handle) = self.document_resize(body, cx);
        Some(
            v_flex()
                .id("document-column")
                .when(cfg!(test), |column| {
                    column.debug_selector(|| "document-column".into())
                })
                .relative()
                .flex_none()
                .w(px(width))
                .h_full()
                .bg(crate::ui::theme::workspace_surface_color(cx))
                .border_l_1()
                .border_color(cx.theme().sidebar_border)
                .child(backing)
                // The clip belongs to the content, not to the column: the
                // divider hangs half a handle past the left edge, the way the
                // panels' do, and clipping the column would have taken that
                // half — and the grab with it — away.
                .child(
                    div()
                        .when(cfg!(test), |content| {
                            content.debug_selector(|| "document-content".into())
                        })
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .child(surface),
                )
                .child(handle)
                .into_any_element(),
        )
    }

    /// The divider, on the same contract as the right panel's: the cell moves
    /// on every mouse move, the config is written once, on mouse up.
    ///
    /// `body` is read here, while there is still a `cx` to read it from — the
    /// drag handler only ever sees a `Window`, and a limit that disagreed with
    /// the one the layout applies would spring the column back from wherever it
    /// was dropped.
    fn document_resize(&self, body: f32, cx: &mut Context<Self>) -> (AnyElement, AnyElement) {
        use gpui_kit::{Bounds, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, canvas};

        let container: Rc<StdCell<Option<Bounds<Pixels>>>> = Rc::new(StdCell::new(None));
        let backing = canvas(
            {
                let container = container.clone();
                move |bounds, _window, _cx| container.set(Some(bounds))
            },
            {
                let container = container.clone();
                let ratio_cell = self.document_ratio.clone();
                let dragging = self.document_dragging.clone();
                move |_bounds, _state, window, _cx| {
                    window.on_mouse_event({
                        let container = container.clone();
                        let ratio_cell = ratio_cell.clone();
                        let dragging = dragging.clone();
                        move |ev: &MouseMoveEvent, _phase, window, _cx| {
                            if !dragging.get() || body <= 0. {
                                return;
                            }
                            let Some(b) = container.get() else {
                                return;
                            };
                            let right = b.origin.x + b.size.width;
                            let raw = (right - ev.position.x).as_f32();
                            ratio_cell.set(dragged_ratio(body, raw));
                            window.refresh();
                        }
                    });
                    window.on_mouse_event({
                        let ratio_cell = ratio_cell.clone();
                        let dragging = dragging.clone();
                        move |_ev: &MouseUpEvent, _phase, window, cx| {
                            if !dragging.get() {
                                return;
                            }
                            dragging.set(false);
                            let r = ratio_cell.get();
                            let cfg = cx.global_mut::<Config>();
                            if cfg.document_ratio != r {
                                cfg.document_ratio = r;
                                cfg.save();
                            }
                            window.refresh();
                        }
                    });
                }
            },
        )
        .absolute()
        .size_full()
        .into_any_element();

        let active = self.document_dragging.get();
        let handle = div()
            .id("document-resize")
            .group("document-resize")
            .occlude()
            .absolute()
            .top_0()
            .left(px(-(RESIZE_HANDLE_WIDTH / 2.)))
            .w(px(RESIZE_HANDLE_WIDTH))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_col_resize()
            .child(
                div()
                    .w(px(1.))
                    .h_full()
                    .when(active, |d| d.bg(cx.theme().drag_border))
                    .group_hover("document-resize", |s| s.bg(cx.theme().drag_border)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _ev, window, cx| {
                    this.cancel_document_boundary_slide(cx);
                    this.document_dragging.set(true);
                    window.refresh();
                }),
            )
            // A double-click lands a mouse-down first, which arms the drag; the
            // mouse-up disarms it without having moved, so the cycle below is
            // the only thing that ends up happening.
            .on_double_click(cx.listener(|this, _, _window, cx| {
                this.document_dragging.set(false);
                this.cycle_document_ratio(cx);
            }))
            .test_support()
            .into_any_element();

        (backing, handle)
    }
}

/// The ratio a divider dropped `raw` points from the right edge of a `body`
/// wide area settles on.
///
/// Two clamps, and both are load-bearing. The pixel one keeps the terminal and
/// the document each above their floor, and is what binds on a narrow window.
/// The ratio one is the band the *file* keeps — `Config::sanitize` holds
/// `document_ratio` to it, so a drag that wrote outside it would be moved on
/// the next launch, and a column dropped against the edge of a wide window
/// would reopen hundreds of points from where it was left.
pub(crate) fn dragged_ratio(body: f32, raw: f32) -> f32 {
    let w = raw.clamp(DOCUMENT_MIN_W, (body - TERMINAL_MIN_W).max(DOCUMENT_MIN_W));
    (w / body).clamp(DOCUMENT_RATIO_MIN, DOCUMENT_RATIO_MAX)
}

/// The width the divider's double-click moves to from `current`: the one after
/// whichever named stop `current` is nearest, wrapping round.
pub(crate) fn next_ratio_stop(current: f32) -> f32 {
    let nearest = DOCUMENT_RATIO_STOPS
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| (*a - current).abs().total_cmp(&(*b - current).abs()))
        .map(|(i, _)| i)
        .unwrap_or(1);
    DOCUMENT_RATIO_STOPS[(nearest + 1) % DOCUMENT_RATIO_STOPS.len()]
}

#[cfg(test)]
mod tests {
    use super::{dragged_ratio, next_ratio_stop};
    use crate::ui::app::{DOCUMENT_MIN_W, TERMINAL_MIN_W, document_column_px};
    use lyrel_core::core::config::{
        DOCUMENT_RATIO_HALF, DOCUMENT_RATIO_MAX, DOCUMENT_RATIO_MIN, DOCUMENT_RATIO_THIRD,
        DOCUMENT_RATIO_TWO_THIRDS,
    };

    /// Nothing the divider can write is something the next launch moves.
    /// `Config::sanitize` clamps `document_ratio` into a band, so a drag that
    /// left the band was saved and then quietly relocated: on a 2560-point body
    /// the narrowest the divider went was a ratio of 0.11, which came back as
    /// 0.2 — a 232-point jump the user never asked for. The drag clamps to the
    /// file's band as well as to the two floors now, and this is what says so.
    #[test]
    fn a_dragged_width_is_one_the_config_can_keep() {
        for body in [640., 900., 1440., 2560., 5120.] {
            for raw in [-500., 0., 1., DOCUMENT_MIN_W, body / 2., body, body + 900.] {
                let r = dragged_ratio(body, raw);
                assert!(
                    (DOCUMENT_RATIO_MIN..=DOCUMENT_RATIO_MAX).contains(&r),
                    "body {body} dropped at {raw} wrote {r}, which the file would not keep"
                );
                // And the width that ratio draws still holds the invariant the
                // whole budget exists for.
                let drawn = document_column_px(body, r).expect("a body that seats both");
                assert!(body - drawn >= TERMINAL_MIN_W - f32::EPSILON);
                assert!(drawn >= DOCUMENT_MIN_W - f32::EPSILON);
            }
        }
    }

    /// Third, half, two thirds, round again — and a dragged width joins at
    /// whichever stop it looks nearest to rather than always restarting.
    #[test]
    fn the_divider_cycles_the_named_widths() {
        assert_eq!(next_ratio_stop(DOCUMENT_RATIO_THIRD), DOCUMENT_RATIO_HALF);
        assert_eq!(
            next_ratio_stop(DOCUMENT_RATIO_HALF),
            DOCUMENT_RATIO_TWO_THIRDS
        );
        assert_eq!(
            next_ratio_stop(DOCUMENT_RATIO_TWO_THIRDS),
            DOCUMENT_RATIO_THIRD
        );
        // Dragged to just under half: nearest stop is half, so the cycle goes
        // on to two thirds rather than back to a third.
        assert_eq!(next_ratio_stop(0.47), DOCUMENT_RATIO_TWO_THIRDS);
        assert_eq!(next_ratio_stop(0.8), DOCUMENT_RATIO_THIRD);
    }

    /// The default is half of what the terminal and the document share, and
    /// what they share is the window less the panels — not the window.
    #[test]
    fn half_of_the_body_is_half_of_the_body() {
        let body = 1440. - 220. - 260.;
        assert_eq!(document_column_px(body, 0.5), Some(body / 2.));
    }

    /// Two thirds is allowed past the half-window cap the side panels obey.
    /// Only the terminal's floor binds it.
    #[test]
    fn two_thirds_is_two_thirds_until_the_terminal_floor_says_otherwise() {
        let wide = 1200.;
        assert_eq!(document_column_px(wide, 2. / 3.), Some(wide * 2. / 3.));

        // 800 * 2/3 is 533, which would leave the terminal 267 — under its
        // floor — so the column stops where the terminal starts.
        let tight = 800.;
        assert_eq!(
            document_column_px(tight, 2. / 3.),
            Some(tight - TERMINAL_MIN_W)
        );
    }

    /// A column narrower than it can be read at is not a column. The ratio
    /// floors out rather than shrinking with the window.
    #[test]
    fn a_thin_share_still_gets_the_documents_floor() {
        let body = 700.;
        assert_eq!(document_column_px(body, 0.2), Some(DOCUMENT_MIN_W));
    }

    /// Below the width where both fit there is no docked layout to draw, and
    /// the caller falls back to the overlay for the frame. The threshold is
    /// exact so that widening by a point re-docks.
    #[test]
    fn a_window_too_narrow_for_both_has_no_docked_width() {
        let floor = TERMINAL_MIN_W + DOCUMENT_MIN_W;
        assert_eq!(document_column_px(floor - 1., 0.5), None);
        assert_eq!(document_column_px(floor, 0.5), Some(DOCUMENT_MIN_W));
        assert_eq!(document_column_px(f32::NAN, 0.5), None);
    }

    /// Whatever the terminal is left, it is never less than its floor. That is
    /// the invariant the whole budget exists for.
    #[test]
    fn the_terminal_keeps_its_floor_at_every_share() {
        for body in [640., 700., 900., 1200., 2400.] {
            for ratio in [0.2, 1. / 3., 0.5, 2. / 3., 0.8] {
                let Some(doc) = document_column_px(body, ratio) else {
                    continue;
                };
                assert!(
                    body - doc >= TERMINAL_MIN_W - f32::EPSILON,
                    "body {body} ratio {ratio} left the terminal {}",
                    body - doc
                );
                assert!(doc >= DOCUMENT_MIN_W - f32::EPSILON);
            }
        }
    }
}

#[cfg(test)]
mod gpui_tests {
    use super::*;
    use crate::ui::app::test_window;
    use crate::ui::pane::{Pane, PaneSlot};
    use crate::ui::pending_pane::{PendingPane, PendingSpawn};
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Entity, Focusable as _, TestAppContext, VisualTestContext, px, size};
    use lyrel_core::core::config::{DOCUMENT_RATIO_TWO_THIRDS, DocumentLayout};

    /// One quiet tab. The pane is a *connecting* one so the harness needs no
    /// PTY and runs on every platform.
    fn push_tab(app: &mut LyrelApp, cx: &mut Context<LyrelApp>) {
        let pending = cx.new(|cx| {
            PendingPane::new(
                "test-box",
                PendingSpawn {
                    workspace: None,
                    working_directory: None,
                    restore_pane: None,
                    shell: None,
                    agent: None,
                    agent_session_id: None,
                    agent_launch_argv: None,
                    agent_session_scope: None,
                    agent_title: None,
                    run_on_land: None,
                    owner: None,
                    font_size: 14.0,
                },
                cx,
            )
        });
        app.tabs
            .push(crate::ui::tab::Tab::new(Pane::leaf(PaneSlot::Connecting(
                pending,
            ))));
        cx.notify();
    }

    /// A window with `tabs` quiet tabs, active on the first, sized to order.
    fn window_with(
        cx: &mut TestAppContext,
        w: f32,
        tabs: usize,
    ) -> (Entity<LyrelApp>, VisualTestContext) {
        let (app, mut vcx) = test_window::harness(cx);
        app.update_in(&mut vcx, |app, _, cx| {
            for _ in 0..tabs {
                push_tab(app, cx);
            }
            app.tabs.select(0);
        });
        vcx.simulate_resize(size(px(w), px(900.)));
        vcx.run_until_parked();
        (app, vcx)
    }

    fn window(cx: &mut TestAppContext, w: f32) -> (Entity<LyrelApp>, VisualTestContext) {
        window_with(cx, w, 1)
    }

    fn dock_px(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext) -> Option<f32> {
        app.update_in(vcx, |app, window, cx| app.document_dock_px(window, cx))
    }

    /// The config value: the default under tabs that were never told, not
    /// necessarily what the active tab is doing.
    fn layout(vcx: &mut VisualTestContext) -> DocumentLayout {
        vcx.update(|_, cx| cx.global::<Config>().document_layout)
    }

    /// What the active tab is actually doing.
    fn tab_layout(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext) -> DocumentLayout {
        app.update_in(vcx, |app, _, cx| app.document_layout(cx))
    }

    /// Upstream d3887cd had a correctly sized column around a narrower editor;
    /// width-calculator tests alone cannot detect that failure.
    #[gpui_kit::test]
    fn docked_editor_content_fills_its_column_across_scales_and_resize(cx: &mut TestAppContext) {
        let (app, mut vcx) = window(cx, 1440.);
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("geometry190.txt");
        std::fs::write(&path, "geometry190").unwrap();
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_file_in_editor(&path, window, cx)
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let editor = loop {
            vcx.run_until_parked();
            if let Some(file) = app.read_with(&vcx, |app, cx| app.editor_active_local_file(cx)) {
                break file.into_input();
            }
            assert!(
                std::time::Instant::now() < deadline,
                "fixture file must load"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(
            editor.read_with(&vcx, |editor, _| editor.value().to_string()),
            "geometry190"
        );
        // Settle the opening boundary slide before clicking header controls.
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(300));
        vcx.run_until_parked();
        vcx.simulate_keystrokes("end");
        vcx.simulate_keystrokes("x");
        vcx.run_until_parked();
        assert_eq!(
            editor.read_with(&vcx, |editor, _| editor.value().to_string()),
            "geometry190x"
        );

        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            vcx.simulate_scale_factor_change(scale);
            for (width, font_size) in [(1440., 16.), (1289., 20.), (1600., 16.)] {
                app.update_in(&mut vcx, |_, _, cx| {
                    cx.global_mut::<Config>().ui_font_size = font_size;
                    gpui_kit::component::Theme::update(cx, |theme| theme.font_size = px(font_size));
                    cx.notify();
                });
                vcx.simulate_resize(size(px(width), px(900.)));
                vcx.run_until_parked();
                vcx.update(|window, cx| window.render_frame(cx));
                let column = vcx.debug_bounds("document-column").expect("docked column");
                let content = vcx
                    .debug_bounds("document-content")
                    .expect("document content");
                let expected = dock_px(&app, &mut vcx).expect("room for both surfaces");
                let tolerance = px(1. / scale);
                assert!((column.size.width - px(expected)).abs() <= tolerance);
                assert!(
                    (content.size.width - (column.size.width - px(1.))).abs() <= tolerance,
                    "scale={scale}, window={width}, font={font_size}: column={column:?}, content={content:?}"
                );
                assert!((content.right() - column.right()).abs() <= tolerance);
                assert!(content.top() >= px(font_size * 3.));
                let input = editor.read_with(&vcx, |editor, _| editor.input_bounds());
                assert!(input.size.width > content.size.width - px(80.));
                assert!(input.right() <= content.right() + tolerance);

                for (choice, docked) in [
                    (L10nKey::DocumentFill, false),
                    (L10nKey::DocumentDock, true),
                ] {
                    let button = vcx.debug_bounds(t(choice)).expect("existing layout choice");
                    assert!(button.left() >= content.left());
                    assert!(button.right() <= content.right());
                    vcx.simulate_click(button.center(), gpui_kit::Modifiers::none());
                    vcx.run_until_parked();
                    assert_eq!(dock_px(&app, &mut vcx).is_some(), docked);
                    assert_eq!(
                        editor.read_with(&vcx, |editor, _| editor.value().to_string()),
                        "geometry190x"
                    );
                    assert!(app.update_in(&mut vcx, |_, window, cx| {
                        editor.read(cx).focus_handle(cx).is_focused(window)
                    }));
                }
            }
        }

        vcx.simulate_resize(size(px(560.), px(900.)));
        vcx.run_until_parked();
        assert_eq!(dock_px(&app, &mut vcx), None);
        assert_eq!(tab_layout(&app, &mut vcx), DocumentLayout::Dock);
        vcx.simulate_resize(size(px(1440.), px(900.)));
        vcx.run_until_parked();
        assert!(dock_px(&app, &mut vcx).is_some());
        assert_eq!(
            editor.read_with(&vcx, |editor, _| editor.value().to_string()),
            "geometry190x"
        );
    }

    /// Fill is one tab's answer, not the window's. Reading a long file in one
    /// tab while an agent works in another wants the whole window here and half
    /// of it there, and a global switch made each of those flip the other.
    #[gpui_kit::test]
    fn one_tabs_fill_leaves_the_other_docked(cx: &mut TestAppContext) {
        let (app, mut vcx) = window_with(cx, 1440., 2);

        // A file open in each tab, both docked to start with.
        for i in [0, 1] {
            app.update_in(&mut vcx, |app, window, cx| {
                app.tabs.select(i);
                app.toggle_code_panel(window, cx);
            });
        }
        vcx.run_until_parked();

        app.update_in(&mut vcx, |app, _, cx| {
            app.tabs.select(1);
            app.toggle_document_fill(cx);
        });
        vcx.run_until_parked();
        assert_eq!(dock_px(&app, &mut vcx), None, "the tab that asked, fills");

        app.update_in(&mut vcx, |app, _, _cx| app.tabs.select(0));
        vcx.run_until_parked();
        assert!(
            dock_px(&app, &mut vcx).is_some(),
            "the tab that did not ask, does not"
        );

        // The config is untouched — it is what every tab that was never told is
        // still reading, so writing it would have reached all of them at once.
        assert_eq!(layout(&mut vcx), DocumentLayout::Dock);
        app.update_in(&mut vcx, |app, window, cx| {
            push_tab(app, cx);
            app.tabs.select(2);
            app.toggle_code_panel(window, cx);
        });
        vcx.run_until_parked();
        assert!(
            dock_px(&app, &mut vcx).is_some(),
            "a fresh tab starts from the config, not from what tab 1 chose"
        );
    }

    /// The palette row has to name what running it will do. Fill is per tab, so
    /// a tab told to fill must be offered "Dock" — even though the config, which
    /// every tab that was never told is still reading, still says dock. Reading
    /// the config here offered "Fill" to a tab that was already filling.
    #[gpui_kit::test]
    fn the_palette_offers_the_active_tabs_layout_not_the_configs(cx: &mut TestAppContext) {
        use crate::ui::search::CommandKind;
        use lyrel_ui_base::i18n::L10nKey;

        let (app, mut vcx) = window_with(cx, 1440., 2);
        lyrel_ui_base::i18n::set_locale("en");
        let row = |app: &Entity<LyrelApp>, vcx: &mut VisualTestContext| {
            app.update_in(vcx, |app, window, cx| {
                app.search_input(window, cx)
                    .build(cx)
                    .actions
                    .into_iter()
                    .find(|c| c.kind == CommandKind::ToggleDocumentFill)
                    .expect("the search offers the fill toggle")
                    .title
            })
        };
        assert_eq!(row(&app, &mut vcx), t(L10nKey::CmdDocumentFill).to_string());

        app.update_in(&mut vcx, |app, _, cx| {
            app.tabs.select(1);
            app.toggle_document_fill(cx);
        });
        vcx.run_until_parked();
        assert_eq!(
            row(&app, &mut vcx),
            t(L10nKey::CmdDocumentDock).to_string(),
            "a tab that is filling is offered the way back"
        );
        assert_eq!(
            layout(&mut vcx),
            DocumentLayout::Dock,
            "and the config it did not write still reads dock"
        );

        app.update_in(&mut vcx, |app, _, _| app.tabs.select(0));
        vcx.run_until_parked();
        assert_eq!(
            row(&app, &mut vcx),
            t(L10nKey::CmdDocumentFill).to_string(),
            "the other tab is untouched, and is still offered fill"
        );
    }

    /// The complaint in #625: opening a file must leave the terminal on screen.
    /// The column is half of what the terminal and the document share, and the
    /// terminal's own laid-out area gives up exactly that width — which is what
    /// makes the PTY reflow rather than hide half its columns under a card.
    #[gpui_kit::test]
    fn opening_the_code_panel_docks_a_column_beside_the_terminal(cx: &mut TestAppContext) {
        let (app, mut vcx) = window(cx, 1440.);

        app.update_in(&mut vcx, |app, window, cx| {
            app.toggle_code_panel(window, cx);
        });
        vcx.run_until_parked();

        let body = app.update_in(&mut vcx, |app, window, cx| app.document_body_px(window, cx));
        let docked = dock_px(&app, &mut vcx).expect("a 1440 window seats both");
        assert!(
            (docked - body / 2.).abs() < 0.5,
            "half the terminal column, not half the window: {docked} of {body}"
        );

        // The terminal is laid out at what is left, not at the full width with
        // a card over half of it. `pane_area` is the rectangle the grid sizes
        // itself from, so this is the assertion the PTY reflow rests on.
        let pane = app
            .update_in(&mut vcx, |app, _, _| app.pane_area.get())
            .expect("the body area painted");
        assert!(
            (pane.size.width.as_f32() - (body - docked)).abs() < 1.5,
            "terminal laid out at {} of a {body} body beside a {docked} column",
            pane.size.width.as_f32()
        );
        assert!(pane.size.width.as_f32() >= TERMINAL_MIN_W);
    }

    /// Esc — which is what `toggle_code_panel` runs — puts the width back.
    #[gpui_kit::test]
    fn closing_the_surface_gives_the_width_back(cx: &mut TestAppContext) {
        let (app, mut vcx) = window(cx, 1440.);
        app.update_in(&mut vcx, |app, window, cx| {
            app.toggle_code_panel(window, cx);
        });
        vcx.run_until_parked();
        assert!(dock_px(&app, &mut vcx).is_some());

        app.update_in(&mut vcx, |app, window, cx| {
            app.toggle_code_panel(window, cx);
        });
        vcx.run_until_parked();
        assert_eq!(
            app.update_in(&mut vcx, |app, _, _| app.document_front()),
            None
        );
        assert_eq!(dock_px(&app, &mut vcx), None);
        assert_eq!(
            app.update_in(&mut vcx, |app, _, cx| app.document_floor(cx)),
            0.,
            "a closed surface reserves nothing from the panels"
        );
    }

    /// A window with no room for both falls back to the overlay for the frame
    /// and leaves the saved layout alone. Widening re-docks with no command run
    /// in between — the fallback is derived, not stored.
    #[gpui_kit::test]
    fn a_narrow_window_falls_back_without_saving_it(cx: &mut TestAppContext) {
        let (app, mut vcx) = window(cx, 560.);
        app.update_in(&mut vcx, |app, window, cx| {
            app.toggle_code_panel(window, cx);
        });
        vcx.run_until_parked();

        assert_eq!(dock_px(&app, &mut vcx), None, "no room for both");
        assert_eq!(
            layout(&mut vcx),
            DocumentLayout::Dock,
            "the fallback must never write the user's choice"
        );

        vcx.simulate_resize(size(px(1440.), px(900.)));
        vcx.run_until_parked();
        assert!(
            dock_px(&app, &mut vcx).is_some(),
            "widening re-docks on the next frame"
        );
        assert_eq!(layout(&mut vcx), DocumentLayout::Dock);
    }

    /// Filling is still there, and asking for it *is* a choice worth keeping —
    /// including from inside the narrow-window fallback, where the user is
    /// looking at an overlay and saying they want it.
    #[gpui_kit::test]
    fn asking_to_fill_is_kept_and_a_named_width_docks_again(cx: &mut TestAppContext) {
        let (app, mut vcx) = window(cx, 560.);
        app.update_in(&mut vcx, |app, window, cx| {
            app.toggle_code_panel(window, cx);
        });
        app.update_in(&mut vcx, |app, _, cx| app.toggle_document_fill(cx));
        vcx.run_until_parked();
        assert_eq!(tab_layout(&app, &mut vcx), DocumentLayout::Fill);

        vcx.simulate_resize(size(px(1440.), px(900.)));
        vcx.run_until_parked();
        assert_eq!(
            dock_px(&app, &mut vcx),
            None,
            "a wide window does not overrule a chosen fill"
        );

        // Asking for two thirds of the width is asking for a column.
        app.update_in(&mut vcx, |app, _, cx| {
            app.set_document_ratio(DOCUMENT_RATIO_TWO_THIRDS, cx)
        });
        vcx.run_until_parked();
        assert_eq!(tab_layout(&app, &mut vcx), DocumentLayout::Dock);
        let body = app.update_in(&mut vcx, |app, window, cx| app.document_body_px(window, cx));
        let docked = dock_px(&app, &mut vcx).expect("docked again");
        // Two thirds, or as near as the terminal's floor allows — with both
        // side panels open a 1440 window has 960 to share, and two thirds of
        // that would leave the terminal 320.
        let want = (body * 2. / 3.).min(body - TERMINAL_MIN_W);
        assert!((docked - want).abs() < 0.5, "{docked} of {body}");
        assert!(docked > body / 2., "wider than the half it started at");
        assert_eq!(
            vcx.update(|_, cx| cx.global::<Config>().document_ratio),
            DOCUMENT_RATIO_TWO_THIRDS
        );

        // The header menu writes the layout outright rather than toggling it.
        app.update_in(&mut vcx, |app, _, cx| {
            app.set_document_layout(DocumentLayout::Fill, cx)
        });
        vcx.run_until_parked();
        assert_eq!(tab_layout(&app, &mut vcx), DocumentLayout::Fill);
        assert_eq!(dock_px(&app, &mut vcx), None);
        assert_eq!(
            vcx.update(|_, cx| cx.global::<Config>().document_ratio),
            DOCUMENT_RATIO_TWO_THIRDS,
            "filling does not forget the width to come back to"
        );
    }
}

#[cfg(test)]
#[path = "document_motion_tests.rs"]
mod motion_tests;
