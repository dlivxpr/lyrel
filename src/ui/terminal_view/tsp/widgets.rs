//! Native `gpui-kit` display and chrome widgets for TSP nodes.
//!
//! Replaces hand-rolled containers, hardcoded emojis, and Unicode form glyphs
//! with semantic `gpui-kit` components (`Kbd`, `Badge`/`Tag`, `Spinner`/
//! `ShimmerText`, `Progress`/`ProgressCircle`, `TabBar`/`Tab`, `Alert`,
//! `Icon`, `DescriptionList`, `Checkbox`/`Radio`, `Separator`, `Tooltip`).
//! PUA `icon` spans prefer the terminal's configured monospace/Nerd Font stack
//! and degrade to readable Unicode symbols only when no glyph is covered.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::alert::{Alert, AlertVariant};
use gpui_kit::component::badge::Badge;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::description_list::DescriptionList;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::progress::{Progress, ProgressCircle};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::separator::Separator;
use gpui_kit::component::shimmer::ShimmerText;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _};
use gpui_kit::{
    AnyElement, App, ElementId, Font, FontFallbacks, FontWeight, Hsla, InteractiveElement as _,
    IntoElement as _, Keystroke, ParentElement as _, SharedString, StatefulInteractiveElement,
    Styled as _, TestSupportExt as _, div, prelude::FluentBuilder as _, rems,
};
use serde_json::Value;

use super::render::{
    RenderCtx, is_node_hidden, render_node_in, render_spans_array, track_scroll_children,
    wire_click_action,
};
use super::store::{RenderedNode, ScrollContainer};

pub(super) fn lucide_icon(name: &str) -> Option<LucideIcon> {
    let icon = match name.trim() {
        "lightbulb" | "tip" => LucideIcon::Lightbulb,
        "chev" | "chevron-down" | "caret-down" => LucideIcon::ChevronDown,
        "chevron-right" | "chev-r" | "caret-right" => LucideIcon::ChevronRight,
        "chevron-up" | "chev-up" => LucideIcon::ChevronUp,
        "chevron-left" | "chev-l" => LucideIcon::ChevronLeft,
        "check" | "done" | "ok" => LucideIcon::Check,
        "x" | "close" => LucideIcon::X,
        "x-circle" | "error" | "failed" => LucideIcon::CircleX,
        "warning" | "warn" | "alert" => LucideIcon::TriangleAlert,
        "info" => LucideIcon::Info,
        "search" => LucideIcon::Search,
        "branch" | "git-branch" => LucideIcon::GitBranch,
        "file" | "doc" => LucideIcon::File,
        "file-code" | "code" => LucideIcon::FileCode,
        "file-text" | "markdown" | "note" => LucideIcon::FileText,
        "folder" | "dir" => LucideIcon::Folder,
        "folder-open" => LucideIcon::FolderOpen,
        "terminal" | "shell" => LucideIcon::Terminal,
        "gear" | "settings" => LucideIcon::Settings,
        "play" | "run" => LucideIcon::Play,
        "stop" => LucideIcon::Square,
        "plus" | "add" => LucideIcon::Plus,
        "minus" => LucideIcon::Minus,
        "copy" => LucideIcon::Copy,
        "send" => LucideIcon::Send,
        "clock" | "time" => LucideIcon::Clock,
        "sparkles" | "sparkle" | "star" => LucideIcon::Sparkles,
        "lock" => LucideIcon::Lock,
        "link" => LucideIcon::Link,
        "external" | "open" | "external-link" => LucideIcon::ExternalLink,
        "loader" | "loading" => LucideIcon::LoaderCircle,
        "circle-check" => LucideIcon::CircleCheck,
        "bell" => LucideIcon::Bell,
        "shield" => LucideIcon::Shield,
        "trash" => LucideIcon::Trash,
        "download" => LucideIcon::Download,
        "upload" => LucideIcon::Upload,
        "refresh" | "refresh-cw" | "sync" => LucideIcon::RefreshCw,
        "eye" => LucideIcon::Eye,
        "eye-off" => LucideIcon::EyeOff,
        "commit" => LucideIcon::GitCommitHorizontal,
        "merge" => LucideIcon::GitMerge,
        "pull" | "pr" => LucideIcon::GitPullRequest,
        "bug" => LucideIcon::Bug,
        "cpu" => LucideIcon::Cpu,
        "database" => LucideIcon::Database,
        "globe" => LucideIcon::Globe,
        "user" => LucideIcon::User,
        "users" => LucideIcon::Users,
        "message" => LucideIcon::MessageSquare,
        "brain" => LucideIcon::Brain,
        "bolt" | "zap" => LucideIcon::Zap,
        "flame" => LucideIcon::Flame,
        "rocket" => LucideIcon::Rocket,
        "moon" => LucideIcon::Moon,
        "sun" => LucideIcon::Sun,
        "keyboard" => LucideIcon::Keyboard,
        "list" => LucideIcon::List,
        "list-checks" | "checklist" => LucideIcon::ListChecks,
        "pin" => LucideIcon::Pin,
        "tag" => LucideIcon::Tag,
        "wrench" => LucideIcon::Wrench,
        "puzzle" => LucideIcon::Puzzle,
        "layers" => LucideIcon::Layers,
        "box" => LucideIcon::Box,
        "gauge" => LucideIcon::Gauge,
        "activity" => LucideIcon::Activity,
        _ => return None,
    };
    Some(icon)
}

