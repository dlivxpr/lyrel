//! GPUI node rendering and interaction wiring for TSP surfaces and Plugin Blocks.

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::{
    AnyElement, App, DefiniteLength, ElementId, FontWeight, Hsla, InteractiveElement as _,
    IntoElement as _, MouseButton, ObjectFit, ParentElement as _, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, TestSupportExt as _, div,
    prelude::FluentBuilder as _, px, relative, rems,
};
use serde_json::{Value, json};

use super::TspImageState;
use super::patch::{PatchActionSink, render_ast_diff_card};
use super::store::{
    NodeFoldSink, RenderedNode, SurfaceEventSink, TspSurfaceStore, parse_safe_plugin_nodes,
};

/// Renders a `host.luau` `Plugin` Block's `SAFE_KINDS`-constrained TSP node tree
/// directly on the workspace canvas using the existing GPUI TSP renderer.
pub(crate) fn render_plugin_tsp_nodes(
    block_surface_id: &str,
    raw_nodes: &[Value],
    interactive: bool,
    on_event: SurfaceEventSink,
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
        theme,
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
    pub(super) theme: &'a gpui_kit::component::Theme,
}

pub(super) fn is_node_hidden(node: &RenderedNode) -> bool {
    node.p.get("hidden").and_then(Value::as_bool) == Some(true)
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

fn tone_color(tone: Option<&str>, theme: &gpui_kit::component::Theme) -> Option<Hsla> {
    match tone {
        Some("accent") | Some("primary") => Some(theme.primary),
        Some("success") | Some("ok") | Some("done") => Some(theme.success),
        Some("warn") | Some("warning") | Some("pending") | Some("running") => Some(theme.warning),
        Some("danger") | Some("error") | Some("err") | Some("failed") | Some("bad") => {
            Some(theme.danger)
        }
        Some("info") => Some(theme.info),
        Some("muted") | Some("dim") | Some("subtle") => Some(theme.muted_foreground),
        _ => None,
    }
}

fn format_kbd_key(key: &str) -> String {
    match key.to_ascii_lowercase().as_str() {
        "enter" | "return" => "⏎".to_owned(),
        "esc" | "escape" => "Esc".to_owned(),
        "tab" => "⇥".to_owned(),
        "shift" => "⇧".to_owned(),
        "ctrl" | "control" => "Ctrl".to_owned(),
        "alt" | "option" => "Alt".to_owned(),
        "meta" | "cmd" | "command" => "⌘".to_owned(),
        "space" => "Space".to_owned(),
        "backspace" => "⌫".to_owned(),
        "delete" | "del" => "⌦".to_owned(),
        "up" | "arrowup" => "↑".to_owned(),
        "down" | "arrowdown" => "↓".to_owned(),
        "left" | "arrowleft" => "←".to_owned(),
        "right" | "arrowright" => "→".to_owned(),
        other => other.to_owned(),
    }
}

fn icon_glyph(name: &str) -> &'static str {
    match name {
        "lightbulb" | "tip" => "💡",
        "chev" | "chevron-down" | "caret-down" => "▾",
        "chevron-right" | "caret-right" => "▸",
        "chevron-up" => "▴",
        "chevron-left" => "◂",
        "check" | "done" | "ok" => "✓",
        "x" | "close" | "error" | "failed" => "✕",
        "warning" | "warn" | "alert" => "▲",
        "info" => "ℹ",
        "search" => "⌕",
        "branch" | "git-branch" => "⎇",
        "file" | "doc" => "📄",
        "folder" | "dir" => "📁",
        "terminal" | "shell" => "❯_",
        "gear" | "settings" => "⚙",
        "play" | "run" => "▶",
        "stop" => "■",
        "plus" | "add" => "+",
        "minus" => "−",
        "copy" => "⧉",
        "send" => "↵",
        "clock" | "time" => "◷",
        "sparkles" | "star" => "✦",
        "lock" => "🔒",
        "link" | "external" => "↗",
        _ => "•",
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

fn build_action_event(surface_id: &str, node_id: &str, raw_act: &str) -> Value {
    let (act, val) = split_action(raw_act);
    let mut ev = json!({
        "ev": "action",
        "sf": surface_id,
        "id": node_id,
        "act": act,
    });
    if let Some(v) = val
        && let Some(obj) = ev.as_object_mut()
    {
        obj.insert("value".into(), Value::String(v.to_owned()));
    }
    ev
}

/// Wires a TSP `actions.click` handler while keeping the native desktop default
/// arrow cursor (pointing-hand cursors are reserved for external links).
pub(super) fn wire_click_action<E>(
    el: E,
    surface_id: &str,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
) -> E
where
    E: gpui_kit::InteractiveElement + gpui_kit::Styled + gpui_kit::prelude::FluentBuilder,
{
    let Some(click_act) = extract_click_action(node) else {
        return el;
    };
    let sf = surface_id.to_owned();
    let nid = node.id.clone();
    let on_event = ctx.on_event.clone();
    let controlling = ctx.controlling;
    el.hover(|d| d.opacity(0.85)).when(controlling, |d| {
        d.on_mouse_down(MouseButton::Left, move |_, _, _| {
            on_event(sf.clone(), build_action_event(&sf, &nid, &click_act));
        })
    })
}

fn normalize_pua_icon_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let code = ch as u32;
        let is_pua = (0xE000..=0xF8FF).contains(&code)
            || (0xF0000..=0xFFFFD).contains(&code)
            || (0x100000..=0x10FFFD).contains(&code);
        if !is_pua {
            out.push(ch);
            continue;
        }
        // Map common Nerd Font PUA codepoints used by `omp` to crisp Unicode symbols
        // so UI fonts without Nerd Font glyphs never draw tofu boxes.
        let replacement = match code {
            0xF0636 => "⇧", // nf-md-apple_keyboard_shift
            0xF0312 => "⇥", // nf-md-keyboard_tab
            0xF067A => "$", // nf-md-currency_usd / session cost
            0xF0156 => "●",
            0xF012C => "✓",
            0xF0159 => "✕",
            0xF0026 => "▲",
            0xF02FC => "ℹ",
            0xE0A0 => "⎇", // git branch
            _ => "",
        };
        out.push_str(replacement);
    }
    out
}

