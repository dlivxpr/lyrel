//! Client-side TSP v1 surface state and GPUI renderer for `TerminalView`.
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
    AnyElement, App, ElementId, Entity, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, Styled as _, div, prelude::FluentBuilder as _,
};
use lyrel_wire::patch::{
    PatchApplyRequest, PatchApplyResult, PatchApplyStatus, PatchBaseline, PatchEdit, PatchFileEdit,
    SensitivePathWarning, compute_patch_sha256,
};
use lyrel_wire::push::SurfaceFrame;
use lyrel_workbench_editor::code_editor::markdown::{
    EditorState as MarkdownEditorState, new_readonly_markdown_view,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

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

/// Client-side state for a `lyrel.ast_diff` Patch Approval Card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PatchCardState {
    Idle,
    DraftConflict {
        dirty_paths: Vec<String>,
        pending_request: PatchApplyRequest,
    },
    ConfirmationRequired {
        reasons: Vec<SensitivePathWarning>,
        pending_request: PatchApplyRequest,
    },
    Applying {
        request: PatchApplyRequest,
    },
    Completed(PatchApplyResult),
}

/// Outcome of client-side pre-flight checks before dispatching `Command::ApplyPatch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PatchDispatchDecision {
    Dispatch(PatchApplyRequest),
    InterceptedDraftConflict(Vec<String>),
    Blocked(&'static str),
}

/// Callback checking whether the desktop client holds an unsaved Document Draft
/// for `(target_host_id, document_path)`.
pub(crate) type DraftConflictChecker = Arc<dyn Fn(Option<&str>, &str) -> bool + Send + Sync>;

/// Patch Approval Card UI action routed strictly through `CONTROL` (never `SURFACE`).
#[derive(Clone, Debug)]
pub(crate) enum PatchAction {
    Approve(PatchApplyRequest),
    ConfirmDraftConflict { surface_id: String, node_id: String },
    ConfirmSensitive { surface_id: String, node_id: String },
    CancelPrompt { surface_id: String, node_id: String },
}

pub(crate) type PatchActionSink = Arc<dyn Fn(PatchAction, &mut App)>;

#[derive(Clone, Debug, Default)]
pub(crate) struct TspSurfaceStore {
    surfaces: BTreeMap<String, RenderedSurface>,
    unfolded_lenses: HashSet<String>,
    patch_states: BTreeMap<(String, String), PatchCardState>,
    markdown_views: BTreeMap<(String, String), (String, Entity<MarkdownEditorState>)>,
}

impl TspSurfaceStore {
    pub(crate) fn is_empty(&self) -> bool {
        self.surfaces.is_empty()
    }

    pub(crate) fn surfaces(&self) -> &BTreeMap<String, RenderedSurface> {
        &self.surfaces
    }

    pub(crate) fn patch_state(&self, surface_id: &str, node_id: &str) -> &PatchCardState {
        self.patch_states
            .get(&(surface_id.to_owned(), node_id.to_owned()))
            .unwrap_or(&PatchCardState::Idle)
    }

    /// Ensures every `lyrel.markdown` node has a cached read-only `lyrel-markdown-editor` view.
    pub(crate) fn prepare_markdown_views(&mut self, cx: &mut App) {
        let mut live_keys = HashSet::new();
        for surface in self.surfaces.values() {
            if surface.tombstone || surface.suspended {
                continue;
            }
            for region in [&surface.main, &surface.dock, &surface.layer] {
                collect_markdown_views(
                    &surface.id,
                    region,
                    &mut self.markdown_views,
                    &mut live_keys,
                    cx,
                );
            }
        }
        self.markdown_views.retain(|k, _| live_keys.contains(k));
    }

    pub(crate) fn markdown_view(
        &self,
        surface_id: &str,
        node_id: &str,
    ) -> Option<&Entity<MarkdownEditorState>> {
        self.markdown_views
            .get(&(surface_id.to_owned(), node_id.to_owned()))
            .map(|(_, view)| view)
    }

