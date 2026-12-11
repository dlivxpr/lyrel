//! High-frequency TSP pointer interactions: tool confirmation panels,
//! picker/list selection, context menus, and safe copy/open helpers.

use std::collections::BTreeMap;

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::{
    Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    radio::Radio,
};
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Role, SharedString, StatefulInteractiveElement, Styled,
    TestSupportExt as _, div, prelude::FluentBuilder as _,
};
use serde_json::{Map, Value, json};

use super::menu::with_node_context_menu;
use super::render::{
    RenderCtx, build_action_event, build_action_event_with_value, is_node_hidden, render_node_in,
    render_spans_array, track_scroll_children,
};
use super::store::{RenderedNode, ScrollContainer};
use super::widgets::{lucide_icon, with_tooltip};

/// Local, client-only UI state for TSP interactions (scope radio selection,
/// context-menu check toggles, dismissed overlays, and copy confirmations).
///
/// Shared via `Rc<RefCell<_>>` on `TspSurfaceStore` so `'static` GPUI event
/// closures can update UI state without borrowing the surface tree. None of
/// this state bypasses `controlling` gating on emitted TSP events.
#[derive(Clone, Debug)]
pub(crate) struct OverlayUiState {
    pub(crate) focus: gpui_kit::FocusHandle,
    pub(crate) previous: Option<gpui_kit::FocusHandle>,
    pub(crate) initialized: bool,
    pub(crate) dismissed: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct TspUiState {
    tool_scopes: BTreeMap<(String, String), String>,
    pub(crate) menu_checks: BTreeMap<(String, String), BTreeMap<String, bool>>,
    pub(crate) last_copied: Option<(String, String)>,
    pub(crate) copy_seq: u64,
    pub(crate) overlays: BTreeMap<(String, String), OverlayUiState>,
}

impl TspUiState {
    pub(crate) fn remove_node(&mut self, surface_id: &str, node_id: &str) {
        let key = (surface_id.to_owned(), node_id.to_owned());
        self.tool_scopes.remove(&key);
        self.menu_checks.remove(&key);
        self.overlays.remove(&key);
        if self.last_copied.as_ref() == Some(&key) {
            self.last_copied = None;
        }
    }

    pub(crate) fn remove_subtree(&mut self, surface_id: &str, node: &RenderedNode) {
        self.remove_node(surface_id, &node.id);
        for child in &node.c {
            self.remove_subtree(surface_id, child);
        }
    }

