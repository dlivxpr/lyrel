//! GPUI node rendering and interaction wiring for TSP surfaces and Plugin Blocks.

use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    scroll::Scrollbar,
    text::{TextView, TextViewStyle},
};
use gpui_kit::{
    AnyElement, App, DefiniteLength, Div, ElementId, FontWeight, Hsla, InteractiveElement as _,
    IntoElement as _, MouseButton, ObjectFit, ParentElement as _, Pixels, Role, SharedString,
    StatefulInteractiveElement, Styled, StyledImage as _, TestSupportExt as _, div,
    prelude::FluentBuilder as _, px, rems,
};
use serde_json::{Value, json};

use super::TspImageState;
use super::interactions;
use super::links::{self, TspLinkTarget, with_safe_open};
use super::menu::with_node_context_menu;
use super::overlay::wire_overlay_card;
use super::patch::{PatchActionSink, render_ast_diff_card};
use super::store::{
    NodeFoldSink, RenderedNode, ScrollContainer, SurfaceEventSink, SurfaceFont, TspHostEnv,
    TspSurfaceStore, parse_safe_plugin_nodes,
};
use super::widgets::{self, tone_color};

/// Resolved typefaces for a TSP surface: `base` follows the surface's `font`
/// (`sans` uses Lyrel's UI sans-serif face; `mono` uses the terminal/editor
/// monospace face), while `mono` is always used for code-oriented content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SurfaceFonts {
    pub(super) base: SharedString,
    pub(super) mono: SharedString,
}

impl SurfaceFonts {
    pub(super) fn for_surface(font: SurfaceFont, cx: &App) -> Self {
        let mono = lyrel_ui_base::presentation::editor_font_family(cx);
        let base = match font {
            SurfaceFont::Sans => cx.theme().font_family.clone(),
            SurfaceFont::Mono => mono.clone(),
        };
        Self { base, mono }
    }

    pub(super) fn for_kind(&self, kind: &str, tag: Option<&str>) -> &SharedString {
        match kind {
            "code" | "diff" | "ansi" | "rows" | "editor" | "input" => &self.mono,
            "el" if tag == Some("code") => &self.mono,
            _ => &self.base,
        }
    }
}

pub(super) fn apply_node_font<E: gpui_kit::Styled>(
    el: E,
    node: &RenderedNode,
    fonts: &SurfaceFonts,
) -> E {
    let tag = node.p.get("tag").and_then(Value::as_str);
    el.font_family(fonts.for_kind(node.k.as_str(), tag).clone())
}

/// Renders a `host.luau` `Plugin` Block's `SAFE_KINDS`-constrained TSP node tree
/// directly on the workspace canvas using the existing GPUI TSP renderer.
pub(crate) fn render_plugin_tsp_nodes(
    block_surface_id: &str,
    raw_nodes: &[Value],
    interactive: bool,
    on_event: SurfaceEventSink,
    env: &TspHostEnv,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let nodes = parse_safe_plugin_nodes(raw_nodes);
    let mut store = TspSurfaceStore::default();
    store.cache_ast_diff_nodes(block_surface_id, &nodes);
    let ctx = RenderCtx {
        store: &store,
        controlling: interactive,
        tombstone: false,
        bare_ssh: false,
        focused: None,
        on_event,
        on_fold: None,
        on_patch_action: None,
        env,
        window_focused: None,
        theme,
        line_height: cx.theme().font_size * 1.5,
        fonts: SurfaceFonts::for_surface(SurfaceFont::Mono, cx),
    };
    let mut container = div()
        .id(ElementId::Name(SharedString::from(format!(
            "plugin-tsp-{block_surface_id}"
        ))))
        .w_full()
        .flex()
        .flex_col()
        .gap_2()
        .p_2();
    for node in &nodes {
        container = container.child(render_node(block_surface_id, node, &ctx, cx));
    }
    container.into_any_element()
}

pub(super) struct RenderCtx<'a> {
    pub(super) store: &'a TspSurfaceStore,
    pub(super) controlling: bool,
    pub(super) bare_ssh: bool,
    pub(super) tombstone: bool,
    pub(super) focused: Option<&'a str>,
    pub(super) on_event: SurfaceEventSink,
    pub(super) on_fold: Option<NodeFoldSink>,
    pub(super) on_patch_action: Option<PatchActionSink>,
    pub(super) env: &'a TspHostEnv,
    pub(super) window_focused: Option<gpui_kit::FocusHandle>,
    pub(super) theme: &'a gpui_kit::component::Theme,
    pub(super) line_height: Pixels,
    pub(super) fonts: SurfaceFonts,
}

pub(super) fn is_node_hidden(node: &RenderedNode) -> bool {
    node.p.get("hidden").and_then(Value::as_bool) == Some(true)
}

/// Attaches a prepaint listener to a scrollable container `Div` so its direct
/// children's bounds are captured and any deferred `scroll` / `reveal` intent
/// for this container is resolved immediately after layout.
pub(super) fn track_scroll_container(
    el: Div,
    container: &ScrollContainer,
    direct_children: &[(String, String)],
    ctx: &RenderCtx<'_>,
) -> Div {
    let scroll = ctx.store.scroll.clone();
    let handle = scroll.borrow_mut().scroll_handle_for(container);
    let container = container.clone();
    let direct_children = direct_children.to_vec();
    let line_height = ctx.line_height;
    el.on_children_prepainted(move |_, window, cx| {
        let applied = {
            let mut state = scroll.borrow_mut();
            state.record_direct_child_bounds(&container, &direct_children, &handle);
            state.apply_pending_scrolls_for(&container, line_height)
        };
        if applied {
            cx.notify(window.current_view());
        }
    })
}