    /// Pre-flight check for Patch Approval Card execution:
    /// - Degrades Bare SSH terminals and read-only observers to read-only review.
    /// - Intercepts unsaved client Document Drafts on `(HostId, DocumentKey)` before dispatching.
    pub(crate) fn begin_patch_approval(
        &mut self,
        request: PatchApplyRequest,
        bare_ssh: bool,
        controlling: bool,
        draft_checker: Option<&DraftConflictChecker>,
    ) -> PatchDispatchDecision {
        if bare_ssh {
            return PatchDispatchDecision::Blocked(
                "Bare SSH terminals degrade Patch Approval Cards to read-only review",
            );
        }
        if !controlling {
            return PatchDispatchDecision::Blocked(
                "Read-only observers cannot approve Patch Approval Cards",
            );
        }
        let key = (request.surface_id.clone(), request.node_id.clone());
        if let Some(checker) = draft_checker {
            let dirty: Vec<String> = request
                .files
                .iter()
                .filter(|f| checker(request.target_host_id.as_deref(), &f.path))
                .map(|f| f.path.clone())
                .collect();
            if !dirty.is_empty() {
                self.patch_states.insert(
                    key,
                    PatchCardState::DraftConflict {
                        dirty_paths: dirty.clone(),
                        pending_request: request,
                    },
                );
                return PatchDispatchDecision::InterceptedDraftConflict(dirty);
            }
        }
        self.patch_states.insert(
            key,
            PatchCardState::Applying {
                request: request.clone(),
            },
        );
        PatchDispatchDecision::Dispatch(request)
    }

    pub(crate) fn confirm_draft_conflict(
        &mut self,
        surface_id: &str,
        node_id: &str,
    ) -> Option<PatchApplyRequest> {
        let key = (surface_id.to_owned(), node_id.to_owned());
        let state = self.patch_states.remove(&key)?;
        if let PatchCardState::DraftConflict {
            pending_request, ..
        } = state
        {
            self.patch_states.insert(
                key,
                PatchCardState::Applying {
                    request: pending_request.clone(),
                },
            );
            Some(pending_request)
        } else {
            self.patch_states.insert(key, state);
            None
        }
    }

    pub(crate) fn confirm_sensitive_patch(
        &mut self,
        surface_id: &str,
        node_id: &str,
    ) -> Option<PatchApplyRequest> {
        let key = (surface_id.to_owned(), node_id.to_owned());
        let state = self.patch_states.remove(&key)?;
        if let PatchCardState::ConfirmationRequired {
            mut pending_request,
            ..
        } = state
        {
            pending_request.confirmed_sensitive = true;
            self.patch_states.insert(
                key,
                PatchCardState::Applying {
                    request: pending_request.clone(),
                },
            );
            Some(pending_request)
        } else {
            self.patch_states.insert(key, state);
            None
        }
    }

    pub(crate) fn cancel_patch_prompt(&mut self, surface_id: &str, node_id: &str) {
        self.patch_states
            .remove(&(surface_id.to_owned(), node_id.to_owned()));
    }