fn render_spans_array(
    spans: &[Value],
    default_color: Hsla,
    large: bool,
    theme: &gpui_kit::component::Theme,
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
        let text = if is_icon {
            normalize_pua_icon_text(raw_text)
        } else {
            raw_text.to_owned()
        };
        if text.is_empty() {
            continue;
        }
        let mut part = div()
            .text_color(color)
            .when(large, |d| d.text_xl())
            .when(!large, |d| d.text_sm())
            .when(bold, |d| d.font_weight(FontWeight::SEMIBOLD))
            .when(is_code, |d| {
                d.px_1().rounded_sm().bg(theme.secondary).text_xs()
            })
            .when(is_icon, |d| d.mr_0p5());
        part = part.child(text);
        row = row.child(part);
    }
    row.into_any_element()
}

fn render_head_value(
    val: &Value,
    default_color: Hsla,
    theme: &gpui_kit::component::Theme,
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
                .into_any_element(),
        );
    }
    if let Some(arr) = val.as_array()
        && !arr.is_empty()
    {
        return Some(render_spans_array(arr, default_color, false, theme));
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

fn render_simple_markdown(text: &str, theme: &gpui_kit::component::Theme) -> AnyElement {
    let mut col = div().w_full().flex().flex_col().gap_1();
    let mut in_code = false;
    let mut code_lang = String::new();
    let mut code_lines: Vec<String> = Vec::new();

    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            if in_code {
                let mut block = div()
                    .w_full()
                    .p_2()
                    .rounded_sm()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary.opacity(0.6))
                    .flex()
                    .flex_col()
                    .gap_0p5();
                if !code_lang.is_empty() {
                    block = block.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(std::mem::take(&mut code_lang)),
                    );
                }
                block = block.child(
                    div()
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(code_lines.join("\n")),
                );
                code_lines.clear();
                col = col.child(block);
                in_code = false;
            } else {
                in_code = true;
                code_lang = rest.trim().to_owned();
                code_lines.clear();
            }
            continue;
        }
        if in_code {
            code_lines.push(line.to_owned());
            continue;
        }
        if trimmed.is_empty() {
            col = col.child(div().h_1());
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("### ") {
            col = col.child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(h.to_owned()),
            );
        } else if let Some(h) = trimmed.strip_prefix("## ") {
            col = col.child(
                div()
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(h.to_owned()),
            );
        } else if let Some(h) = trimmed.strip_prefix("# ") {
            col = col.child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.foreground)
                    .child(h.to_owned()),
            );
        } else if let Some(q) = trimmed.strip_prefix("> ") {
            col = col.child(
                div()
                    .pl_2()
                    .border_l_2()
                    .border_color(theme.border)
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(q.to_owned()),
            );
        } else if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1p5()
                    .text_sm()
                    .text_color(theme.foreground)
                    .child(div().text_color(theme.muted_foreground).child("•"))
                    .child(render_inline_md(item, theme)),
            );
        } else {
            col = col.child(render_inline_md(line, theme));
        }
    }
    if in_code && !code_lines.is_empty() {
        col = col.child(
            div()
                .w_full()
                .p_2()
                .rounded_sm()
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.6))
                .text_xs()
                .text_color(theme.foreground)
                .child(code_lines.join("\n")),
        );
    }
    col.into_any_element()
}