pub(super) fn tone_color(tone: Option<&str>, theme: &gpui_kit::component::Theme) -> Option<Hsla> {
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

/// Attaches a native `Tooltip` when `title` (or a string `disabled` reason) is set.
pub(super) fn with_tooltip<E>(el: E, node: &RenderedNode) -> E
where
    E: StatefulInteractiveElement,
{
    let tip = node
        .p
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            node.p
                .get("disabled")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
    match tip {
        Some(text) => el.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx)),
        None => el,
    }
}

pub(super) fn render_status_tag(status: &str) -> AnyElement {
    tag_for_tone(Some(status))
        .xsmall()
        .child(status.to_owned())
        .into_any_element()
}

fn tag_for_tone(tone: Option<&str>) -> Tag {
    match tone {
        Some("accent") | Some("primary") => Tag::primary(),
        Some("success") | Some("ok") | Some("done") => Tag::success(),
        Some("warn") | Some("warning") | Some("pending") | Some("running") => Tag::warning(),
        Some("danger") | Some("error") | Some("err") | Some("failed") | Some("bad") => {
            Tag::danger()
        }
        Some("info") => Tag::info(),
        _ => Tag::secondary(),
    }
}

fn normalize_keystroke(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "esc" => "escape".to_owned(),
        "return" => "enter".to_owned(),
        "arrowup" | "arrow-up" => "up".to_owned(),
        "arrowdown" | "arrow-down" => "down".to_owned(),
        "arrowleft" | "arrow-left" => "left".to_owned(),
        "arrowright" | "arrow-right" => "right".to_owned(),
        "control" => "ctrl".to_owned(),
        "option" => "alt".to_owned(),
        "command" | "meta" | "super" | "win" => "cmd".to_owned(),
        "del" => "delete".to_owned(),
        "pgup" => "pageup".to_owned(),
        "pgdn" => "pagedown".to_owned(),
        _ => {
            let mut out = String::with_capacity(raw.len());
            for part in raw.trim().split(['-', '+']) {
                if !out.is_empty() {
                    out.push('-');
                }
                out.push_str(match part.to_ascii_lowercase().as_str() {
                    "esc" => "escape",
                    "return" => "enter",
                    "arrowup" => "up",
                    "arrowdown" => "down",
                    "arrowleft" => "left",
                    "arrowright" => "right",
                    "control" => "ctrl",
                    "option" => "alt",
                    "command" | "meta" | "super" | "win" => "cmd",
                    "del" => "delete",
                    other => other,
                });
            }
            out
        }
    }
}

pub(super) fn render_kbd(
    surface_id: &str,
    elem_id: ElementId,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
    cx: &App,
) -> AnyElement {
    let keys: Vec<String> = node
        .p
        .get("keys")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| {
            node.p
                .get("text")
                .or_else(|| node.p.get("label"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| vec![s.to_owned()])
                .unwrap_or_default()
        });
    let mut row = div()
        .id(elem_id)
        .test_support()
        .flex()
        .flex_row()
        .items_center()
        .gap_1();
    row = wire_click_action(row, surface_id, node, ctx);
    row = with_tooltip(row, node);
    let os = cx.platform_info().os;
    for key in keys {
        let kbd = match Keystroke::parse_with_os(&normalize_keystroke(&key), os) {
            Ok(stroke) => Kbd::new(stroke).outline(),
            Err(_) => Kbd::label(key).outline(),
        };
        row = row.child(kbd);
    }
    super::menu::with_node_context_menu(row, surface_id, node, ctx)
}

