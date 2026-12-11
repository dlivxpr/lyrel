//! Client-side TSP v1 surface state, caches, and incremental tree operations.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, Bounds, Entity, Pixels, ScrollHandle, Window, point, px};
use lyrel_wire::patch::{PatchApplyRequest, PatchApplyResult, PatchApplyStatus};
use lyrel_wire::push::SurfaceFrame;
use lyrel_workbench_editor::code_editor::markdown::{
    EditorState as MarkdownEditorState, new_readonly_markdown_view,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::code_view::{CachedDiffView, diff_fingerprint, diff_mode, parse_diff_files};
use super::images::{BlobImageRequest, TspImageCache, TspImageState};
use super::interactions::TspUiState;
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

/// A surface's base typeface (`mono` when absent; `sans` uses the UI sans face
/// for prose and chrome while machine strings stay monospace).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SurfaceFont {
    #[default]
    Mono,
    Sans,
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
    #[serde(default)]
    pub(crate) font: SurfaceFont,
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

/// Where a TSP `reveal` op places the target node within its scroll container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RevealAt {
    Start,
    End,
    Nearest,
}

impl RevealAt {
    fn parse(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str) {
            Some("start") => Self::Start,
            Some("end") => Self::End,
            _ => Self::Nearest,
        }
    }
}

/// How far a TSP `scroll` op moves its enclosing scroll container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollBy {
    LineUp,
    LineDown,
    PageUp,
    PageDown,
    Start,
    End,
}

impl ScrollBy {
    fn parse(value: Option<&Value>) -> Option<Self> {
        match value.and_then(Value::as_str) {
            Some("line-up") => Some(Self::LineUp),
            Some("line-down") => Some(Self::LineDown),
            Some("page-up") => Some(Self::PageUp),
            Some("page-down") => Some(Self::PageDown),
            Some("start") => Some(Self::Start),
            Some("end") => Some(Self::End),
            _ => None,
        }
    }
}

/// Identifies a scrollable region whose persistent `ScrollHandle` is owned by
/// [`TspSurfaceStore`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ScrollContainer {
    /// The bottom `flow` panel.
    Flow,
    /// A surface's `main` region while it owns the pane in clean-pane mode.
    Main(String),
    /// A nested `scroll` or `overlay` node inside a surface.
    Node(String, String),
}

#[derive(Clone, Debug)]
enum PendingScroll {
    Reveal {
        surface_id: String,
        node_id: String,
        at: RevealAt,
    },
    Scroll {
        node_id: String,
        by: ScrollBy,
    },
}

#[derive(Clone, Copy, Debug)]
struct RecordedNodeBounds {
    rev: u64,
    /// Node bounds shifted into the owning scroll container's unscrolled
    /// coordinate space (comparable to `ScrollHandle::bounds`).
    bounds: Bounds<Pixels>,
}

/// Shared, `Rc`-backed scroll ownership and layout-bound state for TSP surfaces.
///
/// Cloning [`TspSurfaceStore`] shares this state so prepaint listeners (`'static`
/// closures) can record bounds and resolve deferred scroll intents without
/// borrowing the store itself.
#[derive(Clone, Debug, Default)]
pub(crate) struct TspScrollState {
    main_scrolls: BTreeMap<String, ScrollHandle>,
    node_scrolls: BTreeMap<(String, String), ScrollHandle>,
    flow_scroll: ScrollHandle,
    layout_rev: u64,
    prepaint_revs: BTreeMap<ScrollContainer, u64>,
    node_bounds: BTreeMap<(String, String), RecordedNodeBounds>,
    pending_scrolls: BTreeMap<ScrollContainer, PendingScroll>,
}

impl TspScrollState {
    pub(crate) fn scroll_handle_for(&mut self, container: &ScrollContainer) -> ScrollHandle {
        match container {
            ScrollContainer::Flow => self.flow_scroll.clone(),
            ScrollContainer::Main(surface_id) => self
                .main_scrolls
                .entry(surface_id.clone())
                .or_default()
                .clone(),
            ScrollContainer::Node(surface_id, node_id) => self
                .node_scrolls
                .entry((surface_id.clone(), node_id.clone()))
                .or_default()
                .clone(),
        }
    }