/// Attaches a prepaint listener to a non-scroll container `Div` so its TSP
/// children's bounds are recorded in the owning scroll container's unscrolled
/// coordinate space. `prefix_count` skips leading non-TSP children (such as a
/// card header or item label) that precede `children` in the flex layout.
pub(super) fn track_scroll_children(
    el: Div,
    surface_id: &str,
    prefix_count: usize,
    children: &[RenderedNode],
    owner: Option<&ScrollContainer>,
    ctx: &RenderCtx<'_>,
) -> Div {
    let Some(owner) = owner else {
        return el;
    };
    let visible_ids: Vec<String> = children
        .iter()
        .filter(|n| !is_node_hidden(n))
        .map(|n| n.id.clone())
        .collect();
    if visible_ids.is_empty() {
        return el;
    }
    let scroll = ctx.store.scroll.clone();
    let sf = surface_id.to_owned();
    let handle = scroll.borrow_mut().scroll_handle_for(owner);
    el.on_children_prepainted(move |bounds, _, _| {
        if let Some(slice) = bounds.get(prefix_count..prefix_count + visible_ids.len()) {
            scroll
                .borrow_mut()
                .record_child_bounds(&sf, &visible_ids, slice, &handle);
        }
    })
}

/// Derives a stable GPUI `ElementId` for a TSP `table` row from its domain `row.id`,
/// falling back to the positional index only when the row is unnamed.
fn table_row_element_id(surface_id: &str, table_id: &str, row: &Value, index: usize) -> ElementId {
    let id = match row.get("id") {
        Some(Value::String(id)) if !id.is_empty() => {
            format!("tsp-table-row-{surface_id}-{table_id}-row-{id}")
        }
        Some(Value::Number(id)) => format!("tsp-table-row-{surface_id}-{table_id}-row-{id}"),
        _ => format!("tsp-table-row-{surface_id}-{table_id}-idx-{index}"),
    };
    ElementId::Name(SharedString::from(id))
}

/// Maps TSP spacing tokens onto GPUI's rem-based spacing scale (matching
/// `gap_1`, `gap_1p5`, `gap_2p5`, `gap_4`, and `gap_6`).
fn gap_length(prop: Option<&str>, default: DefiniteLength) -> DefiniteLength {
    match prop {
        Some("none") | Some("0") => px(0.0).into(),
        Some("xs") => rems(0.25).into(),
        Some("sm") => rems(0.375).into(),
        Some("md") => rems(0.625).into(),
        Some("lg") => rems(1.0).into(),
        Some("xl") => rems(1.5).into(),
        _ => default,
    }
}

fn split_action(raw: &str) -> (&str, Option<&str>) {
    match raw.split_once('=') {
        Some((act, val)) => (act, Some(val)),
        None => (raw, None),
    }
}

