//! Client-side TSP v1 surface state and GPUI renderer for `NextTerminal`.
//!
//! `lyrel-app` never links L1 crates (`lyrel-tsp`, `lyrel-runtime`, `lyrel-vt`).
//! Surface frames arrive over `lyrel_wire::push::SURFACE` (<= 64 KiB) or
//! `BULK` snapshots (> 64 KiB) and are rendered natively in GPUI across all
//! three modes (`inline`, `screen`, `flow`) and three regions (`main`, `dock`,
//! `layer`).

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::{
    AnyElement, App, ElementId, InteractiveElement as _, IntoElement as _, ParentElement as _,
    SharedString, Styled as _, div, prelude::FluentBuilder as _,
};
use lyrel_wire::push::SurfaceFrame;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SurfaceMode {
    #[default]
    Inline,
    Screen,
    Flow,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct RenderedNode {
    pub(crate) id: String,
    pub(crate) k: String,
    #[serde(default)]
    pub(crate) p: Map<String, Value>,
    #[serde(default)]
    pub(crate) c: Vec<Self>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct RenderedSurface {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) mode: SurfaceMode,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) role: Option<String>,
    #[serde(default = "default_true")]
    pub(crate) listen: bool,
    #[serde(default)]
    pub(crate) anchor: u64,
    #[serde(default = "default_true")]
    pub(crate) open: bool,
    #[serde(default)]
    pub(crate) settled: bool,
    #[serde(default)]
    pub(crate) tombstone: bool,
    #[serde(default)]
    pub(crate) suspended: bool,
    #[serde(default)]
    pub(crate) seq: u64,
    #[serde(default)]
    pub(crate) main: Vec<RenderedNode>,
    #[serde(default)]
    pub(crate) dock: Vec<RenderedNode>,
    #[serde(default)]
    pub(crate) layer: Vec<RenderedNode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) fold_start: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) fold_end: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) lens_id: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Default)]
pub(crate) struct TspSurfaceStore {
    surfaces: BTreeMap<String, RenderedSurface>,
    unfolded_lenses: HashSet<String>,
}

impl TspSurfaceStore {
    pub(crate) fn is_empty(&self) -> bool {
        self.surfaces.is_empty()
    }

    pub(crate) fn surfaces(&self) -> &BTreeMap<String, RenderedSurface> {
        &self.surfaces
    }

    /// Toggles "View raw terminal output" for a Command Lens surface.
    pub(crate) fn toggle_lens_raw(&mut self, surface_id: &str) {
        if !self.unfolded_lenses.remove(surface_id) {
            self.unfolded_lenses.insert(surface_id.to_owned());
        }
    }

    pub(crate) fn is_lens_folded(&self, surface_id: &str) -> bool {
        self.surfaces.get(surface_id).is_some_and(|s| {
            s.lens_id.is_some()
                && s.fold_start.is_some()
                && s.fold_end.is_some()
                && !s.tombstone
                && !self.unfolded_lenses.contains(surface_id)
        })
    }

    /// Projects the authoritative `lyrel-vt` rows with active Command Lens folds applied.
    ///
    /// - When a Command Lens is folded, its underlying `[fold_start..=fold_end]` logical-line
    ///   range is hidden so there are zero duplicate lines.
    /// - Toggling "View raw terminal output" or entering `alt_screen` instantaneously returns
    ///   the complete underlying rows with zero data loss and zero duplicate lines.
    pub(crate) fn visible_rows(
        &self,
        raw_rows: &Arc<[lyrel_wire::terminal::Row]>,
        alt_screen: bool,
    ) -> Arc<[lyrel_wire::terminal::Row]> {
        if alt_screen {
            return raw_rows.clone();
        }
        let folded_ranges: Vec<(u64, u64)> = self
            .surfaces
            .values()
            .filter(|s| self.is_lens_folded(&s.id))
            .filter_map(|s| Some((s.fold_start?, s.fold_end?)))
            .collect();
        if folded_ranges.is_empty() {
            return raw_rows.clone();
        }
        let filtered: Vec<lyrel_wire::terminal::Row> = raw_rows
            .iter()
            .filter(|row| {
                !folded_ranges
                    .iter()
                    .any(|&(start, end)| row.anchor >= start && row.anchor <= end)
            })
            .cloned()
            .enumerate()
            .map(|(idx, mut row)| {
                row.index = idx as u16;
                row
            })
            .collect();
        filtered.into()
    }