    /// Records bounds of a scroll container's direct children from its `ScrollHandle`.
    pub(crate) fn record_direct_child_bounds(
        &mut self,
        container: &ScrollContainer,
        direct_children: &[(String, String)],
        handle: &ScrollHandle,
    ) {
        let rev = self.layout_rev;
        for (ix, (sf, nid)) in direct_children.iter().enumerate() {
            if let Some(bounds) = handle.bounds_for_item(ix) {
                self.node_bounds.insert(
                    (sf.clone(), nid.clone()),
                    RecordedNodeBounds { rev, bounds },
                );
            }
        }
        self.prepaint_revs.insert(container.clone(), rev);
    }

    /// Records bounds of a non-scroll container's TSP children, shifted back by
    /// the owning scroll container's current offset into unscrolled space.
    pub(crate) fn record_child_bounds(
        &mut self,
        surface_id: &str,
        child_ids: &[String],
        child_bounds: &[Bounds<Pixels>],
        scroll_handle: &ScrollHandle,
    ) {
        let rev = self.layout_rev;
        let shift = scroll_handle.offset();
        for (nid, bounds) in child_ids.iter().zip(child_bounds.iter()) {
            self.node_bounds.insert(
                (surface_id.to_owned(), nid.clone()),
                RecordedNodeBounds {
                    rev,
                    bounds: Bounds::new(bounds.origin - shift, bounds.size),
                },
            );
        }
    }

    /// Returns the last recorded unscrolled bounds for a TSP node.
    pub(crate) fn node_bounds(&self, surface_id: &str, node_id: &str) -> Option<Bounds<Pixels>> {
        self.node_bounds
            .get(&(surface_id.to_owned(), node_id.to_owned()))
            .map(|r| r.bounds)
    }

    /// Applies queued `scroll` / `reveal` intents for containers mounted in the
    /// current render pass, deferring any that still need this frame's layout.
    pub(crate) fn apply_pending_scrolls(
        &mut self,
        mounted: &[ScrollContainer],
        line_height: Pixels,
    ) {
        let pending: Vec<(ScrollContainer, PendingScroll)> = self
            .pending_scrolls
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (container, op) in pending {
            if !mounted.contains(&container) || self.apply_scroll_op(&container, &op, line_height) {
                self.pending_scrolls.remove(&container);
            }
        }
    }

    /// Resolves any deferred scroll intent for `container` right after its
    /// children have been prepainted for the current layout revision.
    pub(crate) fn apply_pending_scrolls_for(
        &mut self,
        container: &ScrollContainer,
        line_height: Pixels,
    ) -> bool {
        let op = self.pending_scrolls.get(container).cloned();
        let Some(op) = op else { return false };
        if self.apply_scroll_op(container, &op, line_height) {
            self.pending_scrolls.remove(container);
            return true;
        }
        false
    }

