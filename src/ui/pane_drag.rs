//! Dragging one split pane somewhere else in the same tab.
//!
//! The drag itself is gpui's — a pane's handle starts one and the pointer
//! carries it. What lives here is the part gpui cannot answer: where in the
//! layout the pointer is asking the pane to go, and whether that is a place
//! the tree can actually put it.
//!
//! Every landing is read against the pane under the pointer, from the middle
//! outwards:
//!
//! * **a pane's middle** — trade places with it, sizes included.
//! * **a pane's side** — the ring around that middle. Facing a neighbour in the
//!   same row or column, it means "go in beside them", and the newcomer takes
//!   an equal share of that row; facing across it, there is no row to join and
//!   it means "split this pane and take that side of it".
//! * **the far part of a side that is also the tab's own edge** — meaning
//!   "beside everything else", which is how a pane in the middle of a grid
//!   becomes a full-height column. Nothing else can express that: a drop read
//!   against a single pane can only ever split *that* pane. The band is sized
//!   to an even share of the columns (or rows) that side already has, so a
//!   third column is a third of the tab and not half of it.
//!
//! The last one is a share of the pane it is measured in, not a fixed strip
//! along the window. A strip wide enough to aim at on a 1400px tab is most of
//! a narrow pane, and one narrow enough to leave a narrow pane alone can only
//! be hit by accident on a wide one.
//!
//! The zone a pointer resolves to is only offered once the tree agrees it
//! changes something, so the highlight the user sees is never a promise the
//! drop will not keep.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

use gpui_kit::component::{
    ActiveTheme as _,
    button::{Button, ButtonVariants as _},
    menu::DropdownMenu as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext, Bounds, Context, EntityId, InteractiveElement, IntoElement, ParentElement,
    Pixels, Point, Render, Styled, Window, div, point, px, rems, size,
};

use crate::ui::pane::{Dir, Pane};
use lyrel_ui_base::i18n::{L10nKey, t};

/// How much of a pane, in from a side that is also the tab's own edge, still
/// means "beside everything else" rather than "split this pane".
///
/// A share of the pane and not of the window: a fixed strip is either a hair's
/// breadth on a wide tab or the whole of a narrow pane. The floor keeps it
/// aimable when a pane is small, the ceiling keeps a huge pane's outer third
/// from being nothing but band.
const BAND_SHARE: f32 = 0.15;
const BAND_MIN: f32 = 32.;
const BAND_MAX: f32 = 120.;

/// The share of a pane, centred, that means "swap" rather than "split".
const SWAP_CORE: f32 = 0.34;

/// How long the drop preview takes to slide from one target's rectangle to
/// the next. The reference this interaction is pinned to (Diri's `GLIDE`, see
/// `docs/research/diri-right-panel-motion.md`) uses 110 ms: long enough to
/// read as the target moving, short enough that nobody waits on it. The
/// terminal underneath never moves — the glide is paint, not layout.
pub(crate) const GLIDE_MS: u64 = 110;

/// Where a dragged pane would land.
///
/// The target pane is named by `T`, which is a position in the tab's leaf
/// order as the geometry reads it off and the pane itself thereafter. The
/// change of name matters: the zone is read on one frame and carried out on
/// the next, and a pane that closed in between shifts every index after it.
/// Pinned to the pane, a drop whose target has gone is refused rather than
/// quietly redirected onto its neighbour.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DropZone<T = usize> {
    /// Against an outer edge of the tab, beside every other pane.
    Edge(Dir),
    /// On one side of a pane, splitting it.
    Side(T, Dir),
    /// Trading places with a pane.
    Swap(T),
}

impl<T> DropZone<T> {
    /// Renames the zone's target, dropping the zone when `f` cannot find it.
    pub(crate) fn map<U>(self, f: impl FnOnce(T) -> Option<U>) -> Option<DropZone<U>> {
        Some(match self {
            DropZone::Edge(dir) => DropZone::Edge(dir),
            DropZone::Side(target, dir) => DropZone::Side(f(target)?, dir),
            DropZone::Swap(target) => DropZone::Swap(f(target)?),
        })
    }
}

/// gpui's payload for the drag. It renders nothing: the feedback that matters
/// is the landing lit up over the layout, and a shrunken copy of a terminal
/// under the cursor would say less than the empty space it covered.
pub(crate) struct DragPane;

