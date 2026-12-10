//! Client-side TSP v1 surface state and GPUI renderer for `TerminalView`.
//!
//! `lyrel-app` never links L1 crates (`lyrel-tsp`, `lyrel-runtime`, `lyrel-vt`).
//! Surface frames arrive over `lyrel_wire::push::SURFACE` (<= 64 KiB) or
//! `BULK` snapshots (> 64 KiB) and are rendered natively in GPUI across all
//! three modes (`inline`, `screen`, `flow`) and three regions (`main`, `dock`,
//! `layer`).

mod code_view;
mod images;
mod interactions;
mod links;
mod menu;
mod overlay;
mod patch;
mod render;
mod store;
#[cfg(test)]
mod tests;
mod widgets;

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    scroll::Scrollbar,
};
use gpui_kit::{
    AnyElement, App, ElementId, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, div, prelude::FluentBuilder as _, rems,
};
use lyrel_ui_base::i18n::{L10nKey, t};
use serde_json::Value;

pub(crate) use images::{TspImageState, decode_blob_image};
pub(crate) use patch::{DraftConflictChecker, PatchAction, PatchActionSink, PatchDispatchDecision};
pub(crate) use render::render_plugin_tsp_nodes;
use render::{
    RenderCtx, SurfaceFonts, is_node_hidden, render_node, render_node_in, track_scroll_children,
    track_scroll_container,
};
#[cfg(test)]
pub(crate) use store::parse_safe_plugin_nodes;
pub(crate) use store::{
    FlowActionSink, LensToggleSink, NodeFoldSink, OpenPathSink, SurfaceEventSink, TspHostEnv,
    TspSurfaceStore,
};
use store::{FlowPanelAction, RenderedNode, RenderedSurface, ScrollContainer, SurfaceFont};

