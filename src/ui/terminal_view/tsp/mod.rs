//! Client-side TSP v1 surface state and GPUI renderer for `TerminalView`.
//!
//! `lyrel-app` never links L1 crates (`lyrel-tsp`, `lyrel-runtime`, `lyrel-vt`).
//! Surface frames arrive over `lyrel_wire::push::SURFACE` (<= 64 KiB) or
//! `BULK` snapshots (> 64 KiB) and are rendered natively in GPUI across all
//! three modes (`inline`, `screen`, `flow`) and three regions (`main`, `dock`,
//! `layer`).

mod code_view;
mod images;
mod patch;
mod render;
mod store;
#[cfg(test)]
mod tests;
mod widgets;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::{
    AnyElement, App, ElementId, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    rems,
};
use serde_json::Value;

pub(crate) use images::{TspImageState, decode_blob_image};
pub(crate) use patch::{DraftConflictChecker, PatchAction, PatchActionSink, PatchDispatchDecision};
pub(crate) use render::render_plugin_tsp_nodes;
use render::{RenderCtx, is_node_hidden, render_node};
#[cfg(test)]
pub(crate) use store::parse_safe_plugin_nodes;
pub(crate) use store::{LensToggleSink, NodeFoldSink, SurfaceEventSink, TspSurfaceStore};
use store::{RenderedNode, RenderedSurface};

/// Renders all active TSP surfaces (`inline`, `screen`, `flow`) with their
/// `main`, `dock`, and `layer` regions. Interactive controls emit events ONLY
/// when `controlling == true`.
///
/// Per TSP v1 spec (`protocol/surfaces.md`):
/// - When an active `screen` or live `inline` surface owns the pane, it fills
///   the entire pane in clean-pane mode (`main` scrollable above, `dock` pinned
///   at the bottom, `layer` floating over both).
/// - Otherwise, closed / `flow` surfaces render in a bounded scrollable list
///   alongside the terminal grid.
#[cfg(test)]
pub(crate) fn render_tsp_surfaces(
    store: &TspSurfaceStore,
    controlling: bool,
    bare_ssh: bool,
    on_event: SurfaceEventSink,
    on_toggle_raw: Option<LensToggleSink>,
    on_patch_action: Option<PatchActionSink>,
    cx: &App,
) -> AnyElement {
    render_tsp_surfaces_with_fold(
        store,
        controlling,
        bare_ssh,
        on_event,
        on_toggle_raw,
        None,
        on_patch_action,
        cx,
    )
}

pub(crate) fn render_tsp_surfaces_with_fold(
    store: &TspSurfaceStore,
    controlling: bool,
    bare_ssh: bool,
    on_event: SurfaceEventSink,
    on_toggle_raw: Option<LensToggleSink>,
    on_fold: Option<NodeFoldSink>,
    on_patch_action: Option<PatchActionSink>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    if let Some(owner) = store.active_pane_owner() {
        return render_pane_owner_surface(
            store,
            owner,
            controlling,
            bare_ssh,
            on_event,
            on_fold,
            on_patch_action,
            theme,
            cx,
        );
    }

    let mut container = div()
        .id("tsp-surfaces-root")
        .w_full()
        .max_h(rems(23.75))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_2()
        .px_3()
        .py_2()
        .border_t_1()
        .border_color(theme.border)
        .bg(theme.background);

    for surface in store.surfaces().values() {
        if surface.suspended {
            continue;
        }
        let is_lens = surface.lens_id.is_some() && surface.fold_start.is_some();
        let folded = store.is_lens_folded(&surface.id);
        container = container.child(render_flow_surface(
            store,
            surface,
            controlling,
            bare_ssh,
            is_lens,
            folded,
            on_event.clone(),
            on_toggle_raw.clone(),
            on_fold.clone(),
            on_patch_action.clone(),
            theme,
            cx,
        ));
    }
    container.into_any_element()
}

/// Checks whether a live surface's `main` region currently holds only an empty-state
/// welcome screen (welcome card, spacers, hidden nodes, notices) so we can center it
/// cleanly like Tern does for `omp`.
fn is_welcome_only_main(nodes: &[RenderedNode]) -> bool {
    let mut saw_welcome = false;
    for node in nodes {
        if is_node_hidden(node) {
            continue;
        }
        let role = node
            .p
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let chat_part = node
            .p
            .get("chatPart")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if role == "omp.welcome" || chat_part == "welcome" {
            saw_welcome = true;
            continue;
        }
        if matches!(node.k.as_str(), "spacer" | "toast")
            || role.starts_with("omp.notice")
            || chat_part == "notice"
        {
            continue;
        }
        return false;
    }
    saw_welcome
}