impl Render for DragPane {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Kit owns click/keyboard activation and menu dismissal; GPUI's drag
/// threshold owns movement. A completed drag never becomes a button click.
pub(crate) fn handle(
    slot: &crate::ui::pane::PaneSlot,
    chrome: &crate::ui::pane::PaneChrome,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyElement {
    use lyrel_core::core::config::{PaneDensity, PaneHeaderVisibility};

    let pane = slot.entity_id();
    let state = chrome.drag.clone();
    let app = chrome.app.clone();
    let focus = slot.focus_handle(cx);
    let menu_open =
        window.use_keyed_state(("pane-menu-open", pane.as_u64() as usize), cx, |_, _| false);
    let open = *menu_open.read(cx);
    let revealed = chrome.revealed_header == Some(pane);
    let should_focus = chrome.focus_revealed_header == Some(pane);

    // In Hidden mode, omit the header completely unless temporarily revealed
    // via `RevealPaneHeader` or while its menu is open. Because the handle is
    // an absolute overlay, omitting/revealing it causes zero layout jitter.
    if chrome.header_visibility == PaneHeaderVisibility::Hidden && !revealed && !open {
        return div().into_any_element();
    }

    let handle_focus = window.use_keyed_state(
        ("pane-handle-focus", pane.as_u64() as usize),
        cx,
        |_, cx| cx.focus_handle(),
    );
    let handle_focus_handle = handle_focus.read(cx).clone();
    if should_focus {
        window.focus(&handle_focus_handle, cx);
        if let Some(app_entity) = app.upgrade() {
            window.defer(cx, move |_, cx| {
                app_entity.update(cx, |app, _| {
                    if app.pending_focus_pane_header == Some(pane) {
                        app.pending_focus_pane_header = None;
                    }
                });
            });
        }
    }

    let program_bg = chrome
        .fill_padding_with_program_colors
        .then(|| {
            slot.terminal()
                .and_then(|t| t.read(cx).program_padding_background(cx))
        })
        .flatten();
    let (bg, border, ink) = if let Some(program_bg) = program_bg {
        let rgb = lyrel_terminal::palette::hsla_to_rgb(program_bg);
        let packed = (u32::from(rgb.r) << 16) | (u32::from(rgb.g) << 8) | u32::from(rgb.b);
        let dark = lyrel_ui_base::presets::is_dark(packed);
        let ink = if dark {
            gpui_kit::hsla(0., 0., 0.85, 0.85)
        } else {
            gpui_kit::hsla(0., 0., 0.2, 0.85)
        };
        let border = if dark {
            gpui_kit::hsla(0., 0., 1., 0.16)
        } else {
            gpui_kit::hsla(0., 0., 0., 0.14)
        };
        (program_bg, border, ink)
    } else {
        (
            cx.theme().popover,
            cx.theme().border,
            cx.theme().muted_foreground,
        )
    };

    let (strip_h, strip_pt, btn_w, btn_h) = match chrome.density {
        PaneDensity::Comfortable => (rems(2.25), rems(0.5), rems(2.5), rems(1.5)),
        PaneDensity::Compact => (rems(1.75), rems(0.25), rems(2.25), rems(1.25)),
    };
    let always_visible =
        open || revealed || chrome.header_visibility == PaneHeaderVisibility::Always;
    let dismiss_app = app.clone();
    let dismiss_focus = focus.clone();
    let close_app = app.clone();

    div()
        .absolute()
        .top_0()
        .h(strip_h)
        .pt(strip_pt)
        .group("pane-handle-reveal")
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .when(revealed && !open, |strip| {
            strip.on_key_down(move |ev: &gpui_kit::KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    cx.stop_propagation();
                    if let Some(app_entity) = dismiss_app.upgrade() {
                        app_entity.update(cx, |app, cx| {
                            app.clear_revealed_pane_header(Some(pane), cx);
                        });
                    }
                    window.focus(&dismiss_focus, cx);
                }
            })
        })
        .child(
            Button::new(("pane-drag-handle", pane.as_u64() as usize))
                .ghost()
                .rounded_lg()
                .w(btn_w)
                .h(btn_h)
                .p_0()
                .border_1()
                .border_color(border)
                .bg(bg)
                .track_focus(&handle_focus_handle)
                .when(!always_visible, |button| {
                    button
                        .opacity(0.)
                        .group_hover("pane-handle-reveal", |style| style.opacity(1.))
                        .focus(|style| style.opacity(1.))
                })
                .accessibility_label(t(L10nKey::PaneMenuTitle))
                .tooltip(t(L10nKey::PaneDragHandleTooltip))
                .map(|button| {
                    let mut button = crate::ui::reorder::cursor_grab(button);
                    button
                        .interactivity()
                        .on_drag(DragPane, move |_, _, _, cx| {
                            cx.stop_propagation();
                            begin(&state, pane);
                            cx.new(|_| DragPane)
                        });
                    button
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(rems(3. / 16.))
                        .children((0..2).map(move |_| {
                            div().flex().gap(rems(3. / 16.)).children(
                                (0..3).map(move |_| {
                                    div().size(rems(3. / 16.)).rounded_full().bg(ink)
                                }),
                            )
                        })),
                )
                .dropdown_menu(move |menu, _, cx| {
                    let menu = menu.action_context(focus.clone());
                    match app.upgrade() {
                        Some(app) => app.read(cx).pane_menu(pane, menu, &app, cx),
                        None => menu,
                    }
                })
                .on_open_change(move |open, _, cx| {
                    menu_open.update(cx, |state, cx| {
                        *state = *open;
                        cx.notify();
                    });
                    if !*open && let Some(app_entity) = close_app.upgrade() {
                        app_entity.update(cx, |app, cx| {
                            app.clear_revealed_pane_header(Some(pane), cx);
                        });
                    }
                }),
        )
        .into_any_element()
}

/// A pane drag in flight, and the landing the last painted frame offered.
pub(crate) struct PaneDrag {
    from: EntityId,
    landing: Cell<Option<DropZone<EntityId>>>,
    /// A fresh value per drag, so the preview's transition never starts from
    /// the rectangle a previous drag left behind.
    glide: usize,
}

/// Hands each drag its own preview identity. Zero would be a fine first
/// value; starting at one keeps the keyed transition IDs clear of defaults.
static GLIDE_SEQ: AtomicUsize = AtomicUsize::new(1);

pub(crate) type PaneDragState = Rc<RefCell<Option<PaneDrag>>>;

/// Picks a pane up. Replaces any drag already in flight — a second one cannot
/// start while the first is held, so an old one still here was dropped on
/// nothing and never cleared.
pub(crate) fn begin(state: &PaneDragState, from: EntityId) {
    *state.borrow_mut() = Some(PaneDrag {
        from,
        landing: Cell::new(None),
        glide: GLIDE_SEQ.fetch_add(1, AtomicOrdering::Relaxed),
    });
}

/// Which pane is being dragged, if one is.
pub(crate) fn lifted(state: &PaneDragState) -> Option<EntityId> {
    state.borrow().as_ref().map(|d| d.from)
}

/// The identity of this drag, for keying the landing preview's transition.
pub(crate) fn glide(state: &PaneDragState) -> Option<usize> {
    state.borrow().as_ref().map(|d| d.glide)
}

/// The preview's glide between targets: the reference's 110 ms on the curve
/// every transition in the app runs. The policy's default reduced-motion
/// behavior is `Finish`, so with motion reduced the preview is drawn at its
/// target on the very frame it changes — no glide, no waiting.
pub(crate) fn glide_transition() -> gpui_kit::base::Transition {
    gpui_kit::base::Transition::new(std::time::Duration::from_millis(GLIDE_MS))
        .ease(gpui_kit::ease_out_quint())
}

/// Forgets last frame's landing, so a frame that offers none drops on nothing.
pub(crate) fn clear_landing(state: &PaneDragState) {
    if let Some(drag) = state.borrow().as_ref() {
        drag.landing.set(None);
    }
}

pub(crate) fn set_landing(state: &PaneDragState, zone: DropZone<EntityId>) {
    if let Some(drag) = state.borrow().as_ref() {
        drag.landing.set(Some(zone));
    }
}

/// Ends the drag, answering the landing it was over when it ended.
pub(crate) fn take_landing(state: &PaneDragState) -> Option<(EntityId, DropZone<EntityId>)> {
    let drag = state.borrow_mut().take()?;
    Some((drag.from, drag.landing.get()?))
}

/// Rearranges `pane` the way `zone` says, answering whether anything moved.
pub(crate) fn apply<L: Clone + PartialEq>(pane: &mut Pane<L>, from: &L, zone: DropZone<L>) -> bool {
    match zone {
        DropZone::Edge(dir) => pane.move_leaf_to_edge(from, dir),
        DropZone::Side(dst, dir) => pane.move_leaf_beside(from, &dst, dir),
        DropZone::Swap(dst) => pane.swap_leaves(from, &dst),
    }
}

/// Grafts a whole tab's worth of panes in the way `zone` says, handing them
/// back when the zone has nowhere to put them.
pub(crate) fn graft<L: Clone + PartialEq>(
    pane: &mut Pane<L>,
    sub: Pane<L>,
    zone: DropZone<L>,
) -> Result<(), Pane<L>> {
    match zone {
        DropZone::Edge(dir) => pane.graft_at_edge(sub, dir),
        DropZone::Side(dst, dir) => pane.graft_beside(sub, &dst, dir),
        // A tab arriving has no place of its own to trade for one here.
        DropZone::Swap(_) => Err(sub),
    }
}

/// Where a dragged tab would end up, as the patch of screen its panes would
/// fill between them.
///
/// Measured the same way as a pane's landing — by carrying the drop out on a
/// copy — so the highlight is wrong exactly when the drop is.
pub(crate) fn graft_landing<L: Clone + PartialEq>(
    pane: &Pane<L>,
    sub: &Pane<L>,
    zone: DropZone<L>,
    area: Bounds<Pixels>,
) -> Option<Bounds<Pixels>> {
    let arrivals = sub.leaves();
    let mut trial = pane.deep_clone();
    graft(&mut trial, sub.deep_clone(), zone).ok()?;
    let bounds = leaf_bounds(&trial, area);
    trial
        .leaves()
        .iter()
        .zip(bounds)
        .filter(|(leaf, _)| arrivals.contains(leaf))
        .map(|(_, b)| b)
        .reduce(union)
}

/// The smallest rectangle holding both — the patch a grafted tab's panes cover
/// between them, which is the one rectangle they always tile.
fn union(a: Bounds<Pixels>, b: Bounds<Pixels>) -> Bounds<Pixels> {
    let x = a.origin.x.min(b.origin.x);
    let y = a.origin.y.min(b.origin.y);
    let right = (a.origin.x + a.size.width).max(b.origin.x + b.size.width);
    let bottom = (a.origin.y + a.size.height).max(b.origin.y + b.size.height);
    Bounds {
        origin: point(x, y),
        size: size(right - x, bottom - y),
    }
}

/// Where the pointer is asking a dragged *tab* to go.
///
/// The same reading as a pane's, minus the middle: a tab has nothing here to
/// trade places with, so a pane's core means "split it the way it is longest"
/// instead. Without that, the middle of a single-pane tab — most of the window
/// it is showing — would be a dead spot.
pub(crate) fn tab_zone_at(
    area: Bounds<Pixels>,
    leaves: &[Bounds<Pixels>],
    pointer: Point<Pixels>,
) -> Option<DropZone> {
    match zone_at(area, leaves, pointer)? {
        DropZone::Swap(index) => {
            let leaf = leaves.get(index)?;
            let dir = if leaf.size.width >= leaf.size.height {
                Dir::Right
            } else {
                Dir::Down
            };
            Some(DropZone::Side(index, dir))
        }
        zone => Some(zone),
    }
}

/// How thick the caret between two tabs is, and how far past the outermost
/// tab it sits when the gap it marks is at one end of the row.
const CARET: f32 = 3.;
const CARET_REACH: f32 = 5.;

/// Which gap in a row of tabs the pointer is in — how many of them it is past
/// — and the caret that marks it.
///
/// `row` is the tabs in the order they were drawn, along `axis`. The answer
/// counts gaps, so a row of three has four of them: `0` before the first tab
/// and `3` after the last.
pub(crate) fn insertion(
    row: &[Bounds<Pixels>],
    axis: gpui_kit::Axis,
    pointer: Point<Pixels>,
) -> Option<(usize, Bounds<Pixels>)> {
    let across = axis == gpui_kit::Axis::Vertical;
    let lead = |b: &Bounds<Pixels>| if across { b.origin.y } else { b.origin.x };
    let trail = |b: &Bounds<Pixels>| {
        if across {
            b.origin.y + b.size.height
        } else {
            b.origin.x + b.size.width
        }
    };
    let along = if across { pointer.y } else { pointer.x };
    // Past a tab's middle is past the tab: the gap the pointer is in is the one
    // it is nearest, and the halfway line is where "nearest" changes hands.
    let gap = row
        .iter()
        .take_while(|b| (lead(b) + trail(b)) / 2. < along)
        .count();
    let before = gap.checked_sub(1).and_then(|k| row.get(k));
    let after = row.get(gap);
    let cut = match (before, after) {
        (Some(a), Some(b)) => (trail(a) + lead(b)) / 2.,
        (Some(a), None) => trail(a) + px(CARET_REACH),
        (None, Some(b)) => lead(b) - px(CARET_REACH),
        (None, None) => return None,
    };
    // Drawn as tall as the tab it is beside, so the caret reads as belonging to
    // the row rather than to the window.
    let neighbour = after.or(before)?;
    let caret = match axis {
        gpui_kit::Axis::Horizontal => Bounds {
            origin: point(cut - px(CARET / 2.), neighbour.origin.y),
            size: size(px(CARET), neighbour.size.height),
        },
        gpui_kit::Axis::Vertical => Bounds {
            origin: point(neighbour.origin.x, cut - px(CARET / 2.)),
            size: size(neighbour.size.width, px(CARET)),
        },
    };
    Some((gap, caret))
}

/// Where the dragged pane would end up, as the patch of screen it would fill.
///
/// Worked out by carrying the drop out on a copy and measuring where the pane
/// landed, rather than by drawing what the rule is meant to do. The two can
/// only disagree if one of them is wrong, and this way the highlight is wrong
/// exactly when the drop is. `None` when the drop would change nothing, which
/// is also how the caller knows not to offer it.
pub(crate) fn landing<L: Clone + PartialEq>(
    pane: &Pane<L>,
    from: &L,
    zone: DropZone<L>,
    area: Bounds<Pixels>,
) -> Option<Bounds<Pixels>> {
    let mut trial = pane.deep_clone();
    if !apply(&mut trial, from, zone) {
        return None;
    }
    let index = trial.leaves().iter().position(|l| l == from)?;
    leaf_bounds(&trial, area).into_iter().nth(index)
}

/// Where the pointer is asking the pane to go, in a tab whose panes tile
/// `area` as `leaves`, in that same leaf order.
pub(crate) fn zone_at(
    area: Bounds<Pixels>,
    leaves: &[Bounds<Pixels>],
    pointer: Point<Pixels>,
) -> Option<DropZone> {
    let a = Quad::of(area);
    if a.w <= 0. || a.h <= 0. {
        return None;
    }
    let p = (pointer.x.as_f32(), pointer.y.as_f32());
    if p.0 < a.x || p.0 > a.x + a.w || p.1 < a.y || p.1 > a.y + a.h {
        return None;
    }

    // Panes tile the area, so a pointer on a shared border belongs to whichever
    // pane claims it first; nudging it inside the area keeps the far edges from
    // belonging to nobody.
    let inside = (
        p.0.min(a.x + a.w - 0.5).max(a.x),
        p.1.min(a.y + a.h - 0.5).max(a.y),
    );
    let (index, leaf) = leaves
        .iter()
        .map(|b| Quad::of(*b))
        .enumerate()
        .find(|(_, q)| q.holds(inside))?;
    if leaf.w <= 0. || leaf.h <= 0. {
        return None;
    }

    let nx = (inside.0 - leaf.x) / leaf.w;
    let ny = (inside.1 - leaf.y) / leaf.h;
    let core = (1. - SWAP_CORE) / 2.;
    if nx > core && nx < 1. - core && ny > core && ny < 1. - core {
        return Some(DropZone::Swap(index));
    }
    let sides = [
        (Dir::Left, nx),
        (Dir::Right, 1. - nx),
        (Dir::Up, ny),
        (Dir::Down, 1. - ny),
    ];
    let (dir, _) = sides
        .iter()
        .min_by(|(_, l), (_, r)| l.total_cmp(r))
        .expect("four sides");
    let dir = *dir;

    // Past the pane and out at the tab's own edge, the drop is about the tab:
    // the outer part of that side reads as "beside everything else". Measured
    // against the pane rather than the window, so it is a real target on a
    // small pane and does not swallow a large one.
    let (reach, gap) = match dir {
        Dir::Left => (leaf.w, inside.0 - leaf.x),
        Dir::Right => (leaf.w, leaf.x + leaf.w - inside.0),
        Dir::Up => (leaf.h, inside.1 - leaf.y),
        Dir::Down => (leaf.h, leaf.y + leaf.h - inside.1),
    };
    if leaf.is_flush(&a, dir) && gap <= (reach * BAND_SHARE).clamp(BAND_MIN, BAND_MAX) {
        return Some(DropZone::Edge(dir));
    }
    Some(DropZone::Side(index, dir))
}

/// Pane rectangles in window pixels, from the unit-square rectangles the tree
/// tiles itself with.
pub(crate) fn leaf_bounds<L: Clone>(pane: &Pane<L>, area: Bounds<Pixels>) -> Vec<Bounds<Pixels>> {
    pane.leaf_rects()
        .into_iter()
        .map(|(_, r)| Bounds {
            origin: point(
                area.origin.x + area.size.width * r.x,
                area.origin.y + area.size.height * r.y,
            ),
            size: size(area.size.width * r.w, area.size.height * r.h),
        })
        .collect()
}

#[derive(Clone, Copy)]
struct Quad {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Quad {
    fn of(b: Bounds<Pixels>) -> Quad {
        Quad {
            x: b.origin.x.as_f32(),
            y: b.origin.y.as_f32(),
            w: b.size.width.as_f32(),
            h: b.size.height.as_f32(),
        }
    }