    /// Returns `true` when the op has been applied (or can be dropped), or
    /// `false` when it must wait for the container's upcoming prepaint pass.
    fn apply_scroll_op(
        &mut self,
        container: &ScrollContainer,
        op: &PendingScroll,
        line_height: Pixels,
    ) -> bool {
        let handle = self.scroll_handle_for(container);
        match op {
            PendingScroll::Scroll { by, .. } => self.apply_scroll_by(&handle, *by, line_height),
            PendingScroll::Reveal {
                surface_id,
                node_id,
                at,
            } => {
                if is_container_root(container, surface_id, node_id) {
                    match at {
                        RevealAt::Start => handle.set_offset(point(px(0.0), px(0.0))),
                        RevealAt::End => handle.scroll_to_bottom(),
                        RevealAt::Nearest => {}
                    }
                    return true;
                }
                let lookup_id = if matches!(container, ScrollContainer::Flow)
                    && matches!(node_id.as_str(), "main" | "dock" | "layer")
                {
                    surface_id
                } else {
                    node_id
                };
                let recorded = self
                    .node_bounds
                    .get(&(surface_id.clone(), lookup_id.clone()))
                    .copied()
                    .filter(|r| r.rev == self.layout_rev);
                let Some(recorded) = recorded else {
                    return self.prepaint_revs.get(container).copied() == Some(self.layout_rev);
                };
                if handle.bounds().size.height <= px(0.0) {
                    return false;
                }
                let viewport = handle.bounds();
                let node = recorded.bounds;
                let node_top = node.top() - viewport.top();
                let node_bottom = node.bottom() - viewport.top();
                let viewport_height = viewport.size.height;
                let cur_y = handle.offset().y;
                let next_y = match at {
                    RevealAt::Start => -node_top,
                    RevealAt::End => viewport_height - node_bottom,
                    RevealAt::Nearest => {
                        if node.size.height > viewport_height || node_top + cur_y < px(0.0) {
                            -node_top
                        } else if node_bottom + cur_y > viewport_height {
                            viewport_height - node_bottom
                        } else {
                            cur_y
                        }
                    }
                };
                let clamped = next_y.clamp(-handle.max_offset().y, px(0.0));
                if clamped != cur_y {
                    handle.set_offset(point(handle.offset().x, clamped));
                }
                true
            }
        }
    }

    fn apply_scroll_by(&self, handle: &ScrollHandle, by: ScrollBy, line_height: Pixels) -> bool {
        match by {
            ScrollBy::Start => {
                handle.set_offset(point(px(0.0), px(0.0)));
                true
            }
            ScrollBy::End => {
                handle.scroll_to_bottom();
                true
            }
            ScrollBy::LineUp | ScrollBy::LineDown | ScrollBy::PageUp | ScrollBy::PageDown => {
                if handle.bounds().size.height <= px(0.0) {
                    return false;
                }
                let line = line_height.max(px(1.0));
                let page = (handle.bounds().size.height - line).max(line);
                let delta = match by {
                    ScrollBy::LineUp => line,
                    ScrollBy::LineDown => -line,
                    ScrollBy::PageUp => page,
                    ScrollBy::PageDown => -page,
                    ScrollBy::Start | ScrollBy::End => px(0.0),
                };
                let cur = handle.offset();
                let next_y = (cur.y + delta).clamp(-handle.max_offset().y, px(0.0));
                if next_y != cur.y {
                    handle.set_offset(point(cur.x, next_y));
                }
                true
            }
        }
    }
}

fn is_container_root(container: &ScrollContainer, surface_id: &str, node_id: &str) -> bool {
    match container {
        ScrollContainer::Flow => node_id == "flow",
        ScrollContainer::Main(sf) => sf == surface_id && node_id == "main",
        ScrollContainer::Node(_, id) => id == node_id,
    }
}

/// User-initiated management action on the bottom `flow` panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FlowPanelAction {
    ToggleCard(String),
    CloseCards(Vec<String>),
    SetAllCollapsed {
        surface_ids: Vec<String>,
        collapsed: bool,
    },
}

pub(crate) type FlowActionSink = Arc<dyn Fn(FlowPanelAction, &mut App)>;

#[derive(Clone, Debug)]
pub(crate) struct TspSurfaceStore {
    /// Unique per-instance element-id scope so two live `TerminalView`s in
    /// split panes never collide on shared flow-panel or widget `ElementId`s.
    pub(super) scope_id: u64,
    surfaces: BTreeMap<String, RenderedSurface>,
    unfolded_lenses: HashSet<String>,
    local_folds: BTreeMap<(String, String), bool>,
    patch_states: BTreeMap<(String, String), PatchCardState>,
    markdown_views: BTreeMap<(String, String), (String, Entity<MarkdownEditorState>)>,
    diff_views: BTreeMap<(String, String), CachedDiffView>,
    ast_diffs: AstDiffSummaryCache,
    images: TspImageCache,
    collapsed_flow_cards: HashSet<String>,
    dismissed_flow_cards: HashSet<String>,
    pub(crate) scroll: Rc<RefCell<TspScrollState>>,
    pub(crate) ui: Rc<RefCell<TspUiState>>,
}