/// Renders all active TSP surfaces (`inline`, `screen`, `flow`) with their
/// `main`, `dock`, and `layer` regions. Interactive controls emit events ONLY
/// when `controlling == true`.
///
/// Per TSP v1 spec (`protocol/surfaces.md`):
/// - When an active `screen` or live `inline` surface owns the pane, it fills
///   the entire pane in clean-pane mode (`main` scrollable above, `dock` pinned
///   at the bottom, `layer` floating over both), and the `flow` panel is hidden.
/// - Otherwise, closed / `flow` surfaces render in a bounded scrollable list
///   alongside the terminal grid, ordered by `(anchor, surface_id)` ascending.
#[cfg(test)]
pub(crate) fn render_tsp_surfaces(
    store: &TspSurfaceStore,
    controlling: bool,
    bare_ssh: bool,
    on_event: SurfaceEventSink,
    on_toggle_raw: Option<LensToggleSink>,
    on_patch_action: Option<PatchActionSink>,
    env: &TspHostEnv,
    window: &mut Window,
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
        None,
        env,
        window,
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_tsp_surfaces_with_fold(
    store: &TspSurfaceStore,
    controlling: bool,
    bare_ssh: bool,
    on_event: SurfaceEventSink,
    on_toggle_raw: Option<LensToggleSink>,
    on_fold: Option<NodeFoldSink>,
    on_patch_action: Option<PatchActionSink>,
    on_flow_action: Option<FlowActionSink>,
    env: &TspHostEnv,
    window: &mut Window,
    cx: &App,
) -> AnyElement {
    let line_height = window.line_height();
    let mounted = store.mounted_scroll_containers();
    store
        .scroll
        .borrow_mut()
        .apply_pending_scrolls(&mounted, line_height);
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
            env,
            theme,
            line_height,
            window,
            cx,
        );
    }

    let flow_surfaces = store.ordered_flow_surfaces();
    if flow_surfaces.is_empty() {
        return div().into_any_element();
    }
    let flow_container = ScrollContainer::Flow;
    let flow_handle = store.flow_scroll_handle();
    let flow_ctx = RenderCtx {
        store,
        controlling,
        bare_ssh,
        tombstone: false,
        focused: None,
        on_event: on_event.clone(),
        on_fold: on_fold.clone(),
        on_patch_action: on_patch_action.clone(),
        env,
        window_focused: window.focused(cx),
        theme,
        line_height,
        fonts: SurfaceFonts::for_surface(SurfaceFont::Sans, cx),
    };
    let direct_children: Vec<(String, String)> = flow_surfaces
        .iter()
        .map(|s| (s.id.clone(), s.id.clone()))
        .collect();

    // Element ids for the shared flow-panel chrome carry the store's
    // per-instance scope so two `TerminalView`s in split panes never share
    // interactive element state (scroll, buttons) through colliding ids.
    let scope = store.scope_id;
    let mut scroll_area =
        track_scroll_container(div(), &flow_container, &direct_children, &flow_ctx)
            .id(ElementId::Name(SharedString::from(format!(
                "tsp-surfaces-root-{scope}"
            ))))
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&flow_handle)
            .test_support()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .py_2();

    for surface in &flow_surfaces {
        let is_lens = surface.lens_id.is_some() && surface.fold_start.is_some();
        let folded = store.is_lens_folded(&surface.id);
        scroll_area = scroll_area.child(render_flow_surface(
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
            on_flow_action.clone(),
            env,
            theme,
            line_height,
            window,
            cx,
        ));
    }
    scroll_area = scroll_area.child(Scrollbar::vertical(&flow_handle).id(ElementId::Name(
        SharedString::from(format!("tsp-flow-scrollbar-{scope}")),
    )));

    let all_collapsed = store.all_flow_cards_collapsed();
    let visible_ids: Vec<String> = flow_surfaces.iter().map(|s| s.id.clone()).collect();
    let mut collapse_all_btn = Button::new(ElementId::Name(SharedString::from(format!(
        "tsp-flow-collapse-all-{scope}"
    ))))
    .ghost()
    .xsmall()
    .label(if all_collapsed {
        t(L10nKey::TspFlowExpandAll)
    } else {
        t(L10nKey::TspFlowCollapseAll)
    });
    if let Some(sink) = on_flow_action.as_ref() {
        let sink = sink.clone();
        collapse_all_btn = collapse_all_btn.on_click(move |_, _, cx| {
            sink(
                FlowPanelAction::SetAllCollapsed {
                    surface_ids: visible_ids.clone(),
                    collapsed: !all_collapsed,
                },
                cx,
            );
        });
    }

    let closed_ids = store.closed_flow_surface_ids();
    let mut clear_closed_btn = Button::new(ElementId::Name(SharedString::from(format!(
        "tsp-flow-clear-closed-{scope}"
    ))))
    .ghost()
    .xsmall()
    .label(t(L10nKey::TspFlowClearClosed))
    .disabled(closed_ids.is_empty());
    if let Some(sink) = on_flow_action.as_ref()
        && !closed_ids.is_empty()
    {
        let sink = sink.clone();
        clear_closed_btn = clear_closed_btn.on_click(move |_, _, cx| {
            sink(FlowPanelAction::CloseCards(closed_ids.clone()), cx);
        });
    }

    let header = h_flex()
        .id(ElementId::Name(SharedString::from(format!(
            "tsp-flow-header-{scope}"
        ))))
        .test_support()
        .flex_none()
        .w_full()
        .px_3()
        .py_1()
        .justify_between()
        .border_b_1()
        .border_color(theme.border)
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(
            h_flex()
                .gap_1p5()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Flow"))
                .child(format!("{}", flow_surfaces.len())),
        )
        .child(
            h_flex()
                .gap_1()
                .child(collapse_all_btn)
                .child(clear_closed_btn),
        );

    div()
        .id(ElementId::Name(SharedString::from(format!(
            "tsp-flow-panel-{scope}"
        ))))
        .test_support()
        .relative()
        .w_full()
        .max_h(rems(23.75))
        .flex()
        .flex_col()
        .border_t_1()
        .border_color(theme.border)
        .bg(theme.background)
        .font_family(flow_ctx.fonts.base.clone())
        .child(header)
        .child(scroll_area)
        .into_any_element()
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