pub(super) fn render_badge_or_seg(
    surface_id: &str,
    elem_id: ElementId,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
    cx: &App,
) -> AnyElement {
    let theme = ctx.theme;
    let tone = node.p.get("tone").and_then(Value::as_str);
    let color = tone_color(tone, theme);
    let icon_name = node.p.get("icon").and_then(Value::as_str);
    let text = node
        .p
        .get("text")
        .or_else(|| node.p.get("label"))
        .and_then(Value::as_str)
        .unwrap_or_default();

    let has_overlay = node.p.get("count").and_then(Value::as_u64).is_some()
        || node.p.get("dot").and_then(Value::as_bool) == Some(true);
    if has_overlay {
        let anchor: AnyElement = if !text.is_empty() {
            div().px_1().child(text.to_owned()).into_any_element()
        } else if let Some(icon) = icon_name.and_then(lucide_icon) {
            Icon::new(icon).small().into_any_element()
        } else {
            div().size_4().into_any_element()
        };
        let mut badge = Badge::new()
            .xsmall()
            .color(color.unwrap_or(theme.primary))
            .child(anchor);
        let observed = if let Some(count) = node.p.get("count").and_then(Value::as_u64) {
            badge = badge.count(count as usize);
            if text.is_empty() {
                count.to_string()
            } else {
                text.to_owned()
            }
        } else {
            badge = badge.dot();
            text.to_owned()
        };
        let el = div()
            .id(elem_id)
            .test_support()
            .p_1()
            .child(badge)
            .test_text(observed);
        let el = wire_click_action(el, surface_id, node, ctx);
        let el = with_tooltip(el, node);
        return super::menu::with_node_context_menu(el, surface_id, node, ctx);
    }

    let mut tag = tag_for_tone(tone).xsmall();
    if node.p.get("variant").and_then(Value::as_str) == Some("outline") || node.k == "seg" {
        tag = tag.outline();
    }
    if let Some(icon) = icon_name.and_then(lucide_icon) {
        let mut ic = Icon::new(icon).xsmall();
        if let Some(c) = color {
            ic = ic.text_color(c);
        }
        tag = tag.child(ic);
    }
    if let Some(spans) = node.p.get("spans").and_then(Value::as_array)
        && !spans.is_empty()
    {
        tag = tag.child(render_spans_array(
            spans,
            color.unwrap_or(theme.foreground),
            false,
            theme,
            &ctx.fonts,
            cx,
        ));
    } else if !text.is_empty() {
        tag = tag.child(text.to_owned());
    }
    let el = div()
        .id(elem_id)
        .test_support()
        .child(tag)
        .test_text(text.to_owned());
    let el = wire_click_action(el, surface_id, node, ctx);
    let el = with_tooltip(el, node);
    super::menu::with_node_context_menu(el, surface_id, node, ctx)
}

pub(super) fn render_spinner_or_shimmer(
    surface_id: &str,
    elem_id: ElementId,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
) -> AnyElement {
    let theme = ctx.theme;
    let text = node
        .p
        .get("text")
        .or_else(|| node.p.get("label"))
        .and_then(Value::as_str)
        .unwrap_or("Working…");
    let color = tone_color(node.p.get("tone").and_then(Value::as_str), theme)
        .unwrap_or(theme.muted_foreground);
    let mut row = div()
        .id(elem_id)
        .test_support()
        .flex()
        .flex_row()
        .items_center()
        .gap_1p5()
        .text_xs()
        .text_color(color);
    if node.k == "shimmer" {
        let reverse = node.p.get("mode").and_then(Value::as_str) == Some("kitt");
        row = row.child(
            ShimmerText::new(text)
                .id(ElementId::Name(SharedString::from(format!(
                    "tsp-shimmer-{surface_id}-{}",
                    node.id
                ))))
                .reverse(reverse),
        );
    } else {
        let spinner = Spinner::new().xsmall().color(
            tone_color(node.p.get("tone").and_then(Value::as_str), theme).unwrap_or(theme.primary),
        );
        row = row.child(spinner).child(text.to_owned());
    }
    row.test_text(text.to_owned()).into_any_element()
}

