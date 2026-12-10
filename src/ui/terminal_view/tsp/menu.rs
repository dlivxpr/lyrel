//! Native `gpui-kit` context menus (`ContextMenuExt` + `PopupMenu`) and
//! raw-source clipboard copy for TSP nodes.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, h_flex,
    kbd::Kbd,
    menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem},
};
use gpui_kit::{
    AnyElement, App, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, Window,
    div, px,
};
use lyrel_ui_base::i18n::{L10nKey, t};
use serde_json::{Map, Value};

use super::interactions::{TspUiState, extract_node_action};
use super::links::{TspLinkTarget, execute_tsp_open, resolve_node_open, with_copy_affordance};
use super::render::{RenderCtx, build_action_event_with_value};
use super::store::{RenderedNode, SurfaceEventSink};
use super::widgets::lucide_icon;

/// Extracts the raw, unrendered source of a TSP node for `actions.copy` and
/// the default context-menu Copy item (`md`, `code`, `ansi`, `text`, `block`,
/// `href`, or a fallback over child text).
pub(crate) fn raw_node_source(node: &RenderedNode) -> String {
    let copy_target = extract_node_action(node, "copy").unwrap_or_default();
    let wants_href = copy_target == "href" || copy_target.ends_with("=href");
    if wants_href && let Some(href) = node.p.get("href").and_then(Value::as_str) {
        return href.to_owned();
    }
    let direct = match node.k.as_str() {
        "md" | "lyrel.markdown" => node
            .p
            .get("markdown")
            .or_else(|| node.p.get("md"))
            .or_else(|| node.p.get("text")),
        "code" | "ansi" | "text" | "block" | "editor" | "input" => node
            .p
            .get("text")
            .or_else(|| node.p.get("code"))
            .or_else(|| node.p.get("source"))
            .or_else(|| node.p.get("content")),
        "diff" => node.p.get("text").or_else(|| node.p.get("diff")),
        "rows" => {
            if let Some(arr) = node.p.get("lines").and_then(Value::as_array) {
                let joined = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
                return joined;
            }
            node.p.get("text")
        }
        "image" => node.p.get("src").or_else(|| node.p.get("alt")),
        _ => node
            .p
            .get("text")
            .or_else(|| node.p.get("label"))
            .or_else(|| node.p.get("value")),
    };
    if let Some(s) = direct.and_then(Value::as_str)
        && !s.is_empty()
    {
        return s.to_owned();
    }
    if let Some(href) = node.p.get("href").and_then(Value::as_str)
        && !href.is_empty()
    {
        return href.to_owned();
    }
    let mut child_text = String::new();
    for child in &node.c {
        let part = raw_node_source(child);
        if part.is_empty() {
            continue;
        }
        if !child_text.is_empty() {
            child_text.push(' ');
        }
        child_text.push_str(&part);
    }
    child_text
}

/// Writes `source` to the system clipboard and surfaces visible confirmation
/// (native toast + per-node copied marker).
pub(crate) fn copy_raw_source(
    source: &str,
    surface_id: &str,
    node_id: &str,
    ui: &Rc<RefCell<TspUiState>>,
    window: &mut Window,
    cx: &mut App,
) {
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(source.to_owned()));
    super::links::record_copy_confirmation(ui, surface_id, node_id, window, cx);
}

fn humanize_act(act: &str) -> String {
    let mut chars = act.replace(['-', '_'], " ").chars().collect::<Vec<_>>();
    if let Some(first) = chars.first_mut() {
        first.make_ascii_uppercase();
    }
    chars.into_iter().collect()
}

fn split_act_value(raw: &str) -> (&str, Option<&str>) {
    match raw.split_once('=') {
        Some((act, val)) => (act, Some(val)),
        None => (raw, None),
    }
}

fn menu_disabled(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        _ => false,
    }
}

fn entry_has_copy(entry: &Value) -> bool {
    match entry {
        Value::String(s) => s == "copy" || s.starts_with("copy="),
        Value::Object(obj) => obj.get("id").and_then(Value::as_str) == Some("copy"),
        _ => false,
    }
}

