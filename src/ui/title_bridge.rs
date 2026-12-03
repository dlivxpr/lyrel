//! Side-panel row to document header title bridge (#583).
//!
//! When the document area transitions from **closed → open** via clicking a row
//! in any of the three side-panel lists (File tree, GitHub issues/PRs, or
//! Browser pages), a single pointer-transparent title capsule—locked at
//! [`HEADER_CELL_TEXT`] so glyphs never re-rasterize or jitter mid-flight—flies
//! from the clicked row's window bounds to the document header title bounds
//! over [`BRIDGE_MS`] (`220ms` base) on [`motion::settle`]. Simultaneously, the
//! document body fades in across the `45%–100%` progress window (never applying
//! alpha fades to native WebView child windows inside draw.io or Browser
//! detail).
//!
//! Clicking another side-panel item while the document area is **already open**
//! updates the document in place with zero cross-column title flight.
//!
//! Closing the document back to the closed state reverses the title capsule
//! from the document header back to its originating side-panel row when that
//! row remains visible inside the side-panel viewport; otherwise it degrades
//! cleanly to the standard document boundary close slide without flying to an
//! off-screen coordinate.
//!
//! All timing scales with [`motion::speed_scale`] and settles in `0` animation
//! frames under `Off` / reduced motion.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{MotionStatus, Transition};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex};
use gpui_kit::{
    AnyElement, App, Bounds, Context, FontWeight, Pixels, TestSupportExt as _, Window, canvas, div,
    point, prelude::*, px, rems, size,
};
use lyrel_core::core::config::RightPanelTab;
use lyrel_core::core::machine::TabId;
use lyrel_insights::github::{ItemState, RepoSlug};

use crate::ui::app::LyrelApp;
use crate::ui::document_column::{
    DocumentBoundarySlide, HEADER_CELL_H, HEADER_CELL_MAX_W, HEADER_CELL_RADIUS, HEADER_CELL_TEXT,
};
use crate::ui::motion::{BRIDGE_MS, bounds_approx_eq};
use crate::ui::panel_github::state_glyph;
use crate::ui::tab::{OverlayTop, Tab};
use crate::ui::window_chrome::{CONTENT_INSET, TITLE_BAR_HEIGHT};

/// Start of the document body opacity fade-in window (`45%–100%`).
pub(crate) const BODY_FADE_START: f32 = 0.45;

/// Metadata describing an open title bridge triggered from a side-panel row.
pub(crate) struct TitleBridgeSpec {
    pub(crate) surface: OverlayTop,
    pub(crate) source: BridgeSource,
    pub(crate) icon: BridgeIcon,
    pub(crate) label: String,
    pub(crate) from: Option<Bounds<Pixels>>,
    pub(crate) was_closed: bool,
}

struct TitleBridgeLaunch {
    tab_id: TabId,
    surface: OverlayTop,
    direction: BridgeDirection,
    from: Bounds<Pixels>,
    to: Bounds<Pixels>,
    icon: BridgeIcon,
    label: String,
    duration: Duration,
}

/// Which side-panel row originated the active document surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BridgeSource {
    File(PathBuf),
    Github { slug: RepoSlug, number: u64 },
    Browser { tab_id: String },
}

/// Visual icon carried inside the flying title capsule.
#[derive(Clone)]
pub(crate) enum BridgeIcon {
    File(IconName),
    Github { state: ItemState, is_pr: bool },
    Browser,
}

/// Direction of an in-flight title bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BridgeDirection {
    /// Closed → Open: side-panel row → document header title.
    Open,
    /// Open → Closed: document header title → originating side-panel row.
    Close,
}

#[derive(Clone)]
struct BridgeOrigin {
    tab_id: TabId,
    surface: OverlayTop,
    source: BridgeSource,
    icon: BridgeIcon,
    label: String,
}

#[derive(Clone)]
struct ActiveTitleBridge {
    tab_id: TabId,
    surface: OverlayTop,
    direction: BridgeDirection,
    from: Bounds<Pixels>,
    to: Bounds<Pixels>,
    icon: BridgeIcon,
    label: String,
    generation: u64,
    seeded: bool,
    progress: f32,
}