fn render_inline_md(line: &str, theme: &gpui_kit::component::Theme) -> AnyElement {
    // Fast inline parser for `code` and **bold** segments.
    if !line.contains('`') && !line.contains("**") {
        return div()
            .text_sm()
            .text_color(theme.foreground)
            .child(line.to_owned())
            .into_any_element();
    }
    let mut row = div().flex().flex_row().flex_wrap().items_center();
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut plain_start = 0;
    while i < bytes.len() {
        if bytes[i] == b'`'
            && let Some(end_rel) = line[i + 1..].find('`')
        {
            if i > plain_start {
                row = row.child(
                    div()
                        .text_sm()
                        .text_color(theme.foreground)
                        .child(line[plain_start..i].to_owned()),
                );
            }
            let code_text = &line[i + 1..i + 1 + end_rel];
            row = row.child(
                div()
                    .px_1()
                    .mx_px()
                    .rounded_sm()
                    .bg(theme.secondary)
                    .text_xs()
                    .text_color(theme.foreground)
                    .child(code_text.to_owned()),
            );
            i = i + 1 + end_rel + 1;
            plain_start = i;
            continue;
        }
        if line[i..].starts_with("**")
            && let Some(end_rel) = line[i + 2..].find("**")
        {
            if i > plain_start {
                row = row.child(
                    div()
                        .text_sm()
                        .text_color(theme.foreground)
                        .child(line[plain_start..i].to_owned()),
                );
            }
            let bold_text = &line[i + 2..i + 2 + end_rel];
            row = row.child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(bold_text.to_owned()),
            );
            i = i + 2 + end_rel + 2;
            plain_start = i;
            continue;
        }
        i += line[i..].chars().next().map_or(1, char::len_utf8);
    }
    if plain_start < line.len() {
        row = row.child(
            div()
                .text_sm()
                .text_color(theme.foreground)
                .child(line[plain_start..].to_owned()),
        );
    }
    row.into_any_element()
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

