//! Client-side TSP v1 surface state, caches, and incremental tree operations.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, Entity};
use lyrel_wire::patch::{PatchApplyRequest, PatchApplyResult, PatchApplyStatus};
use lyrel_wire::push::SurfaceFrame;
use lyrel_workbench_editor::code_editor::markdown::{
    EditorState as MarkdownEditorState, new_readonly_markdown_view,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::code_view::{CachedDiffView, diff_fingerprint, diff_mode, parse_diff_files};
use super::images::{BlobImageRequest, TspImageCache, TspImageState};
use super::patch::{
    AstDiffSummaryCache, DraftConflictChecker, PatchCardState, PatchDispatchDecision,
};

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

#[derive(Clone, Debug, Default)]
pub(crate) struct TspSurfaceStore {
    surfaces: BTreeMap<String, RenderedSurface>,
    unfolded_lenses: HashSet<String>,
    local_folds: BTreeMap<(String, String), bool>,
    patch_states: BTreeMap<(String, String), PatchCardState>,
    markdown_views: BTreeMap<(String, String), (String, Entity<MarkdownEditorState>)>,
    diff_views: BTreeMap<(String, String), CachedDiffView>,
    ast_diffs: AstDiffSummaryCache,
    images: TspImageCache,
}

impl TspSurfaceStore {
    pub(crate) fn is_empty(&self) -> bool {
        self.surfaces.is_empty()
    }

    pub(super) fn surfaces(&self) -> &BTreeMap<String, RenderedSurface> {
        &self.surfaces
    }

    pub(super) fn patch_state(&self, surface_id: &str, node_id: &str) -> &PatchCardState {
        self.patch_states
            .get(&(surface_id.to_owned(), node_id.to_owned()))
            .unwrap_or(&PatchCardState::Idle)
    }

    /// Ensures every `lyrel.markdown` node has a cached read-only `lyrel-markdown-editor`
    /// view and every parseable `diff` node has a cached read-only `DiffState` bound to
    /// the active highlight theme.
    pub(crate) fn prepare_node_views(&mut self, cx: &mut App) {
        let theme = cx.theme().highlight_theme.clone();
        let Self {
            surfaces,
            markdown_views,
            diff_views,
            ..
        } = self;
        let mut live_keys = HashSet::new();
        let mut live_diff_keys = HashSet::new();
        let mut diff_nodes = Vec::new();
        for surface in surfaces.values() {
            if surface.tombstone || surface.suspended {
                continue;
            }
            for region in [&surface.main, &surface.dock, &surface.layer] {
                collect_markdown_views(&surface.id, region, markdown_views, &mut live_keys, cx);
                collect_diff_nodes(&surface.id, region, &mut diff_nodes, &mut live_diff_keys);
            }
        }
        markdown_views.retain(|k, _| live_keys.contains(k));
        diff_views.retain(|k, _| live_diff_keys.contains(k));

        for (surface_id, node_id, node) in diff_nodes {
            let key = (surface_id.to_owned(), node_id.to_owned());
            let fingerprint = diff_fingerprint(node);
            let mode = diff_mode(node);
            if let Some(cached) = diff_views.get_mut(&key) {
                if cached.matches(fingerprint, &theme) && cached.state().read(cx).mode() == mode {
                    continue;
                }
                let parsed = if cached.matches(fingerprint, &theme) {
                    None
                } else {
                    parse_diff_files(node)
                };
                if cached.fingerprint_changed(fingerprint) && parsed.is_none() {
                    diff_views.remove(&key);
                    continue;
                }
                let rows = parsed.as_ref().map_or(cached.rows(), |(_, r)| *r);
                cached.sync(
                    fingerprint,
                    parsed.map(|(files, _)| files),
                    rows,
                    mode,
                    theme.clone(),
                    cx,
                );
            } else if let Some((files, rows)) = parse_diff_files(node) {
                diff_views.insert(
                    key,
                    CachedDiffView::new(fingerprint, files, rows, mode, theme.clone(), cx),
                );
            }
        }
    }

    pub(super) fn diff_view(&self, surface_id: &str, node_id: &str) -> Option<&CachedDiffView> {
        self.diff_views
            .get(&(surface_id.to_owned(), node_id.to_owned()))
    }

    #[cfg(test)]
    pub(super) fn code_highlight_misses(&self) -> usize {
        super::code_view::code_highlight_misses()
    }

    pub(super) fn markdown_view(
        &self,
        surface_id: &str,
        node_id: &str,
    ) -> Option<&Entity<MarkdownEditorState>> {
        self.markdown_views
            .get(&(surface_id.to_owned(), node_id.to_owned()))
            .map(|(_, view)| view)
    }

    /// Returns the structural diff summary cached outside `render` for a `lyrel.ast_diff` node.
    pub(super) fn ast_diff_summary(&self, surface_id: &str, node_id: &str) -> Option<&str> {
        self.ast_diffs.summary(surface_id, node_id)
    }

    /// Pre-populates structural diff summaries for ad-hoc node trees (e.g. Plugin Blocks).
    pub(super) fn cache_ast_diff_nodes(&mut self, surface_id: &str, nodes: &[RenderedNode]) {
        self.ast_diffs.sync_subtree(surface_id, nodes);
    }

    #[cfg(test)]
    pub(super) fn has_cached_ast_diff(&self, surface_id: &str, node_id: &str) -> bool {
        self.ast_diffs.contains(surface_id, node_id)
    }

    #[cfg(test)]
    pub(super) fn ast_diff_computation_count(&self) -> usize {
        self.ast_diffs.computation_count()
    }

    /// Returns the async blob state for an `image` node, if it references a blob.
    pub(crate) fn image_state(&self, surface_id: &str, node_id: &str) -> Option<&TspImageState> {
        self.images.state(surface_id, node_id)
    }

    /// Drains one asynchronous fetch request per distinct uncached blob.
    pub(crate) fn take_blob_requests(&mut self) -> Vec<BlobImageRequest> {
        self.images.take_requests()
    }

    /// Releases an in-flight marker when the connection channel rejected the command.
    pub(crate) fn cancel_blob_request(&mut self, blob_id: &str) {
        self.images.cancel_request(blob_id);
    }

    /// Installs a decoded blob (or failure) into the bounded cache and wakes live nodes.
    pub(crate) fn complete_blob(
        &mut self,
        blob_id: &str,
        result: Result<std::sync::Arc<gpui_kit::RenderImage>, String>,
        cx: &mut App,
    ) {
        self.images.complete(blob_id, result, cx);
    }

    /// Re-arms failed blob entries after a transport reconnect.
    pub(crate) fn retry_failed_blobs(&mut self) {
        self.images.retry_failed();
    }

    #[cfg(test)]
    pub(crate) fn cached_blob_count(&self) -> usize {
        self.images.cached_count()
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

    pub(super) fn is_lens_folded(&self, surface_id: &str) -> bool {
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

    pub(super) fn is_node_collapsed(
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
    pub(super) fn active_pane_owner(&self) -> Option<&RenderedSurface> {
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
            self.ast_diffs.sync_surface(&surface);
            self.images.sync_surface(&surface);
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
                    self.ast_diffs.sync_surface(&surface);
                    self.images.sync_surface(&surface);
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
                    self.ast_diffs.remove_surface(&surface_id);
                    self.images.remove_surface(&surface_id);
                } else if let Some(s) = self.surfaces.get_mut(&surface_id) {
                    s.open = false;
                    s.settled = true;
                    self.ast_diffs.remove_nodes(&surface_id, &s.dock);
                    self.ast_diffs.remove_nodes(&surface_id, &s.layer);
                    s.dock.clear();
                    s.layer.clear();
                    s.focused = None;
                    self.images.sync_surface(s);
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
                    self.ast_diffs.remove_surface(&surface_id);
                    self.images.remove_surface(&surface_id);
                }
            }
            "frame" => {
                let Self {
                    surfaces,
                    ast_diffs,
                    images,
                    ..
                } = self;
                let surface =
                    surfaces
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
                        apply_client_op(surface, op, ast_diffs);
                    }
                }
                images.sync_surface(surface);
            }
            _ => {}
        }
    }
}