    fn holds(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.x + self.w && p.1 >= self.y && p.1 < self.y + self.h
    }

    /// Whether this rectangle's `dir` side lies on the same side of `outer` —
    /// that is, whether there is any pane beyond it in that direction.
    fn is_flush(&self, outer: &Quad, dir: Dir) -> bool {
        const SLACK: f32 = 1.;
        match dir {
            Dir::Left => self.x <= outer.x + SLACK,
            Dir::Right => self.x + self.w >= outer.x + outer.w - SLACK,
            Dir::Up => self.y <= outer.y + SLACK,
            Dir::Down => self.y + self.h >= outer.y + outer.h - SLACK,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(w), px(h)),
        }
    }

    fn area() -> Bounds<Pixels> {
        rect(0., 0., 1000., 600.)
    }

    /// 0 1
    /// 2 3
    fn grid() -> Vec<Bounds<Pixels>> {
        vec![
            rect(0., 0., 500., 300.),
            rect(500., 0., 500., 300.),
            rect(0., 300., 500., 300.),
            rect(500., 300., 500., 300.),
        ]
    }

    fn at(x: f32, y: f32) -> Option<DropZone> {
        zone_at(area(), &grid(), point(px(x), px(y)))
    }

    #[test]
    fn the_middle_of_a_pane_asks_to_trade_places() {
        assert_eq!(at(250., 150.), Some(DropZone::Swap(0)));
        assert_eq!(at(750., 450.), Some(DropZone::Swap(3)));
    }

