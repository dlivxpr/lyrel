//! Unified multimodal `BlockView` adapter and v4 multi-client roaming
//! `RoamingWorkspace` canvas for `lyrel-app` (ADR-0013, #629).
//!
//! Reuses existing native multimodal crates (`NextTerminal`, `lyrel-content-diff`,
//! `lyrel-workbench-editor`, `lyrel-markdown-editor`, GPUI TSP renderer) without
//! introducing empty `lyrel-blocks-*` wrapper crates.
//!
//! Invariants:
//! - Workspace layout tree and `Block` records are owned by `lyrel-runtime`
//!   `Workspaces` authority and synced live across attached windows via v4
//!   `WORKSPACE_EVENTS`.
//! - Focus, selection, scroll position, folding, and unsaved `DocumentDraft`s
//!   remain strictly client-local and are never overwritten by remote layout
//!   updates or sibling block close/move operations.
//! - Terminal Blocks keep strict single-controller semantics; non-terminal
//!   Blocks (`Code`, `Diff`, `Markdown`, `Document`, `Webview`, `Plugin`) allow
//!   optimistic concurrent collaboration via `op_id` + `expected_block_rev`.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, ElementId, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Window, div,
};
use lyrel_client::PushClient;
use lyrel_luau::window::FrameBudget;
use lyrel_wire::push::WorkspaceEvent;
use lyrel_wire::workspace::{
    Axis as WireAxis, Block, BlockId, CodeBlock, DiffBlock, DocumentBlock, HostId, LayoutNode,
    MarkdownBlock, OpReceipt, PluginBlock, UnknownBlock, WebviewBlock, WorkspaceId,
    WorkspaceLayout, WorkspaceMutation, WorkspaceOp,
};
use lyrel_workbench_editor::code_editor::markdown::{
    EditorState as MarkdownEditorState, new_readonly_markdown_view,
};
use serde_json::Value;
use uuid::Uuid;

use crate::ui::next_terminal::tsp::{SurfaceEventSink, render_plugin_tsp_nodes};
use crate::ui::next_terminal::{self, NextTerminal, Route};
use crate::ui::window_plugins::WindowPluginRuntime;

/// Client-local unsaved Document Draft keyed by `(host_id, path)`.
///
/// Closing or moving any sibling block (such as a remote staged `core.diff`
/// block) never mutates or discards this draft or its remote save target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DocumentDraft {
    pub(crate) host_id: Option<HostId>,
    pub(crate) path: String,
    pub(crate) content: String,
    pub(crate) dirty: bool,
}

/// Strictly client-local per-window view state that is never synced to
/// `lyrel-runtime` or overwritten by remote roaming layout events.
#[derive(Clone, Debug, Default)]
pub(crate) struct ClientLocalViewState {
    pub(crate) focused_block: Option<BlockId>,
    pub(crate) scroll_offsets: BTreeMap<BlockId, f32>,
    pub(crate) selections: BTreeMap<BlockId, (usize, usize)>,
    pub(crate) folded_ranges: BTreeMap<BlockId, Vec<(usize, usize)>>,
    pub(crate) document_drafts: BTreeMap<(Option<HostId>, String), DocumentDraft>,
}

impl ClientLocalViewState {
    pub(crate) fn set_draft(
        &mut self,
        host_id: Option<HostId>,
        path: impl Into<String>,
        content: impl Into<String>,
        dirty: bool,
    ) {
        let path = path.into();
        self.document_drafts.insert(
            (host_id.clone(), path.clone()),
            DocumentDraft {
                host_id,
                path,
                content: content.into(),
                dirty,
            },
        );
    }

    pub(crate) fn draft(&self, host_id: Option<&str>, path: &str) -> Option<&DocumentDraft> {
        self.document_drafts
            .get(&(host_id.map(str::to_owned), path.to_owned()))
    }

    pub(crate) fn has_dirty_draft(&self, host_id: Option<&str>, path: &str) -> bool {
        self.draft(host_id, path).is_some_and(|d| d.dirty)
    }
}