pub(super) fn render_progress_or_meter(
    surface_id: &str,
    elem_id: ElementId,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
) -> AnyElement {
    let theme = ctx.theme;
    let raw_value = node.p.get("value").or_else(|| node.p.get("pct"));
    let value = raw_value.and_then(Value::as_f64).unwrap_or(0.0);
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
        tone_color(node.p.get("tone").and_then(Value::as_str), theme).unwrap_or(theme.primary)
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

    let bar_id = ElementId::Name(SharedString::from(format!(
        "tsp-bar-{}",
        elem_id_string(&elem_id)
    )));
    let mut row = div()
        .id(elem_id)
        .test_support()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .text_xs()
        .text_color(theme.muted_foreground);
    row = wire_click_action(row, surface_id, node, ctx);
    row = with_tooltip(row, node);
    if !label.is_empty() {
        row = row.child(div().child(label.to_owned()).test_text(label.to_owned()));
    }
    let is_ring = node.k == "meter" && node.p.get("style").and_then(Value::as_str) == Some("ring");
    let bar: AnyElement = if is_ring {
        let mut circle = ProgressCircle::new(bar_id)
            .value(frac * 100.0)
            .color(bar_color)
            .xsmall();
        if !label.is_empty() {
            circle = circle.accessibility_label(label.to_owned());
        }
        circle.into_any_element()
    } else {
        let mut progress = Progress::new(bar_id)
            .value(frac * 100.0)
            .color(bar_color)
            .xsmall();
        if node.k == "progress" && raw_value.is_none() {
            progress = progress.loading(true);
        }
        if !label.is_empty() {
            progress = progress.accessibility_label(label.to_owned());
        }
        progress.into_any_element()
    };
    row = row.child(if is_ring {
        bar
    } else {
        div().flex_1().min_w_0().child(bar).into_any_element()
    });
    if !total.is_empty() {
        row = row.child(div().child(total.to_owned()).test_text(total.to_owned()));
    }
    super::menu::with_node_context_menu(row, surface_id, node, ctx)
}

fn elem_id_string(id: &ElementId) -> String {
    format!("{id:?}")
}