    #[test]
    fn the_ring_around_a_pane_names_the_side_to_split_off() {
        // Sides that face another pane are the pane's own all the way out.
        assert_eq!(at(502., 150.), Some(DropZone::Side(1, Dir::Left)));
        assert_eq!(at(750., 302.), Some(DropZone::Side(3, Dir::Up)));
        // Sides that face the window keep the inner part of the ring.
        assert_eq!(at(900., 150.), Some(DropZone::Side(1, Dir::Right)));
        assert_eq!(at(750., 540.), Some(DropZone::Side(3, Dir::Down)));
    }

    #[test]
    fn the_far_part_of_a_side_facing_the_window_asks_for_a_band() {
        // 75px of a 500px-wide pane, 45px of a 300px-tall one.
        assert_eq!(at(4., 150.), Some(DropZone::Edge(Dir::Left)));
        assert_eq!(at(70., 150.), Some(DropZone::Edge(Dir::Left)));
        assert_eq!(at(996., 450.), Some(DropZone::Edge(Dir::Right)));
        assert_eq!(at(250., 3.), Some(DropZone::Edge(Dir::Up)));
        assert_eq!(at(250., 598.), Some(DropZone::Edge(Dir::Down)));
        assert_eq!(
            at(100., 150.),
            Some(DropZone::Side(0, Dir::Left)),
            "past the band the drop is about the pane again"
        );
        assert_eq!(
            at(750., 310.),
            Some(DropZone::Side(3, Dir::Up)),
            "the top of the bottom-right pane faces pane 1, not the window"
        );
    }