fn apply_client_op(surface: &mut RenderedSurface, op: &Value, ast_diffs: &mut AstDiffSummaryCache) {
    let Some(arr) = op.as_array() else {
        return;
    };
    let Some(tag) = arr.first().and_then(Value::as_str) else {
        return;
    };
    let surface_id = surface.id.as_str();
    match tag {
        "add" if arr.len() >= 5 => {
            let Some(parent) = arr[2].as_str() else {
                return;
            };
            let before = arr[3].as_str();
            let Ok(node) = serde_json::from_value::<RenderedNode>(arr[4].clone()) else {
                return;
            };
            if parent == surface_id {
                match node.id.as_str() {
                    "main" => {
                        ast_diffs.remove_nodes(surface_id, &surface.main);
                        surface.main = if node.c.is_empty() && node.k != "col" {
                            vec![node]
                        } else {
                            node.c
                        };
                        ast_diffs.sync_subtree(surface_id, &surface.main);
                        return;
                    }
                    "dock" => {
                        ast_diffs.remove_nodes(surface_id, &surface.dock);
                        surface.dock = if node.c.is_empty() && node.k != "col" {
                            vec![node]
                        } else {
                            node.c
                        };
                        ast_diffs.sync_subtree(surface_id, &surface.dock);
                        return;
                    }
                    "layer" => {
                        ast_diffs.remove_nodes(surface_id, &surface.layer);
                        surface.layer = if node.c.is_empty() && node.k != "col" {
                            vec![node]
                        } else {
                            node.c
                        };
                        ast_diffs.sync_subtree(surface_id, &surface.layer);
                        return;
                    }
                    _ => {}
                }
            }
            match parent {
                "main" => insert_child(surface_id, &mut surface.main, before, node, ast_diffs),
                "dock" => insert_child(surface_id, &mut surface.dock, before, node, ast_diffs),
                "layer" => insert_child(surface_id, &mut surface.layer, before, node, ast_diffs),
                other => {
                    let _ = insert_into_tree(
                        surface_id,
                        &mut surface.main,
                        other,
                        before,
                        &node,
                        ast_diffs,
                    ) || insert_into_tree(
                        surface_id,
                        &mut surface.dock,
                        other,
                        before,
                        &node,
                        ast_diffs,
                    ) || insert_into_tree(
                        surface_id,
                        &mut surface.layer,
                        other,
                        before,
                        &node,
                        ast_diffs,
                    );
                }
            }
        }
        "set" if arr.len() >= 3 => {
            let Some(id) = arr[1].as_str() else { return };
            let Some(props) = arr[2].as_object() else {
                return;
            };
            let mut apply = |n: &mut RenderedNode| {
                merge_props(&mut n.p, props);
                ast_diffs.sync_node(surface_id, n);
            };
            let _ = update_node(&mut surface.main, id, &mut apply)
                || update_node(&mut surface.dock, id, &mut apply)
                || update_node(&mut surface.layer, id, &mut apply);
        }
        "text" if arr.len() >= 4 => {
            let Some(id) = arr[1].as_str() else { return };
            let Some(mode) = arr[2].as_str() else { return };
            let Some(text) = arr[3].as_str() else { return };
            let mut apply = |n: &mut RenderedNode| {
                let updated = match mode {
                    "append" => {
                        let cur = n.p.get("text").and_then(Value::as_str).unwrap_or_default();
                        format!("{cur}{text}")
                    }
                    _ => text.to_owned(),
                };
                n.p.insert("text".into(), Value::String(updated));
                ast_diffs.sync_node(surface_id, n);
            };
            let _ = update_node(&mut surface.main, id, &mut apply)
                || update_node(&mut surface.dock, id, &mut apply)
                || update_node(&mut surface.layer, id, &mut apply);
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
            let mut apply = |n: &mut RenderedNode| {
                let current = n.p.get("text").and_then(Value::as_str).unwrap_or_default();
                let mut units: Vec<u16> = current.encode_utf16().collect();
                let start = at.min(units.len());
                let end = start.saturating_add(del).min(units.len());
                let replacement: Vec<u16> = insert.encode_utf16().collect();
                units.splice(start..end, replacement);
                let updated = String::from_utf16_lossy(&units);
                n.p.insert("text".into(), Value::String(updated));
                ast_diffs.sync_node(surface_id, n);
            };
            let _ = update_node(&mut surface.main, id, &mut apply)
                || update_node(&mut surface.dock, id, &mut apply)
                || update_node(&mut surface.layer, id, &mut apply);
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
                    "main" => insert_child(surface_id, &mut surface.main, before, node, ast_diffs),
                    "dock" => insert_child(surface_id, &mut surface.dock, before, node, ast_diffs),
                    "layer" => {
                        insert_child(surface_id, &mut surface.layer, before, node, ast_diffs)
                    }
                    other => {
                        let _ = insert_into_tree(
                            surface_id,
                            &mut surface.main,
                            other,
                            before,
                            &node,
                            ast_diffs,
                        ) || insert_into_tree(
                            surface_id,
                            &mut surface.dock,
                            other,
                            before,
                            &node,
                            ast_diffs,
                        ) || insert_into_tree(
                            surface_id,
                            &mut surface.layer,
                            other,
                            before,
                            &node,
                            ast_diffs,
                        );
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
                "main" => {
                    ast_diffs.remove_nodes(surface_id, &surface.main);
                    surface.main.clear();
                }
                "dock" => {
                    ast_diffs.remove_nodes(surface_id, &surface.dock);
                    surface.dock.clear();
                }
                "layer" => {
                    ast_diffs.remove_nodes(surface_id, &surface.layer);
                    surface.layer.clear();
                }
                other => {
                    remove_node(&mut surface.main, other, surface_id, ast_diffs);
                    remove_node(&mut surface.dock, other, surface_id, ast_diffs);
                    remove_node(&mut surface.layer, other, surface_id, ast_diffs);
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

fn insert_child(
    surface_id: &str,
    list: &mut Vec<RenderedNode>,
    before: Option<&str>,
    node: RenderedNode,
    ast_diffs: &mut AstDiffSummaryCache,
) {
    if let Some(pos) = list.iter().position(|n| n.id == node.id) {
        let replaced = list.remove(pos);
        ast_diffs.remove_node(surface_id, &replaced);
    }
    ast_diffs.sync_subtree(surface_id, std::slice::from_ref(&node));
    if let Some(before_id) = before
        && let Some(pos) = list.iter().position(|n| n.id == before_id)
    {
        list.insert(pos, node);
        return;
    }
    list.push(node);
}

fn insert_into_tree(
    surface_id: &str,
    list: &mut [RenderedNode],
    parent_id: &str,
    before: Option<&str>,
    node: &RenderedNode,
    ast_diffs: &mut AstDiffSummaryCache,
) -> bool {
    for item in list {
        if item.id == parent_id {
            insert_child(surface_id, &mut item.c, before, node.clone(), ast_diffs);
            return true;
        }
        if insert_into_tree(surface_id, &mut item.c, parent_id, before, node, ast_diffs) {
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

fn remove_node(
    list: &mut Vec<RenderedNode>,
    id: &str,
    surface_id: &str,
    ast_diffs: &mut AstDiffSummaryCache,
) {
    let mut idx = 0;
    while idx < list.len() {
        if list[idx].id == id {
            let removed = list.remove(idx);
            ast_diffs.remove_node(surface_id, &removed);
        } else {
            remove_node(&mut list[idx].c, id, surface_id, ast_diffs);
            idx += 1;
        }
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

fn collect_diff_nodes<'a>(
    surface_id: &'a str,
    nodes: &'a [RenderedNode],
    out: &mut Vec<(&'a str, &'a str, &'a RenderedNode)>,
    live_keys: &mut HashSet<(String, String)>,
) {
    for node in nodes {
        if node.k == "diff" {
            live_keys.insert((surface_id.to_owned(), node.id.clone()));
            out.push((surface_id, node.id.as_str(), node));
        }
        if !node.c.is_empty() {
            collect_diff_nodes(surface_id, &node.c, out, live_keys);
        }
    }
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