    pub(crate) fn remove_surface(&mut self, surface_id: &str) {
        self.tool_scopes.retain(|(sf, _), _| sf != surface_id);
        self.menu_checks.retain(|(sf, _), _| sf != surface_id);
        self.overlays.retain(|(sf, _), _| sf != surface_id);
        if self
            .last_copied
            .as_ref()
            .is_some_and(|(sf, _)| sf == surface_id)
        {
            self.last_copied = None;
        }
    }
}

fn option_label(value: Option<&Value>, default: &str) -> String {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
        .to_owned()
}

fn parse_scopes(ask: Option<&Map<String, Value>>, scopes_look: bool) -> Vec<(String, String)> {
    let parsed: Vec<(String, String)> = ask
        .and_then(|a| a.get("scopes"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|entry| match entry {
                    Value::String(id) if !id.is_empty() => Some((id.clone(), id.clone())),
                    Value::Object(obj) => {
                        let id = obj.get("id").and_then(Value::as_str)?;
                        if id.is_empty() {
                            return None;
                        }
                        let label = obj
                            .get("label")
                            .and_then(Value::as_str)
                            .unwrap_or(id)
                            .to_owned();
                        Some((id.to_owned(), label))
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    if parsed.is_empty() && scopes_look {
        vec![
            ("once".into(), "Once".into()),
            ("session".into(), "Session".into()),
            ("always".into(), "Always".into()),
        ]
    } else {
        parsed
    }
}

/// Renders a `tool` node's pending approval panel (`status: "ask"` with `ask`
/// contents) using native `gpui-kit` `Radio` scopes and `Button` actions.
///
/// Clicking Allow / Deny / Always emits `action` with `act` set to `allow`,
/// `deny`, or `always` and the selected scope as `value` (when present).
/// Read-only observers see disabled controls and never emit events.
pub(super) fn render_tool_confirm(
    surface_id: &str,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
) -> Option<AnyElement> {
    if node.k != "tool" || node.p.get("approved").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let status = node.p.get("status").and_then(Value::as_str);
    let ask_obj = node
        .p
        .get("ask")
        .or_else(|| node.p.get("confirm"))
        .and_then(Value::as_object);
    let is_ask = status == Some("ask") || (status.is_none() && ask_obj.is_some());
    if !is_ask {
        return None;
    }

    let confirm_prop = node.p.get("confirm");
    let confirm_look = confirm_prop.and_then(Value::as_str).unwrap_or("card");
    let allowed_acts: Option<Vec<&str>> = confirm_prop.and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(Value::as_str)
            .filter(|act| matches!(*act, "allow" | "deny" | "always"))
            .collect()
    });
    let act_enabled = |act: &str| allowed_acts.as_ref().is_none_or(|acts| acts.contains(&act));

    let scopes = parse_scopes(ask_obj, confirm_look == "scopes");
    let show_scopes = !scopes.is_empty()
        && (confirm_look == "scopes" || ask_obj.and_then(|a| a.get("scopes")).is_some());
    let key = (surface_id.to_owned(), node.id.clone());
    let selected_scope = ctx
        .store
        .ui
        .borrow()
        .tool_scopes
        .get(&key)
        .cloned()
        .or_else(|| {
            ask_obj
                .and_then(|a| a.get("scope"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .or_else(|| {
            show_scopes
                .then(|| scopes.first().map(|(id, _)| id.clone()))
                .flatten()
        });

    let question = ask_obj
        .and_then(|a| a.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("Approve this tool call?");
    let allow_label = option_label(ask_obj.and_then(|a| a.get("allow")), "Allow");
    let deny_label = option_label(ask_obj.and_then(|a| a.get("deny")), "Deny");
    let always_prop = ask_obj.and_then(|a| a.get("always"));
    let show_always = act_enabled("always") && always_prop.and_then(Value::as_bool) != Some(false);
    let always_label = option_label(always_prop, "Always");

    let controlling = ctx.controlling;
    let theme = ctx.theme;
    let on_event = ctx.on_event.clone();

    let mut panel = div()
        .id(ElementId::Name(SharedString::from(format!(
            "tsp-tool-confirm-{surface_id}-{}",
            node.id
        ))))
        .test_support()
        .role(Role::Group)
        .aria_label(question.to_owned())
        .w_full()
        .flex()
        .flex_col()
        .gap_1p5()
        .rounded_md()
        .border_1()
        .border_color(theme.warning.opacity(0.55))
        .bg(theme.warning.opacity(0.08))
        .p_2()
        .child(
            div()
                .text_sm()
                .text_color(theme.foreground)
                .child(question.to_owned()),
        );

    if show_scopes {
        let mut scope_row = div()
            .id(ElementId::Name(SharedString::from(format!(
                "tsp-tool-scopes-{surface_id}-{}",
                node.id
            ))))
            .test_support()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_3();
        for (scope_id, scope_label) in &scopes {
            let checked = selected_scope.as_deref() == Some(scope_id.as_str());
            let mut radio = Radio::new(ElementId::Name(SharedString::from(format!(
                "tsp-tool-scope-{surface_id}-{}-{scope_id}",
                node.id
            ))))
            .checked(checked)
            .label(scope_label.clone())
            .small()
            .disabled(!controlling);
            if controlling {
                let ui = ctx.store.ui.clone();
                let sf = surface_id.to_owned();
                let nid = node.id.clone();
                let sid = scope_id.clone();
                radio = radio.on_click(move |_, window, _| {
                    ui.borrow_mut()
                        .tool_scopes
                        .insert((sf.clone(), nid.clone()), sid.clone());
                    window.refresh();
                });
            }
            scope_row = scope_row.child(radio);
        }
        panel = panel.child(scope_row);
    }

    let mut buttons = h_flex().w_full().justify_end().gap_2();
    if act_enabled("deny") {
        let mut deny = Button::new(ElementId::Name(SharedString::from(format!(
            "tsp-tool-deny-{surface_id}-{}",
            node.id
        ))))
        .xsmall()
        .ghost()
        .label(deny_label)
        .disabled(!controlling);
        if controlling {
            let sf = surface_id.to_owned();
            let nid = node.id.clone();
            let ev = on_event.clone();
            let scope = selected_scope.clone();
            deny = deny.on_click(move |_, _, _| {
                ev(
                    sf.clone(),
                    build_action_event_with_value(&sf, &nid, "deny", scope.as_deref()),
                );
            });
        }
        buttons = buttons.child(deny);
    }
    if show_always {
        let mut always = Button::new(ElementId::Name(SharedString::from(format!(
            "tsp-tool-always-{surface_id}-{}",
            node.id
        ))))
        .xsmall()
        .outline()
        .label(always_label)
        .disabled(!controlling);
        if controlling {
            let sf = surface_id.to_owned();
            let nid = node.id.clone();
            let ev = on_event.clone();
            let scope = selected_scope.clone();
            always = always.on_click(move |_, _, _| {
                ev(
                    sf.clone(),
                    build_action_event_with_value(&sf, &nid, "always", scope.as_deref()),
                );
            });
        }
        buttons = buttons.child(always);
    }
    if act_enabled("allow") {
        let mut allow = Button::new(ElementId::Name(SharedString::from(format!(
            "tsp-tool-allow-{surface_id}-{}",
            node.id
        ))))
        .xsmall()
        .primary()
        .label(allow_label)
        .disabled(!controlling);
        if controlling {
            let sf = surface_id.to_owned();
            let nid = node.id.clone();
            let ev = on_event.clone();
            let scope = selected_scope.clone();
            allow = allow.on_click(move |_, _, _| {
                ev(
                    sf.clone(),
                    build_action_event_with_value(&sf, &nid, "allow", scope.as_deref()),
                );
            });
        }
        buttons = buttons.child(allow);
    }
    panel = panel.child(buttons);
    Some(panel.into_any_element())
}

pub(super) fn extract_node_action(node: &RenderedNode, key: &str) -> Option<String> {
    node.p
        .get("actions")
        .and_then(Value::as_object)
        .and_then(|a| a.get(key))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn is_node_disabled(node: &RenderedNode) -> bool {
    match node.p.get("disabled") {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        _ => false,
    }
}

/// Wires TSP `actions.click` and `actions.dblclick` (plus `list`/`picker`
/// `select` and `activate` item events) using GPUI's native `on_click` event
/// count, keeping the desktop default arrow cursor and component hover styles.
///
/// Read-only observers (`controlling == false`) get no pointer handler.
pub(super) fn wire_node_actions<E>(
    el: E,
    surface_id: &str,
    node: &RenderedNode,
    item_parent: Option<&str>,
    ctx: &RenderCtx<'_>,
) -> E
where
    E: StatefulInteractiveElement + Styled,
{
    if !ctx.controlling || is_node_disabled(node) {
        return el;
    }
    let click_act = extract_node_action(node, "click");
    let dbl_act = extract_node_action(node, "dblclick");
    let item_event = item_parent.map(|pid| (pid.to_owned(), node.id.clone()));
    if click_act.is_none() && dbl_act.is_none() && item_event.is_none() {
        return el;
    }

    let sf = surface_id.to_owned();
    let nid = node.id.clone();
    let on_event = ctx.on_event.clone();
    let ui = ctx.store.ui.clone();
    let copy_source = (click_act.as_deref() == Some("copy") || dbl_act.as_deref() == Some("copy"))
        .then(|| super::menu::raw_node_source(node))
        .filter(|s| !s.is_empty());
    el.on_click(move |event: &ClickEvent, window, cx| {
        if event.click_count() >= 2 {
            if let Some(raw) = &dbl_act {
                if raw == "copy" {
                    if let Some(src) = &copy_source {
                        super::menu::copy_raw_source(src, &sf, &nid, &ui, window, cx);
                    }
                } else {
                    on_event(sf.clone(), build_action_event(&sf, &nid, raw));
                }
            }
            if let Some((list_id, item_id)) = &item_event {
                on_event(
                    sf.clone(),
                    json!({"ev": "activate", "sf": sf, "id": list_id, "item": item_id}),
                );
            } else if dbl_act.is_none()
                && let Some(raw) = &click_act
                && raw != "copy"
            {
                on_event(sf.clone(), build_action_event(&sf, &nid, raw));
            }
        } else {
            if let Some(raw) = &click_act {
                if raw == "copy" {
                    if let Some(src) = &copy_source {
                        super::menu::copy_raw_source(src, &sf, &nid, &ui, window, cx);
                    }
                } else {
                    on_event(sf.clone(), build_action_event(&sf, &nid, raw));
                }
            }
            if let Some((list_id, item_id)) = &item_event {
                on_event(
                    sf.clone(),
                    json!({"ev": "select", "sf": sf, "id": list_id, "item": item_id}),
                );
            }
        }
    })
}

fn item_label_text(item: &Value) -> String {
    match item.get("label").or_else(|| item.get("text")) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(obj)) => obj
            .get("spans")
            .and_then(Value::as_array)
            .map(|spans| {
                spans
                    .iter()
                    .filter_map(|s| s.get("t").and_then(Value::as_str))
                    .collect::<String>()
            })
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn render_picker_catalog_item(
    surface_id: &str,
    picker_id: &str,
    item: &Value,
    selected_id: Option<&str>,
    current_ids: &[String],
    ctx: &RenderCtx<'_>,
    cx: &App,
) -> AnyElement {
    let theme = ctx.theme;
    let Some(id) = item.get("id").and_then(Value::as_str) else {
        return div().into_any_element();
    };
    let label = item_label_text(item);
    let detail = item
        .get("detail")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let selected = item
        .get("selected")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || selected_id == Some(id);
    let current = item
        .get("current")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || current_ids.iter().any(|c| c == id);
    let disabled = match item.get("disabled") {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        _ => false,
    };
    let tip = item
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            item.get("disabled")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });

    let mut row = div()
        .id(ElementId::Name(SharedString::from(format!(
            "tsp-picker-item-{surface_id}-{picker_id}-{id}"
        ))))
        .test_support()
        .role(Role::ListBoxOption)
        .aria_label(if label.is_empty() { id } else { label.as_str() }.to_owned())
        .aria_selected(selected)
        .w_full()
        .px_2()
        .py_1()
        .rounded_sm()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .text_sm()
        .when(selected, |d| d.bg(theme.list_active))
        .when(current && !selected, |d| {
            d.border_l_2().border_color(theme.accent).pl_1p5()
        })
        .when(disabled, |d| {
            d.text_color(theme.muted_foreground).opacity(0.6)
        })
        .when(!disabled, |d| {
            d.text_color(theme.foreground)
                .hover(|h| h.bg(theme.list_hover))
        });

    if let Some(icon) = item
        .get("icon")
        .and_then(Value::as_str)
        .and_then(lucide_icon)
    {
        row = row.child(Icon::new(icon).xsmall().text_color(if selected {
            theme.primary
        } else {
            theme.muted_foreground
        }));
    }
    if let Some(spans) = item
        .get("label")
        .and_then(|l| l.get("spans"))
        .and_then(Value::as_array)
        .filter(|s| !s.is_empty())
    {
        row = row.child(render_spans_array(
            spans,
            theme.foreground,
            false,
            theme,
            &ctx.fonts,
            cx,
        ));
    } else {
        row = row.child(div().flex_1().min_w_0().child(label));
    }
    if !detail.is_empty() {
        row = row.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(detail.to_owned()),
        );
    }

    if ctx.controlling && !disabled {
        let sf = surface_id.to_owned();
        let pid = picker_id.to_owned();
        let iid = id.to_owned();
        let on_event = ctx.on_event.clone();
        row = row.on_click(move |event: &ClickEvent, _, _| {
            let ev = if event.click_count() >= 2 {
                "activate"
            } else {
                "select"
            };
            on_event(
                sf.clone(),
                json!({"ev": ev, "sf": sf, "id": pid, "item": iid}),
            );
        });
    }
    if let Some(tip) = tip {
        row = row.tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
        });
    }
    let item_node = RenderedNode {
        id: id.to_owned(),
        k: "item".into(),
        p: item.as_object().cloned().unwrap_or_default(),
        c: Vec::new(),
    };
    with_node_context_menu(row, surface_id, &item_node, ctx)
}

/// Renders a `list` or `picker` node, including `picker` catalog `items`,
/// optional title/query header, and interactive child `item` nodes.
pub(super) fn render_list_or_picker(
    surface_id: &str,
    elem_id: ElementId,
    node: &RenderedNode,
    child_owner: Option<&ScrollContainer>,
    ctx: &RenderCtx<'_>,
    cx: &App,
) -> AnyElement {
    let theme = ctx.theme;
    let is_picker = node.k == "picker";
    let mut col = div()
        .id(elem_id)
        .test_support()
        .role(Role::ListBox)
        .w_full()
        .flex()
        .flex_col()
        .gap_0p5();

    if is_picker {
        let title = node.p.get("title").and_then(|v| match v {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            _ => None,
        });
        let subtitle = node
            .p
            .get("subtitle")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        if let Some(title) = title {
            let mut head = div()
                .px_1()
                .pb_1()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(title),
                );
            if let Some(sub) = subtitle {
                head = head.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(sub.to_owned()),
                );
            }
            col = col.child(head);
        }
        if let Some(query) = node.p.get("query").and_then(Value::as_str) {
            let placeholder = node
                .p
                .get("placeholder")
                .and_then(Value::as_str)
                .unwrap_or("Search…");
            let mut search = div()
                .id(ElementId::Name(SharedString::from(format!(
                    "tsp-picker-query-{surface_id}-{}",
                    node.id
                ))))
                .test_support()
                .mx_1()
                .mb_1()
                .px_2()
                .py_1()
                .rounded_sm()
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.4))
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .text_sm()
                .child(
                    Icon::new(LucideIcon::Search)
                        .xsmall()
                        .text_color(theme.muted_foreground),
                );
            if query.is_empty() {
                search = search.child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(placeholder.to_owned()),
                );
            } else {
                search = search.child(div().text_color(theme.foreground).child(query.to_owned()));
            }
            col = col.child(search);
        }
    }

    let selected_id = node.p.get("selected").and_then(Value::as_str);
    let current_ids: Vec<String> = node
        .p
        .get("current")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    if let Some(items) = node.p.get("items").and_then(Value::as_array) {
        let by_id: BTreeMap<&str, &Value> = items
            .iter()
            .filter_map(|it| it.get("id").and_then(Value::as_str).map(|id| (id, it)))
            .collect();
        let ordered: Vec<&Value> = match node.p.get("order").and_then(Value::as_array) {
            Some(order) if !order.is_empty() => order
                .iter()
                .filter_map(|entry| entry.as_str().and_then(|id| by_id.get(id).copied()))
                .collect(),
            _ => items.iter().collect(),
        };
        for item in ordered {
            col = col.child(render_picker_catalog_item(
                surface_id,
                &node.id,
                item,
                selected_id,
                &current_ids,
                ctx,
                cx,
            ));
        }
    }

    let visible_children: Vec<&RenderedNode> =
        node.c.iter().filter(|n| !is_node_hidden(n)).collect();
    if !visible_children.is_empty() {
        let item_refs: Vec<RenderedNode> = visible_children.iter().map(|n| (*n).clone()).collect();
        let mut body = track_scroll_children(
            div().w_full().flex().flex_col().gap_0p5(),
            surface_id,
            0,
            &item_refs,
            child_owner,
            ctx,
        );
        for child in visible_children {
            if child.k == "item" {
                body = body.child(render_item_node(
                    surface_id,
                    child,
                    child_owner,
                    Some(&node.id),
                    ctx,
                    cx,
                ));
            } else {
                body = body.child(render_node_in(surface_id, child, child_owner, ctx, cx));
            }
        }
        col = col.child(body);
    }

    let col = col.test_text(
        node.p
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    );
    with_node_context_menu(col, surface_id, node, ctx)
}