pub(super) fn render_tabs(
    surface_id: &str,
    elem_id: ElementId,
    node: &RenderedNode,
    scroll_owner: Option<&ScrollContainer>,
    ctx: &RenderCtx<'_>,
    cx: &App,
) -> AnyElement {
    let items: &[Value] = node
        .p
        .get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let active_tab = node.p.get("active").and_then(Value::as_str);
    let selected_ix = items.iter().position(|item| {
        active_tab.is_some() && item.get("id").and_then(Value::as_str) == active_tab
    });

    let mut bar = match node.p.get("variant").and_then(Value::as_str) {
        Some("segmented") => TabBar::new(elem_id.clone()).segmented(),
        _ => TabBar::new(elem_id.clone()).underline(),
    }
    .xsmall();
    if let Some(ix) = selected_ix {
        bar = bar.selected_index(ix);
    }

    let sf = surface_id.to_owned();
    let nid = node.id.clone();
    let ev_sink = ctx.on_event.clone();
    let controlling = ctx.controlling;
    let item_ids: Vec<String> = items
        .iter()
        .map(|item| {
            item.get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    if controlling && !item_ids.is_empty() {
        bar = bar.on_click(move |ix, _, _| {
            if let Some(tab_id) = item_ids.get(*ix) {
                ev_sink(
                    sf.clone(),
                    serde_json::json!({
                        "ev": "select",
                        "sf": sf,
                        "id": nid,
                        "item": tab_id,
                    }),
                );
            }
        });
    }

    for item in items {
        let label = item
            .get("label")
            .or_else(|| item.get("text"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut tab = Tab::new().label(label.to_owned());
        if let Some(icon) = item
            .get("icon")
            .and_then(Value::as_str)
            .and_then(lucide_icon)
        {
            tab = tab.icon(Icon::new(icon).xsmall());
        }
        if item.get("disabled").and_then(Value::as_bool) == Some(true) {
            tab = tab.disabled(true);
        }
        bar = bar.child(tab);
    }

    let mut col = track_scroll_children(
        div().w_full().flex().flex_col().gap_1().child(bar),
        surface_id,
        1,
        &node.c,
        scroll_owner,
        ctx,
    );
    for child in &node.c {
        if !is_node_hidden(child) {
            col = col.child(render_node_in(surface_id, child, scroll_owner, ctx, cx));
        }
    }
    col.into_any_element()
}

pub(super) fn render_toast(
    surface_id: &str,
    elem_id: ElementId,
    node: &RenderedNode,
    scroll_owner: Option<&ScrollContainer>,
    ctx: &RenderCtx<'_>,
    cx: &App,
) -> AnyElement {
    let tone = node.p.get("tone").and_then(Value::as_str);
    let text = node
        .p
        .get("text")
        .or_else(|| node.p.get("head"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let variant = match tone {
        Some("success") | Some("ok") | Some("done") => AlertVariant::Success,
        Some("warn") | Some("warning") | Some("pending") => AlertVariant::Warning,
        Some("danger") | Some("error") | Some("err") | Some("failed") => AlertVariant::Error,
        Some("info") | Some("accent") | Some("primary") => AlertVariant::Info,
        _ => AlertVariant::Default,
    };
    let inner_id = ElementId::Name(SharedString::from(format!(
        "tsp-toast-body-{surface_id}-{}",
        node.id
    )));
    let mut alert = Alert::new(inner_id, text.to_owned())
        .with_variant(variant)
        .small();
    if let Some(head) = node.p.get("title").and_then(Value::as_str) {
        alert = alert.title(head.to_owned());
    }
    let has_sub = node
        .p
        .get("sub")
        .and_then(Value::as_str)
        .is_some_and(|sub| !sub.is_empty());
    let mut col = track_scroll_children(
        div(),
        surface_id,
        1 + usize::from(has_sub),
        &node.c,
        scroll_owner,
        ctx,
    )
    .id(elem_id)
    .test_support()
    .w_full()
    .flex()
    .flex_col()
    .gap_1()
    .child(alert);
    if let Some(sub) = node.p.get("sub").and_then(Value::as_str)
        && !sub.is_empty()
    {
        col = col.child(
            div()
                .px_3()
                .text_xs()
                .text_color(ctx.theme.muted_foreground)
                .child(sub.to_owned())
                .test_text(sub.to_owned()),
        );
    }
    for child in &node.c {
        if !is_node_hidden(child) {
            col = col.child(render_node_in(surface_id, child, scroll_owner, ctx, cx));
        }
    }
    let col = col.test_text(text.to_owned());
    super::menu::with_node_context_menu(col, surface_id, node, ctx)
}

pub(super) fn render_named_icon(
    surface_id: &str,
    elem_id: ElementId,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
) -> AnyElement {
    let name = node
        .p
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let color = tone_color(node.p.get("tone").and_then(Value::as_str), ctx.theme)
        .unwrap_or(ctx.theme.muted_foreground);
    let icon: AnyElement = match lucide_icon(name) {
        Some(lucide) => Icon::new(lucide)
            .small()
            .text_color(color)
            .into_any_element(),
        None => Icon::new(LucideIcon::Circle)
            .small()
            .text_color(color)
            .into_any_element(),
    };
    let el = div()
        .id(elem_id)
        .test_support()
        .flex()
        .items_center()
        .child(icon);
    let el = wire_click_action(el, surface_id, node, ctx);
    let el = with_tooltip(el, node);
    super::menu::with_node_context_menu(el, surface_id, node, ctx)
}

pub(super) fn render_kv(
    surface_id: &str,
    elem_id: ElementId,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
    cx: &App,
) -> AnyElement {
    let items: &[Value] = node
        .p
        .get("items")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let inline = node.p.get("layout").and_then(Value::as_str) == Some("inline");
    let mut list = if inline {
        DescriptionList::horizontal()
            .columns(items.len().clamp(1, 4))
            .bordered(false)
            .small()
    } else {
        DescriptionList::horizontal()
            .columns(1)
            .bordered(false)
            .label_width(rems(8.0))
            .small()
    };
    for item in items {
        let k = item
            .get("k")
            .or_else(|| item.get("key"))
            .or_else(|| item.get("label"))
            .map(display_text)
            .unwrap_or_default();
        let v = item
            .get("v")
            .or_else(|| item.get("val"))
            .or_else(|| item.get("value"))
            .map(display_text)
            .unwrap_or_default();
        let label_el = div()
            .text_color(ctx.theme.muted_foreground)
            .child(k.clone())
            .test_text(k)
            .into_any_element();
        let value_el = if let Some(spans) = item
            .get("v")
            .or_else(|| item.get("value"))
            .and_then(|v| v.get("spans"))
            .and_then(Value::as_array)
        {
            render_spans_array(
                spans,
                ctx.theme.foreground,
                false,
                ctx.theme,
                &ctx.fonts,
                cx,
            )
            .into_any_element()
        } else {
            div()
                .text_color(ctx.theme.foreground)
                .child(v.clone())
                .test_text(v)
                .into_any_element()
        };
        list = list.item(label_el, value_el, 1);
    }
    let el = div().id(elem_id).test_support().w_full().child(list);
    super::menu::with_node_context_menu(el, surface_id, node, ctx)
}

fn display_text(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Object(obj) => obj
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| val.to_string()),
        other => other.to_string(),
    }
}

pub(super) fn render_rule(elem_id: ElementId) -> AnyElement {
    div()
        .id(elem_id)
        .test_support()
        .w_full()
        .py_1()
        .child(Separator::horizontal())
        .into_any_element()
}

pub(super) fn render_el_input(
    surface_id: &str,
    elem_id: ElementId,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
) -> AnyElement {
    let ty = node.p.get("type").and_then(Value::as_str).unwrap_or("text");
    if !matches!(ty, "radio" | "checkbox") {
        let val = node
            .p
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        return div()
            .id(elem_id)
            .test_support()
            .text_sm()
            .text_color(ctx.theme.foreground)
            .child(val)
            .into_any_element();
    }
    let checked = node
        .p
        .get("checked")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let disabled = !ctx.controlling
        || node
            .p
            .get("disabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let val = node
        .p
        .get("value")
        .and_then(Value::as_str)
        .unwrap_or("on")
        .to_owned();
    let name = node
        .p
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let label = node
        .p
        .get("label")
        .or_else(|| node.p.get("text"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let sf = surface_id.to_owned();
    let nid = node.id.clone();
    let on_event = ctx.on_event.clone();
    let handler = move |next: &bool, _: &mut gpui_kit::Window, _: &mut App| {
        let mut payload = serde_json::json!({
            "ev": "change",
            "sf": sf,
            "id": nid,
            "value": val,
            "checked": *next,
        });
        if let Some(n) = &name
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("name".into(), Value::String(n.clone()));
        }
        on_event(sf.clone(), payload);
    };

    if ty == "radio" {
        let mut radio = Radio::new(elem_id)
            .checked(checked)
            .disabled(disabled)
            .small();
        if let Some(label) = label {
            radio = radio.label(label);
        }
        radio = with_tooltip(radio, node);
        if !disabled {
            radio = radio.on_click(handler);
        }
        radio.into_any_element()
    } else {
        let mut checkbox = Checkbox::new(elem_id)
            .checked(checked)
            .disabled(disabled)
            .small();
        if let Some(label) = label {
            checkbox = checkbox.label(label);
        }
        checkbox = with_tooltip(checkbox, node);
        if !disabled {
            checkbox = checkbox.on_click(handler);
        }
        checkbox.into_any_element()
    }
}

fn is_pua(code: u32) -> bool {
    (0xE000..=0xF8FF).contains(&code)
        || (0xF0000..=0xFFFFD).contains(&code)
        || (0x100000..=0x10FFFD).contains(&code)
}

/// Maps common Nerd Font PUA codepoints used by `omp` to readable Unicode symbols.
pub(super) fn pua_fallback_glyph(code: u32) -> &'static str {
    match code {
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
    }
}

/// Rewrites PUA codepoints to readable Unicode symbols when the terminal font
/// stack cannot shape them, preserving the original Nerd Font glyph otherwise.
pub(super) fn resolve_pua_icon_text(raw: &str, mut covers: impl FnMut(u32) -> bool) -> String {
    if !raw.chars().any(|ch| is_pua(ch as u32)) {
        return raw.to_owned();
    }
    if raw
        .chars()
        .filter(|ch| is_pua(*ch as u32))
        .all(|ch| covers(ch as u32))
    {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let code = ch as u32;
        if !is_pua(code) || covers(code) {
            out.push(ch);
        } else {
            out.push_str(pua_fallback_glyph(code));
        }
    }
    out
}

fn terminal_icon_font(cx: &App) -> Font {
    if let Some(cfg) = cx.try_global::<lyrel_ui_base::config::Config>() {
        let mut font = gpui_kit::font(cfg.font_family.clone());
        if !cfg.font_fallbacks.is_empty() {
            font.fallbacks = Some(FontFallbacks::from_fonts(cfg.font_fallbacks.clone()));
        }
        font
    } else {
        gpui_kit::font(cx.theme().mono_font_family.clone())
    }
}

thread_local! {
    static PUA_COVERAGE_CACHE: RefCell<HashMap<(u64, u32), bool>> = RefCell::new(HashMap::new());
}

fn terminal_covers_pua(cx: &App, font: &Font, code: u32) -> bool {
    let mut hasher = DefaultHasher::new();
    font.family.hash(&mut hasher);
    font.fallbacks.hash(&mut hasher);
    let key = (hasher.finish(), code);
    if let Some(cached) = PUA_COVERAGE_CACHE.with(|c| c.borrow().get(&key).copied()) {
        return cached;
    }
    let covered = lyrel_terminal::glyph::font_covers(cx, font, gpui_kit::px(14.0), code);
    PUA_COVERAGE_CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() >= 512 {
            cache.clear();
        }
        cache.insert(key, covered);
    });
    covered
}

/// Renders an `icon` span using the terminal's configured monospace/Nerd Font
/// stack first, falling back to readable Unicode symbols when uncovered.
pub(super) fn render_icon_span(
    raw_text: &str,
    color: Hsla,
    large: bool,
    bold: bool,
    cx: &App,
) -> AnyElement {
    let font = terminal_icon_font(cx);
    let uses_nerd_glyph = raw_text.chars().any(|ch| is_pua(ch as u32))
        && raw_text
            .chars()
            .filter(|ch| is_pua(*ch as u32))
            .all(|ch| terminal_covers_pua(cx, &font, ch as u32));
    let text = resolve_pua_icon_text(raw_text, |code| terminal_covers_pua(cx, &font, code));
    if text.is_empty() {
        return div().into_any_element();
    }
    div()
        .mr_0p5()
        .text_color(color)
        .when(large, |d| d.text_xl())
        .when(!large, |d| d.text_sm())
        .when(bold, |d| d.font_weight(FontWeight::SEMIBOLD))
        .when(uses_nerd_glyph, |d| d.font(font.clone()))
        .child(text.clone())
        .test_text(text)
        .into_any_element()
}

pub(super) fn render_effort(
    surface_id: &str,
    elem_id: ElementId,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
) -> AnyElement {
    let level = node.p.get("level").and_then(Value::as_str).unwrap_or("med");
    let icon = match level {
        "off" | "none" => LucideIcon::Circle,
        "low" | "minimal" => LucideIcon::Gauge,
        "medium" | "med" => LucideIcon::Activity,
        "high" => LucideIcon::Zap,
        "max" | "xhigh" => LucideIcon::Flame,
        _ => LucideIcon::Sparkles,
    };
    let el = div()
        .id(elem_id)
        .test_support()
        .text_color(ctx.theme.primary)
        .child(Icon::new(icon).xsmall().text_color(ctx.theme.primary));
    let el = wire_click_action(el, surface_id, node, ctx);
    let el = with_tooltip(el, node);
    super::menu::with_node_context_menu(el, surface_id, node, ctx)
}

pub(super) fn render_collapsible_chevron(collapsed: bool, color: Hsla) -> AnyElement {
    Icon::new(if collapsed {
        LucideIcon::ChevronRight
    } else {
        LucideIcon::ChevronDown
    })
    .xsmall()
    .text_color(color)
    .into_any_element()
}