static NEXT_SCOPE_ID: AtomicU64 = AtomicU64::new(1);

impl Default for TspSurfaceStore {
    fn default() -> Self {
        Self {
            scope_id: NEXT_SCOPE_ID.fetch_add(1, Ordering::Relaxed),
            surfaces: BTreeMap::new(),
            unfolded_lenses: HashSet::new(),
            local_folds: BTreeMap::new(),
            patch_states: BTreeMap::new(),
            markdown_views: BTreeMap::new(),
            diff_views: BTreeMap::new(),
            ast_diffs: AstDiffSummaryCache::default(),
            images: TspImageCache::default(),
            collapsed_flow_cards: HashSet::new(),
            dismissed_flow_cards: HashSet::new(),
            scroll: Rc::new(RefCell::new(TspScrollState::default())),
            ui: Rc::new(RefCell::new(TspUiState::default())),
        }
    }
}

impl TspSurfaceStore {
    /// Persistent `ScrollHandle` for a surface's `main` region in clean-pane mode.
    pub(crate) fn main_scroll_handle(&self, surface_id: &str) -> ScrollHandle {
        self.scroll
            .borrow_mut()
            .scroll_handle_for(&ScrollContainer::Main(surface_id.to_owned()))
    }

    /// Persistent `ScrollHandle` for the bottom `flow` panel.
    pub(crate) fn flow_scroll_handle(&self) -> ScrollHandle {
        self.scroll.borrow().flow_scroll.clone()
    }

    /// Persistent `ScrollHandle` for a nested `scroll` or `overlay` node.
    pub(crate) fn node_scroll_handle(&self, surface_id: &str, node_id: &str) -> ScrollHandle {
        self.scroll
            .borrow_mut()
            .scroll_handle_for(&ScrollContainer::Node(
                surface_id.to_owned(),
                node_id.to_owned(),
            ))
    }

    pub(crate) fn scroll_container_for(
        &self,
        surface_id: &str,
        node_id: &str,
    ) -> Option<ScrollContainer> {
        if node_id == "flow" {
            return Some(ScrollContainer::Flow);
        }
        let surface = self.surfaces.get(surface_id)?;
        let in_main = find_node(&surface.main, node_id);
        let in_dock = find_node(&surface.dock, node_id);
        let in_layer = find_node(&surface.layer, node_id);
        if let Some(node) = in_main.or(in_dock).or(in_layer) {
            if node.p.get("hidden").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            if matches!(node.k.as_str(), "scroll" | "overlay") {
                return Some(ScrollContainer::Node(
                    surface_id.to_owned(),
                    node_id.to_owned(),
                ));
            }
        } else if !matches!(node_id, "main" | "dock" | "layer") {
            return None;
        }
        let nested = find_enclosing_scroll_node(&surface.main, node_id)
            .or_else(|| find_enclosing_scroll_node(&surface.dock, node_id))
            .or_else(|| find_enclosing_scroll_node(&surface.layer, node_id));
        if let Some(Some(nested_id)) = nested {
            return Some(ScrollContainer::Node(surface_id.to_owned(), nested_id));
        }
        if self.active_pane_owner().is_some_and(|s| s.id == surface_id) {
            if in_dock.is_some() || in_layer.is_some() {
                return None;
            }
            return Some(ScrollContainer::Main(surface_id.to_owned()));
        }
        Some(ScrollContainer::Flow)
    }

    fn queue_scroll(&mut self, surface_id: &str, op: PendingScroll) {
        if let Some(container) = self.scroll_container_for(
            surface_id,
            match &op {
                PendingScroll::Reveal { node_id, .. } | PendingScroll::Scroll { node_id, .. } => {
                    node_id
                }
            },
        ) {
            self.scroll
                .borrow_mut()
                .pending_scrolls
                .insert(container, op);
        }
    }

    #[cfg(test)]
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
    pub(crate) fn image_state(&self, surface_id: &str, node_id: &str) -> Option<TspImageState> {
        self.images.state(surface_id, node_id)
    }