    pub(crate) fn has_active_screen(&self) -> bool {
        self.surfaces
            .values()
            .any(|s| s.mode == SurfaceMode::Screen && s.open && !s.suspended && !s.tombstone)
    }

    pub(crate) fn paintable_seqs(&self) -> Vec<(String, u64)> {
        self.surfaces
            .values()
            .filter(|s| s.listen && s.seq > 0 && !s.tombstone)
            .map(|s| (s.id.clone(), s.seq))
            .collect()
    }

    pub(crate) fn apply_snapshot_bytes(&mut self, bytes: &[u8]) {
        if let Ok(surface) = serde_json::from_slice::<RenderedSurface>(bytes) {
            self.surfaces.insert(surface.id.clone(), surface);
        }
    }

    pub(crate) fn apply_frame(&mut self, frame: SurfaceFrame) {
        let SurfaceFrame::Ops {
            surface_id,
            seq,
            payload,
        } = frame
        else {
            return;
        };
        let Some(op) = payload.get("op").and_then(Value::as_str) else {
            return;
        };
        match op {
            "open" | "adopt" => {
                if let Some(snap) = payload.get("snapshot")
                    && let Ok(surface) = serde_json::from_value::<RenderedSurface>(snap.clone())
                {
                    self.surfaces.insert(surface.id.clone(), surface);
                }
            }
            "close" => {
                let keep = payload
                    .get("keep")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if !keep {
                    self.surfaces.remove(&surface_id);
                } else if let Some(s) = self.surfaces.get_mut(&surface_id) {
                    s.open = false;
                    s.settled = true;
                }
            }
            "tombstone" => {
                if let Some(s) = self.surfaces.get_mut(&surface_id) {
                    s.main.clear();
                    s.dock.clear();
                    s.layer.clear();
                    s.tombstone = true;
                    s.open = false;
                    s.settled = true;
                }
            }
            "frame" => {
                let surface = self
                    .surfaces
                    .entry(surface_id.clone())
                    .or_insert_with(|| RenderedSurface {
                        id: surface_id.clone(),
                        ..Default::default()
                    });
                surface.seq = surface.seq.max(seq);
                if let Some(listen) = payload.get("listen").and_then(Value::as_bool) {
                    surface.listen = listen;
                }
                if let Some(ops) = payload.get("ops").and_then(Value::as_array) {
                    for op in ops {
                        apply_client_op(surface, op);
                    }
                }
            }
            _ => {}
        }
    }
}

