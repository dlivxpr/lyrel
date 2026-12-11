//! TSP `overlay` anchoring (`center`, `top`, `bottom`, `caret`, `node`,
//! edge `side`), modal `FocusTrapElement`, `Escape` dismissal with focus
//! restoration, and `actions.outside` on outside pointer presses.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::{FocusTrapElement as _, actions::Cancel};
use gpui_kit::{
    AnyElement, App, ElementId, InteractiveElement as _, IntoElement as _, ParentElement, Role,
    SharedString, StatefulInteractiveElement, Styled, TestSupportExt as _, Window, div, relative,
    rems,
};
use serde_json::Value;

use super::interactions::{OverlayUiState, extract_node_action};
use super::menu::with_node_context_menu;
use super::render::{RenderCtx, build_action_event, render_node};
use super::store::RenderedNode;

fn is_modal_overlay(node: &RenderedNode) -> bool {
    node.p
        .get("modal")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || node.p.get("anchor").and_then(Value::as_str) == Some("modal")
}

fn overlay_title(node: &RenderedNode) -> String {
    node.p
        .get("head")
        .or_else(|| node.p.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("Overlay")
        .to_owned()
}

/// Marks an overlay dismissed, emits `actions.outside` (controller only), and
/// restores the previously focused target for modal overlays.
fn dismiss_overlay(
    surface_id: &str,
    node: &RenderedNode,
    controlling: bool,
    on_event: &super::store::SurfaceEventSink,
    ui: &std::rc::Rc<std::cell::RefCell<super::interactions::TspUiState>>,
    is_modal: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let key = (surface_id.to_owned(), node.id.clone());
    let prev = {
        let mut guard = ui.borrow_mut();
        let Some(state) = guard.overlays.get_mut(&key) else {
            return;
        };
        if state.dismissed {
            return;
        }
        state.dismissed = true;
        state.previous.clone()
    };
    if controlling && let Some(outside_act) = extract_node_action(node, "outside") {
        on_event(
            surface_id.to_owned(),
            build_action_event(surface_id, &node.id, &outside_act),
        );
    }
    if is_modal && let Some(prev) = prev {
        prev.focus(window, cx);
    }
    window.refresh();
}

/// Wraps an `overlay` card with modal semantics (`Role::Dialog`,
/// `FocusTrapElement`, `Escape` → `Cancel` dismissal with focus restoration)
/// and outside pointer press handling (`actions.outside`).
pub(super) fn wire_overlay_card<E>(
    card: E,
    surface_id: &str,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
    cx: &App,
) -> AnyElement
where
    E: StatefulInteractiveElement + ParentElement + Styled + gpui_kit::Element + 'static,
{
    let is_modal = is_modal_overlay(node);
    let key = (surface_id.to_owned(), node.id.clone());
    let focus_handle = {
        let mut ui = ctx.store.ui.borrow_mut();
        let state = ui.overlays.entry(key).or_insert_with(|| OverlayUiState {
            focus: cx.focus_handle(),
            previous: None,
            initialized: false,
            dismissed: false,
        });
        state.focus.clone()
    };

    let sf = surface_id.to_owned();
    let node_owned = node.clone();
    let ui = ctx.store.ui.clone();
    let on_event = ctx.on_event.clone();
    let controlling = ctx.controlling;
    let card = card.on_mouse_down_out(move |_, window, cx| {
        if is_modal {
            cx.stop_propagation();
        }
        dismiss_overlay(
            &sf,
            &node_owned,
            controlling,
            &on_event,
            &ui,
            is_modal,
            window,
            cx,
        );
    });

    if is_modal {
        // FocusTrapContainer registers its own id as the outer ElementId and
        // forwards it to the base element, so reuse the node's canonical id.
        let trap_id = ElementId::Name(SharedString::from(format!("tsp-{surface_id}-{}", node.id)));
        let sf_cancel = surface_id.to_owned();
        let cancel_node = node.clone();
        let cancel_ui = ctx.store.ui.clone();
        let cancel_event = ctx.on_event.clone();
        let cancel_controlling = ctx.controlling;
        let trapped = card
            .role(Role::Dialog)
            .aria_label(overlay_title(node))
            .occlude()
            .track_focus(&focus_handle)
            .focus_trap(trap_id, &focus_handle)
            .key_context("Dialog")
            .on_action(move |_: &Cancel, window, cx| {
                cx.stop_propagation();
                dismiss_overlay(
                    &sf_cancel,
                    &cancel_node,
                    cancel_controlling,
                    &cancel_event,
                    &cancel_ui,
                    true,
                    window,
                    cx,
                );
            });
        with_node_context_menu(trapped, surface_id, node, ctx)
    } else {
        with_node_context_menu(card, surface_id, node, ctx)
    }
}

/// Renders the `layer` region with per-node `overlay` anchoring and modal
/// backdrops. Non-`overlay` layer nodes keep the centered floating card look.
pub(super) fn render_layer_region(
    surface_id: &str,
    nodes: &[&RenderedNode],
    ctx: &RenderCtx<'_>,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let mut layer = div()
        .id(ElementId::Name(SharedString::from(format!(
            "tsp-region-layer-{surface_id}"
        ))))
        .test_support()
        .absolute()
        .inset_0();
    for node in nodes {
        if ctx
            .store
            .ui
            .borrow()
            .overlays
            .get(&(surface_id.to_owned(), node.id.clone()))
            .is_some_and(|s| s.dismissed)
        {
            continue;
        }
        if node.k != "overlay" {
            layer = layer.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p_6()
                    .bg(ctx.theme.overlay)
                    .child(render_node(surface_id, node, ctx, cx)),
            );
            continue;
        }
        let is_modal = is_modal_overlay(node);
        if is_modal {
            let mut ui = ctx.store.ui.borrow_mut();
            let state = ui
                .overlays
                .entry((surface_id.to_owned(), node.id.clone()))
                .or_insert_with(|| OverlayUiState {
                    focus: cx.focus_handle(),
                    previous: None,
                    initialized: false,
                    dismissed: false,
                });
            if !state.initialized {
                state.initialized = true;
                state.previous = ctx.window_focused.clone();
            }
            if !state.focus.contains_focused(window, cx)
                && let Some(current) = window.focused(cx)
            {
                state.previous = Some(current);
            }
        }
        let mut slot_inner = div().absolute().inset_0().flex().p_4();
        if is_modal {
            slot_inner =
                slot_inner.child(div().absolute().inset_0().bg(ctx.theme.overlay).occlude());
            let fh = ctx
                .store
                .ui
                .borrow()
                .overlays
                .get(&(surface_id.to_owned(), node.id.clone()))
                .map(|s| s.focus.clone());
            if let Some(fh) = fh {
                let focused_once = Rc::new(Cell::new(false));
                slot_inner = slot_inner.on_children_prepainted(move |_, window, cx| {
                    if !focused_once.replace(true) {
                        fh.focus(window, cx);
                    }
                });
            }
        }
        let slot = slot_inner.id(ElementId::Name(SharedString::from(format!(
            "tsp-overlay-slot-{surface_id}-{}",
            node.id
        ))));
        let card = render_node(surface_id, node, ctx, cx);
        let slot = apply_anchor(slot, surface_id, node, card, ctx, window.rem_size());
        layer = layer.child(slot);
    }
    layer.into_any_element()
}