#[allow(clippy::too_many_arguments)]
fn render_pane_owner_surface(
    store: &TspSurfaceStore,
    surface: &RenderedSurface,
    controlling: bool,
    bare_ssh: bool,
    on_event: SurfaceEventSink,
    on_fold: Option<NodeFoldSink>,
    on_patch_action: Option<PatchActionSink>,
    env: &TspHostEnv,
    theme: &gpui_kit::component::Theme,
    line_height: Pixels,
    window: &mut Window,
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
        env,
        window_focused: window.focused(cx),
        theme,
        line_height,
        fonts: SurfaceFonts::for_surface(surface.font, cx),
    };

    let main_container = ScrollContainer::Main(surface.id.clone());
    let main_handle = store.main_scroll_handle(&surface.id);
    let direct_children: Vec<(String, String)> = surface
        .main
        .iter()
        .filter(|n| !is_node_hidden(n))
        .map(|n| (surface.id.clone(), n.id.clone()))
        .collect();
    let welcome_only = is_welcome_only_main(&surface.main);
    let mut main_el = track_scroll_container(div(), &main_container, &direct_children, &ctx)
        .id(ElementId::Name(SharedString::from(format!(
            "tsp-region-main-{}",
            surface.id
        ))))
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .track_scroll(&main_handle)
        .test_support()
        .flex()
        .flex_col()
        .gap_2()
        .px_5()
        .py_4()
        .when(welcome_only, |el| el.items_center().justify_center());

    for node in &surface.main {
        if !is_node_hidden(node) {
            main_el = main_el.child(render_node_in(
                &surface.id,
                node,
                Some(&main_container),
                &ctx,
                cx,
            ));
        }
    }
    main_el = main_el.child(Scrollbar::vertical(&main_handle).id(ElementId::Name(
        SharedString::from(format!("tsp-main-scrollbar-{}", surface.id)),
    )));

    let mut root = div()
        .id(ElementId::Name(SharedString::from(format!(
            "tsp-pane-owner-{}",
            surface.id
        ))))
        .test_support()
        .relative()
        .flex_1()
        .min_h_0()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme.background)
        .font_family(ctx.fonts.base.clone())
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
        root = root.child(overlay::render_layer_region(
            &surface.id,
            &visible_layer,
            &ctx,
            window,
            cx,
        ));
    }

    root.into_any_element()
}

