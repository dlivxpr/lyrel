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
    AnyElement, App, ElementId, Entity, FontWeight, Hsla, InteractiveElement as _,
    IntoElement as _, MouseButton, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _, px, relative,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) focused: Option<String>,
    #[serde(default)]
    pub(crate) chat: bool,
    #[serde(default)]
    pub(crate) sendable: bool,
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
    local_folds: BTreeMap<(String, String), bool>,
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

    pub(crate) fn toggle_node_fold(
        &mut self,
        surface_id: &str,
        node_id: &str,
        default_collapsed: bool,
    ) -> bool {
        let key = (surface_id.to_owned(), node_id.to_owned());
        let current = self
            .local_folds
            .get(&key)
            .copied()
            .unwrap_or(default_collapsed);
        let next = !current;
        self.local_folds.insert(key, next);
        next
    }

    pub(crate) fn is_node_collapsed(
        &self,
        surface_id: &str,
        node_id: &str,
        default_collapsed: bool,
    ) -> bool {
        self.local_folds
            .get(&(surface_id.to_owned(), node_id.to_owned()))
            .copied()
            .unwrap_or(default_collapsed)
    }

    #[cfg(test)]
    pub(crate) fn has_active_screen(&self) -> bool {
        self.surfaces
            .values()
            .any(|s| s.mode == SurfaceMode::Screen && s.open && !s.suspended && !s.tombstone)
    }

    /// Returns the surface currently owning the whole pane per TSP v1 spec:
    /// an active `screen` surface takes precedence over a live `inline` surface.
    pub(crate) fn active_pane_owner(&self) -> Option<&RenderedSurface> {
        self.surfaces
            .values()
            .find(|s| s.mode == SurfaceMode::Screen && s.open && !s.suspended && !s.tombstone)
            .or_else(|| {
                self.surfaces.values().find(|s| {
                    s.mode == SurfaceMode::Inline && s.open && !s.suspended && !s.tombstone
                })
            })
    }

    pub(crate) fn has_pane_owner(&self) -> bool {
        self.active_pane_owner().is_some()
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
                    s.dock.clear();
                    s.layer.clear();
                    s.focused = None;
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
        "splice" if arr.len() >= 5 => {
            let Some(id) = arr[1].as_str() else { return };
            let Some(at) = arr[2].as_u64().map(|v| v as usize) else {
                return;
            };
            let Some(del) = arr[3].as_u64().map(|v| v as usize) else {
                return;
            };
            let Some(insert) = arr[4].as_str() else {
                return;
            };
            let apply = |n: &mut RenderedNode| {
                let current = n.p.get("text").and_then(Value::as_str).unwrap_or_default();
                let mut units: Vec<u16> = current.encode_utf16().collect();
                let start = at.min(units.len());
                let end = start.saturating_add(del).min(units.len());
                let replacement: Vec<u16> = insert.encode_utf16().collect();
                units.splice(start..end, replacement);
                let updated = String::from_utf16_lossy(&units);
                n.p.insert("text".into(), Value::String(updated));
            };
            let _ = update_node(&mut surface.main, id, apply)
                || update_node(&mut surface.dock, id, apply)
                || update_node(&mut surface.layer, id, apply);
        }
        "move" if arr.len() >= 4 => {
            let Some(id) = arr[1].as_str() else { return };
            let Some(new_parent) = arr[2].as_str() else {
                return;
            };
            let before = arr[3].as_str();
            let extracted = take_node(&mut surface.main, id)
                .or_else(|| take_node(&mut surface.dock, id))
                .or_else(|| take_node(&mut surface.layer, id));
            if let Some(node) = extracted {
                match new_parent {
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
        }
        "del" if arr.len() >= 2 => {
            let Some(id) = arr[1].as_str() else { return };
            if surface.focused.as_deref() == Some(id) {
                surface.focused = None;
            }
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
        "focus" if arr.len() >= 2 => {
            surface.focused = arr[1].as_str().map(str::to_owned);
        }
        "settle" | "reveal" | "scroll" => {}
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

fn take_node(list: &mut Vec<RenderedNode>, id: &str) -> Option<RenderedNode> {
    if let Some(pos) = list.iter().position(|n| n.id == id) {
        return Some(list.remove(pos));
    }
    for item in list {
        if let Some(found) = take_node(&mut item.c, id) {
            return Some(found);
        }
    }
    None
}

pub(crate) type SurfaceEventSink = Arc<dyn Fn(String, Value) + Send + Sync>;
pub(crate) type LensToggleSink = Arc<dyn Fn(String, &mut App)>;
pub(crate) type NodeFoldSink = Arc<dyn Fn(String, String, bool, &mut App)>;

/// Client-side mirror of `lyrel-tsp::protocol::SAFE_KINDS` (ADR-0010/0012/0017).
/// Advertises only natively crafted core kinds plus `lyrel.ast_diff` and
/// `lyrel.markdown`; permanently excludes `web`, `media`, and uncrafted
/// long-tail kinds. `lyrel-app` never links L1 `lyrel-tsp`.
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
    "progress",
    "meter",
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
    "buttons",
    "scroll",
    "message",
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
        focused: None,
        on_event,
        on_fold: None,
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
///
/// Per TSP v1 spec (`protocol/surfaces.md`):
/// - When an active `screen` or live `inline` surface owns the pane, it fills
///   the entire pane in clean-pane mode (`main` scrollable above, `dock` pinned
///   at the bottom, `layer` floating over both).
/// - Otherwise, closed / `flow` surfaces render in a bounded scrollable list
///   alongside the terminal grid.
#[cfg(test)]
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

#[allow(clippy::too_many_arguments)]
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
        .max_h(px(380.0))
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

#[allow(clippy::too_many_arguments)]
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
            .max_w(px(920.0))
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

struct RenderCtx<'a> {
    store: &'a TspSurfaceStore,
    controlling: bool,
    bare_ssh: bool,
    tombstone: bool,
    focused: Option<&'a str>,
    on_event: SurfaceEventSink,
    on_fold: Option<NodeFoldSink>,
    on_patch_action: Option<PatchActionSink>,
    theme: &'a gpui_kit::component::Theme,
}

fn is_node_hidden(node: &RenderedNode) -> bool {
    node.p.get("hidden").and_then(Value::as_bool) == Some(true)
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

fn gap_px(prop: Option<&str>, default_px: f32) -> f32 {
    match prop {
        Some("none") | Some("0") => 0.0,
        Some("xs") => 4.0,
        Some("sm") => 6.0,
        Some("md") => 10.0,
        Some("lg") => 16.0,
        Some("xl") => 24.0,
        _ => default_px,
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

fn wire_click_action(
    el: gpui_kit::Stateful<gpui_kit::Div>,
    surface_id: &str,
    node: &RenderedNode,
    ctx: &RenderCtx<'_>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let Some(click_act) = extract_click_action(node) else {
        return el;
    };
    let sf = surface_id.to_owned();
    let nid = node.id.clone();
    let on_event = ctx.on_event.clone();
    let controlling = ctx.controlling;
    el.cursor_pointer()
        .hover(|d| d.opacity(0.85))
        .when(controlling, |d| {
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
        .gap(px(3.0));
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
            .when(is_icon, |d| d.mr(px(2.0)));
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
            col = col.child(div().h(px(4.0)));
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
                    .mx(px(1.0))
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
        .py(px(1.0))
        .rounded_sm()
        .bg(color.opacity(0.14))
        .text_xs()
        .text_color(color)
        .child(format!("{glyph} {status}"))
        .into_any_element()
}

#[allow(clippy::only_used_in_recursion)]
fn render_node(surface_id: &str, node: &RenderedNode, ctx: &RenderCtx<'_>, cx: &App) -> AnyElement {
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
            let gap = gap_px(node.p.get("gap").and_then(Value::as_str), 6.0);
            let mut row = div()
                .id(elem_id)
                .flex()
                .flex_row()
                .gap(px(gap))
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
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .text_xs()
                        .cursor_pointer()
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
            let gap = gap_px(node.p.get("gap").and_then(Value::as_str), 4.0);
            let is_composer = role == "omp.editor"
                || node.p.get("composerPart").and_then(Value::as_str) == Some("composer");
            let mut col = div()
                .id(elem_id)
                .w_full()
                .flex()
                .flex_col()
                .gap(px(gap))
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
                    d.items_center().gap_3().py_4().max_w(px(520.0))
                })
                .when(is_overlay, |d| {
                    d.min_w(px(320.0))
                        .max_w(px(640.0))
                        .max_h(px(520.0))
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
                    hdr = hdr
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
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
                .min_h(px(28.0))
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
                    box_el =
                        box_el.child(div().w(px(2.0)).h(px(16.0)).mr(px(2.0)).bg(theme.primary));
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
                    .child(div().w(px(2.0)).h(px(16.0)).bg(theme.primary))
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
                    .h(px(4.0))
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
                .cloned()
                .unwrap_or_default();
            let rows = node
                .p
                .get("rows")
                .and_then(Value::as_array)
                .cloned()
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
                for col in &cols {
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
                    for col in &cols {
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
                .cloned()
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
                .cloned()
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
        "image" => {
            if node.p.get("builtin").and_then(Value::as_str) == Some("omp") {
                return div()
                    .id(elem_id)
                    .w(px(36.0))
                    .h(px(36.0))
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
            let alt = node
                .p
                .get("alt")
                .and_then(Value::as_str)
                .unwrap_or("[image]");
            div()
                .id(elem_id)
                .px_2()
                .py_1()
                .rounded_sm()
                .border_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(alt.to_owned())
                .into_any_element()
        }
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
                        .py(px(1.0))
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
            .h(px(1.0))
            .bg(theme.border)
            .into_any_element(),
        "spacer" => {
            let h = gap_px(node.p.get("size").and_then(Value::as_str), 8.0);
            div().id(elem_id).h(px(h)).into_any_element()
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
                .py(px(1.0))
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
                        .text_sm()
                        .text_color(if checked {
                            theme.primary
                        } else {
                            theme.foreground
                        })
                        .cursor_pointer()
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
                    .h(px(1.0))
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

    #[gpui_kit::test]
    fn omp_inline_surface_owns_pane_applies_splice_move_focus_and_renders_spans(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::component::init);
        let mut store = TspSurfaceStore::default();
        store.apply_frame(SurfaceFrame::Ops {
            surface_id: "s:1".into(),
            seq: 0,
            payload: json!({
                "op": "open",
                "snapshot": {
                    "id": "s:1",
                    "mode": "inline",
                    "title": "omp",
                    "role": "omp.session",
                    "listen": true,
                    "open": true,
                    "seq": 0
                }
            }),
        });
        assert!(
            store.has_pane_owner(),
            "live inline surface must own the pane in clean-pane mode"
        );
        store.apply_frame(SurfaceFrame::Ops {
            surface_id: "s:1".into(),
            seq: 1,
            payload: json!({
                "op": "frame",
                "s": 1,
                "ops": [
                    ["add", "welcome", "main", null, {
                        "id": "welcome",
                        "k": "card",
                        "p": { "role": "omp.welcome" },
                        "c": [
                            { "id": "wm", "k": "text", "p": { "role": "omp.welcome.wordmark", "spans": [{ "t": "omp", "s": "strong" }] } }
                        ]
                    }],
                    ["add", "ed", "dock", null, {
                        "id": "ed",
                        "k": "editor",
                        "p": { "text": "helo", "cursor": 4, "placeholder": "What are we cooking?", "sendable": true }
                    }],
                    ["focus", "ed"],
                    ["splice", "ed", 2, 0, "l"]
                ]
            }),
        });

        let sf = store.surfaces().get("s:1").unwrap();
        assert_eq!(sf.focused.as_deref(), Some("ed"));
        assert_eq!(
            sf.dock[0].p.get("text").and_then(Value::as_str),
            Some("hello"),
            "splice op must update editor text in client state"
        );

        let events = Arc::new(Mutex::new(Vec::new()));
        let painted = Arc::new(Mutex::new(Vec::new()));
        let _window = cx.add_window(|_, _| SurfaceHarness {
            store: store.clone(),
            controlling: true,
            events,
            painted,
        });
        cx.run_until_parked();
    }

    #[test]
    fn safe_tsp_kinds_mirror_narrowed_protocol_whitelist_and_filter_plugin_nodes() {
        let expected: &[&str] = &[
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
            "progress",
            "meter",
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
            "buttons",
            "scroll",
            "message",
            "el",
            "lyrel.ast_diff",
            "lyrel.markdown",
        ];
        assert_eq!(
            SAFE_TSP_KINDS, expected,
            "client SAFE_TSP_KINDS must mirror lyrel-tsp::protocol::SAFE_KINDS"
        );

        let raw_nodes = vec![
            json!({
                "id": "root",
                "k": "card",
                "p": { "title": "Core card" },
                "c": [
                    { "id": "ok-md", "k": "md", "p": { "text": "Hello" } },
                    { "id": "ok-diff", "k": "lyrel.ast_diff", "p": { "path": "src/lib.rs" } },
                    { "id": "no-web", "k": "web", "p": { "url": "https://evil.example" } },
                    { "id": "no-avatar", "k": "avatar", "p": { "label": "A" } },
                    { "id": "no-menu", "k": "menu", "p": { "label": "Menu" } }
                ]
            }),
            json!({ "id": "no-media", "k": "media", "p": {} }),
            json!({ "id": "no-chart", "k": "chart", "p": { "label": "Chart" } }),
            json!({ "id": "no-tree", "k": "tree", "p": { "label": "Tree" } }),
            json!({ "id": "no-questions", "k": "questions", "p": { "label": "Q" } }),
        ];
        let safe = parse_safe_plugin_nodes(&raw_nodes);
        assert_eq!(safe.len(), 1, "uncrafted top-level kinds must be filtered");
        let child_ids: Vec<&str> = safe[0].c.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(
            child_ids,
            vec!["ok-md", "ok-diff"],
            "uncrafted nested kinds must be filtered without dropping crafted siblings"
        );
    }

    struct MeasureHarness {
        store: Arc<Mutex<TspSurfaceStore>>,
        events: Arc<Mutex<Vec<(String, Value)>>>,
        measured: Arc<Mutex<Vec<gpui_kit::Bounds<gpui_kit::Pixels>>>>,
    }

    impl Render for MeasureHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let measured = self.measured.clone();
            let events = self.events.clone();
            let sink: SurfaceEventSink = Arc::new(move |sf, ev| {
                events.lock().unwrap().push((sf, ev));
            });
            let store = self.store.lock().unwrap().clone();
            div()
                .w(px(800.0))
                .flex()
                .flex_col()
                .child(render_tsp_surfaces(
                    &store, true, false, sink, None, None, cx,
                ))
                .on_children_prepainted(move |bounds, _, _| {
                    *measured.lock().unwrap() = bounds;
                })
        }
    }

    #[gpui_kit::test]
    fn unknown_runtime_kinds_render_text_fallback_without_dropping_sibling_nodes(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::{VisualTestContext, test::TestWindowExt as _};

        cx.update(gpui_kit::component::init);
        let events = Arc::new(Mutex::new(Vec::new()));
        let measured = Arc::new(Mutex::new(Vec::new()));
        let mut store = TspSurfaceStore::default();
        store.apply_frame(SurfaceFrame::Ops {
            surface_id: "s-unknown".into(),
            seq: 1,
            payload: json!({
                "op": "open",
                "snapshot": {
                    "id": "s-unknown",
                    "mode": "flow",
                    "title": "Unknown kinds",
                    "listen": true,
                    "open": true,
                    "seq": 1,
                    "main": [
                        { "id": "before", "k": "text", "p": { "text": "Before" } },
                        { "id": "after", "k": "text", "p": { "text": "After" } }
                    ]
                }
            }),
        });
        let shared_store = Arc::new(Mutex::new(store));

        let window = cx.add_window(|_, _| MeasureHarness {
            store: shared_store.clone(),
            events: events.clone(),
            measured: measured.clone(),
        });
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| window.render_frame(cx));
        let baseline = measured.lock().unwrap()[0];

        // A program that ignores `hello.kinds` sends uncrafted kinds at runtime,
        // both between existing siblings and appended in a later frame.
        shared_store.lock().unwrap().apply_frame(SurfaceFrame::Ops {
            surface_id: "s-unknown".into(),
            seq: 2,
            payload: json!({
                "op": "frame",
                "s": 2,
                "ops": [
                    ["add", "future", "main", "after", {
                        "id": "future",
                        "k": "future.widget",
                        "p": { "label": "Fallback label" },
                        "c": [
                            { "id": "inner", "k": "text", "p": { "text": "Inner child" } }
                        ]
                    }],
                    ["add", "late-unknown", "main", null, {
                        "id": "late-unknown",
                        "k": "chart",
                        "p": { "value": "42%" },
                        "c": [
                            { "id": "late-child", "k": "badge", "p": { "text": "Live" } }
                        ]
                    }]
                ]
            }),
        });

        let store = shared_store.lock().unwrap();
        let surface = &store.surfaces()["s-unknown"];
        let ids: Vec<&str> = surface.main.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["before", "future", "after", "late-unknown"],
            "runtime surface tree must preserve unknown kinds and their siblings in order"
        );
        drop(store);

        vcx.update(|window, cx| window.render_frame(cx));
        let with_fallback = measured.lock().unwrap()[0];
        assert!(
            with_fallback.size.height > baseline.size.height + px(40.0),
            "unknown kinds and their children must lay out and paint gently alongside siblings \
             (baseline: {baseline:?}, with fallback: {with_fallback:?})"
        );
        assert!(
            events.lock().unwrap().is_empty(),
            "passive fallback rendering must not emit interaction events"
        );
    }
}