/// Window-scoped state for the side-panel row ↔ document header title bridge.
#[derive(Default)]
pub(crate) struct TitleBridgeState {
    active: Option<ActiveTitleBridge>,
    generation: u64,
    /// Originating side-panel row for the currently open document surface,
    /// used to reverse-bridge on close when the row is still in viewport.
    origin: Option<BridgeOrigin>,
    /// Latest settled document header title bounds per surface, captured via
    /// prepaint canvas and compensated for any active left-anchored seam slide.
    header_bounds: Rc<Cell<Option<(OverlayTop, Bounds<Pixels>)>>>,
    /// Current horizontal offset applied by `DocumentBoundarySlide` (`anchor_left`)
    /// so header title canvases record their resting/settled x coordinate.
    slide_offset_x: Rc<Cell<f32>>,
    /// GitHub side-panel row bounds (`(seq, is_pinned, bounds)`).
    github_render_seq: u64,
    github_rows: Rc<RefCell<HashMap<(RepoSlug, u64), (u64, bool, Bounds<Pixels>)>>>,
    github_list_viewport: Rc<Cell<Option<Bounds<Pixels>>>>,
    github_shell_viewport: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Browser side-panel row bounds (`(seq, bounds)`).
    browser_render_seq: u64,
    browser_rows: Rc<RefCell<HashMap<String, (u64, Bounds<Pixels>)>>>,
    browser_viewport: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl TitleBridgeState {
    fn clear_active(&mut self) {
        self.active = None;
    }

    pub(crate) fn clear_origin(&mut self) {
        self.origin = None;
    }

    /// Increment the GitHub panel render sequence before painting rows.
    pub(crate) fn begin_github_panel_render(&mut self) -> u64 {
        self.github_render_seq = self.github_render_seq.wrapping_add(1);
        self.github_render_seq
    }

    /// Increment the Browser panel render sequence before painting rows.
    pub(crate) fn begin_browser_panel_render(&mut self) -> u64 {
        self.browser_render_seq = self.browser_render_seq.wrapping_add(1);
        self.browser_render_seq
    }

    /// Zero-layout prepaint probe for the GitHub list scroll viewport.
    pub(crate) fn github_list_viewport_probe(&self) -> AnyElement {
        bounds_probe(self.github_list_viewport.clone())
    }

    /// Zero-layout prepaint probe for the GitHub panel shell viewport (covers
    /// pinned rows such as the current-branch PR above the scroller).
    pub(crate) fn github_shell_viewport_probe(&self) -> AnyElement {
        bounds_probe(self.github_shell_viewport.clone())
    }

    /// Zero-layout prepaint probe for a single GitHub side-panel row.
    pub(crate) fn github_row_probe(&self, slug: RepoSlug, number: u64, pinned: bool) -> AnyElement {
        let rows = self.github_rows.clone();
        let seq = self.github_render_seq;
        canvas(
            move |bounds, _window, _cx| {
                rows.borrow_mut()
                    .insert((slug, number), (seq, pinned, bounds));
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    /// Zero-layout prepaint probe for the Browser list scroll viewport.
    pub(crate) fn browser_viewport_probe(&self) -> AnyElement {
        bounds_probe(self.browser_viewport.clone())
    }

    /// Zero-layout prepaint probe for a single Browser side-panel row.
    pub(crate) fn browser_row_probe(&self, tab_id: String) -> AnyElement {
        let rows = self.browser_rows.clone();
        let seq = self.browser_render_seq;
        canvas(
            move |bounds, _window, _cx| {
                rows.borrow_mut().insert(tab_id, (seq, bounds));
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    /// Zero-layout prepaint probe for a document header title cell. Compensates
    /// for any in-flight left-anchored document boundary slide so the recorded
    /// bounds match the resting static header geometry with zero pixel jump.
    pub(crate) fn header_title_probe(&self, surface: OverlayTop) -> AnyElement {
        let cell = self.header_bounds.clone();
        let offset = self.slide_offset_x.clone();
        canvas(
            move |mut bounds, _window, _cx| {
                let shift = offset.get();
                if shift.abs() > 0.01 {
                    bounds.origin.x -= px(shift);
                }
                cell.set(Some((surface, bounds)));
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    /// Current visible window bounds for a GitHub side-panel row, or `None` if
    /// scrolled out of the list viewport, filtered out, or not rendered.
    pub(crate) fn visible_github_row_bounds(
        &self,
        slug: &RepoSlug,
        number: u64,
    ) -> Option<Bounds<Pixels>> {
        let rows = self.github_rows.borrow();
        let &(seq, pinned, bounds) = rows.get(&(slug.clone(), number))?;
        if seq != self.github_render_seq {
            return None;
        }
        let viewport = if pinned {
            self.github_shell_viewport.get()?
        } else {
            self.github_list_viewport.get()?
        };
        bounds_visible_in_viewport(bounds, viewport).then_some(bounds)
    }

    /// Current visible window bounds for a Browser side-panel row, or `None` if
    /// scrolled out of the list viewport or not rendered.
    pub(crate) fn visible_browser_row_bounds(&self, tab_id: &str) -> Option<Bounds<Pixels>> {
        let rows = self.browser_rows.borrow();
        let &(seq, bounds) = rows.get(tab_id)?;
        if seq != self.browser_render_seq {
            return None;
        }
        let viewport = self.browser_viewport.get()?;
        bounds_visible_in_viewport(bounds, viewport).then_some(bounds)
    }

    #[cfg(test)]
    pub(crate) fn active_direction(&self) -> Option<BridgeDirection> {
        self.active.as_ref().map(|b| b.direction)
    }

    #[cfg(test)]
    pub(crate) fn active_progress(&self) -> Option<f32> {
        self.active.as_ref().map(|b| b.progress)
    }

    #[cfg(test)]
    pub(crate) fn active_endpoints(&self) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
        self.active.as_ref().map(|b| (b.from, b.to))
    }

    #[cfg(test)]
    pub(crate) fn settled_header_bounds(&self, surface: OverlayTop) -> Option<Bounds<Pixels>> {
        self.header_bounds
            .get()
            .filter(|(s, _)| *s == surface)
            .map(|(_, b)| b)
    }
}

fn bounds_probe(cell: Rc<Cell<Option<Bounds<Pixels>>>>) -> AnyElement {
    canvas(
        move |bounds, _window, _cx| {
            cell.set(Some(bounds));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Returns `true` when `row` has positive area and overlaps `viewport` inside
/// the side panel. Rows scrolled completely above or below `viewport` return
/// `false`, preventing off-screen reverse flights.
pub(crate) fn bounds_visible_in_viewport(row: Bounds<Pixels>, viewport: Bounds<Pixels>) -> bool {
    if row.size.width <= px(0.)
        || row.size.height <= px(0.)
        || viewport.size.width <= px(0.)
        || viewport.size.height <= px(0.)
    {
        return false;
    }
    let row_top = row.origin.y.as_f32();
    let row_bottom = row_top + row.size.height.as_f32();
    let vp_top = viewport.origin.y.as_f32();
    let vp_bottom = vp_top + viewport.size.height.as_f32();
    let row_left = row.origin.x.as_f32();
    let row_right = row_left + row.size.width.as_f32();
    let vp_left = viewport.origin.x.as_f32();
    let vp_right = vp_left + viewport.size.width.as_f32();
    row_bottom > vp_top + 1.0
        && row_top < vp_bottom - 1.0
        && row_right > vp_left + 1.0
        && row_left < vp_right - 1.0
}

/// Document body fade-in curve across `45%–100%` of the open bridge progress.
pub(crate) fn body_fade_opacity(progress: f32) -> f32 {
    ((progress - BODY_FADE_START) / (1.0 - BODY_FADE_START)).clamp(0.0, 1.0)
}

fn lerp_bounds(from: Bounds<Pixels>, to: Bounds<Pixels>, t: f32) -> Bounds<Pixels> {
    let t = t.clamp(0.0, 1.0);
    let lerp = |a: Pixels, b: Pixels| px(a.as_f32() + (b.as_f32() - a.as_f32()) * t);
    Bounds::new(
        point(
            lerp(from.origin.x, to.origin.x),
            lerp(from.origin.y, to.origin.y),
        ),
        size(
            lerp(from.size.width, to.size.width).max(px(0.)),
            lerp(from.size.height, to.size.height).max(px(0.)),
        ),
    )
}

/// File-tree icon matching `FileTree::render_tree_row` for non-directory files.
pub(crate) fn file_bridge_icon(path: &Path) -> BridgeIcon {
    let _ = path;
    BridgeIcon::File(IconName::File)
}

impl LyrelApp {
    /// Records the current `DocumentBoundarySlide` horizontal shift so header
    /// title probes report resting/settled coordinates on every frame.
    pub(crate) fn title_bridge_note_slide_offset(
        &self,
        doc_slide: Option<DocumentBoundarySlide>,
        doc_seam_px: f32,
        window: &Window,
        cx: &App,
    ) {
        let offset = match doc_slide {
            Some(active) if active.anchor_left => {
                let settled = self.document_settled_width_px(window, cx);
                (settled - doc_seam_px).max(0.0)
            }
            _ => 0.0,
        };
        self.title_bridge.slide_offset_x.set(offset);
    }

    /// Estimated resting document header title bounds for frame 1 before the
    /// newly mounted header's prepaint canvas has reported its exact rectangle.
    fn estimated_document_header_bounds(
        &self,
        from: Bounds<Pixels>,
        window: &Window,
        cx: &App,
    ) -> Bounds<Pixels> {
        let sidebar_w = if self.sidebar_open(cx) {
            self.sidebar_px(window, cx)
        } else {
            0.0
        };
        let body_w = self.document_body_px(window, cx).max(0.0);
        let settled_doc_w = self.document_dock_px(window, cx).unwrap_or(body_w).max(0.0);
        let doc_left = sidebar_w + (body_w - settled_doc_w).max(0.0);
        let x = doc_left + CONTENT_INSET;
        let y = TITLE_BAR_HEIGHT + ((TITLE_BAR_HEIGHT - HEADER_CELL_H) * 0.5).max(0.0);
        let w = from.size.width.as_f32().clamp(48.0, HEADER_CELL_MAX_W);
        Bounds::new(point(px(x), px(y)), size(px(w), px(HEADER_CELL_H)))
    }

    /// Starts an **Open** title bridge if and only if `spec.was_closed` is `true`
    /// (document area transitioned closed → open) and `spec.from` bounds are known.
    /// When the document area was already open (`!spec.was_closed`), updates only
    /// the remembered origin so the header and body update cleanly in place
    /// with zero cross-column title flight.
    pub(crate) fn begin_side_panel_open_bridge(
        &mut self,
        spec: TitleBridgeSpec,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_id) = self.tabs.get(self.tabs.active_index()).map(Tab::id) else {
            return;
        };
        let TitleBridgeSpec {
            surface,
            source,
            icon,
            label,
            from,
            was_closed,
        } = spec;
        self.title_bridge.origin = Some(BridgeOrigin {
            tab_id,
            surface,
            source,
            icon: icon.clone(),
            label: label.clone(),
        });
        if !was_closed {
            // Document area is already open: update in place with zero flight.
            self.title_bridge.clear_active();
            return;
        }
        let duration = crate::ui::motion::duration_ms(BRIDGE_MS, cx);
        if crate::ui::motion::is_reduced(cx) || duration.is_zero() {
            self.title_bridge.clear_active();
            return;
        }
        let Some(from) = from else {
            self.title_bridge.clear_active();
            return;
        };
        // Clear any stale header bounds from a previous open before measuring
        // the newly mounted document header on frame 1.
        self.title_bridge.header_bounds.set(None);
        let to = self.estimated_document_header_bounds(from, window, cx);
        self.launch_title_bridge(
            TitleBridgeLaunch {
                tab_id,
                surface,
                direction: BridgeDirection::Open,
                from,
                to,
                icon,
                label,
                duration,
            },
            cx,
        );
    }

    /// Starts a **Close** reverse title bridge when closing `surface` returns
    /// the document area to closed (`self.document_front().is_none()`) AND the
    /// originating side-panel row is still visible inside the side-panel
    /// viewport. Otherwise degrades cleanly to the standard boundary close
    /// slide with zero title flight.
    pub(crate) fn maybe_begin_close_title_bridge(
        &mut self,
        closed_surface: OverlayTop,
        cx: &mut Context<Self>,
    ) {
        if self.document_front().is_some() {
            // Another stacked document remains visible underneath.
            return;
        }
        let origin = self.title_bridge.origin.take();
        let duration = crate::ui::motion::duration_ms(BRIDGE_MS, cx);
        if crate::ui::motion::is_reduced(cx) || duration.is_zero() {
            self.title_bridge.clear_active();
            return;
        }
        let Some(origin) = origin else {
            self.title_bridge.clear_active();
            return;
        };
        let Some(tab_id) = self.tabs.get(self.tabs.active_index()).map(Tab::id) else {
            self.title_bridge.clear_active();
            return;
        };
        if origin.tab_id != tab_id || origin.surface != closed_surface {
            self.title_bridge.clear_active();
            return;
        }
        let Some(to) = self.visible_bridge_source_bounds(&origin.source, cx) else {
            // Row scrolled out of viewport, filtered out, or panel collapsed:
            // fall back cleanly to the standard document boundary close slide.
            self.title_bridge.clear_active();
            return;
        };
        let Some((hdr_surface, from)) = self.title_bridge.header_bounds.get() else {
            self.title_bridge.clear_active();
            return;
        };
        if hdr_surface != closed_surface || bounds_approx_eq(from, to) {
            self.title_bridge.clear_active();
            return;
        }
        self.launch_title_bridge(
            TitleBridgeLaunch {
                tab_id,
                surface: closed_surface,
                direction: BridgeDirection::Close,
                from,
                to,
                icon: origin.icon,
                label: origin.label,
                duration,
            },
            cx,
        );
    }

    fn visible_bridge_source_bounds(
        &self,
        source: &BridgeSource,
        cx: &App,
    ) -> Option<Bounds<Pixels>> {
        if !self.right_panel_open(cx) {
            return None;
        }
        let active_tool = self.tool_layout().active;
        match source {
            BridgeSource::File(path) => {
                if active_tool != RightPanelTab::Files {
                    return None;
                }
                self.file_tree.read(cx).visible_row_bounds(path)
            }
            BridgeSource::Github { slug, number } => {
                if active_tool != RightPanelTab::GitHub {
                    return None;
                }
                self.title_bridge.visible_github_row_bounds(slug, *number)
            }
            BridgeSource::Browser { tab_id } => {
                if active_tool != RightPanelTab::Browser {
                    return None;
                }
                self.title_bridge.visible_browser_row_bounds(tab_id)
            }
        }
    }

    fn launch_title_bridge(&mut self, launch: TitleBridgeLaunch, cx: &mut Context<Self>) {
        self.title_bridge.generation = self.title_bridge.generation.wrapping_add(1);
        let generation = self.title_bridge.generation;
        let duration = launch.duration;
        self.title_bridge.active = Some(ActiveTitleBridge {
            tab_id: launch.tab_id,
            surface: launch.surface,
            direction: launch.direction,
            from: launch.from,
            to: launch.to,
            icon: launch.icon,
            label: launch.label,
            generation,
            seeded: false,
            progress: 0.0,
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |app, cx| {
                if app
                    .title_bridge
                    .active
                    .as_ref()
                    .is_some_and(|bridge| bridge.generation == generation)
                {
                    app.title_bridge.clear_active();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Samples the active title bridge transition once per frame before
    /// document surfaces render, keeping the flying capsule and the `45%–100%`
    /// body opacity fade synchronized with zero 1-frame lag.
    pub(crate) fn advance_title_bridge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::ui::motion::is_reduced(cx) {
            self.title_bridge.clear_active();
            return;
        }
        let active_tab_id = self.tabs.get(self.tabs.active_index()).map(Tab::id);
        let Some(bridge) = self.title_bridge.active.as_mut() else {
            return;
        };
        if Some(bridge.tab_id) != active_tab_id {
            self.title_bridge.clear_active();
            return;
        }
        // Refine Open target bounds once the mounted document header has
        // reported its exact resting geometry.
        if bridge.direction == BridgeDirection::Open
            && let Some((hdr_surface, measured)) = self.title_bridge.header_bounds.get()
            && hdr_surface == bridge.surface
            && measured.size.width > px(0.)
            && measured.size.height > px(0.)
        {
            bridge.to = measured;
        }
        let id = (bridge.generation as usize, "title-bridge-progress");
        if !bridge.seeded {
            bridge.seeded = true;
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
            crate::ui::motion::transition(BRIDGE_MS, cx),
            window,
            cx,
        );
        if motion_val.status == MotionStatus::Finished {
            self.title_bridge.clear_active();
        } else {
            bridge.progress = motion_val.value.clamp(0.0, 1.0);
        }
    }

    /// Document body opacity for `surface` during an in-flight `Open` title
    /// bridge (`0.0` before `45%`, fading smoothly to `1.0` across `45%–100%`).
    /// Always `1.0` when settled, when switching in-place, or under `Off`.
    pub(crate) fn title_bridge_body_opacity(&self, surface: OverlayTop, cx: &App) -> f32 {
        if crate::ui::motion::is_reduced(cx) {
            return 1.0;
        }
        match self.title_bridge.active.as_ref() {
            Some(bridge)
                if bridge.direction == BridgeDirection::Open && bridge.surface == surface =>
            {
                body_fade_opacity(bridge.progress)
            }
            _ => 1.0,
        }
    }

    /// Returns `true` while an `Open` title bridge is flying into `surface`'s
    /// header so the real header title can stay hidden until handoff (avoiding
    /// a duplicate title while keeping its layout & prepaint probe intact).
    pub(crate) fn title_bridge_hides_header(&self, surface: OverlayTop, cx: &App) -> bool {
        if crate::ui::motion::is_reduced(cx) {
            return false;
        }
        self.title_bridge.active.as_ref().is_some_and(|bridge| {
            bridge.direction == BridgeDirection::Open && bridge.surface == surface
        })
    }

    /// Renders the pointer-transparent flying title capsule in window
    /// coordinates when a bridge is active.
    pub(crate) fn render_title_bridge_layer(
        &self,
        _window: &mut Window,
        cx: &App,
    ) -> Option<AnyElement> {
        if crate::ui::motion::is_reduced(cx) {
            return None;
        }
        let bridge = self.title_bridge.active.as_ref()?;
        let shown = lerp_bounds(bridge.from, bridge.to, bridge.progress);
        let theme = cx.theme();
        let icon_el: AnyElement = match &bridge.icon {
            BridgeIcon::File(name) => Icon::new(name.clone())
                .xsmall()
                .text_color(theme.muted_foreground)
                .into_any_element(),
            BridgeIcon::Github { state, is_pr } => state_glyph(*state, *is_pr, cx),
            BridgeIcon::Browser => Icon::new(IconName::Globe)
                .xsmall()
                .text_color(theme.muted_foreground)
                .into_any_element(),
        };
        let pill_h = shown.size.height.max(px(HEADER_CELL_H));
        let pill_w = shown.size.width.max(px(48.));
        Some(
            h_flex()
                .id("title-bridge-pill")
                .test_support()
                .when(cfg!(test), |el| {
                    el.debug_selector(|| "title-bridge-pill".into())
                })
                .absolute()
                .left(shown.origin.x)
                .top(shown.origin.y)
                .w(pill_w)
                .h(pill_h)
                .px(px(8.))
                .gap(px(6.))
                .items_center()
                .overflow_hidden()
                .rounded(px(HEADER_CELL_RADIUS))
                .bg(theme.sidebar_accent)
                .border_1()
                .border_color(theme.border.opacity(0.6))
                .text_size(rems(HEADER_CELL_TEXT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(div().flex_none().flex().items_center().child(icon_el))
                .child(
                    div()
                        .id("title-bridge-label")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(rems(HEADER_CELL_TEXT))
                        .child(bridge.label.clone()),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
#[path = "title_bridge_tests.rs"]
mod tests;