#[allow(clippy::too_many_arguments)]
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
    on_flow_action: Option<FlowActionSink>,
    env: &TspHostEnv,
    theme: &gpui_kit::component::Theme,
    line_height: Pixels,
    window: &mut Window,
    cx: &App,
) -> AnyElement {
    let base_fonts = SurfaceFonts::for_surface(surface.font, cx);
    if surface.tombstone {
        let label = format!(
            "Surface evicted{}",
            surface
                .title
                .as_deref()
                .map(|t| format!(" · {t}"))
                .unwrap_or_default()
        );
        let mut close_btn = Button::new(ElementId::Name(SharedString::from(format!(
            "tsp-flow-close-{}",
            surface.id
        ))))
        .ghost()
        .xsmall()
        .label(t(L10nKey::Close));
        if controlling && let Some(sink) = on_flow_action.as_ref() {
            let sink = sink.clone();
            let id = surface.id.clone();
            close_btn = close_btn.on_click(move |_, _, cx| {
                sink(FlowPanelAction::CloseCards(vec![id.clone()]), cx);
            });
        }
        return h_flex()
            .id(ElementId::Name(SharedString::from(format!(
                "tsp-tombstone-{}",
                surface.id
            ))))
            .test_support()
            .w_full()
            .px_2()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(theme.border)
            .justify_between()
            .text_xs()
            .text_color(theme.muted_foreground)
            .font_family(base_fonts.base.clone())
            .child(label)
            .child(close_btn)
            .into_any_element();
    }

    let collapsed = store.is_flow_card_collapsed(&surface.id);
    let title_text = surface.title.clone().unwrap_or_else(|| surface.id.clone());
    let mut card = div()
        .id(ElementId::Name(SharedString::from(format!(
            "tsp-surface-{}",
            surface.id
        ))))
        .test_support()
        .w_full()
        .flex()
        .flex_col()
        .gap_1p5()
        .font_family(base_fonts.base.clone());

    let mut actions = h_flex().gap_1();
    if is_lens {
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
        actions = actions.child(btn);
    }

    let mut collapse_btn = Button::new(ElementId::Name(SharedString::from(format!(
        "tsp-flow-collapse-{}",
        surface.id
    ))))
    .ghost()
    .xsmall()
    .label(if collapsed {
        t(L10nKey::TspFlowExpand)
    } else {
        t(L10nKey::TspFlowCollapse)
    });
    let mut close_btn = Button::new(ElementId::Name(SharedString::from(format!(
        "tsp-flow-close-{}",
        surface.id
    ))))
    .ghost()
    .xsmall()
    .label(t(L10nKey::Close));
    if controlling && let Some(sink) = on_flow_action.as_ref() {
        let collapse_sink = sink.clone();
        let close_sink = sink.clone();
        let collapse_id = surface.id.clone();
        let close_id = surface.id.clone();
        collapse_btn = collapse_btn.on_click(move |_, _, cx| {
            collapse_sink(FlowPanelAction::ToggleCard(collapse_id.clone()), cx);
        });
        close_btn = close_btn.on_click(move |_, _, cx| {
            close_sink(FlowPanelAction::CloseCards(vec![close_id.clone()]), cx);
        });
    }
    actions = actions.child(collapse_btn).child(close_btn);

    let header = h_flex()
        .id(ElementId::Name(SharedString::from(format!(
            "tsp-flow-card-hdr-{}",
            surface.id
        ))))
        .w_full()
        .justify_between()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(
            h_flex()
                .gap_1p5()
                .child(div().child(if collapsed { "▸" } else { "▾" }))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title_text)),
        )
        .child(actions);

    if is_lens {
        card = card
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary.opacity(0.35))
            .child(header);
    } else {
        card = card.child(header);
    }

    if collapsed || (is_lens && !folded) {
        return card.into_any_element();
    }

    let flow_container = ScrollContainer::Flow;
    let ctx = RenderCtx {
        store,
        controlling,
        bare_ssh,
        tombstone: surface.tombstone,
        focused: surface.focused.as_deref(),
        on_event,
        on_fold,
        on_patch_action,
        env,
        window_focused: window.focused(cx),
        theme,
        line_height,
        fonts: base_fonts,
    };

    if !surface.main.is_empty() {
        let mut main_el = track_scroll_children(
            div(),
            &surface.id,
            0,
            &surface.main,
            Some(&flow_container),
            &ctx,
        )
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
                main_el = main_el.child(render_node_in(
                    &surface.id,
                    node,
                    Some(&flow_container),
                    &ctx,
                    cx,
                ));
            }
        }
        card = card.child(main_el);
    }

    let visible_dock: Vec<&RenderedNode> =
        surface.dock.iter().filter(|n| !is_node_hidden(n)).collect();
    if !visible_dock.is_empty() {
        let mut dock_el = track_scroll_children(
            div(),
            &surface.id,
            0,
            &surface.dock,
            Some(&flow_container),
            &ctx,
        )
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
            dock_el = dock_el.child(render_node_in(
                &surface.id,
                node,
                Some(&flow_container),
                &ctx,
                cx,
            ));
        }
        card = card.child(dock_el);
    }

    let visible_layer: Vec<&RenderedNode> = surface
        .layer
        .iter()
        .filter(|n| !is_node_hidden(n))
        .collect();
    if !visible_layer.is_empty() {
        let layer_wrap =
            div()
                .relative()
                .w_full()
                .min_h(rems(16.0))
                .child(overlay::render_layer_region(
                    &surface.id,
                    &visible_layer,
                    &ctx,
                    window,
                    cx,
                ));
        card = card.child(layer_wrap);
    }

    card.into_any_element()
}