fn apply_client_op(surface: &mut RenderedSurface, op: &Value) {
    let Some(arr) = op.as_array() else {
        return;
    };
    let Some(tag) = arr.first().and_then(Value::as_str) else {
        return;
    };
    match tag {
        "add" if arr.len() >= 5 => {
            let Some(parent) = arr[2].as_str() else {
                return;
            };
            let before = arr[3].as_str();
            let Ok(node) = serde_json::from_value::<RenderedNode>(arr[4].clone()) else {
                return;
            };
            if parent == surface.id {
                match node.id.as_str() {
                    "main" => {
                        surface.main = if node.c.is_empty() && node.k != "col" {
                            vec![node]
                        } else {
                            node.c
                        };
                        return;
                    }
                    "dock" => {
                        surface.dock = if node.c.is_empty() && node.k != "col" {
                            vec![node]
                        } else {
                            node.c
                        };
                        return;
                    }
                    "layer" => {
                        surface.layer = if node.c.is_empty() && node.k != "col" {
                            vec![node]
                        } else {
                            node.c
                        };
                        return;
                    }
                    _ => {}
                }
            }
            match parent {
                "main" => insert_child(&mut surface.main, before, node),
                "dock" => insert_child(&mut surface.dock, before, node),
                "layer" => insert_child(&mut surface.layer, before, node),
                other => {
                    let _ = insert_into_tree(&mut surface.main, other, before, &node)
                        || insert_into_tree(&mut surface.dock, other, before, &node)
                        || insert_into_tree(&mut surface.layer, other, before, &node);
                }
            }
        }
        "set" if arr.len() >= 3 => {
            let Some(id) = arr[1].as_str() else { return };
            let Some(props) = arr[2].as_object() else {
                return;
            };
            let _ = update_node(&mut surface.main, id, |n| merge_props(&mut n.p, props))
                || update_node(&mut surface.dock, id, |n| merge_props(&mut n.p, props))
                || update_node(&mut surface.layer, id, |n| merge_props(&mut n.p, props));
        }
        "text" if arr.len() >= 4 => {
            let Some(id) = arr[1].as_str() else { return };
            let Some(mode) = arr[2].as_str() else { return };
            let Some(text) = arr[3].as_str() else { return };
            let apply = |n: &mut RenderedNode| {
                let updated = match mode {
                    "append" => {
                        let cur = n.p.get("text").and_then(Value::as_str).unwrap_or_default();
                        format!("{cur}{text}")
                    }
                    _ => text.to_owned(),
                };
                n.p.insert("text".into(), Value::String(updated));
            };
            let _ = update_node(&mut surface.main, id, apply)
                || update_node(&mut surface.dock, id, apply)
                || update_node(&mut surface.layer, id, apply);
        }
        "del" if arr.len() >= 2 => {
            let Some(id) = arr[1].as_str() else { return };
            match id {
                "main" => surface.main.clear(),
                "dock" => surface.dock.clear(),
                "layer" => surface.layer.clear(),
                other => {
                    remove_node(&mut surface.main, other);
                    remove_node(&mut surface.dock, other);
                    remove_node(&mut surface.layer, other);
                }
            }
        }
        "suspend" => surface.suspended = true,
        "resume" => surface.suspended = false,
        _ => {}
    }
}

fn merge_props(target: &mut Map<String, Value>, patch: &Map<String, Value>) {
    for (k, v) in patch {
        if v.is_null() {
            target.remove(k);
        } else {
            target.insert(k.clone(), v.clone());
        }
    }
}

fn insert_child(list: &mut Vec<RenderedNode>, before: Option<&str>, node: RenderedNode) {
    list.retain(|n| n.id != node.id);
    if let Some(before_id) = before
        && let Some(pos) = list.iter().position(|n| n.id == before_id)
    {
        list.insert(pos, node);
        return;
    }
    list.push(node);
}

fn insert_into_tree(
    list: &mut [RenderedNode],
    parent_id: &str,
    before: Option<&str>,
    node: &RenderedNode,
) -> bool {
    for item in list {
        if item.id == parent_id {
            insert_child(&mut item.c, before, node.clone());
            return true;
        }
        if insert_into_tree(&mut item.c, parent_id, before, node) {
            return true;
        }
    }
    false
}

fn update_node(
    list: &mut [RenderedNode],
    id: &str,
    mut f: impl FnMut(&mut RenderedNode),
) -> bool {
    for item in list {
        if item.id == id {
            f(item);
            return true;
        }
        if update_node_ref(&mut item.c, id, &mut f) {
            return true;
        }
    }
    false
}

fn update_node_ref(
    list: &mut [RenderedNode],
    id: &str,
    f: &mut impl FnMut(&mut RenderedNode),
) -> bool {
    for item in list {
        if item.id == id {
            f(item);
            return true;
        }
        if update_node_ref(&mut item.c, id, f) {
            return true;
        }
    }
    false
}