fn copy_menu_item(
    label: SharedString,
    raw_source: SharedString,
    surface_id: &str,
    node_id: &str,
    ui: &Rc<RefCell<TspUiState>>,
) -> PopupMenuItem {
    let sf = surface_id.to_owned();
    let nid = node_id.to_owned();
    let ui = ui.clone();
    PopupMenuItem::new(label)
        .icon(Icon::new(gpui_kit::assets::IconName::Copy).xsmall())
        .on_click(move |_, window, cx| {
            copy_raw_source(&raw_source, &sf, &nid, &ui, window, cx);
        })
}

#[allow(clippy::too_many_arguments)]
fn build_tsp_popup_menu(
    mut menu: PopupMenu,
    entries: &[Value],
    add_default_copy: bool,
    raw_source: &str,
    surface_id: &str,
    node_id: &str,
    ui: &Rc<RefCell<TspUiState>>,
    on_event: &SurfaceEventSink,
    window: &mut Window,
    cx: &mut gpui_kit::Context<PopupMenu>,
) -> PopupMenu {
    let (fg, muted) = {
        let theme = cx.theme();
        (theme.foreground, theme.muted_foreground)
    };
    let overrides = ui
        .borrow()
        .menu_checks
        .get(&(surface_id.to_owned(), node_id.to_owned()))
        .cloned()
        .unwrap_or_default();
    let raw_source: SharedString = raw_source.to_owned().into();

    for entry in entries {
        match entry {
            Value::String(raw) if raw == "-" => {
                menu = menu.separator();
            }
            Value::String(raw) if raw == "copy" => {
                menu = menu.item(copy_menu_item(
                    t(L10nKey::AppMenuCopy).into(),
                    raw_source.clone(),
                    surface_id,
                    node_id,
                    ui,
                ));
            }
            Value::String(raw) => {
                let (act, val) = split_act_value(raw);
                let sf = surface_id.to_owned();
                let nid = node_id.to_owned();
                let ev = on_event.clone();
                let act_owned = act.to_owned();
                let val_owned = val.map(str::to_owned);
                menu = menu.item(
                    PopupMenuItem::new(humanize_act(act)).on_click(move |_, _, _| {
                        ev(
                            sf.clone(),
                            build_action_event_with_value(
                                &sf,
                                &nid,
                                &act_owned,
                                val_owned.as_deref(),
                            ),
                        );
                    }),
                );
            }
            Value::Object(obj) => {
                if let Some(header) = obj.get("header").and_then(Value::as_str) {
                    menu = menu.item(PopupMenuItem::label(header.to_owned()));
                    continue;
                }
                if obj.get("separator").and_then(Value::as_bool) == Some(true) {
                    menu = menu.separator();
                    continue;
                }
                let Some(id) = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                else {
                    continue;
                };
                if id == "copy" && obj.get("items").is_none() {
                    let label = obj
                        .get("label")
                        .and_then(Value::as_str)
                        .map(SharedString::from)
                        .unwrap_or_else(|| t(L10nKey::AppMenuCopy).into());
                    menu = menu.item(copy_menu_item(
                        label,
                        raw_source.clone(),
                        surface_id,
                        node_id,
                        ui,
                    ));
                    continue;
                }

                let label = obj
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| humanize_act(&id));
                let icon = obj
                    .get("icon")
                    .and_then(Value::as_str)
                    .and_then(lucide_icon);
                let disabled = menu_disabled(obj.get("disabled"));
                let danger = obj.get("danger").and_then(Value::as_bool).unwrap_or(false);
                let is_check = obj.get("checked").and_then(Value::as_bool);
                let radio_group = obj.get("radio").and_then(Value::as_str).map(str::to_owned);
                let checked = (is_check.is_some() || radio_group.is_some()).then(|| {
                    let default = obj.get("checked").and_then(Value::as_bool).unwrap_or(false);
                    overrides.get(&id).copied().unwrap_or(default)
                });
                let sub_items = obj.get("items").and_then(Value::as_array);

                if let Some(sub_items) = sub_items.filter(|items| !items.is_empty()) {
                    let sub_entries = sub_items.clone();
                    let sub_source = raw_source.clone();
                    let sf = surface_id.to_owned();
                    let nid = node_id.to_owned();
                    let sub_ui = ui.clone();
                    let sub_ev = on_event.clone();
                    menu = menu.submenu_with_icon(
                        icon.map(Icon::new),
                        label,
                        window,
                        cx,
                        move |sub, window, cx| {
                            build_tsp_popup_menu(
                                sub,
                                &sub_entries,
                                false,
                                &sub_source,
                                &sf,
                                &nid,
                                &sub_ui,
                                &sub_ev,
                                window,
                                cx,
                            )
                        },
                    );
                    continue;
                }

                let keys: Vec<String> = obj
                    .get("keys")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let detail = obj
                    .get("detail")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);

                let mut item = if danger {
                    PopupMenuItem::new(label.clone())
                } else if !keys.is_empty() || detail.is_some() {
                    let row_label = label.clone();
                    let row_detail = detail.clone();
                    let row_keys = keys.clone();
                    PopupMenuItem::element(move |_, _| {
                        let mut right = h_flex().gap_1();
                        for key in &row_keys {
                            right = right.child(Kbd::label(key.clone()).outline());
                        }
                        let mut col = div()
                            .flex()
                            .flex_col()
                            .child(div().text_sm().text_color(fg).child(row_label.clone()));
                        if let Some(d) = &row_detail {
                            col = col.child(div().text_xs().text_color(muted).child(d.clone()));
                        }
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(col)
                            .child(right)
                    })
                } else {
                    PopupMenuItem::new(label.clone())
                };
                if let Some(ic) = icon {
                    item = item.icon(Icon::new(ic).xsmall());
                }
                if let Some(c) = checked {
                    item = item.checked(c);
                }
                if danger {
                    item = item.danger();
                }
                item = item.disabled(disabled);

                let sf = surface_id.to_owned();
                let nid = node_id.to_owned();
                let ev = on_event.clone();
                let ui_ref = ui.clone();
                let (act, val) = split_act_value(&id);
                let act_owned = act.to_owned();
                let val_owned = val.map(str::to_owned);
                let radio_peers: Vec<String> = radio_group
                    .as_deref()
                    .map(|group| {
                        entries
                            .iter()
                            .filter_map(Value::as_object)
                            .filter(|peer| peer.get("radio").and_then(Value::as_str) == Some(group))
                            .filter_map(|peer| {
                                peer.get("id").and_then(Value::as_str).map(str::to_owned)
                            })
                            .collect()
                    })
                    .unwrap_or_default();

                item = item.on_click(move |_, _, _| {
                    let mut next_checked = None;
                    if radio_group.is_some() {
                        let mut guard = ui_ref.borrow_mut();
                        let group_map = guard
                            .menu_checks
                            .entry((sf.clone(), nid.clone()))
                            .or_default();
                        for peer in &radio_peers {
                            group_map.insert(peer.clone(), peer == &id);
                        }
                        next_checked = Some(true);
                    } else if is_check.is_some() {
                        let next = !checked.unwrap_or(false);
                        ui_ref
                            .borrow_mut()
                            .menu_checks
                            .entry((sf.clone(), nid.clone()))
                            .or_default()
                            .insert(id.to_owned(), next);
                        next_checked = Some(next);
                    }
                    let mut payload =
                        build_action_event_with_value(&sf, &nid, &act_owned, val_owned.as_deref());
                    if let (Some(c), Some(obj)) = (next_checked, payload.as_object_mut()) {
                        obj.insert("checked".into(), Value::Bool(c));
                    }
                    ev(sf.clone(), payload);
                });
                menu = menu.item(item);
            }
            _ => {}
        }
    }

    if add_default_copy {
        if !entries.is_empty() {
            menu = menu.separator();
        }
        menu = menu.item(copy_menu_item(
            t(L10nKey::AppMenuCopy).into(),
            raw_source,
            surface_id,
            node_id,
            ui,
        ));
    }
    menu.min_w(px(180.))
}