fn apply_anchor(
    slot: gpui_kit::Stateful<gpui_kit::Div>,
    surface_id: &str,
    node: &RenderedNode,
    card: AnyElement,
    ctx: &RenderCtx<'_>,
    rem_size: gpui_kit::Pixels,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    if let Some(side) = node.p.get("side").and_then(Value::as_str) {
        let frac = node
            .p
            .get("size")
            .and_then(Value::as_f64)
            .filter(|f| *f > 0.0 && *f <= 1.0)
            .unwrap_or(0.4) as f32;
        return match side {
            "right" => slot
                .items_stretch()
                .justify_end()
                .p_0()
                .child(div().w(relative(frac)).h_full().flex().child(card)),
            "left" => slot
                .items_stretch()
                .justify_start()
                .p_0()
                .child(div().w(relative(frac)).h_full().flex().child(card)),
            "bottom" => slot
                .items_stretch()
                .justify_end()
                .p_0()
                .child(div().h(relative(frac)).w_full().flex().child(card)),
            _ => slot.items_center().justify_center().child(card),
        };
    }
    match node.p.get("anchor") {
        Some(Value::String(s)) if s == "top" => {
            slot.items_start().justify_center().pt_3().child(card)
        }
        Some(Value::String(s)) if s == "bottom" => {
            slot.items_end().justify_center().pb_3().child(card)
        }
        // Bare `"anchor": "caret"` resolves against the surface's focused (or
        // first) `editor`/`input` node and falls back to bottom-centered when
        // the surface has no caret-bearing node at all.
        Some(Value::String(s)) if s == "caret" => {
            if let Some(target_id) = ctx.store.caret_anchor_target(surface_id) {
                return position_at_node(slot, surface_id, &target_id, false, card, ctx, rem_size);
            }
            slot.items_end().justify_center().pb_4().child(card)
        }
        Some(Value::Object(obj)) => {
            let target = obj
                .get("caret")
                .or_else(|| obj.get("node"))
                .and_then(Value::as_str);
            let above = obj.get("side").and_then(Value::as_str) == Some("above");
            if let Some(target_id) = target {
                return position_at_node(slot, surface_id, target_id, above, card, ctx, rem_size);
            }
            slot.items_end().justify_center().pb_4().child(card)
        }
        _ => slot.items_center().justify_center().child(card),
    }
}

/// Positions the overlay card next to a target node's last painted bounds
/// (`above` or below), using rem-scaled gaps so font scaling keeps the card
/// attached instead of drifting. Falls back to bottom-centered when the node
/// has no recorded bounds yet.
fn position_at_node(
    slot: gpui_kit::Stateful<gpui_kit::Div>,
    surface_id: &str,
    target_id: &str,
    above: bool,
    card: AnyElement,
    ctx: &RenderCtx<'_>,
    rem_size: gpui_kit::Pixels,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    // Resolve bounds before entering the if-let body: keeping the
    // scrutinee's immutable borrow alive across it would panic when the
    // scroll-handle lookup below takes a mutable borrow.
    let node_bounds = ctx.store.scroll.borrow().node_bounds(surface_id, target_id);
    if let Some(bounds) = node_bounds {
        let offset = ctx
            .store
            .scroll_container_for(surface_id, target_id)
            .map(|c| ctx.store.scroll.borrow_mut().scroll_handle_for(&c).offset())
            .unwrap_or_default();
        let margin = rems(0.5).to_pixels(rem_size);
        let gap = rems(0.25).to_pixels(rem_size);
        let estimated_card_height = rems(8.75).to_pixels(rem_size);
        let origin = bounds.origin + offset;
        let top = if above {
            (origin.y - estimated_card_height).max(margin)
        } else {
            origin.y + bounds.size.height + gap
        };
        let left = origin.x.max(margin);
        return slot
            .p_0()
            .items_start()
            .justify_start()
            .child(div().absolute().top(top).left(left).child(card));
    }
    slot.items_end().justify_center().pb_4().child(card)
}