    /// Whether any live `image` node still needs a blob fetch dispatched.
    pub(crate) fn has_pending_blob_requests(&self) -> bool {
        self.images.has_pending_requests()
    }

    /// Resolves the node a string `"anchor": "caret"` overlay attaches to: the
    /// runtime-reported focused node when it is an `editor` or `input`, else
    /// the first visible `editor`/`input` in region order (`main`, `dock`,
    /// `layer`), or `None` when the surface has no caret-bearing node.
    pub(super) fn caret_anchor_target(&self, surface_id: &str) -> Option<String> {
        let surface = self.surfaces.get(surface_id)?;
        if let Some(focused) = surface.focused.as_deref() {
            let focused_node = [&surface.main, &surface.dock, &surface.layer]
                .into_iter()
                .find_map(|region| find_node(region, focused));
            if let Some(node) = focused_node
                && matches!(node.k.as_str(), "editor" | "input")
                && node.p.get("hidden").and_then(Value::as_bool) != Some(true)
            {
                return Some(focused.to_owned());
            }
        }
        [&surface.main, &surface.dock, &surface.layer]
            .into_iter()
            .find_map(|region| find_caret_kind_node(region).map(str::to_owned))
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

    /// Returns visible surfaces for the bottom `flow` panel in chronological
    /// `(anchor, surface_id)` ascending order (newest at the bottom).
    pub(crate) fn ordered_flow_surfaces(&self) -> Vec<&RenderedSurface> {
        if self.active_pane_owner().is_some() {
            return Vec::new();
        }
        let mut surfaces: Vec<&RenderedSurface> = self
            .surfaces
            .values()
            .filter(|s| !s.suspended && !self.dismissed_flow_cards.contains(&s.id))
            .collect();
        surfaces.sort_by(|a, b| (a.anchor, a.id.as_str()).cmp(&(b.anchor, b.id.as_str())));
        surfaces
    }

    pub(crate) fn has_visible_flow_surfaces(&self) -> bool {
        !self.ordered_flow_surfaces().is_empty()
    }

    pub(super) fn is_flow_card_collapsed(&self, surface_id: &str) -> bool {
        self.collapsed_flow_cards.contains(surface_id)
    }

    pub(super) fn all_flow_cards_collapsed(&self) -> bool {
        let surfaces = self.ordered_flow_surfaces();
        !surfaces.is_empty()
            && surfaces
                .iter()
                .all(|s| self.collapsed_flow_cards.contains(&s.id))
    }

    pub(super) fn closed_flow_surface_ids(&self) -> Vec<String> {
        self.ordered_flow_surfaces()
            .into_iter()
            .filter(|s| s.tombstone || !s.open)
            .map(|s| s.id.clone())
            .collect()
    }

    /// Applies a local `flow` panel action and returns any TSP `gone` events
    /// that should be sent to the runtime for dismissed listening surfaces.
    pub(crate) fn apply_flow_action(
        &mut self,
        action: FlowPanelAction,
        controlling: bool,
    ) -> Vec<(String, Value)> {
        match action {
            FlowPanelAction::ToggleCard(surface_id) => {
                if !self.collapsed_flow_cards.remove(&surface_id) {
                    self.collapsed_flow_cards.insert(surface_id);
                }
                self.scroll.borrow_mut().layout_rev += 1;
                Vec::new()
            }
            FlowPanelAction::SetAllCollapsed {
                surface_ids,
                collapsed,
            } => {
                for id in surface_ids {
                    if collapsed {
                        self.collapsed_flow_cards.insert(id);
                    } else {
                        self.collapsed_flow_cards.remove(&id);
                    }
                }
                self.scroll.borrow_mut().layout_rev += 1;
                Vec::new()
            }
            FlowPanelAction::CloseCards(surface_ids) => {
                let mut events = Vec::new();
                for id in surface_ids {
                    if let Some(surface) = self.surfaces.get(&id)
                        && controlling
                        && surface.listen
                        && !surface.tombstone
                    {
                        events.push((
                            id.clone(),
                            serde_json::json!({
                                "ev": "gone",
                                "sf": id,
                                "ids": [id],
                            }),
                        ));
                    }
                    self.dismissed_flow_cards.insert(id);
                }
                self.scroll.borrow_mut().layout_rev += 1;
                events
            }
        }
    }

    /// Lists the scroll containers that will be mounted by the current render pass.
    pub(crate) fn mounted_scroll_containers(&self) -> Vec<ScrollContainer> {
        if let Some(owner) = self.active_pane_owner() {
            let mut out = vec![ScrollContainer::Main(owner.id.clone())];
            for region in [&owner.main, &owner.dock, &owner.layer] {
                collect_scroll_nodes(&owner.id, region, &mut out);
            }
            return out;
        }
        let mut out = vec![ScrollContainer::Flow];
        for surface in self.ordered_flow_surfaces() {
            for region in [&surface.main, &surface.dock, &surface.layer] {
                collect_scroll_nodes(&surface.id, region, &mut out);
            }
        }
        out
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
            let mut scroll = self.scroll.borrow_mut();
            scroll.main_scrolls.entry(surface.id.clone()).or_default();
            scroll.layout_rev += 1;
            drop(scroll);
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
        let mut scroll_ops: Vec<PendingScroll> = Vec::new();
        match op {
            "open" | "adopt" => {
                if let Some(snap) = payload.get("snapshot")
                    && let Ok(surface) = serde_json::from_value::<RenderedSurface>(snap.clone())
                {
                    self.ast_diffs.sync_surface(&surface);
                    self.images.sync_surface(&surface);
                    let mut scroll = self.scroll.borrow_mut();
                    scroll.main_scrolls.entry(surface.id.clone()).or_default();
                    scroll.layout_rev += 1;
                    drop(scroll);
                    self.surfaces.insert(surface.id.clone(), surface);
                }
            }
            "close" => {
                let keep = payload
                    .get("keep")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let mut scroll = self.scroll.borrow_mut();
                scroll.layout_rev += 1;
                if !keep {
                    self.surfaces.remove(&surface_id);
                    self.ast_diffs.remove_surface(&surface_id);
                    self.images.remove_surface(&surface_id);
                    scroll.main_scrolls.remove(&surface_id);
                    scroll.node_scrolls.retain(|(sf, _), _| sf != &surface_id);
                    scroll.pending_scrolls.retain(
                        |c, _| !matches!(c, ScrollContainer::Main(sf) | ScrollContainer::Node(sf, _) if sf == &surface_id),
                    );
                    self.local_folds.retain(|(sf, _), _| sf != &surface_id);
                    self.patch_states.retain(|(sf, _), _| sf != &surface_id);
                    self.collapsed_flow_cards.remove(&surface_id);
                    self.dismissed_flow_cards.remove(&surface_id);
                    self.ui.borrow_mut().remove_surface(&surface_id);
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
                    self.ui.borrow_mut().remove_surface(&surface_id);
                    let mut scroll = self.scroll.borrow_mut();
                    scroll.main_scrolls.remove(&surface_id);
                    scroll.layout_rev += 1;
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
                let mut scroll = self.scroll.borrow_mut();
                scroll.main_scrolls.entry(surface_id.clone()).or_default();
                scroll.layout_rev += 1;
                drop(scroll);
                if let Some(listen) = payload.get("listen").and_then(Value::as_bool) {
                    surface.listen = listen;
                }
                if let Some(ops) = payload.get("ops").and_then(Value::as_array) {
                    for op in ops {
                        apply_client_op(
                            surface,
                            op,
                            &mut self.ast_diffs,
                            &self.ui,
                            &mut scroll_ops,
                        );
                    }
                }
                self.images.sync_surface(surface);
            }
            _ => {}
        }
        for scroll_op in scroll_ops {
            self.queue_scroll(&surface_id, scroll_op);
        }
    }
}

fn find_node<'a>(nodes: &'a [RenderedNode], id: &str) -> Option<&'a RenderedNode> {
    for node in nodes {
        if node.id == id {
            return Some(node);
        }
        if let Some(found) = find_node(&node.c, id) {
            return Some(found);
        }
    }
    None
}