    #[test]
    fn a_band_is_a_share_of_its_pane_with_a_floor_under_it() {
        let single = |w: f32, h: f32| {
            let b = rect(0., 0., w, h);
            move |x: f32, y: f32| zone_at(b, &[b], point(px(x), px(y)))
        };

        // 15% of 400px is 60px of band, and the ring runs to 132px.
        let wide = single(400., 400.);
        assert_eq!(wide(40., 200.), Some(DropZone::Edge(Dir::Left)));
        assert_eq!(wide(100., 200.), Some(DropZone::Side(0, Dir::Left)));

        // 15% of 120px would be 18px, which is not a target anyone can hit.
        let narrow = single(120., 400.);
        assert_eq!(narrow(25., 200.), Some(DropZone::Edge(Dir::Left)));

        // 15% of 2000px would be 300px, most of the way to the middle.
        let huge = single(2000., 400.);
        assert_eq!(huge(110., 200.), Some(DropZone::Edge(Dir::Left)));
        assert_eq!(huge(200., 200.), Some(DropZone::Side(0, Dir::Left)));
    }

    #[test]
    fn a_pointer_off_the_tab_asks_for_nothing() {
        assert_eq!(at(-1., 150.), None);
        assert_eq!(at(150., 601.), None);
        assert_eq!(
            zone_at(rect(0., 0., 0., 0.), &[], point(px(0.), px(0.))),
            None
        );
    }