fn remove_node(list: &mut Vec<RenderedNode>, id: &str) {
    list.retain(|n| n.id != id);
    for item in list {
        remove_node(&mut item.c, id);
    }
}

pub(crate) type SurfaceEventSink = Arc<dyn Fn(String, Value) + Send + Sync>;
pub(crate) type LensToggleSink = Arc<dyn Fn(String, &mut App)>;

/// Renders all active TSP surfaces (`inline`, `screen`, `flow`) with their
/// `main`, `dock`, and `layer` regions. Interactive controls emit events ONLY
/// when `controlling == true`.
pub(crate) fn render_tsp_surfaces(
    store: &TspSurfaceStore,
    controlling: bool,
    on_event: SurfaceEventSink,
    on_toggle_raw: Option<LensToggleSink>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let mut container = div()
        .id("tsp-surfaces-root")
        .w_full()
        .flex()
        .flex_col()
        .gap_2()
        .p_2();

    for surface in store.surfaces().values() {
        if surface.suspended {
            continue;
        }
        let is_lens = surface.lens_id.is_some() && surface.fold_start.is_some();
        let folded = store.is_lens_folded(&surface.id);
        container = container.child(render_single_surface(
            surface,
            controlling,
            is_lens,
            folded,
            on_event.clone(),
            on_toggle_raw.clone(),
            theme,
            cx,
        ));
    }
    container.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_single_surface(
    surface: &RenderedSurface,
    controlling: bool,
    is_lens: bool,
    folded: bool,
    on_event: SurfaceEventSink,
    on_toggle_raw: Option<LensToggleSink>,
    theme: &gpui_kit::component::Theme,
    cx: &App,
) -> AnyElement {
    let mode_label = match surface.mode {
        SurfaceMode::Inline => "inline",
        SurfaceMode::Screen => "screen",
        SurfaceMode::Flow => "flow",
    };

    if surface.tombstone {
        let label = format!(
            "Surface evicted (anchor #{}{})",
            surface.anchor,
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
        .gap_1()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .when(surface.mode == SurfaceMode::Screen, |el| el.flex_1());

    if surface.title.is_some() || is_lens {
        let title_text = surface
            .title
            .clone()
            .unwrap_or_else(|| surface.id.clone());
        let mut header_right = div().flex().items_center().gap_2().child(format!(
            "{mode_label} · #{}",
            surface.anchor
        ));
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
            header_right = header_right.child(btn);
        }
        card = card.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(title_text)
                .child(header_right),
        );
    }

    if is_lens && !folded {
        // Unfolded to raw terminal rows: keep only the compact header bar to re-fold.
        return card.into_any_element();
    }

    // Region 1: `main`
    if !surface.main.is_empty() {
        let mut main_el = div()
            .id(ElementId::Name(SharedString::from(format!(
                "tsp-region-main-{}",
                surface.id
            ))))
            .w_full()
            .flex()
            .flex_col()
            .gap_1();
        for node in &surface.main {
            main_el = main_el.child(render_node(
                &surface.id,
                node,
                controlling,
                on_event.clone(),
                theme,
                cx,
            ));
        }
        card = card.child(main_el);
    }

    // Region 2: `dock` (pinned bottom bar)
    if !surface.dock.is_empty() {
        let mut dock_el = div()
            .id(ElementId::Name(SharedString::from(format!(
                "tsp-region-dock-{}",
                surface.id
            ))))
            .w_full()
            .pt_1()
            .border_t_1()
            .border_color(theme.border)
            .flex()
            .flex_row()
            .items_center()
            .gap_2();
        for node in &surface.dock {
            dock_el = dock_el.child(render_node(
                &surface.id,
                node,
                controlling,
                on_event.clone(),
                theme,
                cx,
            ));
        }
        card = card.child(dock_el);
    }

    // Region 3: `layer` (floating overlay)
    if !surface.layer.is_empty() {
        let mut layer_el = div()
            .id(ElementId::Name(SharedString::from(format!(
                "tsp-region-layer-{}",
                surface.id
            ))))
            .w_full()
            .p_2()
            .rounded_sm()
            .border_1()
            .border_color(theme.accent)
            .bg(theme.popover)
            .flex()
            .flex_col()
            .gap_1();
        for node in &surface.layer {
            layer_el = layer_el.child(render_node(
                &surface.id,
                node,
                controlling,
                on_event.clone(),
                theme,
                cx,
            ));
        }
        card = card.child(layer_el);
    }

    card.into_any_element()
}

fn render_node(
    surface_id: &str,
    node: &RenderedNode,
    controlling: bool,
    on_event: SurfaceEventSink,
    theme: &gpui_kit::component::Theme,
    cx: &App,
) -> AnyElement {
    let elem_id = ElementId::Name(SharedString::from(format!("tsp-{surface_id}-{}", node.id)));
    match node.k.as_str() {
        "row" | "buttons" | "status" | "tabs" => {
            let mut row = div().id(elem_id).flex().flex_row().items_center().gap_2();
            for child in &node.c {
                row = row.child(render_node(
                    surface_id,
                    child,
                    controlling,
                    on_event.clone(),
                    theme,
                    cx,
                ));
            }
            row.into_any_element()
        }
        "col" | "card" | "section" | "list" | "overlay" | "scroll" => {
            let mut col = div().id(elem_id).flex().flex_col().gap_1();
            if matches!(node.k.as_str(), "card" | "overlay") {
                col = col.p_2().rounded_sm().border_1().border_color(theme.border);
            }
            if let Some(title) = node.p.get("title").and_then(Value::as_str) {
                col = col.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(title.to_owned()),
                );
            }
            for child in &node.c {
                col = col.child(render_node(
                    surface_id,
                    child,
                    controlling,
                    on_event.clone(),
                    theme,
                    cx,
                ));
            }
            col.into_any_element()
        }
        "rule" => div()
            .id(elem_id)
            .w_full()
            .h(gpui_kit::px(1.0))
            .bg(theme.border)
            .into_any_element(),
        "spacer" => div().id(elem_id).h(gpui_kit::px(8.0)).into_any_element(),
        "button" => {
            let label = node
                .p
                .get("label")
                .or_else(|| node.p.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("Action")
                .to_owned();
            let act = node
                .p
                .get("act")
                .or_else(|| node.p.get("action"))
                .and_then(Value::as_str)
                .unwrap_or("click")
                .to_owned();
            let sf = surface_id.to_owned();
            let nid = node.id.clone();
            let mut btn = Button::new(elem_id).xsmall().outline().label(label);
            if controlling {
                btn = btn.on_click(move |_, _, _| {
                    on_event(
                        sf.clone(),
                        json!({
                            "ev": "action",
                            "sf": sf,
                            "id": nid,
                            "act": act,
                        }),
                    );
                });
            }
            btn.into_any_element()
        }
        "el" if node.p.get("tag").and_then(Value::as_str) == Some("button") => {
            let label = node
                .p
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("Button")
                .to_owned();
            let sf = surface_id.to_owned();
            let nid = node.id.clone();
            let mut btn = Button::new(elem_id).xsmall().outline().label(label);
            if controlling {
                btn = btn.on_click(move |_, _, _| {
                    on_event(
                        sf.clone(),
                        json!({
                            "ev": "action",
                            "sf": sf,
                            "id": nid,
                            "act": "click",
                        }),
                    );
                });
            }
            btn.into_any_element()
        }
        "badge" | "kbd" | "seg" => {
            let text = node
                .p
                .get("text")
                .or_else(|| node.p.get("label"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            div()
                .id(elem_id)
                .px_1()
                .rounded_sm()
                .border_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(theme.foreground)
                .child(text)
                .into_any_element()
        }
        _ => {
            let text = node
                .p
                .get("text")
                .or_else(|| node.p.get("label"))
                .or_else(|| node.p.get("value"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let mut el = div()
                .id(elem_id)
                .text_sm()
                .text_color(theme.foreground)
                .child(text);
            for child in &node.c {
                el = el.child(render_node(
                    surface_id,
                    child,
                    controlling,
                    on_event.clone(),
                    theme,
                    cx,
                ));
            }
            el.into_any_element()
        }
    }
}

#[cfg(test)]
mod gpui_tests {
    use std::sync::{Arc, Mutex};

    use gpui_kit::{Context, IntoElement, Render, TestAppContext, Window};
    use lyrel_wire::push::SurfaceFrame;
    use serde_json::json;

    use super::*;

    struct SurfaceHarness {
        store: TspSurfaceStore,
        controlling: bool,
        events: Arc<Mutex<Vec<(String, Value)>>>,
        painted: Arc<Mutex<Vec<(String, u64)>>>,
    }

    impl Render for SurfaceHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let events = self.events.clone();
            let sink: SurfaceEventSink = Arc::new(move |sf, ev| {
                events.lock().unwrap().push((sf, ev));
            });
            let paintable = self.store.paintable_seqs();
            let painted = self.painted.clone();
            painted.lock().unwrap().extend(paintable);
            render_tsp_surfaces(&self.store, self.controlling, sink, None, cx)
        }
    }

    #[gpui_kit::test]
    fn renders_inline_screen_flow_modes_and_main_dock_layer_regions(cx: &mut TestAppContext) {
        let mut store = TspSurfaceStore::default();
        // 1. Inline surface with main, dock, and layer regions
        store.apply_frame(SurfaceFrame::Ops {
            surface_id: "s-inline".into(),
            seq: 0,
            payload: json!({
                "op": "open",
                "snapshot": {
                    "id": "s-inline",
                    "mode": "inline",
                    "title": "Inline App",
                    "listen": true,
                    "anchor": 3,
                    "open": true,
                    "seq": 0
                }
            }),
        });
        store.apply_frame(SurfaceFrame::Ops {
            surface_id: "s-inline".into(),
            seq: 1,
            payload: json!({
                "op": "frame",
                "s": 1,
                "ops": [
                    ["add", "t1", "main", null, {"id": "t1", "k": "text", "p": {"text": "Main body"}}],
                    ["add", "b1", "dock", null, {"id": "b1", "k": "button", "p": {"label": "Run"}}],
                    ["add", "o1", "layer", null, {"id": "o1", "k": "badge", "p": {"text": "Overlay"}}]
                ]
            }),
        });
        // 2. Screen surface
        store.apply_frame(SurfaceFrame::Ops {
            surface_id: "s-screen".into(),
            seq: 0,
            payload: json!({
                "op": "open",
                "snapshot": {
                    "id": "s-screen",
                    "mode": "screen",
                    "title": "Screen App",
                    "listen": true,
                    "anchor": 4,
                    "open": true,
                    "seq": 1,
                    "main": [{"id": "m1", "k": "text", "p": {"text": "Fullscreen"}}]
                }
            }),
        });
        // 3. Evicted flow tombstone surface
        store.apply_frame(SurfaceFrame::Ops {
            surface_id: "s-flow".into(),
            seq: 0,
            payload: json!({
                "op": "open",
                "snapshot": {
                    "id": "s-flow",
                    "mode": "flow",
                    "title": "Old Flow",
                    "listen": false,
                    "anchor": 1,
                    "open": false,
                    "settled": true,
                    "tombstone": true,
                    "seq": 1
                }
            }),
        });

        assert!(store.has_active_screen());
        let events = Arc::new(Mutex::new(Vec::new()));
        let painted = Arc::new(Mutex::new(Vec::new()));
        let painted_ref = painted.clone();

        cx.update(|cx| gpui_kit::component::init(cx));
        let _window = cx.add_window(|_, _| SurfaceHarness {
            store,
            controlling: true,
            events,
            painted: painted_ref,
        });
        cx.run_until_parked();

        // Only listening non-tombstone surfaces with seq > 0 are recorded as painted for ev: ack.
        let acks = painted.lock().unwrap();
        assert!(acks.contains(&("s-inline".into(), 1)));
        assert!(acks.contains(&("s-screen".into(), 1)));
        assert!(!acks.iter().any(|(id, _)| id == "s-flow"));
    }

    #[gpui_kit::test]
    fn command_lens_folds_logical_range_and_unfolds_zero_copy_on_toggle_or_alt_screen(
        cx: &mut TestAppContext,
    ) {
        use lyrel_wire::terminal::{Color, Row, Style, StyleRun};

        let mut store = TspSurfaceStore::default();
        store.apply_frame(SurfaceFrame::Ops {
            surface_id: "lens:1".into(),
            seq: 1,
            payload: json!({
                "op": "open",
                "snapshot": {
                    "id": "lens:1",
                    "mode": "flow",
                    "title": "git status (main)",
                    "role": "command-lens",
                    "listen": false,
                    "anchor": 2,
                    "open": false,
                    "settled": true,
                    "seq": 1,
                    "fold_start": 2,
                    "fold_end": 5,
                    "lens_id": "builtin.git_status",
                    "main": [
                        {"id": "git-header", "k": "badge", "p": {"text": "branch: main"}}
                    ]
                }
            }),
        });

        let raw_rows: Arc<[Row]> = (0u64..8)
            .map(|anchor| Row {
                index: anchor as u16,
                anchor,
                wrapped: false,
                runs: vec![StyleRun {
                    column: 0,
                    style: Style {
                        fg: Color::Named(7),
                        bg: Color::Named(0),
                        flags: 0,
                    },
                    hyperlink: None,
                    cells: vec![format!("line-{anchor}")],
                }],
            })
            .collect::<Vec<_>>()
            .into();

        // 1. Folded on main screen: logical lines 2..=5 are hidden (zero duplicate lines).
        assert!(store.is_lens_folded("lens:1"));
        let folded_rows = store.visible_rows(&raw_rows, false);
        let folded_anchors: Vec<u64> = folded_rows.iter().map(|r| r.anchor).collect();
        assert_eq!(folded_anchors, vec![0, 1, 6, 7]);

        // 2. Render in a real GPUI window.
        let events = Arc::new(Mutex::new(Vec::new()));
        let painted = Arc::new(Mutex::new(Vec::new()));
        cx.update(|cx| gpui_kit::component::init(cx));
        let _window = cx.add_window(|_, _| SurfaceHarness {
            store: store.clone(),
            controlling: true,
            events,
            painted,
        });
        cx.run_until_parked();

        // 3. Toggle "View raw terminal output": instant zero-copy unfold restores all 8 rows!
        store.toggle_lens_raw("lens:1");
        assert!(!store.is_lens_folded("lens:1"));
        let raw_restored = store.visible_rows(&raw_rows, false);
        let restored_anchors: Vec<u64> = raw_restored.iter().map(|r| r.anchor).collect();
        assert_eq!(restored_anchors, vec![0, 1, 2, 3, 4, 5, 6, 7]);

        // 4. Re-fold, then enter alt-screen mid-command: instant zero-copy unfold restores all 8 rows!
        store.toggle_lens_raw("lens:1");
        assert!(store.is_lens_folded("lens:1"));
        let alt_rows = store.visible_rows(&raw_rows, true);
        let alt_anchors: Vec<u64> = alt_rows.iter().map(|r| r.anchor).collect();
        assert_eq!(alt_anchors, vec![0, 1, 2, 3, 4, 5, 6, 7]);
    }
}