/// Unified client-side `BlockView` adapter for all six native multimodal Block
/// kinds plus programmable `Plugin` Blocks and forward-compatible `Unknown`.
pub(crate) enum BlockView {
    Terminal {
        view: Entity<NextTerminal>,
    },
    Diff {
        block: DiffBlock,
        structural_hunks: usize,
    },
    Code {
        block: CodeBlock,
        remote_save_target: (Option<HostId>, String),
    },
    Markdown {
        block: MarkdownBlock,
        readonly_view: Option<Entity<MarkdownEditorState>>,
    },
    Document {
        block: DocumentBlock,
    },
    Webview {
        block: WebviewBlock,
    },
    Plugin {
        block: PluginBlock,
    },
    Unknown {
        block: UnknownBlock,
    },
}

impl BlockView {
    pub(crate) fn from_wire(
        block: &Block,
        route: &Route,
        font_size: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        match block {
            Block::Terminal { terminal } => {
                let view = cx.new(|cx| {
                    NextTerminal::new(
                        route.clone(),
                        Ok(lyrel_wire::terminal::Launch {
                            argv: Vec::new(),
                            cwd: None,
                            size: next_terminal::INITIAL_SIZE,
                        }),
                        Some(*terminal),
                        font_size,
                        window,
                        cx,
                    )
                });
                Self::Terminal { view }
            }
            Block::Diff(diff) => {
                let structural_hunks = compute_structural_diff_count(diff);
                Self::Diff {
                    block: diff.clone(),
                    structural_hunks,
                }
            }
            Block::Code(code) => Self::Code {
                remote_save_target: (code.host_id.clone(), code.path.clone()),
                block: code.clone(),
            },
            Block::Markdown(md) => {
                let readonly_view = md
                    .content
                    .as_deref()
                    .map(|text| new_readonly_markdown_view(text, cx));
                Self::Markdown {
                    block: md.clone(),
                    readonly_view,
                }
            }
            Block::Document(doc) => Self::Document { block: doc.clone() },
            Block::Webview(web) => Self::Webview { block: web.clone() },
            Block::Plugin(plugin) => Self::Plugin {
                block: plugin.clone(),
            },
            Block::Remote { host_id, target } => Self::Unknown {
                block: UnknownBlock {
                    kind: format!("remote:{host_id}"),
                    raw_payload: serde_json::to_string(target).unwrap_or_default(),
                },
            },
            Block::Unknown(u) => Self::Unknown { block: u.clone() },
        }
    }

    pub(crate) fn update_from_wire(&mut self, block: &Block, cx: &mut App) {
        match (self, block) {
            (
                Self::Diff {
                    block: existing,
                    structural_hunks,
                },
                Block::Diff(updated),
            ) => {
                *existing = updated.clone();
                *structural_hunks = compute_structural_diff_count(updated);
            }
            (
                Self::Code {
                    block: existing,
                    remote_save_target,
                },
                Block::Code(updated),
            ) => {
                *existing = updated.clone();
                *remote_save_target = (updated.host_id.clone(), updated.path.clone());
            }
            (
                Self::Markdown {
                    block: existing,
                    readonly_view,
                },
                Block::Markdown(updated),
            ) => {
                if existing.content != updated.content {
                    *readonly_view = updated
                        .content
                        .as_deref()
                        .map(|text| new_readonly_markdown_view(text, cx));
                }
                *existing = updated.clone();
            }
            (Self::Document { block: existing }, Block::Document(updated)) => {
                *existing = updated.clone();
            }
            (Self::Webview { block: existing }, Block::Webview(updated)) => {
                *existing = updated.clone();
            }
            (Self::Plugin { block: existing }, Block::Plugin(updated)) => {
                *existing = updated.clone();
            }
            (Self::Unknown { block: existing }, Block::Unknown(updated)) => {
                *existing = updated.clone();
            }
            _ => {}
        }
    }

    pub(crate) fn remote_save_target(&self) -> Option<(&Option<HostId>, &str)> {
        match self {
            Self::Code {
                remote_save_target: (host, path),
                ..
            } => Some((host, path.as_str())),
            _ => None,
        }
    }
}