    #[test]
    fn a_pointer_on_a_shared_border_belongs_to_exactly_one_pane() {
        assert_eq!(at(500., 150.), Some(DropZone::Side(1, Dir::Left)));
        assert_eq!(at(250., 300.), Some(DropZone::Side(2, Dir::Up)));
        assert_eq!(
            at(1000., 600.),
            Some(DropZone::Edge(Dir::Right)),
            "the tab's own corner is a band drop, not a pane's"
        );
    }

    /// Three columns over a 900-wide tab: 0 across the left half, then 1 and 2
    /// sharing the right half.
    fn columns() -> Pane<u32> {
        Pane::split_node(
            gpui_kit::Axis::Horizontal,
            0.5,
            Pane::leaf(0),
            Pane::split_node(
                gpui_kit::Axis::Horizontal,
                0.5,
                Pane::leaf(1),
                Pane::leaf(2),
            ),
        )
    }

    #[test]
    fn a_landing_is_where_the_pane_actually_ends_up() {
        let tab = rect(0., 0., 900., 600.);
        let at = |zone| landing(&columns(), &2, zone, tab);

        assert_eq!(
            at(DropZone::Side(0, Dir::Right)),
            Some(rect(300., 0., 300., 600.)),
            "joining a row of columns is an equal share of it, not half of one"
        );
        assert_eq!(
            at(DropZone::Edge(Dir::Left)),
            Some(rect(0., 0., 300., 600.)),
            "a band beside two columns is the third of them"
        );
        assert_eq!(
            at(DropZone::Side(0, Dir::Down)),
            Some(rect(0., 300., 450., 300.)),
            "across the row there is no run to join, so the pane is halved"
        );
        assert_eq!(
            at(DropZone::Swap(0)),
            Some(rect(0., 0., 450., 600.)),
            "a swap takes the other pane's place, and its size"
        );
        assert_eq!(
            at(DropZone::Side(1, Dir::Right)),
            None,
            "2 already sits right of 1: nothing to draw and nothing to drop"
        );
        assert_eq!(
            at(DropZone::Swap(9)),
            None,
            "a zone naming a pane that is not in this tab lands nothing"
        );
    }