/// Attaches a native `gpui-kit` `ContextMenu` (`PopupMenu`) when `controlling`
/// and the node declares `actions.menu`, `actions.copy`, or a copyable `href`.
/// Must be applied after all other styling, children, and event handlers on
/// the node's concrete element.
pub(super) fn with_node_context_menu<E>(
    el: E,
    surface_id: &str,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
) -> AnyElement
where
    E: InteractiveElement + ParentElement + Styled + IntoElement + 'static,
{
    let el = with_copy_affordance(el, surface_id, node, ctx);
    if !ctx.controlling {
        return el.into_any_element();
    }
    let open_target = resolve_node_open(node, ctx.env.cwd.as_deref())
        .filter(|(_, target)| !matches!(target, TspLinkTarget::Rejected));
    let entries = node
        .p
        .get("actions")
        .and_then(Value::as_object)
        .and_then(|a| a.get("menu"))
        .and_then(Value::as_array);
    let has_copyable = extract_node_action(node, "copy").is_some()
        || node
            .p
            .get("href")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
    let Some(entries) = entries else {
        if !has_copyable && open_target.is_none() {
            return el.into_any_element();
        }
        let raw_source = raw_node_source(node);
        let sf = surface_id.to_owned();
        let nid = node.id.clone();
        let ui = ctx.store.ui.clone();
        let on_event = ctx.on_event.clone();
        let on_open_path = ctx.env.on_open_path.clone();
        return el
            .context_menu(move |menu, window, cx| {
                let menu = add_open_menu_item(menu, &open_target, on_open_path.as_ref());
                build_tsp_popup_menu(
                    menu,
                    &[],
                    has_copyable && !raw_source.is_empty(),
                    &raw_source,
                    &sf,
                    &nid,
                    &ui,
                    &on_event,
                    window,
                    cx,
                )
            })
            .into_any_element();
    };

    if entries.is_empty() && !has_copyable && open_target.is_none() {
        return el.into_any_element();
    }
    let add_default_copy = has_copyable && !entries.iter().any(entry_has_copy);
    let raw_source = raw_node_source(node);
    let entries = entries.clone();
    let sf = surface_id.to_owned();
    let nid = node.id.clone();
    let ui = ctx.store.ui.clone();
    let on_event = ctx.on_event.clone();
    let on_open_path = ctx.env.on_open_path.clone();
    el.context_menu(move |menu, window, cx| {
        let menu = add_open_menu_item(menu, &open_target, on_open_path.as_ref());
        build_tsp_popup_menu(
            menu,
            &entries,
            add_default_copy,
            &raw_source,
            &sf,
            &nid,
            &ui,
            &on_event,
            window,
            cx,
        )
    })
    .into_any_element()
}