    pub(crate) fn record_patch_result(&mut self, result: PatchApplyResult) {
        let key = (result.surface_id.clone(), result.node_id.clone());
        let pending_req = match self.patch_states.get(&key) {
            Some(PatchCardState::Applying { request }) => Some(request.clone()),
            _ => None,
        };
        if result.status == PatchApplyStatus::ConfirmationRequired
            && let Some(pending_request) = pending_req
        {
            self.patch_states.insert(
                key,
                PatchCardState::ConfirmationRequired {
                    reasons: result.sensitive_reasons,
                    pending_request,
                },
            );
        } else {
            self.patch_states
                .insert(key, PatchCardState::Completed(result));
        }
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
                let surface =
                    self.surfaces
                        .entry(surface_id.clone())
                        .or_insert_with(|| RenderedSurface {
                            id: surface_id.clone(),
                            ..Default::default()
                        });
                // Defensive sequence continuity (#650): a frame that does not
                // advance a known surface would replay stale/duplicate ops
                // into newer state. The runtime resynchronizes via
                // SnapshotAvailable on journal wrap-around; drop the stale
                // frame instead of corrupting the surface.
                if surface.seq != 0 && seq <= surface.seq {
                    return;
                }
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

fn update_node(list: &mut [RenderedNode], id: &str, mut f: impl FnMut(&mut RenderedNode)) -> bool {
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

/// Client-side mirror of `lyrel-tsp::protocol::SAFE_KINDS` (ADR-0010/0012/0013).
/// Excludes `web` and `media`; `lyrel-app` never links L1 `lyrel-tsp`.
pub(crate) const SAFE_TSP_KINDS: &[&str] = &[
    "col",
    "row",
    "card",
    "section",
    "rule",
    "spacer",
    "text",
    "md",
    "code",
    "diff",
    "ansi",
    "rows",
    "kv",
    "stats",
    "table",
    "tree",
    "json",
    "badge",
    "kbd",
    "icon",
    "image",
    "list",
    "item",
    "tabs",
    "picker",
    "spinner",
    "shimmer",
    "elapsed",
    "rate",
    "progress",
    "meter",
    "chart",
    "effort",
    "editor",
    "input",
    "button",
    "status",
    "seg",
    "toast",
    "overlay",
    "tool",
    "agent",
    "checklist",
    "block",
    "select",
    "switch",
    "slider",
    "field",
    "otp",
    "buttons",
    "avatar",
    "avatars",
    "breadcrumb",
    "pager",
    "empty",
    "skeleton",
    "menu",
    "menubar",
    "nav",
    "split",
    "scroll",
    "carousel",
    "message",
    "attachment",
    "trace",
    "stacktrace",
    "suggestions",
    "questions",
    "el",
    "lyrel.ast_diff",
    "lyrel.markdown",
];

pub(crate) fn is_safe_tsp_kind(kind: &str) -> bool {
    SAFE_TSP_KINDS.contains(&kind)
}

fn filter_safe_node(mut node: RenderedNode) -> Option<RenderedNode> {
    if !is_safe_tsp_kind(&node.k) {
        return None;
    }
    node.c = node.c.into_iter().filter_map(filter_safe_node).collect();
    Some(node)
}

/// Parses and filters `PluginBlock::tsp_nodes` to only `SAFE_KINDS`-allowed nodes.
pub(crate) fn parse_safe_plugin_nodes(raw_nodes: &[Value]) -> Vec<RenderedNode> {
    raw_nodes
        .iter()
        .filter_map(|val| serde_json::from_value::<RenderedNode>(val.clone()).ok())
        .filter_map(filter_safe_node)
        .collect()
}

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
    let empty_store = TspSurfaceStore::default();
    let ctx = RenderCtx {
        store: &empty_store,
        controlling: interactive,
        tombstone: false,
        bare_ssh: false,
        on_event,
        on_patch_action: None,
        theme,
    };
    let nodes = parse_safe_plugin_nodes(raw_nodes);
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

/// Renders all active TSP surfaces (`inline`, `screen`, `flow`) with their
/// `main`, `dock`, and `layer` regions. Interactive controls emit events ONLY
/// when `controlling == true`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_tsp_surfaces(
    store: &TspSurfaceStore,
    controlling: bool,
    bare_ssh: bool,
    on_event: SurfaceEventSink,
    on_toggle_raw: Option<LensToggleSink>,
    on_patch_action: Option<PatchActionSink>,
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
            store,
            surface,
            controlling,
            bare_ssh,
            is_lens,
            folded,
            on_event.clone(),
            on_toggle_raw.clone(),
            on_patch_action.clone(),
            theme,
            cx,
        ));
    }
    container.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_single_surface(
    store: &TspSurfaceStore,
    surface: &RenderedSurface,
    controlling: bool,
    bare_ssh: bool,
    is_lens: bool,
    folded: bool,
    on_event: SurfaceEventSink,
    on_toggle_raw: Option<LensToggleSink>,
    on_patch_action: Option<PatchActionSink>,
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
        let title_text = surface.title.clone().unwrap_or_else(|| surface.id.clone());
        let mut header_right = div()
            .flex()
            .items_center()
            .gap_2()
            .child(format!("{mode_label} · #{}", surface.anchor));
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

    let ctx = RenderCtx {
        store,
        controlling,
        bare_ssh,
        tombstone: surface.tombstone,
        on_event,
        on_patch_action,
        theme,
    };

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
            main_el = main_el.child(render_node(&surface.id, node, &ctx, cx));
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
            dock_el = dock_el.child(render_node(&surface.id, node, &ctx, cx));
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
            layer_el = layer_el.child(render_node(&surface.id, node, &ctx, cx));
        }
        card = card.child(layer_el);
    }

    card.into_any_element()
}