/// Renders an `item` node inside a `list`/`picker` (or standalone) with
/// native selection styling and `select`/`activate` pointer events.
pub(super) fn render_item_node(
    surface_id: &str,
    node: &RenderedNode,
    child_owner: Option<&ScrollContainer>,
    list_id: Option<&str>,
    ctx: &RenderCtx<'_>,
    cx: &App,
) -> AnyElement {
    let theme = ctx.theme;
    let selected = node.p.get("selected").and_then(Value::as_bool) == Some(true);
    let disabled = is_node_disabled(node);
    let text = node
        .p
        .get("text")
        .or_else(|| node.p.get("label"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let detail = node
        .p
        .get("detail")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let prefix_count = usize::from(!text.is_empty()) + usize::from(!detail.is_empty());
    let mut row = track_scroll_children(div(), surface_id, prefix_count, &node.c, child_owner, ctx)
        .id(ElementId::Name(SharedString::from(format!(
            "tsp-{surface_id}-{}",
            node.id
        ))))
        .test_support()
        .role(Role::ListBoxOption)
        .aria_selected(selected)
        .when(!text.is_empty(), |d| d.aria_label(text.to_owned()))
        .w_full()
        .px_2()
        .py_1()
        .rounded_sm()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .text_sm()
        .when(selected, |d| d.bg(theme.list_active))
        .when(disabled, |d| {
            d.text_color(theme.muted_foreground).opacity(0.6)
        })
        .when(!disabled, |d| {
            d.text_color(theme.foreground)
                .hover(|h| h.bg(theme.list_hover))
        });
    row = wire_node_actions(row, surface_id, node, list_id, ctx);
    row = with_tooltip(row, node);
    if let Some(icon) = node
        .p
        .get("icon")
        .and_then(Value::as_str)
        .and_then(lucide_icon)
    {
        row = row.child(Icon::new(icon).xsmall().text_color(theme.muted_foreground));
    }
    if !text.is_empty() {
        row = row.child(div().flex_1().min_w_0().child(text.to_owned()));
    }
    if !detail.is_empty() {
        row = row.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(detail.to_owned()),
        );
    }
    for child in &node.c {
        if !is_node_hidden(child) {
            row = row.child(render_node_in(surface_id, child, child_owner, ctx, cx));
        }
    }
    with_node_context_menu(row, surface_id, node, ctx)
}