fn add_open_menu_item(
    menu: PopupMenu,
    open_target: &Option<(String, TspLinkTarget)>,
    on_open_path: Option<&super::store::OpenPathSink>,
) -> PopupMenu {
    let Some((_, target)) = open_target else {
        return menu;
    };
    let (label, icon) = match target {
        TspLinkTarget::Web(_) => (
            t(L10nKey::BrowserOpenExternal),
            gpui_kit::assets::IconName::ExternalLink,
        ),
        TspLinkTarget::WorkspacePath(_) => (
            t(L10nKey::FileTreeContextOpen),
            gpui_kit::assets::IconName::FileCode,
        ),
        TspLinkTarget::Rejected => return menu,
    };
    let target = target.clone();
    let on_open_path = on_open_path.cloned();
    menu.item(
        PopupMenuItem::new(label)
            .icon(Icon::new(icon).xsmall())
            .on_click(move |_, window, cx| {
                execute_tsp_open(&target, on_open_path.as_ref(), window, cx);
            }),
    )
    .separator()
}

/// Clears locally toggled menu check/radio state when the runtime replaces a
/// node's `actions` prop.
pub(super) fn clear_menu_checks_for_props(
    ui: &Rc<RefCell<TspUiState>>,
    surface_id: &str,
    node_id: &str,
    props: &Map<String, Value>,
) {
    if props.get("actions").is_some() {
        ui.borrow_mut()
            .menu_checks
            .remove(&(surface_id.to_owned(), node_id.to_owned()));
    }
}