/// Depth-first search for the first visible `editor`/`input` node — the nodes
/// that can present a text caret for `"anchor": "caret"` overlays.
fn find_caret_kind_node(nodes: &[RenderedNode]) -> Option<&str> {
    for node in nodes {
        if node.p.get("hidden").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if matches!(node.k.as_str(), "editor" | "input") {
            return Some(node.id.as_str());
        }
        if let Some(found) = find_caret_kind_node(&node.c) {
            return Some(found);
        }
    }
    None
}

fn collect_scroll_nodes(surface_id: &str, nodes: &[RenderedNode], out: &mut Vec<ScrollContainer>) {
    for node in nodes {
        if matches!(node.k.as_str(), "scroll" | "overlay") {
            out.push(ScrollContainer::Node(
                surface_id.to_owned(),
                node.id.clone(),
            ));
        }
        collect_scroll_nodes(surface_id, &node.c, out);
    }
}

/// Returns `Some(Some(scroll_node_id))` when `id` sits inside a nested `scroll`
/// or `overlay` node, `Some(None)` when `id` is in a region root, and `None`
/// when `id` is absent from `nodes`.
fn find_enclosing_scroll_node(nodes: &[RenderedNode], id: &str) -> Option<Option<String>> {
    for node in nodes {
        let enclosing = if matches!(node.k.as_str(), "scroll" | "overlay") {
            Some(node.id.clone())
        } else {
            None
        };
        if node.id == id {
            return Some(enclosing);
        }
        if let Some(found) = find_enclosing_scroll_node(&node.c, id) {
            return Some(found.or(enclosing));
        }
    }
    None
}