fn compute_structural_diff_count(diff: &DiffBlock) -> usize {
    let (Some(orig), Some(modif)) = (diff.original_text.as_deref(), diff.modified_text.as_deref())
    else {
        return 0;
    };
    let lang = std::path::Path::new(&diff.path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("text");
    lyrel_content_diff::structured_diff(
        lang,
        orig,
        modif,
        lyrel_content_diff::PaintingPreset::Minimal,
    )
    .map(|doc| doc.operations.len())
    .unwrap_or(0)
}

/// Callback invoked when a `Plugin` Block TSP button emits an interaction event.
pub(crate) type PluginBlockEventHandler =
    Arc<dyn Fn(BlockId, String, Value, &mut App) + Send + Sync>;

/// Desktop workspace canvas backed by `lyrel-runtime` `Workspaces` authority
/// and live v4 `WORKSPACE_EVENTS` streaming.
pub(crate) struct RoamingWorkspace {
    state_dir: Option<PathBuf>,
    route: Route,
    font_size: f32,
    layout: WorkspaceLayout,
    views: BTreeMap<BlockId, BlockView>,
    local: ClientLocalViewState,
    on_plugin_event: Option<PluginBlockEventHandler>,
}

impl RoamingWorkspace {
    pub(crate) fn new(
        workspace_id: WorkspaceId,
        owner_host: HostId,
        state_dir: Option<PathBuf>,
        route: Route,
        font_size: f32,
    ) -> Self {
        Self {
            state_dir,
            route,
            font_size,
            layout: WorkspaceLayout {
                workspace_id,
                owner_host,
                layout_rev: 0,
                root: None,
                blocks: BTreeMap::new(),
            },
            views: BTreeMap::new(),
            local: ClientLocalViewState::default(),
            on_plugin_event: None,
        }
    }

    pub(crate) fn layout(&self) -> &WorkspaceLayout {
        &self.layout
    }

    pub(crate) fn views(&self) -> &BTreeMap<BlockId, BlockView> {
        &self.views
    }

    pub(crate) fn local(&self) -> &ClientLocalViewState {
        &self.local
    }

    pub(crate) fn local_mut(&mut self) -> &mut ClientLocalViewState {
        &mut self.local
    }

    pub(crate) fn set_plugin_event_handler(&mut self, handler: PluginBlockEventHandler) {
        self.on_plugin_event = Some(handler);
    }

    /// Reconciles an authoritative `WorkspaceLayout` snapshot or v4
    /// `WorkspaceEvent::LayoutUpdated` into this window's `BlockView`s while
    /// keeping focus, scroll, selection, folding, and Document Drafts local.
    pub(crate) fn apply_remote_layout(
        &mut self,
        layout: WorkspaceLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Drop only views whose BlockId was removed from the authoritative layout.
        self.views
            .retain(|block_id, _| layout.blocks.contains_key(block_id));

        for (block_id, block) in &layout.blocks {
            if let Some(existing) = self.views.get_mut(block_id) {
                existing.update_from_wire(block, cx);
            } else {
                let view = BlockView::from_wire(block, &self.route, self.font_size, window, cx);
                self.views.insert(*block_id, view);
            }
        }
        self.layout = layout;
        cx.notify();
    }

    /// Submits a `WorkspaceMutation` to `lyrel-runtime` and reconciles the
    /// resulting authoritative snapshot locally if applied.
    pub(crate) fn submit_mutation(
        &mut self,
        mutation: WorkspaceMutation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<OpReceipt> {
        let Some(state_dir) = &self.state_dir else {
            anyhow::bail!("RoamingWorkspace has no runtime state_dir configured");
        };
        let mut client = PushClient::connect(state_dir)?;
        let workspace_id = mutation.workspace_id;
        let receipt = client.mutate_workspace(mutation)?;
        let snap = client.workspace_snapshot(workspace_id)?;
        self.apply_remote_layout(snap, window, cx);
        Ok(receipt)
    }

    /// Handles a `Plugin` Block TSP button interaction:
    /// 1. First attempts `window.luau` (`on_block_event`) within its 2 ms / 4 ms
    ///    zero-I/O `FrameBudget` if `WindowPluginRuntime` has that plugin loaded.
    /// 2. Persists any resulting `PluginBlock` state update to `lyrel-runtime`
    ///    via `WorkspaceOp::UpdateBlock` with `op_id` and `expected_block_rev`
    ///    so all attached roaming windows receive the update live.
    pub(crate) fn handle_plugin_button_event(
        &mut self,
        block_id: BlockId,
        event: Value,
        op_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<Option<OpReceipt>> {
        let Some(Block::Plugin(mut plugin)) = self.layout.blocks.get(&block_id).cloned() else {
            return Ok(None);
        };
        let expected_block_rev = plugin.block_rev;
        let plugin_id = plugin.plugin_id.clone();

        // 1. Route through window.luau within its 2 ms / 4 ms zero-I/O budget if active.
        let mut next_payload = plugin.payload.clone();
        if cx.has_global::<WindowPluginRuntime>() {
            let mut budget = FrameBudget::default();
            if let Ok(resp) = cx
                .global::<WindowPluginRuntime>()
                .handle_block_event(&plugin_id, event.clone(), &mut budget)
            {
                next_payload = resp;
            }
        }
        if next_payload == plugin.payload {
            // Default deterministic state merge when no window.luau handler overrides it.
            let mut obj = match next_payload {
                Value::Object(map) => map,
                _ => serde_json::Map::new(),
            };
            obj.insert("last_event".into(), event);
            next_payload = Value::Object(obj);
        }

        plugin.set_payload(next_payload);
        plugin.set_block_rev(expected_block_rev.saturating_add(1));

        let mutation = WorkspaceMutation {
            workspace_id: self.layout.workspace_id,
            op_id,
            expected_layout_rev: self.layout.layout_rev,
            operation: WorkspaceOp::UpdateBlock {
                block_id,
                expected_block_rev: Some(expected_block_rev),
                block: Block::Plugin(plugin),
            },
        };
        if self.state_dir.is_some() {
            let receipt = self.submit_mutation(mutation, window, cx)?;
            Ok(Some(receipt))
        } else {
            if let Some(Block::Plugin(updated)) = match &mutation.operation {
                WorkspaceOp::UpdateBlock { block, .. } => Some(block.clone()),
                _ => None,
            } {
                self.layout.blocks.insert(block_id, Block::Plugin(updated.clone()));
                if let Some(view) = self.views.get_mut(&block_id) {
                    view.update_from_wire(&Block::Plugin(updated), cx);
                }
            }
            cx.notify();
            Ok(None)
        }
    }

    /// Starts a background v4 `WORKSPACE_EVENTS` subscription task that pushes
    /// live remote layout changes into this `RoamingWorkspace` entity.
    pub(crate) fn start_roaming_subscription(
        entity: &Entity<Self>,
        state_dir: PathBuf,
        workspace_id: WorkspaceId,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (tx, rx) = smol::channel::bounded::<WorkspaceLayout>(16);
        std::thread::Builder::new()
            .name(format!("workspace-roam-{workspace_id}"))
            .spawn(move || {
                let Ok(mut client) = PushClient::connect(&state_dir) else {
                    return;
                };
                if let Ok(initial) = client.subscribe_workspace(workspace_id) {
                    let _ = tx.send_blocking(initial);
                } else {
                    return;
                }
                while let Ok(notice) = client.next(std::time::Duration::from_millis(50)) {
                    if let Some(lyrel_client::PushNotice::WorkspaceEvent(
                        WorkspaceEvent::LayoutUpdated { layout },
                    )) = notice
                        && tx.send_blocking(layout).is_err()
                    {
                        break;
                    }
                }
            })
            .ok();

        let weak = entity.downgrade();
        window
            .spawn(cx, async move |cx| {
                while let Ok(layout) = rx.recv().await {
                    if weak
                        .update_in(cx, |this, window, cx| {
                            this.apply_remote_layout(layout, window, cx);
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
    }

    fn render_node(&self, node: &LayoutNode, cx: &Context<Self>) -> AnyElement {
        match node {
            LayoutNode::Leaf { block_id } => self.render_block(*block_id, cx),
            LayoutNode::Split {
                axis,
                first,
                second,
                ..
            } => {
                let mut container = div().size_full().flex();
                container = match axis {
                    WireAxis::Horizontal => container.flex_row(),
                    WireAxis::Vertical => container.flex_col(),
                };
                container
                    .child(div().flex_1().min_w_0().min_h_0().child(self.render_node(first, cx)))
                    .child(div().flex_1().min_w_0().min_h_0().child(self.render_node(second, cx)))
                    .into_any_element()
            }
        }
    }

    fn render_block(&self, block_id: BlockId, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let focused = self.local.focused_block == Some(block_id);
        let border = if focused { theme.ring } else { theme.border };
        let Some(view) = self.views.get(&block_id) else {
            return div()
                .id(ElementId::Name(SharedString::from(format!(
                    "block-missing-{block_id}"
                ))))
                .size_full()
                .border_1()
                .border_color(border)
                .child("Missing block")
                .into_any_element();
        };

        let body: AnyElement = match view {
            BlockView::Terminal { view } => view.clone().into_any_element(),
            BlockView::Diff {
                block,
                structural_hunks,
            } => div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .child(format!(
                    "Diff: {} (staged={}, hunks={})",
                    block.path, block.staged, structural_hunks
                ))
                .into_any_element(),
            BlockView::Code { block, .. } => {
                let dirty = self
                    .local
                    .has_dirty_draft(block.host_id.as_deref(), &block.path);
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .child(format!(
                        "Code: {}{}",
                        block.path,
                        if dirty { " *" } else { "" }
                    ))
                    .into_any_element()
            }
            BlockView::Markdown {
                block,
                readonly_view,
            } => {
                let mut box_el = div().flex().flex_col().gap_1().p_2();
                if let Some(md_view) = readonly_view {
                    box_el = box_el.child(md_view.clone());
                } else {
                    box_el = box_el.child(
                        block
                            .title
                            .clone()
                            .or_else(|| block.path.clone())
                            .unwrap_or_else(|| "Markdown".into()),
                    );
                }
                box_el.into_any_element()
            }
            BlockView::Document { block } => div()
                .p_2()
                .child(format!("Document: {}", block.path))
                .into_any_element(),
            BlockView::Webview { block } => div()
                .p_2()
                .child(format!("Webview: {}", block.url))
                .into_any_element(),
            BlockView::Plugin { block } => {
                let surface_id = format!("plugin-{block_id}");
                let handler = self.on_plugin_event.clone();
                let plugin_id = block.plugin_id.clone();
                let on_event: SurfaceEventSink = Arc::new(move |_sid, ev| {
                    let _ = (&handler, &plugin_id, ev);
                });
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(block.title.clone()),
                    )
                    .child(render_plugin_tsp_nodes(
                        &surface_id,
                        &block.tsp_nodes,
                        true,
                        on_event,
                        cx,
                    ))
                    .into_any_element()
            }
            BlockView::Unknown { block } => div()
                .p_2()
                .child(format!("Unknown block ({})", block.kind))
                .into_any_element(),
        };

        div()
            .id(ElementId::Name(SharedString::from(format!(
                "block-{block_id}"
            ))))
            .size_full()
            .border_1()
            .border_color(border)
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(body)
            .into_any_element()
    }
}

impl Render for RoamingWorkspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(root) = &self.layout.root else {
            return div().size_full().into_any_element();
        };
        self.render_node(root, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;
    use lyrel_wire::workspace::{CodeBlock, DiffBlock, PluginBlock};
    use serde_json::json;

    fn init_gpui(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
    }

    #[gpui_kit::test]
    fn closing_or_moving_remote_staged_diff_preserves_code_block_draft_and_save_target(
        cx: &mut TestAppContext,
    ) {
        init_gpui(cx);
        let workspace_id = Uuid::new_v4();
        let code_id = Uuid::new_v4();
        let diff_id = Uuid::new_v4();
        let remote_host = "remote-devbox".to_owned();
        let path = "/srv/repo/src/lib.rs".to_owned();

        let (ws, cx) = cx.add_window_view(|_window, _cx| {
            RoamingWorkspace::new(
                workspace_id,
                remote_host.clone(),
                None,
                Route::Local,
                14.0,
            )
        });

        let mut code = CodeBlock::new(path.clone());
        code.host_id = Some(remote_host.clone());
        let mut diff = DiffBlock::new(path.clone());
        diff.host_id = Some(remote_host.clone());
        diff.staged = true;
        diff.original_text = Some("fn a() -> i32 { 1 }\n".into());
        diff.modified_text = Some("fn a() -> i32 { 2 }\n".into());

        // Mount both remote core.code and remote staged core.diff side by side.
        let mut blocks = BTreeMap::new();
        blocks.insert(code_id, Block::Code(code.clone()));
        blocks.insert(diff_id, Block::Diff(diff.clone()));
        let split_layout = WorkspaceLayout {
            workspace_id,
            owner_host: remote_host.clone(),
            layout_rev: 2,
            root: Some(LayoutNode::Split {
                axis: WireAxis::Horizontal,
                ratio_bps: 5000,
                first: Box::new(LayoutNode::Leaf { block_id: code_id }),
                second: Box::new(LayoutNode::Leaf { block_id: diff_id }),
            }),
            blocks,
        };

        ws.update_in(cx, |this, window, cx| {
            this.apply_remote_layout(split_layout, window, cx);
            // User edits the open Code block, creating an unsaved client-local Document Draft
            // and setting client-local focus, scroll, selection, and folding.
            this.local_mut().focused_block = Some(code_id);
            this.local_mut().scroll_offsets.insert(code_id, 42.5);
            this.local_mut().selections.insert(code_id, (10, 24));
            this.local_mut()
                .folded_ranges
                .insert(code_id, vec![(1, 5)]);
            this.local_mut().set_draft(
                Some(remote_host.clone()),
                path.clone(),
                "fn a() -> i32 { 999 } // unsaved draft\n",
                true,
            );
        });

        // 1. Move the remote staged Diff block to the first slot (rev 2 -> 3).
        let mut moved_blocks = BTreeMap::new();
        moved_blocks.insert(code_id, Block::Code(code.clone()));
        moved_blocks.insert(diff_id, Block::Diff(diff));
        let moved_layout = WorkspaceLayout {
            workspace_id,
            owner_host: remote_host.clone(),
            layout_rev: 3,
            root: Some(LayoutNode::Split {
                axis: WireAxis::Vertical,
                ratio_bps: 5000,
                first: Box::new(LayoutNode::Leaf { block_id: diff_id }),
                second: Box::new(LayoutNode::Leaf { block_id: code_id }),
            }),
            blocks: moved_blocks,
        };
        ws.update_in(cx, |this, window, cx| {
            this.apply_remote_layout(moved_layout, window, cx);
        });

        // 2. Close the remote staged Diff block completely (rev 3 -> 4).
        let mut after_close_blocks = BTreeMap::new();
        after_close_blocks.insert(code_id, Block::Code(code));
        let after_close_layout = WorkspaceLayout {
            workspace_id,
            owner_host: remote_host.clone(),
            layout_rev: 4,
            root: Some(LayoutNode::Leaf { block_id: code_id }),
            blocks: after_close_blocks,
        };
        ws.update_in(cx, |this, window, cx| {
            this.apply_remote_layout(after_close_layout, window, cx);
        });

        // Verify Code block, its unsaved Document Draft, its remote save target,
        // and client-local focus/scroll/selection/folding are 100% intact!
        ws.read_with(cx, |this, _| {
            assert_eq!(this.layout().layout_rev, 4);
            assert!(!this.views().contains_key(&diff_id));
            let code_view = this.views().get(&code_id).expect("code block must remain open");
            assert_eq!(
                code_view.remote_save_target(),
                Some((&Some(remote_host.clone()), path.as_str()))
            );
            let draft = this
                .local()
                .draft(Some(&remote_host), &path)
                .expect("unsaved Document Draft must remain intact");
            assert!(draft.dirty);
            assert_eq!(draft.content, "fn a() -> i32 { 999 } // unsaved draft\n");
            assert_eq!(this.local().focused_block, Some(code_id));
            assert_eq!(this.local().scroll_offsets.get(&code_id), Some(&42.5));
            assert_eq!(this.local().selections.get(&code_id), Some(&(10, 24)));
            assert_eq!(
                this.local().folded_ranges.get(&code_id),
                Some(&vec![(1, 5)])
            );
        });
    }

    #[gpui_kit::test]
    fn plugin_block_renders_safe_tsp_nodes_and_filters_unsafe_kinds(cx: &mut TestAppContext) {
        init_gpui(cx);
        let workspace_id = Uuid::new_v4();
        let plugin_block_id = Uuid::new_v4();

        let (ws, cx) = cx.add_window_view(|_window, _cx| {
            RoamingWorkspace::new(
                workspace_id,
                "local-host".into(),
                None,
                Route::Local,
                14.0,
            )
        });

        let plugin = PluginBlock::new(
            "ci-widget",
            "status_card",
            "CI Build",
            vec![
                json!({
                    "id": "card-1",
                    "k": "card",
                    "p": { "title": "Pipeline" },
                    "c": [
                        { "id": "txt-1", "k": "text", "p": { "text": "Green" } },
                        { "id": "btn-1", "k": "button", "p": { "label": "Rerun", "ev": "rerun" } },
                        { "id": "bad-web", "k": "web", "p": { "url": "https://evil.example" } }
                    ]
                }),
                json!({ "id": "bad-media", "k": "media", "p": {} }),
            ],
            json!({ "status": "idle" }),
        );

        let safe = crate::ui::next_terminal::tsp::parse_safe_plugin_nodes(&plugin.tsp_nodes);
        assert_eq!(safe.len(), 1, "unsafe top-level media node must be filtered out");
        assert_eq!(safe[0].c.len(), 2, "unsafe nested web node must be filtered out");

        let mut blocks = BTreeMap::new();
        blocks.insert(plugin_block_id, Block::Plugin(plugin));
        let layout = WorkspaceLayout {
            workspace_id,
            owner_host: "local-host".into(),
            layout_rev: 1,
            root: Some(LayoutNode::Leaf {
                block_id: plugin_block_id,
            }),
            blocks,
        };

        ws.update_in(cx, |this, window, cx| {
            this.apply_remote_layout(layout, window, cx);
            this.handle_plugin_button_event(
                plugin_block_id,
                json!({ "ev": "rerun", "id": "btn-1" }),
                Uuid::new_v4(),
                window,
                cx,
            )
            .unwrap();
        });

        ws.read_with(cx, |this, _| {
            match this.views().get(&plugin_block_id) {
                Some(BlockView::Plugin { block }) => {
                    assert_eq!(block.block_rev, 1);
                    assert_eq!(block.payload["last_event"]["ev"], "rerun");
                }
                _ => panic!("expected updated Plugin block view"),
            }
        });
    }

    #[gpui_kit::test]
    fn multi_window_roaming_shares_layout_while_isolating_local_focus_scroll_and_drafts(
        cx: &mut TestAppContext,
    ) {
        init_gpui(cx);
        let workspace_id = Uuid::new_v4();
        let code_id = Uuid::new_v4();
        let md_id = Uuid::new_v4();
        let host = "managed-remote".to_owned();

        let win_a = cx.add_window(|_window, _cx| {
            RoamingWorkspace::new(workspace_id, host.clone(), None, Route::Local, 14.0)
        });
        let win_b = cx.add_window(|_window, _cx| {
            RoamingWorkspace::new(workspace_id, host.clone(), None, Route::Local, 14.0)
        });

        let mut blocks = BTreeMap::new();
        blocks.insert(code_id, Block::Code(CodeBlock::new("src/app.rs")));
        blocks.insert(
            md_id,
            Block::Markdown(MarkdownBlock::new(Some("NOTES.md".into()))),
        );
        let shared_layout = WorkspaceLayout {
            workspace_id,
            owner_host: host.clone(),
            layout_rev: 1,
            root: Some(LayoutNode::Split {
                axis: WireAxis::Horizontal,
                ratio_bps: 5000,
                first: Box::new(LayoutNode::Leaf { block_id: code_id }),
                second: Box::new(LayoutNode::Leaf { block_id: md_id }),
            }),
            blocks,
        };

        win_a
            .update(cx, |this, window, cx| {
                this.apply_remote_layout(shared_layout.clone(), window, cx);
                this.local_mut().focused_block = Some(code_id);
                this.local_mut().scroll_offsets.insert(code_id, 120.0);
                this.local_mut().set_draft(
                    Some(host.clone()),
                    "src/app.rs",
                    "draft from window A",
                    true,
                );
            })
            .unwrap();
        win_b
            .update(cx, |this, window, cx| {
                this.apply_remote_layout(shared_layout, window, cx);
                this.local_mut().focused_block = Some(md_id);
                this.local_mut().scroll_offsets.insert(md_id, 15.0);
                this.local_mut().set_draft(
                    Some(host.clone()),
                    "src/app.rs",
                    "draft from window B",
                    true,
                );
            })
            .unwrap();

        // Window A and Window B share the same authoritative layout_rev and blocks,
        // while keeping completely independent focus, scroll, and Document Drafts!
        win_a
            .read_with(cx, |a, _| {
                assert_eq!(a.layout().layout_rev, 1);
                assert_eq!(a.local().focused_block, Some(code_id));
                assert_eq!(a.local().scroll_offsets.get(&code_id), Some(&120.0));
                assert_eq!(
                    a.local().draft(Some(&host), "src/app.rs").unwrap().content,
                    "draft from window A"
                );
            })
            .unwrap();
        win_b
            .read_with(cx, |b, _| {
                assert_eq!(b.layout().layout_rev, 1);
                assert_eq!(b.local().focused_block, Some(md_id));
                assert_eq!(b.local().scroll_offsets.get(&md_id), Some(&15.0));
                assert_eq!(
                    b.local().draft(Some(&host), "src/app.rs").unwrap().content,
                    "draft from window B"
                );
            })
            .unwrap();
    }
}