fn render_status_pill(status: &str, theme: &gpui_kit::component::Theme) -> AnyElement {
    let color = tone_color(Some(status), theme).unwrap_or(theme.muted_foreground);
    let glyph = match status {
        "running" => "●",
        "queued" | "pending" => "○",
        "done" | "ok" | "success" => "✓",
        "failed" | "error" => "▲",
        "stopped" => "■",
        _ => "•",
    };
    div()
        .px_1p5()
        .py_px()
        .rounded_sm()
        .bg(color.opacity(0.14))
        .text_xs()
        .text_color(color)
        .child(format!("{glyph} {status}"))
        .into_any_element()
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
                box_el = box_el.child(render_simple_markdown(text, theme));
            }
            box_el.into_any_element()
        }
        "lyrel.ast_diff" => render_ast_diff_card(surface_id, node, ctx),
        "row" | "buttons" | "status" => {
            let gap = gap_length(
                node.p.get("gap").and_then(Value::as_str),
                rems(0.375).into(),
            );
            let mut row = div()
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
                    row = row.child(render_node(surface_id, child, ctx, cx));
                }
            }
            row.into_any_element()
        }
        "tabs" => {
            let active_tab = node.p.get("active").and_then(Value::as_str);
            let mut row = div()
                .id(elem_id)
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .border_b_1()
                .border_color(theme.border)
                .pb_1();
            if let Some(items) = node.p.get("items").and_then(Value::as_array) {
                for item in items {
                    let tab_id = item
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let label = item
                        .get("label")
                        .or_else(|| item.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or(&tab_id)
                        .to_owned();
                    let is_active = active_tab == Some(tab_id.as_str());
                    let sf = surface_id.to_owned();
                    let nid = node.id.clone();
                    let ev_sink = on_event.clone();
                    let mut tab = div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "tsp-tab-{surface_id}-{}-{tab_id}",
                            node.id
                        ))))
                        .test_support()
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .text_xs()
                        .when(is_active, |d| {
                            d.bg(theme.secondary)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                        })
                        .when(!is_active, |d| d.text_color(theme.muted_foreground))
                        .child(label);
                    if controlling {
                        tab = tab.on_mouse_down(MouseButton::Left, move |_, _, _| {
                            ev_sink(
                                sf.clone(),
                                json!({
                                    "ev": "select",
                                    "sf": sf,
                                    "id": nid,
                                    "item": tab_id,
                                }),
                            );
                        });
                    }
                    row = row.child(tab);
                }
            }
            for child in &node.c {
                if !is_node_hidden(child) {
                    row = row.child(render_node(surface_id, child, ctx, cx));
                }
            }
            row.into_any_element()
        }
        "col" | "scroll" => {
            let gap = gap_length(node.p.get("gap").and_then(Value::as_str), rems(0.25).into());
            let is_composer = role == "omp.editor"
                || node.p.get("composerPart").and_then(Value::as_str) == Some("composer");
            let mut col = div()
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
                    col = col.child(render_node(surface_id, child, ctx, cx));
                }
            }
            col.into_any_element()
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

            let mut card = div()
                .id(elem_id)
                .flex()
                .flex_col()
                .gap_1p5()
                .when(!is_welcome && !is_overlay, |d| d.w_full())
                .when(is_welcome, |d| {
                    d.items_center().gap_3().py_4().max_w(rems(32.5))
                })
                .when(is_overlay, |d| {
                    d.min_w(rems(20.0))
                        .max_w(rems(40.0))
                        .max_h(rems(32.5))
                        .overflow_y_scroll()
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

            let head_el = node
                .p
                .get("head")
                .or_else(|| node.p.get("title"))
                .or_else(|| node.p.get("name"))
                .and_then(|v| render_head_value(v, tone.unwrap_or(theme.foreground), theme));
            let status_str = node.p.get("status").and_then(Value::as_str);

            if head_el.is_some() || status_str.is_some() {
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
                    left = left.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(if collapsed { "▸" } else { "▾" }),
                    );
                }
                if let Some(h) = head_el {
                    left = left.child(h);
                }
                hdr = hdr.child(left);
                if let Some(st) = status_str {
                    hdr = hdr.child(render_status_pill(st, theme));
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

            if !collapsed {
                if let Some(text) = node.p.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    card = card.child(
                        div()
                            .text_sm()
                            .text_color(theme.foreground)
                            .child(text.to_owned()),
                    );
                }
                for child in &node.c {
                    if !is_node_hidden(child) {
                        card = card.child(render_node(surface_id, child, ctx, cx));
                    }
                }
                if let Some(foot) = node
                    .p
                    .get("foot")
                    .and_then(|v| render_head_value(v, theme.muted_foreground, theme))
                {
                    card = card.child(div().pt_1().child(foot));
                }
            }
            card.into_any_element()
        }
        "text" => {
            let large = role == "omp.welcome.wordmark";
            let color = tone_color(node.p.get("tone").and_then(Value::as_str), theme)
                .unwrap_or(theme.foreground);
            let mut el = div().id(elem_id).when(grow, |d| d.flex_1());
            el = wire_click_action(el, surface_id, node, ctx);
            if let Some(spans) = node.p.get("spans").and_then(Value::as_array)
                && !spans.is_empty()
            {
                el = el.child(render_spans_array(spans, color, large, theme));
            } else {
                let text = node
                    .p
                    .get("text")
                    .or_else(|| node.p.get("label"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                el = el
                    .when(large, |d| d.text_xl().font_weight(FontWeight::BOLD))
                    .when(!large, |d| d.text_sm())
                    .text_color(color)
                    .child(text.to_owned());
            }
            el.into_any_element()
        }
        "md" => {
            let text = node
                .p
                .get("text")
                .or_else(|| node.p.get("markdown"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            div()
                .id(elem_id)
                .w_full()
                .child(render_simple_markdown(text, theme))
                .into_any_element()
        }
        "code" => {
            let lang = node
                .p
                .get("lang")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let text = node
                .p
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let mut block = div()
                .id(elem_id)
                .w_full()
                .p_2()
                .rounded_sm()
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.6))
                .flex()
                .flex_col()
                .gap_1();
            if !lang.is_empty() && lang != "text" {
                block = block.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(lang.to_owned()),
                );
            }
            block
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(text.to_owned()),
                )
                .into_any_element()
        }
        "diff" => {
            let diff_text = node
                .p
                .get("text")
                .or_else(|| node.p.get("diff"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let mut body = div()
                .id(elem_id)
                .w_full()
                .p_2()
                .rounded_sm()
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.4))
                .flex()
                .flex_col()
                .text_xs();
            for line in diff_text.lines().take(200) {
                let color = if line.starts_with('+') && !line.starts_with("+++") {
                    theme.success
                } else if line.starts_with('-') && !line.starts_with("---") {
                    theme.danger
                } else if line.starts_with("@@") {
                    theme.info
                } else {
                    theme.muted_foreground
                };
                body = body.child(div().text_color(color).child(line.to_owned()));
            }
            body.into_any_element()
        }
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
            div()
                .id(elem_id)
                .w_full()
                .p_2()
                .rounded_sm()
                .bg(theme.secondary.opacity(0.35))
                .text_xs()
                .text_color(theme.foreground)
                .child(clean)
                .into_any_element()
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

            let mut box_el = div()
                .id(elem_id)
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
                });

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
            box_el.into_any_element()
        }
        "meter" | "progress" => {
            let value = node
                .p
                .get("value")
                .or_else(|| node.p.get("pct"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let max = node.p.get("max").and_then(Value::as_f64).unwrap_or(1.0);
            let frac = if max > 0.0 {
                (value / max).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            let warn_at = node
                .p
                .get("thresholds")
                .and_then(|t| t.get("warn"))
                .and_then(Value::as_f64)
                .unwrap_or(0.75);
            let bad_at = node
                .p
                .get("thresholds")
                .and_then(|t| t.get("bad"))
                .and_then(Value::as_f64)
                .unwrap_or(0.9);
            let bar_color = if f64::from(frac) >= bad_at {
                theme.danger
            } else if f64::from(frac) >= warn_at {
                theme.warning
            } else {
                tone_color(node.p.get("tone").and_then(Value::as_str), theme)
                    .unwrap_or(theme.primary)
            };
            let label = node
                .p
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let total = node
                .p
                .get("total")
                .and_then(Value::as_str)
                .unwrap_or_default();

            let mut row = div()
                .id(elem_id)
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .text_xs()
                .text_color(theme.muted_foreground);
            row = wire_click_action(row, surface_id, node, ctx);
            if !label.is_empty() {
                row = row.child(div().child(label.to_owned()));
            }
            row = row.child(
                div()
                    .flex_1()
                    .h_1()
                    .rounded_sm()
                    .bg(theme.border.opacity(0.6))
                    .overflow_hidden()
                    .child(div().h_full().w(relative(frac.max(0.01))).bg(bar_color)),
            );
            if !total.is_empty() {
                row = row.child(div().child(total.to_owned()));
            }
            row.into_any_element()
        }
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
                        .and_then(|v| render_head_value(v, theme.muted_foreground, theme))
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
                            Some(Value::Array(spans)) => {
                                render_spans_array(spans, theme.foreground, false, theme)
                            }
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
            tbl.into_any_element()
        }
        "kv" => {
            let items = node
                .p
                .get("items")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let mut col = div()
                .id(elem_id)
                .w_full()
                .flex()
                .flex_col()
                .gap_1()
                .text_xs();
            for item in items {
                let k = item
                    .get("k")
                    .or_else(|| item.get("key"))
                    .or_else(|| item.get("label"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let v = item
                    .get("v")
                    .or_else(|| item.get("val"))
                    .or_else(|| item.get("value"))
                    .map(|val| match val {
                        Value::String(s) => s.clone(),
                        Value::Null => String::new(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default();
                col = col.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .gap_2()
                        .child(div().text_color(theme.muted_foreground).child(k.to_owned()))
                        .child(div().text_color(theme.foreground).child(v)),
                );
            }
            col.into_any_element()
        }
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
            row.into_any_element()
        }
        "icon" => {
            let name = node
                .p
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let color = tone_color(node.p.get("tone").and_then(Value::as_str), theme)
                .unwrap_or(theme.muted_foreground);
            let el = div()
                .id(elem_id)
                .text_xs()
                .text_color(color)
                .child(icon_glyph(name));
            wire_click_action(el, surface_id, node, ctx).into_any_element()
        }
        "image" => render_image_node(surface_id, node, ctx, elem_id),
        "effort" => {
            let level = node.p.get("level").and_then(Value::as_str).unwrap_or("med");
            let glyph = match level {
                "off" | "none" => "○",
                "low" => "◔",
                "medium" | "med" => "◑",
                "high" => "◕",
                "max" | "xhigh" => "●",
                _ => "◈",
            };
            let el = div()
                .id(elem_id)
                .text_xs()
                .text_color(theme.primary)
                .child(glyph);
            wire_click_action(el, surface_id, node, ctx).into_any_element()
        }
        "spinner" | "shimmer" => {
            let text = node
                .p
                .get("text")
                .or_else(|| node.p.get("label"))
                .and_then(Value::as_str)
                .unwrap_or("Working…");
            div()
                .id(elem_id)
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .text_xs()
                .text_color(theme.primary)
                .child("⠋")
                .child(text.to_owned())
                .into_any_element()
        }
        "elapsed" => {
            let age = node.p.get("age").and_then(Value::as_i64).unwrap_or(0);
            div()
                .id(elem_id)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format_elapsed_ms(age))
                .into_any_element()
        }
        "kbd" => {
            let keys: Vec<String> = node
                .p
                .get("keys")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(format_kbd_key)
                        .collect()
                })
                .filter(|v: &Vec<String>| !v.is_empty())
                .unwrap_or_else(|| {
                    let fallback = node
                        .p
                        .get("text")
                        .or_else(|| node.p.get("label"))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if fallback.is_empty() {
                        Vec::new()
                    } else {
                        vec![fallback.to_owned()]
                    }
                });
            let mut row = div().id(elem_id).flex().flex_row().items_center().gap_1();
            row = wire_click_action(row, surface_id, node, ctx);
            for key in keys {
                row = row.child(
                    div()
                        .px_1p5()
                        .py_px()
                        .rounded_sm()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.secondary)
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(key),
                );
            }
            row.into_any_element()
        }
        "rule" => div()
            .id(elem_id)
            .w_full()
            .h_px()
            .bg(theme.border)
            .into_any_element(),
        "spacer" => {
            let h = gap_length(node.p.get("size").and_then(Value::as_str), rems(0.5).into());
            div().id(elem_id).h(h).into_any_element()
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
            if controlling {
                btn = btn.on_click(move |_, _, _| {
                    on_event(sf.clone(), build_action_event(&sf, &nid, &raw_act));
                });
            }
            btn.into_any_element()
        }
        "list" | "picker" => {
            let mut col = div().id(elem_id).w_full().flex().flex_col().gap_0p5();
            for child in &node.c {
                if !is_node_hidden(child) {
                    col = col.child(render_node(surface_id, child, ctx, cx));
                }
            }
            col.into_any_element()
        }
        "item" => {
            let selected = node.p.get("selected").and_then(Value::as_bool) == Some(true);
            let text = node
                .p
                .get("text")
                .or_else(|| node.p.get("label"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let mut row = div()
                .id(elem_id)
                .test_support()
                .w_full()
                .px_2()
                .py_1()
                .rounded_sm()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .text_sm()
                .text_color(theme.foreground)
                .when(selected, |d| d.bg(theme.list_active))
                .hover(|d| d.bg(theme.list_hover));
            row = wire_click_action(row, surface_id, node, ctx);
            if !text.is_empty() {
                row = row.child(text.to_owned());
            }
            for child in &node.c {
                if !is_node_hidden(child) {
                    row = row.child(render_node(surface_id, child, ctx, cx));
                }
            }
            row.into_any_element()
        }
        "toast" => {
            let tone =
                tone_color(node.p.get("tone").and_then(Value::as_str), theme).unwrap_or(theme.info);
            let text = node
                .p
                .get("text")
                .or_else(|| node.p.get("head"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let mut banner = div()
                .id(elem_id)
                .w_full()
                .px_3()
                .py_1p5()
                .rounded_md()
                .border_1()
                .border_color(tone.opacity(0.6))
                .bg(tone.opacity(0.1))
                .text_xs()
                .text_color(theme.foreground);
            if !text.is_empty() {
                banner = banner.child(text.to_owned());
            }
            for child in &node.c {
                if !is_node_hidden(child) {
                    banner = banner.child(render_node(surface_id, child, ctx, cx));
                }
            }
            banner.into_any_element()
        }
        "badge" | "seg" => {
            let text = node
                .p
                .get("text")
                .or_else(|| node.p.get("label"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let icon = node.p.get("icon").and_then(Value::as_str);
            let tone = tone_color(node.p.get("tone").and_then(Value::as_str), theme);
            let mut el = div()
                .id(elem_id)
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_1p5()
                .py_px()
                .rounded_sm()
                .border_1()
                .border_color(tone.map_or(theme.border, |c| c.opacity(0.5)))
                .when_some(tone, |d, c| d.bg(c.opacity(0.12)))
                .text_xs()
                .text_color(tone.unwrap_or(theme.foreground));
            el = wire_click_action(el, surface_id, node, ctx);
            if let Some(ic) = icon {
                el = el.child(icon_glyph(ic));
            }
            if !text.is_empty() {
                el = el.child(text.to_owned());
            }
            el.into_any_element()
        }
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
                    if controlling {
                        btn = btn.on_click(move |_, _, _| {
                            on_event(sf.clone(), build_action_event(&sf, &nid, &raw_act));
                        });
                    }
                    btn.into_any_element()
                }
                "input" => {
                    let ty = node.p.get("type").and_then(Value::as_str).unwrap_or("text");
                    let checked = node
                        .p
                        .get("checked")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let val = node
                        .p
                        .get("value")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let name = node
                        .p
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let sf = surface_id.to_owned();
                    let nid = node.id.clone();
                    let glyph = match ty {
                        "radio" => {
                            if checked {
                                "◉"
                            } else {
                                "○"
                            }
                        }
                        "checkbox" => {
                            if checked {
                                "☑"
                            } else {
                                "☐"
                            }
                        }
                        _ => "",
                    };
                    let mut el = div()
                        .id(elem_id)
                        .test_support()
                        .text_sm()
                        .text_color(if checked {
                            theme.primary
                        } else {
                            theme.foreground
                        })
                        .child(if glyph.is_empty() {
                            val.clone()
                        } else {
                            glyph.to_owned()
                        });
                    if controlling && matches!(ty, "radio" | "checkbox") {
                        el = el.on_mouse_down(MouseButton::Left, move |_, _, _| {
                            let mut payload = json!({
                                "ev": "change",
                                "sf": sf,
                                "id": nid,
                                "value": val,
                                "checked": !checked,
                            });
                            if let Some(ref n) = name
                                && let Some(obj) = payload.as_object_mut()
                            {
                                obj.insert("name".into(), Value::String(n.clone()));
                            }
                            on_event(sf.clone(), payload);
                        });
                    }
                    el.into_any_element()
                }
                "tr" => {
                    let mut row = div()
                        .id(elem_id)
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .py_0p5();
                    for child in &node.c {
                        if !is_node_hidden(child) {
                            row = row.child(render_node(surface_id, child, ctx, cx));
                        }
                    }
                    row.into_any_element()
                }
                "td" | "th" => {
                    let text = node
                        .p
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let mut cell = div()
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
                            cell = cell.child(render_node(surface_id, child, ctx, cx));
                        }
                    }
                    cell.into_any_element()
                }
                "label" => {
                    let mut row = div()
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
                            row = row.child(render_node(surface_id, child, ctx, cx));
                        }
                    }
                    row.into_any_element()
                }
                "hr" => div()
                    .id(elem_id)
                    .w_full()
                    .h_px()
                    .bg(theme.border)
                    .into_any_element(),
                _ => {
                    let text = node
                        .p
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let mut el = div()
                        .id(elem_id)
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
                            el = el.child(render_node(surface_id, child, ctx, cx));
                        }
                    }
                    el.into_any_element()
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
            let mut el = div().id(elem_id).text_sm().text_color(theme.foreground);
            el = wire_click_action(el, surface_id, node, ctx);
            if !text.is_empty() {
                el = el.child(text.to_owned());
            }
            for child in &node.c {
                if !is_node_hidden(child) {
                    el = el.child(render_node(surface_id, child, ctx, cx));
                }
            }
            el.into_any_element()
        }
    }
}