fn render_pane_owner_surface(
    store: &TspSurfaceStore,
    surface: &RenderedSurface,
    controlling: bool,
    bare_ssh: bool,
    on_event: SurfaceEventSink,
    on_fold: Option<NodeFoldSink>,
    on_patch_action: Option<PatchActionSink>,
    theme: &gpui_kit::component::Theme,
    cx: &App,
) -> AnyElement {
    let ctx = RenderCtx {
        store,
        controlling,
        bare_ssh,
        tombstone: surface.tombstone,
        focused: surface.focused.as_deref(),
        on_event,
        on_fold,
        on_patch_action,
        theme,
    };

    let welcome_only = is_welcome_only_main(&surface.main);
    let mut main_el = div()
        .id(ElementId::Name(SharedString::from(format!(
            "tsp-region-main-{}",
            surface.id
        ))))
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_2()
        .px_5()
        .py_4()
        .when(welcome_only, |el| el.items_center().justify_center());

    for node in &surface.main {
        if !is_node_hidden(node) {
            main_el = main_el.child(render_node(&surface.id, node, &ctx, cx));
        }
    }

    let mut root = div()
        .id(ElementId::Name(SharedString::from(format!(
            "tsp-pane-owner-{}",
            surface.id
        ))))
        .relative()
        .flex_1()
        .min_h_0()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme.background)
        .child(main_el);

    // Region 2: `dock` (pinned bottom stack, laid out vertically!)
    let visible_dock: Vec<&RenderedNode> =
        surface.dock.iter().filter(|n| !is_node_hidden(n)).collect();
    if !visible_dock.is_empty() {
        let mut dock_inner = div()
            .id(ElementId::Name(SharedString::from(format!(
                "tsp-region-dock-{}",
                surface.id
            ))))
            .w_full()
            .max_w(rems(57.5))
            .mx_auto()
            .flex()
            .flex_col()
            .gap_1p5();
        for node in visible_dock {
            dock_inner = dock_inner.child(render_node(&surface.id, node, &ctx, cx));
        }
        root = root.child(
            div()
                .flex_none()
                .w_full()
                .px_5()
                .pt_1()
                .pb_3()
                .bg(theme.background)
                .child(dock_inner),
        );
    }

    // Region 3: `layer` (floating overlay above main + dock)
    let visible_layer: Vec<&RenderedNode> = surface
        .layer
        .iter()
        .filter(|n| !is_node_hidden(n))
        .collect();
    if !visible_layer.is_empty() {
        let mut layer_el = div()
            .id(ElementId::Name(SharedString::from(format!(
                "tsp-region-layer-{}",
                surface.id
            ))))
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .p_6()
            .bg(gpui_kit::black().opacity(0.35));
        for node in visible_layer {
            layer_el = layer_el.child(render_node(&surface.id, node, &ctx, cx));
        }
        root = root.child(layer_el);
    }

    root.into_any_element()
}

fn render_flow_surface(
    store: &TspSurfaceStore,
    surface: &RenderedSurface,
    controlling: bool,
    bare_ssh: bool,
    is_lens: bool,
    folded: bool,
    on_event: SurfaceEventSink,
    on_toggle_raw: Option<LensToggleSink>,
    on_fold: Option<NodeFoldSink>,
    on_patch_action: Option<PatchActionSink>,
    theme: &gpui_kit::component::Theme,
    cx: &App,
) -> AnyElement {
    if surface.tombstone {
        let label = format!(
            "Surface evicted{}",
            surface
                .title
                .as_deref()
                .map(|t| format!(" · {t}"))
                .unwrap_or_default()
        );
        return div()
            .id(ElementId::Name(SharedString::from(format!(
                "tsp-tombstone-{}",
                surface.id
            ))))
            .w_full()
            .px_2()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(label)
            .into_any_element();
    }

    let mut card = div()
        .id(ElementId::Name(SharedString::from(format!(
            "tsp-surface-{}",
            surface.id
        ))))
        .w_full()
        .flex()
        .flex_col()
        .gap_1p5();

    if is_lens {
        let title_text = surface.title.clone().unwrap_or_else(|| surface.id.clone());
        let sf_id = surface.id.clone();
        let toggle_label = if folded {
            "View raw terminal output"
        } else {
            "Show Command Lens"
        };
        let mut btn = Button::new(ElementId::Name(SharedString::from(format!(
            "lens-toggle-raw-{}",
            surface.id
        ))))
        .ghost()
        .xsmall()
        .label(toggle_label);
        if let Some(toggle_sink) = on_toggle_raw {
            btn = btn.on_click(move |_, _, cx| {
                toggle_sink(sf_id.clone(), cx);
            });
        }
        card = card
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary.opacity(0.35))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(title_text)
                    .child(btn),
            );
    }

    if is_lens && !folded {
        return card.into_any_element();
    }

    let ctx = RenderCtx {
        store,
        controlling,
        bare_ssh,
        tombstone: surface.tombstone,
        focused: surface.focused.as_deref(),
        on_event,
        on_fold,
        on_patch_action,
        theme,
    };

    if !surface.main.is_empty() {
        let mut main_el = div()
            .id(ElementId::Name(SharedString::from(format!(
                "tsp-region-main-{}",
                surface.id
            ))))
            .w_full()
            .flex()
            .flex_col()
            .gap_1p5();
        for node in &surface.main {
            if !is_node_hidden(node) {
                main_el = main_el.child(render_node(&surface.id, node, &ctx, cx));
            }
        }
        card = card.child(main_el);
    }

    let visible_dock: Vec<&RenderedNode> =
        surface.dock.iter().filter(|n| !is_node_hidden(n)).collect();
    if !visible_dock.is_empty() {
        let mut dock_el = div()
            .id(ElementId::Name(SharedString::from(format!(
                "tsp-region-dock-{}",
                surface.id
            ))))
            .w_full()
            .pt_1p5()
            .border_t_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .gap_1();
        for node in visible_dock {
            dock_el = dock_el.child(render_node(&surface.id, node, &ctx, cx));
        }
        card = card.child(dock_el);
    }

    let visible_layer: Vec<&RenderedNode> = surface
        .layer
        .iter()
        .filter(|n| !is_node_hidden(n))
        .collect();
    if !visible_layer.is_empty() {
        let mut layer_el = div()
            .id(ElementId::Name(SharedString::from(format!(
                "tsp-region-layer-{}",
                surface.id
            ))))
            .w_full()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.accent)
            .bg(theme.popover)
            .flex()
            .flex_col()
            .gap_1();
        for node in visible_layer {
            layer_el = layer_el.child(render_node(&surface.id, node, &ctx, cx));
        }
        card = card.child(layer_el);
    }

    card.into_any_element()
}