struct RenderCtx<'a> {
    store: &'a TspSurfaceStore,
    controlling: bool,
    bare_ssh: bool,
    tombstone: bool,
    on_event: SurfaceEventSink,
    on_patch_action: Option<PatchActionSink>,
    theme: &'a gpui_kit::component::Theme,
}

fn collect_markdown_views(
    surface_id: &str,
    nodes: &[RenderedNode],
    views: &mut BTreeMap<(String, String), (String, Entity<MarkdownEditorState>)>,
    live_keys: &mut HashSet<(String, String)>,
    cx: &mut App,
) {
    for node in nodes {
        if node.k == "lyrel.markdown" {
            let text = node
                .p
                .get("markdown")
                .or_else(|| node.p.get("md"))
                .or_else(|| node.p.get("text"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let key = (surface_id.to_owned(), node.id.clone());
            live_keys.insert(key.clone());
            let needs_create = views
                .get(&key)
                .is_none_or(|(cached, _)| cached.as_str() != text);
            if needs_create {
                let entity = new_readonly_markdown_view(text, cx);
                views.insert(key, (text.to_owned(), entity));
            }
        }
        if !node.c.is_empty() {
            collect_markdown_views(surface_id, &node.c, views, live_keys, cx);
        }
    }
}

pub(crate) fn parse_ast_diff_request(
    surface_id: &str,
    node: &RenderedNode,
) -> Option<PatchApplyRequest> {
    let target_host_id = node
        .p
        .get("target_host_id")
        .or_else(|| node.p.get("host_id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let workspace_root = node
        .p
        .get("workspace_root")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let files: Vec<PatchFileEdit> = if let Some(arr) = node.p.get("files").and_then(Value::as_array)
    {
        arr.iter()
            .filter_map(|item| serde_json::from_value::<PatchFileEdit>(item.clone()).ok())
            .collect()
    } else {
        let path = node.p.get("path").and_then(Value::as_str)?.to_owned();
        let baseline = node
            .p
            .get("baseline")
            .and_then(Value::as_str)
            .and_then(PatchBaseline::parse)
            .unwrap_or(PatchBaseline::Absent);
        let edit = if let Some(diff) = node.p.get("diff").and_then(Value::as_str) {
            PatchEdit::UnifiedDiff {
                diff: diff.to_owned(),
            }
        } else {
            let content = node.p.get("new_text").and_then(Value::as_str)?;
            PatchEdit::CreateFile {
                content: content.to_owned(),
            }
        };
        vec![PatchFileEdit {
            path,
            baseline,
            edit,
        }]
    };
    if files.is_empty() {
        return None;
    }
    let patch_sha256 = node
        .p
        .get("patch_sha256")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| compute_patch_sha256(&files));
    Some(PatchApplyRequest {
        op_id: Uuid::new_v4(),
        surface_id: surface_id.to_owned(),
        node_id: node.id.clone(),
        origin: lyrel_wire::patch::PatchOrigin::TspSurface,
        terminal: None,
        target_host_id,
        workspace_root,
        patch_sha256,
        files,
        confirmed_sensitive: false,
    })
}

#[allow(clippy::only_used_in_recursion)]
fn render_node(surface_id: &str, node: &RenderedNode, ctx: &RenderCtx<'_>, cx: &App) -> AnyElement {
    let theme = ctx.theme;
    let controlling = ctx.controlling;
    let on_event = ctx.on_event.clone();
    let elem_id = ElementId::Name(SharedString::from(format!("tsp-{surface_id}-{}", node.id)));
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
                    .unwrap_or_default()
                    .to_owned();
                box_el = box_el.text_sm().text_color(theme.foreground).child(text);
            }
            box_el.into_any_element()
        }
        "lyrel.ast_diff" => render_ast_diff_card(surface_id, node, ctx),
        "row" | "buttons" | "status" | "tabs" => {
            let mut row = div().id(elem_id).flex().flex_row().items_center().gap_2();
            for child in &node.c {
                row = row.child(render_node(surface_id, child, ctx, cx));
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
                col = col.child(render_node(surface_id, child, ctx, cx));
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
                el = el.child(render_node(surface_id, child, ctx, cx));
            }
            el.into_any_element()
        }
    }
}