    #[test]
    fn a_tab_has_nothing_to_trade_places_with_so_the_middle_splits() {
        let square = rect(0., 0., 400., 400.);
        let wide = rect(0., 0., 900., 300.);
        let tall = rect(0., 0., 300., 900.);
        let middle =
            |b: Bounds<Pixels>| tab_zone_at(b, &[b], point(b.size.width / 2., b.size.height / 2.));
        assert_eq!(middle(wide), Some(DropZone::Side(0, Dir::Right)));
        assert_eq!(middle(tall), Some(DropZone::Side(0, Dir::Down)));
        assert_eq!(
            middle(square),
            Some(DropZone::Side(0, Dir::Right)),
            "a square pane splits the way a split command would"
        );
        assert_eq!(
            tab_zone_at(area(), &grid(), point(px(4.), px(150.))),
            Some(DropZone::Edge(Dir::Left)),
            "everything outside the middle reads as it does for a pane"
        );
    }

    #[test]
    fn a_grafted_tab_lands_on_the_patch_its_panes_fill_between_them() {
        let tab = rect(0., 0., 900., 600.);
        let sub = Pane::split_node(gpui_kit::Axis::Vertical, 0.5, Pane::leaf(8), Pane::leaf(9));
        let at = |zone| graft_landing(&columns(), &sub, zone, tab);

        assert_eq!(
            at(DropZone::Side(0, Dir::Right)),
            Some(rect(337.5, 0., 225., 600.)),
            "the tab is one column of the four, with its own two stacked inside"
        );
        assert_eq!(
            at(DropZone::Edge(Dir::Left)),
            Some(rect(0., 0., 225., 600.)),
            "a band beside three columns is the fourth of them"
        );
        assert_eq!(
            at(DropZone::Swap(0)),
            None,
            "there is nothing here for an arriving tab to trade places with"
        );
    }