fn extract_click_action(node: &RenderedNode) -> Option<String> {
    node.p
        .get("actions")
        .and_then(Value::as_object)
        .and_then(|a| a.get("click"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

pub(super) fn build_action_event(surface_id: &str, node_id: &str, raw_act: &str) -> Value {
    let (act, val) = split_action(raw_act);
    build_action_event_with_value(surface_id, node_id, act, val)
}

pub(super) fn build_action_event_with_value(
    surface_id: &str,
    node_id: &str,
    act: &str,
    value: Option<&str>,
) -> Value {
    let mut ev = json!({
        "ev": "action",
        "sf": surface_id,
        "id": node_id,
        "act": act,
    });
    if let Some(v) = value
        && let Some(obj) = ev.as_object_mut()
    {
        obj.insert("value".into(), Value::String(v.to_owned()));
    }
    ev
}

/// Wires TSP `actions.click` / `actions.dblclick` handlers while keeping the
/// native desktop default arrow cursor (pointing-hand cursors are reserved
/// for external links) and leaving component hover styles intact.
pub(super) fn wire_click_action<E>(
    el: E,
    surface_id: &str,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
) -> E
where
    E: StatefulInteractiveElement + Styled,
{
    let el = interactions::wire_node_actions(el, surface_id, node, None, ctx);
    with_safe_open(el, node, ctx)
}

pub(super) fn render_spans_array(
    spans: &[Value],
    default_color: Hsla,
    large: bool,
    theme: &gpui_kit::component::Theme,
    fonts: &SurfaceFonts,
    cx: &App,
) -> AnyElement {
    let mut row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(rems(3.0 / 16.0));
    for span in spans {
        let Some(raw_text) = span.get("t").and_then(Value::as_str) else {
            continue;
        };
        let tokens: Vec<&str> = span
            .get("s")
            .and_then(Value::as_str)
            .map(|s| s.split_whitespace().collect())
            .unwrap_or_default();
        let mut color = default_color;
        let mut bold = false;
        let mut is_code = false;
        let mut is_icon = false;
        for tok in &tokens {
            match *tok {
                "strong" | "bold" | "heading" => bold = true,
                "dim" | "muted" | "subtle" => color = theme.muted_foreground,
                "accent" | "primary" | "statusLineModel" | "link" => color = theme.primary,
                "success" | "ok" | "add" => color = theme.success,
                "warn" | "warning" => color = theme.warning,
                "danger" | "err" | "error" | "del" => color = theme.danger,
                "info" => color = theme.info,
                "code" => is_code = true,
                "icon" => is_icon = true,
                _ => {}
            }
        }
        if is_icon {
            row = row.child(widgets::render_icon_span(raw_text, color, large, bold, cx));
            continue;
        }
        if raw_text.is_empty() {
            continue;
        }
        let part = div()
            .text_color(color)
            .when(large, |d| d.text_xl())
            .when(!large, |d| d.text_sm())
            .when(bold, |d| d.font_weight(FontWeight::SEMIBOLD))
            .when(is_code, |d| {
                d.px_1()
                    .rounded_sm()
                    .bg(theme.secondary)
                    .text_xs()
                    .font_family(fonts.mono.clone())
            })
            .child(raw_text.to_owned())
            .test_text(raw_text.to_owned());
        row = row.child(part);
    }
    row.into_any_element()
}

fn render_head_value(
    val: &Value,
    default_color: Hsla,
    theme: &gpui_kit::component::Theme,
    fonts: &SurfaceFonts,
    cx: &App,
) -> Option<AnyElement> {
    if let Some(s) = val.as_str() {
        if s.is_empty() {
            return None;
        }
        return Some(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(default_color)
                .child(s.to_owned())
                .test_text(s.to_owned())
                .into_any_element(),
        );
    }
    if let Some(arr) = val.as_array()
        && !arr.is_empty()
    {
        return Some(render_spans_array(
            arr,
            default_color,
            false,
            theme,
            fonts,
            cx,
        ));
    }
    None
}

fn strip_ansi_escapes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for ch in chars.by_ref() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                }
                Some(']') | Some('_') | Some('P') => {
                    chars.next();
                    let mut prev_esc = false;
                    for ch in chars.by_ref() {
                        if ch == '\x07' || (prev_esc && ch == '\\') {
                            break;
                        }
                        prev_esc = ch == '\x1b';
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn tsp_markdown_style(theme: &gpui_kit::component::Theme, fonts: &SurfaceFonts) -> TextViewStyle {
    TextViewStyle {
        paragraph_gap: rems(0.5),
        heading_font_size: Some(std::sync::Arc::new(|level, base| match level {
            1 => base * 1.35,
            2 => base * 1.2,
            3 => base * 1.1,
            _ => base,
        })),
        highlight_theme: theme.highlight_theme.clone(),
        code_block: gpui_kit::StyleRefinement::default().font_family(fonts.mono.clone()),
        ..TextViewStyle::default()
    }
}

fn render_tsp_markdown(
    surface_id: &str,
    node: &RenderedNode,
    text: &str,
    ctx: &RenderCtx<'_>,
) -> AnyElement {
    use crate::ui::markdown_safety::{
        MarkdownImagePolicy, block_remote_images, sanitize_markdown, with_markdown_safety,
    };
    use lyrel_ui_base::i18n::{L10nKey, t};

    if text.trim().is_empty() {
        return div().into_any_element();
    }
    let safe = sanitize_markdown(text, "image");
    let streaming = node
        .p
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let controlling = ctx.controlling;
    let cwd = ctx.env.cwd.clone();
    let on_open_path = ctx.env.on_open_path.clone();
    let view = TextView::markdown(
        ElementId::Name(SharedString::from(format!(
            "tsp-md-{surface_id}-{}",
            node.id
        ))),
        safe,
    )
    .style(tsp_markdown_style(ctx.theme, &ctx.fonts))
    .font_family(ctx.fonts.base.clone())
    .inline_code_style(gpui_kit::StyleRefinement::default().font_family(ctx.fonts.mono.clone()))
    .selectable(true)
    .scrollable(false)
    .stream_fade(streaming)
    .image_source(block_remote_images)
    .on_link_click(move |url, _, window, cx| {
        if !controlling {
            return;
        }
        let raw = url.as_ref();
        if raw == "#" || raw.is_empty() {
            return;
        }
        links::handle_markdown_link(raw, cwd.as_deref(), on_open_path.as_ref(), window, cx);
    })
    .link_tooltip(|url, window, cx| {
        let raw = url.as_ref();
        let text = match links::classify_tsp_link(raw, None) {
            TspLinkTarget::Web(_) => format!("{}\n{raw}", t(L10nKey::BrowserOpenExternal)),
            TspLinkTarget::WorkspacePath(_) | TspLinkTarget::Rejected => raw.to_owned(),
        };
        links::build_link_tooltip(&text, window, cx)
    });
    with_markdown_safety(view, MarkdownImagePolicy::BlockRemote).into_any_element()
}

fn format_elapsed_ms(ms: i64) -> String {
    let abs = ms.unsigned_abs();
    let secs = abs / 1000;
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m{:02}s", secs / 60, secs % 60)
    }
}

fn image_prop_px(node: &RenderedNode, primary: &str, alias: &str, max: f32) -> Option<Pixels> {
    node.p
        .get(primary)
        .or_else(|| node.p.get(alias))
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(|value| px((value as f32).min(max)))
}

/// Renders an `image` node natively via `gpui_kit::img(...)` once its blob has
/// been fetched and decoded off the render path, preserving `builtin: "omp"`
/// and accessible `alt` loading/error fallbacks. Never reads local paths.
fn render_image_node(
    surface_id: &str,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
    elem_id: ElementId,
) -> AnyElement {
    let theme = ctx.theme;
    let builtin = node.p.get("builtin").and_then(Value::as_str);
    let alt = node
        .p
        .get("alt")
        .and_then(Value::as_str)
        .unwrap_or(if builtin == Some("omp") {
            "omp"
        } else {
            "[image]"
        });
    if builtin == Some("omp") {
        return div()
            .id(elem_id)
            .test_support()
            .role(gpui_kit::Role::Image)
            .aria_label(alt.to_owned())
            .size_9()
            .rounded_md()
            .bg(theme.secondary)
            .border_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .justify_center()
            .text_lg()
            .font_weight(FontWeight::BOLD)
            .text_color(theme.foreground)
            .child("π")
            .into_any_element();
    }
    let state = ctx.store.image_state(surface_id, &node.id);
    match state {
        Some(TspImageState::Ready(image)) => {
            // `Img` in gpui-fast does not forward AccessKit role/label itself,
            // so a sized wrapper carries the accessible image semantics while
            // `gpui_kit::img` paints the decoded `RenderImage` with Contain fit.
            let size = image.size(0);
            let natural_w = (size.width.0 as f32).max(1.0);
            let natural_h = (size.height.0 as f32).max(1.0);
            let explicit_w = image_prop_px(node, "w", "width", 480.).map(f32::from);
            let explicit_h = image_prop_px(node, "h", "height", 320.).map(f32::from);
            let (mut w, mut h) = match (explicit_w, explicit_h) {
                (Some(w), Some(h)) => (w, h),
                (Some(w), None) => (w, w * natural_h / natural_w),
                (None, Some(h)) => (h * natural_w / natural_h, h),
                (None, None) => (natural_w, natural_h),
            };
            let scale = (480.0 / w).min(320.0 / h).min(1.0);
            w *= scale;
            h *= scale;
            div()
                .id(elem_id)
                .test_support()
                .role(gpui_kit::Role::Image)
                .aria_label(alt.to_owned())
                .w(px(w))
                .h(px(h))
                .flex_shrink_0()
                .child(
                    gpui_kit::img(image.clone())
                        .object_fit(ObjectFit::Contain)
                        .size_full(),
                )
                .into_any_element()
        }
        Some(TspImageState::Loading) => div()
            .id(elem_id)
            .test_support()
            .role(gpui_kit::Role::Image)
            .aria_label(alt.to_owned())
            .px_2()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(theme.border)
            .bg(theme.muted.opacity(0.25))
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(format!("{alt} …"))
            .into_any_element(),
        state => {
            let failed = matches!(state, Some(TspImageState::Failed));
            div()
                .id(elem_id)
                .test_support()
                .role(gpui_kit::Role::Image)
                .aria_label(alt.to_owned())
                .px_2()
                .py_1()
                .rounded_sm()
                .border_1()
                .border_color(if failed {
                    theme.danger.opacity(0.5)
                } else {
                    theme.border
                })
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(alt.to_owned())
                .into_any_element()
        }
    }
}

#[allow(clippy::only_used_in_recursion)]
pub(super) fn render_node(
    surface_id: &str,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
    cx: &App,
) -> AnyElement {
    render_node_in(surface_id, node, None, ctx, cx)
}

#[allow(clippy::only_used_in_recursion)]
pub(super) fn render_node_in(
    surface_id: &str,
    node: &RenderedNode,
    scroll_owner: Option<&ScrollContainer>,
    ctx: &RenderCtx<'_>,
    cx: &App,
) -> AnyElement {
    if is_node_hidden(node) {
        return div().into_any_element();
    }
    let theme = ctx.theme;
    let controlling = ctx.controlling;
    let on_event = ctx.on_event.clone();
    let role = node
        .p
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let elem_id = ElementId::Name(SharedString::from(format!("tsp-{surface_id}-{}", node.id)));
    let grow = node
        .p
        .get("grow")
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_bool().map(|b| if b { 1.0 } else { 0.0 }))
        })
        .is_some_and(|g| g > 0.0);
    let child_owner = scroll_owner;

    match node.k.as_str() {
        "lyrel.markdown" => {
            let mut box_el = div()
                .id(elem_id)
                .w_full()
                .p_2()
                .rounded_sm()
                .border_1()
                .border_color(theme.border)
                .bg(theme.background);
            if let Some(view) = ctx.store.markdown_view(surface_id, &node.id) {
                box_el = box_el.child(view.clone());
            } else {
                let text = node
                    .p
                    .get("markdown")
                    .or_else(|| node.p.get("md"))
                    .or_else(|| node.p.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                box_el = box_el.child(render_tsp_markdown(surface_id, node, text, ctx));
            }
            with_node_context_menu(box_el, surface_id, node, ctx)
        }
        "lyrel.ast_diff" => render_ast_diff_card(surface_id, node, ctx),
        "row" | "buttons" | "status" => {
            let gap = gap_length(
                node.p.get("gap").and_then(Value::as_str),
                rems(0.375).into(),
            );
            let mut row = track_scroll_children(div(), surface_id, 0, &node.c, child_owner, ctx)
                .id(elem_id)
                .test_support()
                .flex()
                .flex_row()
                .gap(gap)
                .when(grow, |d| d.flex_1())
                .when(
                    node.p.get("wrap").and_then(Value::as_bool) == Some(true),
                    |d| d.flex_wrap(),
                );
            row = match node.p.get("align").and_then(Value::as_str) {
                Some("start") => row.items_start(),
                Some("end") => row.items_end(),
                _ => row.items_center(),
            };
            row = match node.p.get("justify").and_then(Value::as_str) {
                Some("center") => row.justify_center(),
                Some("end") => row.justify_end(),
                Some("between") => row.justify_between(),
                _ => row,
            };
            if role == "omp.composer.model" {
                row = row
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .bg(theme.secondary.opacity(0.65));
            } else if role == "omp.composer.bar" {
                row = row.w_full().pt_1();
            } else if role == "omp.composer.line" {
                row = row.w_full();
            }
            row = wire_click_action(row, surface_id, node, ctx);
            for child in &node.c {
                if !is_node_hidden(child) {
                    row = row.child(render_node_in(surface_id, child, child_owner, ctx, cx));
                }
            }
            with_node_context_menu(row, surface_id, node, ctx)
        }
        "tabs" => widgets::render_tabs(surface_id, elem_id, node, child_owner, ctx, cx),
        "col" => {
            let gap = gap_length(node.p.get("gap").and_then(Value::as_str), rems(0.25).into());
            let is_composer = role == "omp.editor"
                || node.p.get("composerPart").and_then(Value::as_str) == Some("composer");
            let mut col = track_scroll_children(div(), surface_id, 0, &node.c, child_owner, ctx)
                .id(elem_id)
                .w_full()
                .flex()
                .flex_col()
                .gap(gap)
                .when(grow, |d| d.flex_1());
            if is_composer {
                col = col
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary.opacity(0.45))
                    .gap_2();
            }
            col = wire_click_action(col, surface_id, node, ctx);
            for child in &node.c {
                if !is_node_hidden(child) {
                    col = col.child(render_node_in(surface_id, child, child_owner, ctx, cx));
                }
            }
            with_node_context_menu(col, surface_id, node, ctx)
        }
        "scroll" => {
            let gap = gap_length(node.p.get("gap").and_then(Value::as_str), rems(0.25).into());
            let container = ScrollContainer::Node(surface_id.to_owned(), node.id.clone());
            let handle = ctx.store.node_scroll_handle(surface_id, &node.id);
            let pinned = node
                .p
                .get("pinned")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || node.p.get("stick").and_then(Value::as_str) == Some("end");
            if pinned && handle.offset().y >= -handle.max_offset().y {
                handle.scroll_to_bottom();
            }
            let direct_children: Vec<(String, String)> = node
                .c
                .iter()
                .filter(|n| !is_node_hidden(n))
                .map(|n| (surface_id.to_owned(), n.id.clone()))
                .collect();
            let mut col = track_scroll_container(div(), &container, &direct_children, ctx)
                .id(elem_id)
                .w_full()
                .max_h(rems(20.0))
                .overflow_y_scroll()
                .track_scroll(&handle)
                .test_support()
                .flex()
                .flex_col()
                .gap(gap)
                .when(grow, |d| d.flex_1().min_h_0())
                .when(!grow, |d| d.flex_none());
            col = wire_click_action(col, surface_id, node, ctx);
            for child in &node.c {
                if !is_node_hidden(child) {
                    col = col.child(render_node_in(surface_id, child, Some(&container), ctx, cx));
                }
            }
            let col = col.child(Scrollbar::vertical(&handle).id(ElementId::Name(
                SharedString::from(format!("tsp-scrollbar-{surface_id}-{}", node.id)),
            )));
            with_node_context_menu(col, surface_id, node, ctx)
        }
        "card" | "section" | "overlay" | "tool" | "agent" | "checklist" | "message" | "block" => {
            let is_welcome = role == "omp.welcome"
                || node.p.get("chatPart").and_then(Value::as_str) == Some("welcome");
            let is_overlay = node.k == "overlay";
            let is_section = node.k == "section";
            let tone = tone_color(node.p.get("tone").and_then(Value::as_str), theme);
            let default_collapsed = node
                .p
                .get("collapsed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let collapsible = node
                .p
                .get("collapsible")
                .and_then(Value::as_bool)
                .unwrap_or(matches!(node.k.as_str(), "section" | "tool" | "agent"));
            let collapsed = if collapsible {
                ctx.store
                    .is_node_collapsed(surface_id, &node.id, default_collapsed)
            } else {
                false
            };

            let head_el = node
                .p
                .get("head")
                .or_else(|| node.p.get("title"))
                .or_else(|| node.p.get("name"))
                .and_then(|v| {
                    render_head_value(v, tone.unwrap_or(theme.foreground), theme, &ctx.fonts, cx)
                });
            let status_str = node.p.get("status").and_then(Value::as_str);
            let has_header = head_el.is_some() || status_str.is_some();
            let body_text = if !collapsed {
                node.p
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty())
            } else {
                None
            };
            let tool_confirm = interactions::render_tool_confirm(surface_id, node, ctx);
            let prefix_count = usize::from(has_header)
                + usize::from(body_text.is_some())
                + usize::from(tool_confirm.is_some());
            let rendered_children: &[RenderedNode] = if collapsed { &[] } else { &node.c };

            let overlay_container =
                is_overlay.then(|| ScrollContainer::Node(surface_id.to_owned(), node.id.clone()));
            let card_owner = overlay_container.as_ref().or(scroll_owner);
            let overlay_handle = overlay_container
                .as_ref()
                .map(|_| ctx.store.node_scroll_handle(surface_id, &node.id));

            let card_div = if let Some(container) = &overlay_container {
                let direct_children: Vec<(String, String)> = rendered_children
                    .iter()
                    .filter(|n| !is_node_hidden(n))
                    .map(|n| (surface_id.to_owned(), n.id.clone()))
                    .collect();
                track_scroll_container(div(), container, &direct_children, ctx)
            } else {
                track_scroll_children(
                    div(),
                    surface_id,
                    prefix_count,
                    rendered_children,
                    scroll_owner,
                    ctx,
                )
            };

            let mut card = card_div
                .id(elem_id)
                .test_support()
                .role(Role::Group)
                .flex()
                .flex_col()
                .gap_1p5()
                .when(!is_welcome && !is_overlay, |d| d.w_full())
                .when(is_welcome, |d| {
                    d.items_center().gap_3().py_4().max_w(rems(32.5))
                })
                .when_some(overlay_handle.clone(), |d, handle| {
                    d.min_w(rems(20.0))
                        .max_w(rems(40.0))
                        .max_h(rems(32.5))
                        .overflow_y_scroll()
                        .track_scroll(&handle)
                        .p_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(tone.unwrap_or(theme.border))
                        .bg(theme.popover)
                })
                .when(!is_welcome && !is_overlay && !is_section, |d| {
                    d.p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(tone.unwrap_or(theme.border))
                        .bg(theme.secondary.opacity(0.3))
                })
                .when(is_section, |d| {
                    d.pl_2()
                        .border_l_2()
                        .border_color(tone.unwrap_or(theme.border))
                });

            if has_header {
                let mut hdr = div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "tsp-hdr-{surface_id}-{}",
                        node.id
                    ))))
                    .test_support()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2();
                let mut left = div().flex().flex_row().items_center().gap_1p5();
                if collapsible {
                    left = left.child(widgets::render_collapsible_chevron(
                        collapsed,
                        theme.muted_foreground,
                    ));
                }
                if let Some(h) = head_el {
                    left = left.child(h);
                }
                hdr = hdr.child(left);
                if let Some(st) = status_str {
                    hdr = hdr.child(widgets::render_status_tag(st));
                }
                if collapsible && controlling {
                    let sf = surface_id.to_owned();
                    let nid = node.id.clone();
                    let fold_sink = ctx.on_fold.clone();
                    let ev_sink = on_event.clone();
                    let next_collapsed = !collapsed;
                    hdr = hdr.on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        if let Some(ref f) = fold_sink {
                            f(sf.clone(), nid.clone(), default_collapsed, cx);
                        }
                        ev_sink(
                            sf.clone(),
                            json!({
                                "ev": "toggle",
                                "sf": sf,
                                "id": nid,
                                "collapsed": next_collapsed,
                            }),
                        );
                    });
                }
                card = card.child(hdr);
            }

            if let Some(confirm) = tool_confirm {
                card = card.child(confirm);
            }

            if !collapsed {
                if let Some(text) = body_text {
                    card = card.child(
                        div()
                            .text_sm()
                            .text_color(theme.foreground)
                            .child(text.to_owned()),
                    );
                }
                for child in &node.c {
                    if !is_node_hidden(child) {
                        card = card.child(render_node_in(surface_id, child, card_owner, ctx, cx));
                    }
                }
                if let Some(foot) = node.p.get("foot").and_then(|v| {
                    render_head_value(v, theme.muted_foreground, theme, &ctx.fonts, cx)
                }) {
                    card = card.child(div().pt_1().child(foot));
                }
            }
            if let Some(handle) = overlay_handle {
                card = card.child(Scrollbar::vertical(&handle).id(ElementId::Name(
                    SharedString::from(format!("tsp-scrollbar-{surface_id}-{}", node.id)),
                )));
            }
            if is_overlay {
                return wire_overlay_card(card, surface_id, node, ctx, cx);
            }
            with_node_context_menu(card, surface_id, node, ctx)
        }
        "text" => {
            let large = role == "omp.welcome.wordmark";
            let color = tone_color(node.p.get("tone").and_then(Value::as_str), theme)
                .unwrap_or(theme.foreground);
            let mut el = div().id(elem_id).test_support().when(grow, |d| d.flex_1());
            el = wire_click_action(el, surface_id, node, ctx);
            el = widgets::with_tooltip(el, node);
            if let Some(spans) = node.p.get("spans").and_then(Value::as_array)
                && !spans.is_empty()
            {
                let el = el.child(render_spans_array(
                    spans, color, large, theme, &ctx.fonts, cx,
                ));
                with_node_context_menu(el, surface_id, node, ctx)
            } else {
                let text = node
                    .p
                    .get("text")
                    .or_else(|| node.p.get("label"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let el = el
                    .when(large, |d| d.text_xl().font_weight(FontWeight::BOLD))
                    .when(!large, |d| d.text_sm())
                    .text_color(color)
                    .child(text.to_owned())
                    .test_text(text.to_owned());
                with_node_context_menu(el, surface_id, node, ctx)
            }
        }
        "md" => {
            let text = node
                .p
                .get("text")
                .or_else(|| node.p.get("markdown"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let el = div()
                .id(elem_id)
                .test_support()
                .w_full()
                .child(render_tsp_markdown(surface_id, node, text, ctx));
            with_node_context_menu(el, surface_id, node, ctx)
        }
        "code" => super::code_view::render_code_block(surface_id, elem_id, node, ctx, cx),
        "diff" => super::code_view::render_diff_block(surface_id, elem_id, node, ctx, cx),
        "ansi" | "rows" => {
            let raw = if let Some(s) = node.p.get("text").and_then(Value::as_str) {
                s.to_owned()
            } else if let Some(arr) = node.p.get("lines").and_then(Value::as_array) {
                arr.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                String::new()
            };
            let clean = strip_ansi_escapes(&raw);
            let el = apply_node_font(
                div()
                    .id(elem_id)
                    .test_support()
                    .w_full()
                    .p_2()
                    .rounded_sm()
                    .bg(theme.secondary.opacity(0.35))
                    .text_xs()
                    .text_color(theme.foreground),
                node,
                &ctx.fonts,
            )
            .child(clean);
            with_node_context_menu(el, surface_id, node, ctx)
        }
        "editor" | "input" => {
            let text = node
                .p
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let placeholder = node
                .p
                .get("placeholder")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let is_focused = ctx.focused == Some(node.id.as_str());
            let cursor_utf16 = node.p.get("cursor").and_then(Value::as_u64).unwrap_or(0) as usize;
            let sf = surface_id.to_owned();
            let nid = node.id.clone();

            let mut box_el = apply_node_font(
                div()
                    .id(elem_id)
                    .test_support()
                    .w_full()
                    .min_h_7()
                    .px_1()
                    .py_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .text_sm()
                    .cursor_text()
                    .when(controlling, |d| {
                        d.on_mouse_down(MouseButton::Left, move |_, _, _| {
                            on_event(
                                sf.clone(),
                                json!({
                                    "ev": "focus",
                                    "sf": sf,
                                    "id": nid,
                                }),
                            );
                        })
                    }),
                node,
                &ctx.fonts,
            );

            if text.is_empty() {
                if is_focused {
                    box_el = box_el.child(div().w_0p5().h_4().mr_0p5().bg(theme.primary));
                }
                box_el = box_el.child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(placeholder.to_owned()),
                );
            } else if is_focused {
                let units: Vec<u16> = text.encode_utf16().collect();
                let split = cursor_utf16.min(units.len());
                let before = String::from_utf16_lossy(&units[..split]);
                let after = String::from_utf16_lossy(&units[split..]);
                box_el = box_el
                    .child(div().text_color(theme.foreground).child(before))
                    .child(div().w_0p5().h_4().bg(theme.primary))
                    .child(div().text_color(theme.foreground).child(after));
            } else {
                box_el = box_el.child(div().text_color(theme.foreground).child(text.to_owned()));
            }
            with_node_context_menu(box_el, surface_id, node, ctx)
        }
        "meter" | "progress" => widgets::render_progress_or_meter(surface_id, elem_id, node, ctx),
        "table" => {
            let cols = node
                .p
                .get("cols")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let rows = node
                .p
                .get("rows")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let mut tbl = div()
                .id(elem_id)
                .w_full()
                .flex()
                .flex_col()
                .rounded_sm()
                .border_1()
                .border_color(theme.border)
                .overflow_hidden()
                .text_xs();
            if !cols.is_empty() {
                let mut hdr = div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .px_2()
                    .py_1()
                    .bg(theme.secondary.opacity(0.7))
                    .border_b_1()
                    .border_color(theme.border)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground);
                for col in cols {
                    let right = col.get("align").and_then(Value::as_str) == Some("right");
                    let head_el = col
                        .get("head")
                        .or_else(|| col.get("label"))
                        .or_else(|| col.get("key"))
                        .and_then(|v| {
                            render_head_value(v, theme.muted_foreground, theme, &ctx.fonts, cx)
                        })
                        .unwrap_or_else(|| div().into_any_element());
                    hdr = hdr.child(
                        div()
                            .flex_1()
                            .flex()
                            .when(right, |d| d.justify_end())
                            .child(head_el),
                    );
                }
                tbl = tbl.child(hdr);
            }
            for (r_idx, row_val) in rows.iter().enumerate() {
                let mut r_el = div()
                    .id(table_row_element_id(surface_id, &node.id, row_val, r_idx))
                    .test_support()
                    .w_full()
                    .flex()
                    .flex_row()
                    .px_2()
                    .py_1()
                    .when(r_idx > 0, |d| {
                        d.border_t_1().border_color(theme.border.opacity(0.5))
                    })
                    .text_color(theme.foreground);
                if let Some(obj) = row_val.as_object() {
                    let cells_map = obj.get("cells").and_then(Value::as_object).unwrap_or(obj);
                    for col in cols {
                        let key = col.get("key").and_then(Value::as_str).unwrap_or_default();
                        let right = col.get("align").and_then(Value::as_str) == Some("right");
                        let cell_el = match cells_map.get(key) {
                            Some(Value::Array(spans)) => render_spans_array(
                                spans,
                                theme.foreground,
                                false,
                                theme,
                                &ctx.fonts,
                                cx,
                            ),
                            Some(Value::String(s)) => div().child(s.clone()).into_any_element(),
                            Some(Value::Null) | None => div().into_any_element(),
                            Some(other) => div().child(other.to_string()).into_any_element(),
                        };
                        r_el = r_el.child(
                            div()
                                .flex_1()
                                .flex()
                                .when(right, |d| d.justify_end())
                                .child(cell_el),
                        );
                    }
                } else if let Some(arr) = row_val.as_array() {
                    for cell in arr {
                        let text = match cell {
                            Value::String(s) => s.clone(),
                            Value::Null => String::new(),
                            other => other.to_string(),
                        };
                        r_el = r_el.child(div().flex_1().child(text));
                    }
                }
                tbl = tbl.child(r_el);
            }
            with_node_context_menu(tbl, surface_id, node, ctx)
        }
        "kv" => widgets::render_kv(surface_id, elem_id, node, ctx, cx),
        "stats" => {
            let items = node
                .p
                .get("items")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let mut row = div()
                .id(elem_id)
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_3();
            for item in items {
                let label = item
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let value = item
                    .get("value")
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default();
                let tone = tone_color(item.get("tone").and_then(Value::as_str), theme)
                    .unwrap_or(theme.foreground);
                row = row.child(
                    div()
                        .px_2p5()
                        .py_1p5()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.secondary.opacity(0.35))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(label.to_owned()),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tone)
                                .child(value),
                        ),
                );
            }
            with_node_context_menu(row, surface_id, node, ctx)
        }
        "icon" => widgets::render_named_icon(surface_id, elem_id, node, ctx),
        "image" => render_image_node(surface_id, node, ctx, elem_id),
        "effort" => widgets::render_effort(surface_id, elem_id, node, ctx),
        "spinner" | "shimmer" => widgets::render_spinner_or_shimmer(elem_id, node, ctx),
        "elapsed" => {
            let age = node.p.get("age").and_then(Value::as_i64).unwrap_or(0);
            let el = div()
                .id(elem_id)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format_elapsed_ms(age));
            with_node_context_menu(el, surface_id, node, ctx)
        }
        "kbd" => widgets::render_kbd(surface_id, elem_id, node, ctx, cx),
        "rule" => widgets::render_rule(elem_id),
        "spacer" => {
            let h = gap_length(node.p.get("size").and_then(Value::as_str), rems(0.5).into());
            with_node_context_menu(div().id(elem_id).h(h), surface_id, node, ctx)
        }
        "button" => {
            let label = node
                .p
                .get("text")
                .or_else(|| node.p.get("label"))
                .and_then(Value::as_str)
                .unwrap_or("Action")
                .to_owned();
            let raw_act = extract_click_action(node)
                .or_else(|| {
                    node.p
                        .get("act")
                        .or_else(|| node.p.get("action"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "click".to_owned());
            let variant = node.p.get("variant").and_then(Value::as_str);
            let sf = surface_id.to_owned();
            let nid = node.id.clone();
            let mut btn = Button::new(elem_id).xsmall().label(label);
            btn = match variant {
                Some("primary") => btn.primary(),
                Some("danger") => btn.danger(),
                Some("ghost") => btn.ghost(),
                _ => btn.outline(),
            };
            let open_target = links::resolve_node_open(node, ctx.env.cwd.as_deref());
            if controlling {
                if let Some((_, target)) = open_target {
                    let on_open_path = ctx.env.on_open_path.clone();
                    btn = btn.on_click(move |_, window, cx| {
                        links::execute_tsp_open(&target, on_open_path.as_ref(), window, cx);
                    });
                } else if raw_act == "copy" {
                    let source = super::menu::raw_node_source(node);
                    let ui = ctx.store.ui.clone();
                    btn = btn.on_click(move |_, window, cx| {
                        if !source.is_empty() {
                            super::menu::copy_raw_source(&source, &sf, &nid, &ui, window, cx);
                        }
                    });
                } else {
                    btn = btn.on_click(move |_, _, _| {
                        on_event(sf.clone(), build_action_event(&sf, &nid, &raw_act));
                    });
                }
            }
            if let Some((tip, is_web)) = links::button_open_affordances(node, ctx) {
                if let Some(tip) = tip {
                    btn = btn.tooltip(tip);
                }
                if is_web {
                    btn = btn.cursor(gpui_kit::CursorStyle::PointingHand);
                }
            }
            with_node_context_menu(btn, surface_id, node, ctx)
        }
        "list" | "picker" => {
            interactions::render_list_or_picker(surface_id, elem_id, node, child_owner, ctx, cx)
        }
        "item" => interactions::render_item_node(surface_id, node, child_owner, None, ctx, cx),
        "toast" => widgets::render_toast(surface_id, elem_id, node, child_owner, ctx, cx),
        "badge" | "seg" => widgets::render_badge_or_seg(surface_id, elem_id, node, ctx, cx),
        "el" => {
            let tag = node.p.get("tag").and_then(Value::as_str).unwrap_or("div");
            match tag {
                "button" => {
                    let label = node
                        .p
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("Button")
                        .to_owned();
                    let raw_act = extract_click_action(node).unwrap_or_else(|| "click".to_owned());
                    let sf = surface_id.to_owned();
                    let nid = node.id.clone();
                    let mut btn = Button::new(elem_id).xsmall().outline().label(label);
                    let open_target = links::resolve_node_open(node, ctx.env.cwd.as_deref());
                    if controlling {
                        if let Some((_, target)) = open_target {
                            let on_open_path = ctx.env.on_open_path.clone();
                            btn = btn.on_click(move |_, window, cx| {
                                links::execute_tsp_open(&target, on_open_path.as_ref(), window, cx);
                            });
                        } else if raw_act == "copy" {
                            let source = super::menu::raw_node_source(node);
                            let ui = ctx.store.ui.clone();
                            btn = btn.on_click(move |_, window, cx| {
                                if !source.is_empty() {
                                    super::menu::copy_raw_source(
                                        &source, &sf, &nid, &ui, window, cx,
                                    );
                                }
                            });
                        } else {
                            btn = btn.on_click(move |_, _, _| {
                                on_event(sf.clone(), build_action_event(&sf, &nid, &raw_act));
                            });
                        }
                    }
                    if let Some((tip, is_web)) = links::button_open_affordances(node, ctx) {
                        if let Some(tip) = tip {
                            btn = btn.tooltip(tip);
                        }
                        if is_web {
                            btn = btn.cursor(gpui_kit::CursorStyle::PointingHand);
                        }
                    }
                    with_node_context_menu(btn, surface_id, node, ctx)
                }
                "input" => widgets::render_el_input(surface_id, elem_id, node, ctx),
                "tr" => {
                    let mut row =
                        track_scroll_children(div(), surface_id, 0, &node.c, child_owner, ctx)
                            .id(elem_id)
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .py_0p5();
                    for child in &node.c {
                        if !is_node_hidden(child) {
                            row =
                                row.child(render_node_in(surface_id, child, child_owner, ctx, cx));
                        }
                    }
                    with_node_context_menu(row, surface_id, node, ctx)
                }
                "td" | "th" => {
                    let text = node
                        .p
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let prefix_count = usize::from(!text.is_empty());
                    let mut cell = track_scroll_children(
                        div(),
                        surface_id,
                        prefix_count,
                        &node.c,
                        child_owner,
                        ctx,
                    )
                    .id(elem_id)
                    .flex_1()
                    .text_xs()
                    .when(tag == "th", |d| {
                        d.font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                    })
                    .when(tag == "td", |d| d.text_color(theme.foreground));
                    if !text.is_empty() {
                        cell = cell.child(text.to_owned());
                    }
                    for child in &node.c {
                        if !is_node_hidden(child) {
                            cell =
                                cell.child(render_node_in(surface_id, child, child_owner, ctx, cx));
                        }
                    }
                    with_node_context_menu(cell, surface_id, node, ctx)
                }
                "label" => {
                    let has_text = node
                        .p
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|t| !t.is_empty());
                    let mut row = track_scroll_children(
                        div(),
                        surface_id,
                        usize::from(has_text),
                        &node.c,
                        child_owner,
                        ctx,
                    )
                    .id(elem_id)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .text_sm()
                    .text_color(theme.foreground);
                    if let Some(text) = node.p.get("text").and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        row = row.child(text.to_owned());
                    }
                    for child in &node.c {
                        if !is_node_hidden(child) {
                            row =
                                row.child(render_node_in(surface_id, child, child_owner, ctx, cx));
                        }
                    }
                    with_node_context_menu(row, surface_id, node, ctx)
                }
                "hr" => widgets::render_rule(elem_id),
                _ => {
                    let text = node
                        .p
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let prefix_count = usize::from(!text.is_empty());
                    let mut el = apply_node_font(
                        track_scroll_children(
                            div(),
                            surface_id,
                            prefix_count,
                            &node.c,
                            child_owner,
                            ctx,
                        )
                        .id(elem_id),
                        node,
                        &ctx.fonts,
                    )
                    .flex()
                    .when(
                        matches!(tag, "span" | "a" | "code" | "strong" | "em"),
                        |d| d.flex_row().items_center(),
                    )
                    .when(
                        !matches!(tag, "span" | "a" | "code" | "strong" | "em"),
                        |d| d.flex_col().gap_1(),
                    )
                    .text_sm()
                    .text_color(theme.foreground);
                    el = wire_click_action(el, surface_id, node, ctx);
                    if !text.is_empty() {
                        el = el.child(text.to_owned());
                    }
                    for child in &node.c {
                        if !is_node_hidden(child) {
                            el = el.child(render_node_in(surface_id, child, child_owner, ctx, cx));
                        }
                    }
                    with_node_context_menu(el, surface_id, node, ctx)
                }
            }
        }
        _ => {
            let text = node
                .p
                .get("text")
                .or_else(|| node.p.get("label"))
                .or_else(|| node.p.get("value"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let prefix_count = usize::from(!text.is_empty());
            let mut el =
                track_scroll_children(div(), surface_id, prefix_count, &node.c, child_owner, ctx)
                    .id(elem_id)
                    .text_sm()
                    .text_color(theme.foreground);
            el = wire_click_action(el, surface_id, node, ctx);
            if !text.is_empty() {
                el = el.child(text.to_owned());
            }
            for child in &node.c {
                if !is_node_hidden(child) {
                    el = el.child(render_node_in(surface_id, child, child_owner, ctx, cx));
                }
            }
            with_node_context_menu(el, surface_id, node, ctx)
        }
    }
}