/// Computes a client-side AST diff summary for `lyrel.ast_diff` using
/// `lyrel-content-diff` (keeping `lyrel-runtime` free of `lyrel-content-diff`
/// per ADR-0012).
pub(crate) fn compute_ast_diff_summary(
    path: &str,
    old_text: Option<&str>,
    new_text: Option<&str>,
) -> Option<String> {
    let (Some(old), Some(new), Some(lang)) = (
        old_text,
        new_text,
        lyrel_content_diff::language_for_path(path),
    ) else {
        return None;
    };
    match lyrel_content_diff::structured_diff(
        lang,
        old,
        new,
        lyrel_content_diff::PaintingPreset::default(),
    ) {
        Ok(diff) => Some(format!(
            "AST diff ({lang}) · {} structural change(s)",
            diff.operations.len()
        )),
        Err(_) => Some(format!("Line diff ({lang})")),
    }
}

/// Computes AST-aware structural diff summary on the client via `lyrel-content-diff`
/// (keeping `lyrel-runtime` free of `lyrel-content-diff` per ADR-0012) and renders
/// the Patch Approval Card with `CONTROL`-channel approval, Bare SSH degradation,
/// Draft Conflict interception, and Secondary Confirmation prompts.
fn render_ast_diff_card(surface_id: &str, node: &RenderedNode, ctx: &RenderCtx<'_>) -> AnyElement {
    let theme = ctx.theme;
    let elem_id = ElementId::Name(SharedString::from(format!(
        "tsp-ast-diff-{surface_id}-{}",
        node.id
    )));
    let path = node
        .p
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("(multi-file patch)");
    let old_text = node.p.get("old_text").and_then(Value::as_str);
    let new_text = node.p.get("new_text").and_then(Value::as_str);
    let diff_text = node.p.get("diff").and_then(Value::as_str);

    // Client-side AST diff computation using `lyrel-content-diff`.
    let ast_summary = compute_ast_diff_summary(path, old_text, new_text);

    let mut card = div()
        .id(elem_id)
        .w_full()
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded_sm()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary);

    // Header row
    let mut header = div()
        .flex()
        .items_center()
        .justify_between()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(format!("Patch Approval · {path}"));
    if let Some(summary) = ast_summary {
        header = header.child(summary);
    }
    card = card.child(header);

    // Diff preview lines (bounded for inline readability)
    if let Some(diff) = diff_text {
        let mut body = div()
            .flex()
            .flex_col()
            .p_1()
            .rounded_sm()
            .bg(theme.background)
            .text_xs();
        for line in diff.lines().take(40) {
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
        card = card.child(body);
    }

    // Footer: Bare SSH / Read-only / Interactive Patch Approval Card controls
    let footer = if ctx.bare_ssh {
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child("Bare SSH · Read-only review (no remote lyrel-runtime)")
            .into_any_element()
    } else if !ctx.controlling || ctx.tombstone {
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child("Read-only review")
            .into_any_element()
    } else {
        match ctx.store.patch_state(surface_id, &node.id) {
            PatchCardState::Idle => {
                let mut row = div().flex().items_center().gap_2();
                if let Some(req) = parse_ast_diff_request(surface_id, node)
                    && let Some(sink) = ctx.on_patch_action.clone()
                {
                    let btn_id = ElementId::Name(SharedString::from(format!(
                        "tsp-patch-approve-{surface_id}-{}",
                        node.id
                    )));
                    row = row.child(
                        Button::new(btn_id)
                            .primary()
                            .xsmall()
                            .label("Approve Patch")
                            .on_click(move |_, _, cx| {
                                sink(PatchAction::Approve(req.clone()), cx);
                            }),
                    );
                }
                row.into_any_element()
            }
            PatchCardState::DraftConflict { dirty_paths, .. } => {
                let sf = surface_id.to_owned();
                let nid = node.id.clone();
                let mut row = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_1()
                    .rounded_sm()
                    .border_1()
                    .border_color(theme.warning)
                    .child(div().text_xs().text_color(theme.warning).child(format!(
                        "Unsaved Document Draft detected for: {}",
                        dirty_paths.join(", ")
                    )));
                if let Some(sink) = ctx.on_patch_action.clone() {
                    let sink_cancel = sink.clone();
                    let sf_c = sf.clone();
                    let nid_c = nid.clone();
                    row = row.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new(ElementId::Name(SharedString::from(format!(
                                    "tsp-patch-draft-confirm-{surface_id}-{}",
                                    node.id
                                ))))
                                .danger()
                                .xsmall()
                                .label("Apply Anyway")
                                .on_click(move |_, _, cx| {
                                    sink(
                                        PatchAction::ConfirmDraftConflict {
                                            surface_id: sf.clone(),
                                            node_id: nid.clone(),
                                        },
                                        cx,
                                    );
                                }),
                            )
                            .child(
                                Button::new(ElementId::Name(SharedString::from(format!(
                                    "tsp-patch-draft-cancel-{surface_id}-{}",
                                    node.id
                                ))))
                                .ghost()
                                .xsmall()
                                .label("Cancel")
                                .on_click(move |_, _, cx| {
                                    sink_cancel(
                                        PatchAction::CancelPrompt {
                                            surface_id: sf_c.clone(),
                                            node_id: nid_c.clone(),
                                        },
                                        cx,
                                    );
                                }),
                            ),
                    );
                }
                row.into_any_element()
            }
            PatchCardState::ConfirmationRequired { reasons, .. } => {
                let sf = surface_id.to_owned();
                let nid = node.id.clone();
                let summary: Vec<String> = reasons
                    .iter()
                    .map(|w| format!("{:?} ({})", w.reason, w.path))
                    .collect();
                let mut row = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_1()
                    .rounded_sm()
                    .border_1()
                    .border_color(theme.danger)
                    .child(div().text_xs().text_color(theme.danger).child(format!(
                        "Secondary confirmation required: {}",
                        summary.join(", ")
                    )));
                if let Some(sink) = ctx.on_patch_action.clone() {
                    let sink_cancel = sink.clone();
                    let sf_c = sf.clone();
                    let nid_c = nid.clone();
                    row = row.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new(ElementId::Name(SharedString::from(format!(
                                    "tsp-patch-sec-confirm-{surface_id}-{}",
                                    node.id
                                ))))
                                .danger()
                                .xsmall()
                                .label("Confirm Sensitive Write")
                                .on_click(move |_, _, cx| {
                                    sink(
                                        PatchAction::ConfirmSensitive {
                                            surface_id: sf.clone(),
                                            node_id: nid.clone(),
                                        },
                                        cx,
                                    );
                                }),
                            )
                            .child(
                                Button::new(ElementId::Name(SharedString::from(format!(
                                    "tsp-patch-sec-cancel-{surface_id}-{}",
                                    node.id
                                ))))
                                .ghost()
                                .xsmall()
                                .label("Cancel")
                                .on_click(move |_, _, cx| {
                                    sink_cancel(
                                        PatchAction::CancelPrompt {
                                            surface_id: sf_c.clone(),
                                            node_id: nid_c.clone(),
                                        },
                                        cx,
                                    );
                                }),
                            ),
                    );
                }
                row.into_any_element()
            }
            PatchCardState::Applying { .. } => div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Applying patch…")
                .into_any_element(),
            PatchCardState::Completed(res) => {
                let color = if res.status == PatchApplyStatus::Applied {
                    theme.success
                } else {
                    theme.danger
                };
                div()
                    .text_xs()
                    .text_color(color)
                    .child(format!("{}: {}", res.status.as_str(), res.message))
                    .into_any_element()
            }
        }
    };
    card.child(footer).into_any_element()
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
            render_tsp_surfaces(&self.store, self.controlling, false, sink, None, None, cx)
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

        cx.update(gpui_kit::component::init);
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
        cx.update(gpui_kit::component::init);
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

    #[gpui_kit::test]
    fn renders_lyrel_ast_diff_and_lyrel_markdown_natively_and_intercepts_unsaved_drafts(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::component::init);

        let mut store = TspSurfaceStore::default();
        let old_src = "fn greet() {\n    println!(\"old\");\n}\n";
        let new_src = "fn greet() {\n    println!(\"new\");\n}\n";
        let diff_str = "@@ -1,3 +1,3 @@\n fn greet() {\n-    println!(\"old\");\n+    println!(\"new\");\n }\n";
        let baseline = PatchBaseline::of_bytes(Some(old_src.as_bytes())).as_fingerprint();

        store.apply_frame(SurfaceFrame::Ops {
            surface_id: "m4-sf".into(),
            seq: 1,
            payload: json!({
                "op": "open",
                "snapshot": {
                    "id": "m4-sf",
                    "mode": "flow",
                    "title": "M4 Multimodal Card",
                    "listen": true,
                    "anchor": 5,
                    "open": true,
                    "seq": 1,
                    "main": [
                        {
                            "id": "md-1",
                            "k": "lyrel.markdown",
                            "p": { "markdown": "# Heading\n\nNative **Markdown** view with `code`." }
                        },
                        {
                            "id": "diff-1",
                            "k": "lyrel.ast_diff",
                            "p": {
                                "path": "src/lib.rs",
                                "target_host_id": "local",
                                "baseline": baseline,
                                "old_text": old_src,
                                "new_text": new_src,
                                "diff": diff_str
                            }
                        }
                    ]
                }
            }),
        });

        // 1. Prepare native `lyrel-markdown-editor` read-only view for `lyrel.markdown`.
        cx.update(|cx| store.prepare_markdown_views(cx));
        assert!(
            store.markdown_view("m4-sf", "md-1").is_some(),
            "lyrel.markdown must materialize a native lyrel-markdown-editor view"
        );

        // 2. Render both `lyrel.markdown` and `lyrel.ast_diff` in a real headless GPUI window.
        let events = Arc::new(Mutex::new(Vec::new()));
        let painted = Arc::new(Mutex::new(Vec::new()));
        let _window = cx.add_window(|_, _| SurfaceHarness {
            store: store.clone(),
            controlling: true,
            events: events.clone(),
            painted,
        });
        cx.run_until_parked();

        // 3. Parse Patch Approval Card request and verify Bare SSH + Read-Only degradation.
        let diff_node = &store.surfaces()["m4-sf"].main[1];
        let req = parse_ast_diff_request("m4-sf", diff_node).expect("parse lyrel.ast_diff");
        assert_eq!(req.files.len(), 1);
        assert_eq!(req.files[0].path, "src/lib.rs");

        assert!(matches!(
            store.begin_patch_approval(req.clone(), true, true, None),
            PatchDispatchDecision::Blocked(_)
        ));
        assert!(matches!(
            store.begin_patch_approval(req.clone(), false, false, None),
            PatchDispatchDecision::Blocked(_)
        ));

        // 4. Unsaved client Document Draft on `(HostId, DocumentKey)` intercepts before dispatch!
        let dirty_checker: DraftConflictChecker =
            Arc::new(|host, path| host == Some("local") && path == "src/lib.rs");
        let intercepted =
            store.begin_patch_approval(req.clone(), false, true, Some(&dirty_checker));
        assert_eq!(
            intercepted,
            PatchDispatchDecision::InterceptedDraftConflict(vec!["src/lib.rs".into()])
        );
        assert!(matches!(
            store.patch_state("m4-sf", "diff-1"),
            PatchCardState::DraftConflict { .. }
        ));

        // Explicit user confirmation proceeds to dispatch.
        let confirmed_req = store
            .confirm_draft_conflict("m4-sf", "diff-1")
            .expect("confirm draft conflict");
        assert_eq!(confirmed_req.node_id, "diff-1");

        // 5. Secondary confirmation flow when runtime returns ConfirmationRequired.
        store.record_patch_result(PatchApplyResult {
            status: PatchApplyStatus::ConfirmationRequired,
            op_id: confirmed_req.op_id,
            surface_id: "m4-sf".into(),
            node_id: "diff-1".into(),
            patch_sha256: confirmed_req.patch_sha256.clone(),
            idempotent_replay: false,
            files: Vec::new(),
            sensitive_reasons: vec![SensitivePathWarning {
                path: ".vscode/tasks.json".into(),
                reason: lyrel_wire::patch::SensitiveReason::VscodeTasks,
            }],
            message: "secondary confirmation required".into(),
            trusted_event_delivered: false,
        });
        assert!(matches!(
            store.patch_state("m4-sf", "diff-1"),
            PatchCardState::ConfirmationRequired { .. }
        ));
        let re_dispatched = store
            .confirm_sensitive_patch("m4-sf", "diff-1")
            .expect("confirm sensitive patch");
        assert!(re_dispatched.confirmed_sensitive);
        assert!(
            events.lock().unwrap().is_empty(),
            "Patch Approval Card must never emit raw SURFACE channel events"
        );
    }

    #[test]
    fn ast_diff_summary_computes_real_structural_changes_for_rust_and_js() {
        let rust_summary = compute_ast_diff_summary(
            "src/lib.rs",
            Some("pub fn add(a: i32, b: i32) -> i32 { a + b }\n"),
            Some("pub fn add(a: i32, b: i32) -> i32 { a.saturating_add(b) }\n"),
        )
        .expect("Rust AST diff summary");
        assert!(
            rust_summary.starts_with("AST diff (rust) · "),
            "expected structured AST diff for Rust, got: {rust_summary}"
        );
        assert!(
            !rust_summary.contains("· 0 structural"),
            "expected non-zero structural changes for Rust edit, got: {rust_summary}"
        );

        let js_summary = compute_ast_diff_summary(
            "src/app.js",
            Some("export function greet(name) { return 'hi ' + name; }\n"),
            Some("export function greet(name) { return `hello ${name}`; }\n"),
        )
        .expect("JS AST diff summary");
        assert!(
            js_summary.starts_with("AST diff (javascript) · "),
            "expected structured AST diff for JS, got: {js_summary}"
        );
        assert!(
            !js_summary.contains("· 0 structural"),
            "expected non-zero structural changes for JS edit, got: {js_summary}"
        );
    }

    #[test]
    fn apply_frame_drops_stale_or_duplicate_frame_ops_for_known_surfaces() {
        let mut store = TspSurfaceStore::default();
        store.apply_frame(SurfaceFrame::Ops {
            surface_id: "s".into(),
            seq: 1,
            payload: json!({
                "op": "open",
                "snapshot": { "id": "s", "mode": "flow", "open": true, "seq": 1 }
            }),
        });
        let add_node = |name: &str, seq: u64| SurfaceFrame::Ops {
            surface_id: "s".into(),
            seq,
            payload: json!({
                "op": "frame",
                "s": seq,
                "ops": [["add", name, "main", null, {"id": name, "k": "text", "p": {"text": name}}]]
            }),
        };
        // Legitimate frame applies.
        store.apply_frame(add_node("a", 2));
        // Duplicate (same seq) and regressing (older seq) frames must not
        // replay their ops into the newer surface state (#650).
        store.apply_frame(add_node("b", 2));
        store.apply_frame(add_node("c", 1));

        let surface = store.surfaces.get("s").expect("surface");
        assert_eq!(
            surface.seq, 2,
            "surface seq must advance to the latest frame"
        );
        let ids: Vec<&str> = surface.main.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["a"],
            "stale/duplicate frames must not corrupt the surface: {ids:?}"
        );
    }
}