    /// Three chips of 100, 10 apart, along a strip.
    fn chips() -> Vec<Bounds<Pixels>> {
        (0..3)
            .map(|i| rect(20. + i as f32 * 110., 4., 100., 30.))
            .collect()
    }

    #[test]
    fn a_pane_carried_to_the_strip_lands_in_the_gap_it_is_nearest() {
        let at = |x: f32| {
            insertion(&chips(), gpui_kit::Axis::Horizontal, point(px(x), px(18.)))
                .map(|(gap, _)| gap)
        };
        assert_eq!(at(0.), Some(0), "before the first chip");
        assert_eq!(
            at(60.),
            Some(0),
            "the near half of a chip is the gap before it"
        );
        assert_eq!(at(80.), Some(1), "the far half is the gap after it");
        assert_eq!(at(135.), Some(1), "the gap itself");
        assert_eq!(
            at(400.),
            Some(3),
            "past the last chip is the end of the row"
        );
    }

    #[test]
    fn the_caret_stands_in_the_gap_and_is_as_tall_as_the_tabs() {
        let caret = |x: f32| {
            insertion(&chips(), gpui_kit::Axis::Horizontal, point(px(x), px(18.))).map(|(_, c)| c)
        };
        assert_eq!(
            caret(135.),
            Some(rect(123.5, 4., 3., 30.)),
            "between two chips it splits the space between them"
        );
        assert_eq!(
            caret(0.),
            Some(rect(13.5, 4., 3., 30.)),
            "at the head of the row it stands off the first chip"
        );
        assert_eq!(
            caret(400.),
            Some(rect(343.5, 4., 3., 30.)),
            "at the end it stands off the last one"
        );
    }

    #[test]
    fn a_sidebar_reads_the_same_way_down_its_rows() {
        let rows: Vec<Bounds<Pixels>> = (0..3)
            .map(|i| rect(0., 50. + i as f32 * 44., 220., 40.))
            .collect();
        let at = |y: f32| insertion(&rows, gpui_kit::Axis::Vertical, point(px(110.), px(y)));
        assert_eq!(at(55.).map(|(gap, _)| gap), Some(0));
        assert_eq!(at(140.).map(|(gap, _)| gap), Some(2));
        assert_eq!(
            at(300.),
            Some((3, rect(0., 181.5, 220., 3.))),
            "below the last row the caret lies across it"
        );
        assert_eq!(
            insertion(&[], gpui_kit::Axis::Vertical, point(px(0.), px(0.))),
            None,
            "no rows drawn, no gap to name"
        );
    }

    #[test]
    fn a_landing_leaves_the_layout_it_was_measured_on_alone() {
        let live = columns();
        let before = live.leaf_rects();
        let _ = landing(
            &live,
            &2,
            DropZone::Side(0, Dir::Right),
            rect(0., 0., 900., 600.),
        );
        assert_eq!(
            live.leaf_rects(),
            before,
            "trying a drop out must not resize the panes on screen"
        );
    }

    #[test]
    fn leaf_bounds_lay_the_unit_square_over_the_pane_area() {
        let pane: Pane<u32> = Pane::split_node(
            gpui_kit::Axis::Horizontal,
            0.25,
            Pane::leaf(0),
            Pane::split_node(gpui_kit::Axis::Vertical, 0.5, Pane::leaf(1), Pane::leaf(2)),
        );
        let got = leaf_bounds(&pane, rect(10., 20., 1000., 600.));
        assert_eq!(got[0], rect(10., 20., 250., 600.));
        assert_eq!(got[1], rect(260., 20., 750., 300.));
        assert_eq!(got[2], rect(260., 320., 750., 300.));
    }

    /// The preview's transition is keyed by the drag, not the pane: picking
    /// the same pane up again must not glide the new preview from where the
    /// last drag's preview ended.
    #[test]
    fn each_drag_gets_a_fresh_glide_identity() {
        let state: PaneDragState = Rc::new(RefCell::new(None));
        let pane = gpui_kit::EntityId::from(7u64);
        begin(&state, pane);
        let first = glide(&state).expect("a drag in flight has a glide identity");
        take_landing(&state);
        begin(&state, pane);
        let second = glide(&state).expect("the next drag has one too");
        assert_ne!(
            first, second,
            "picking the same pane up is still a new drag"
        );
        take_landing(&state);
        assert_eq!(glide(&state), None, "and the identity dies with the drag");
    }
}