fn apply_client_op(
    surface: &mut RenderedSurface,
    op: &Value,
    ast_diffs: &mut AstDiffSummaryCache,
    ui: &Rc<RefCell<TspUiState>>,
    scroll_ops: &mut Vec<PendingScroll>,
) {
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
                super::menu::clear_menu_checks_for_props(ui, surface_id, id, props);
                ui.borrow_mut()
                    .overlays
                    .remove(&(surface_id.to_owned(), id.to_owned()));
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
                    remove_node(&mut surface.main, other, surface_id, ast_diffs, ui);
                    remove_node(&mut surface.dock, other, surface_id, ast_diffs, ui);
                    remove_node(&mut surface.layer, other, surface_id, ast_diffs, ui);
                }
            }
        }
        "focus" if arr.len() >= 2 => {
            surface.focused = arr[1].as_str().map(str::to_owned);
        }
        "settle" => {}
        "reveal" if arr.len() >= 2 => {
            if let Some(node_id) = arr[1].as_str() {
                scroll_ops.push(PendingScroll::Reveal {
                    surface_id: surface.id.clone(),
                    node_id: node_id.to_owned(),
                    at: RevealAt::parse(arr.get(2)),
                });
            }
        }
        "scroll" if arr.len() >= 3 => {
            if let (Some(node_id), Some(by)) = (arr[1].as_str(), ScrollBy::parse(arr.get(2))) {
                scroll_ops.push(PendingScroll::Scroll {
                    node_id: node_id.to_owned(),
                    by,
                });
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
    ui: &Rc<RefCell<TspUiState>>,
) {
    let mut idx = 0;
    while idx < list.len() {
        if list[idx].id == id {
            let removed = list.remove(idx);
            ast_diffs.remove_node(surface_id, &removed);
            ui.borrow_mut().remove_subtree(surface_id, &removed);
        } else {
            remove_node(&mut list[idx].c, id, surface_id, ast_diffs, ui);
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
/// Opens a resolved local/workspace path inside Lyrel's workbench as a Block.
/// Never routes to the OS shell or `open_external_path`.
pub(crate) type OpenPathSink = Arc<dyn Fn(PathBuf, &mut Window, &mut App) + Send + Sync>;

/// Host-provided context for safe TSP link/path routing.
#[derive(Clone, Default)]
pub(crate) struct TspHostEnv {
    pub(crate) cwd: Option<PathBuf>,
    pub(crate) on_open_path: Option<OpenPathSink>,
}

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
