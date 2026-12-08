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

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _};
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, Context, ElementId, Entity, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Render, Role, SharedString, Styled as _,
    Subscription, Window, div, prelude::*, px,
};
use lyrel_client::PushClient;
use lyrel_foundation::core::machine::TabId;
use lyrel_foundation::core::session::WorkspaceId as SessionWorkspaceId;
use lyrel_foundation::host::{
    DocumentVersion, DocumentWrite, HostId as FoundationHostId, SharedHost, WriteBaseline,
};
use lyrel_luau::window::FrameBudget;
use lyrel_ui_base::actions::{CopyWorkingDirectory, SplitDown, SplitRight, ToggleMaximizePane};
use lyrel_ui_base::i18n::{L10nKey, t};
use lyrel_wire::push::WorkspaceEvent;
use lyrel_wire::workspace::{
    Axis as WireAxis, Block, BlockId, CodeBlock, DiffBlock, DocumentBlock, HostId, LayoutNode,
    MarkdownBlock, OpReceipt, PluginBlock, UnknownBlock, WebviewBlock, WorkspaceId,
    WorkspaceLayout, WorkspaceMutation, WorkspaceOp,
};
use lyrel_workbench_editor::code_editor::markdown::{
    EditorState as MarkdownEditorState, new_readonly_markdown_view,
};
use lyrel_workbench_editor::code_editor::{BufferId, EditorPanelState, TabCode};
use serde_json::Value;
use uuid::Uuid;

use crate::ui::browser::{BrowserView, RouteGuard};
use crate::ui::next_terminal::tsp::{
    DraftConflictChecker, SurfaceEventSink, render_plugin_tsp_nodes,
};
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
    dirty_index: Arc<RwLock<BTreeMap<(Option<HostId>, String), bool>>>,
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
        let key = (host_id.clone(), path.clone());
        if let Ok(mut index) = self.dirty_index.write() {
            if dirty {
                index.insert(key.clone(), true);
            } else {
                index.remove(&key);
            }
        }
        self.document_drafts.insert(
            key,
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

    pub(crate) fn dirty_draft_count(&self) -> usize {
        self.document_drafts.values().filter(|d| d.dirty).count()
    }

    pub(crate) fn has_dirty_draft(&self, host_id: Option<&str>, path: &str) -> bool {
        self.dirty_index
            .read()
            .ok()
            .and_then(|guard| {
                guard
                    .get(&(host_id.map(str::to_owned), path.to_owned()))
                    .copied()
            })
            .unwrap_or(false)
    }

    /// Returns a thread-safe `DraftConflictChecker` backed by this window's
    /// live unsaved `(HostId, DocumentKey)` Document Drafts (ADR-0012 §2).
    pub(crate) fn draft_conflict_checker(&self) -> DraftConflictChecker {
        let index = self.dirty_index.clone();
        Arc::new(move |host_id, path| {
            let Ok(guard) = index.read() else {
                return false;
            };
            let key = (host_id.map(str::to_owned), path.to_owned());
            guard.get(&key).copied().unwrap_or(false)
                || (host_id.is_some()
                    && guard
                        .get(&(None, path.to_owned()))
                        .copied()
                        .unwrap_or(false))
        })
    }
}

/// Embedded `lyrel-workbench-editor` (`EditorPanelState`) host view for rich
/// multimodal document formats (PDF, EPUB, SQLite, CSV, Draw.io, SVG, Image,
/// structured JSON/TOML/YAML/XML, Markdown).
pub(crate) struct WorkbenchDocumentView {
    panel: Entity<EditorPanelState>,
    code: TabCode,
    tab: TabId,
    buffer: BufferId,
}

impl WorkbenchDocumentView {
    fn try_open(
        host: SharedHost,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<Self>> {
        // `EditorPanelState` reads desktop `Config` / `Presets` globals; in
        // minimal headless unit tests without full desktop bootstrap, fall back
        // cleanly to the lightweight viewer.
        if !cx.has_global::<lyrel_ui_base::config::Config>()
            || !cx.has_global::<lyrel_ui_base::presets::Surfaces>()
        {
            return None;
        }
        let tab = TabId::new();
        let workspace = SessionWorkspaceId::new();
        let code = TabCode::new();
        let window_host = host.id();
        let panel = cx.new(|cx| EditorPanelState::new(window, cx));
        let buffer = panel.update(cx, |panel, cx| {
            panel.open_on_host_at(
                host,
                path,
                None,
                None,
                workspace,
                tab,
                Some(code.group),
                window_host,
                window,
                cx,
            )
        })?;
        Some(cx.new(|_| Self {
            panel,
            code,
            tab,
            buffer,
        }))
    }
}

impl Render for WorkbenchDocumentView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let buffer = self.buffer;
        let tab = self.tab;
        let code = &self.code;
        self.panel.update(cx, |panel, cx| {
            panel.render_body(buffer, 0, tab, code, window, cx)
        })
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
        structural_summary: Vec<String>,
        preview_lines: Vec<(char, String)>,
        side_by_side: bool,
    },
    Code {
        block: CodeBlock,
        editor: Entity<EditorState>,
        remote_save_target: (Option<HostId>, String),
        baseline: WriteBaseline,
        save_conflict: bool,
        save_status: Option<String>,
        _subscription: Option<Subscription>,
    },
    Markdown {
        block: MarkdownBlock,
        readonly_view: Option<Entity<MarkdownEditorState>>,
    },
    Document {
        block: DocumentBlock,
        workbench: Option<Entity<WorkbenchDocumentView>>,
        preview: Option<Entity<EditorState>>,
    },
    Webview {
        block: WebviewBlock,
        browser: Entity<BrowserView>,
    },
    Plugin {
        block: PluginBlock,
    },
    Unknown {
        block: UnknownBlock,
    },
}

fn is_local_host(host_id: Option<&str>) -> bool {
    host_id.is_none_or(|h| h.is_empty() || h == "local" || h == "local-host")
}

fn resolve_block_host(
    host_id: Option<&str>,
    state_dir: Option<&std::path::Path>,
) -> Option<SharedHost> {
    if is_local_host(host_id) {
        return Some(lyrel_host::local::shared());
    }
    let dir = state_dir?;
    let client = PushClient::connect(dir).ok()?;
    let remote = lyrel_host::next_remote::NextRemoteHost::from_push_client(
        FoundationHostId::from_connection_key(host_id.unwrap_or("remote")),
        client,
    )
    .ok()?;
    Some(Arc::new(remote))
}

fn load_text_and_baseline(
    host_id: Option<&str>,
    path: &str,
    state_dir: Option<&std::path::Path>,
) -> (Option<String>, WriteBaseline) {
    let Some(host) = resolve_block_host(host_id, state_dir) else {
        return (None, WriteBaseline::Missing);
    };
    match crate::ui::off_ui_thread(|| host.read_file(std::path::Path::new(path), 2 * 1024 * 1024)) {
        Ok(bytes) => {
            let version = DocumentVersion::of_bytes(&bytes);
            (
                String::from_utf8(bytes).ok(),
                WriteBaseline::Version(version),
            )
        }
        Err(_) => (None, WriteBaseline::Missing),
    }
}

fn load_text_for_block(
    host_id: Option<&str>,
    path: &str,
    state_dir: Option<&std::path::Path>,
) -> Option<String> {
    load_text_and_baseline(host_id, path, state_dir).0
}

fn build_code_editor_state(
    code: &CodeBlock,
    state_dir: Option<&std::path::Path>,
    window: &mut Window,
    cx: &mut App,
) -> (Entity<EditorState>, WriteBaseline) {
    let lang = code
        .language
        .clone()
        .or_else(|| lyrel_content_diff::language_for_path(&code.path).map(str::to_owned))
        .unwrap_or_else(|| "text".into());
    let (initial_opt, baseline) =
        load_text_and_baseline(code.host_id.as_deref(), &code.path, state_dir);
    let initial = initial_opt.unwrap_or_default();
    let editor = cx.new(|cx| {
        let mut state = EditorState::new(window, cx)
            .language(lang)
            .line_number(true);
        if !initial.is_empty() {
            state.set_value(initial, window, cx);
        }
        state
    });
    (editor, baseline)
}

fn compute_diff_preview_lines(diff: &DiffBlock) -> Vec<(char, String)> {
    let (Some(orig), Some(modif)) = (diff.original_text.as_deref(), diff.modified_text.as_deref())
    else {
        return Vec::new();
    };
    let old_lines: Vec<&str> = orig.lines().collect();
    let new_lines: Vec<&str> = modif.lines().collect();
    let equal_ranges = lyrel_content_diff::aligned_lines(&old_lines, &new_lines);
    let mut out = Vec::new();
    let mut old_pos = 0usize;
    let mut new_pos = 0usize;
    const MAX_RENDER_LINES: usize = 200;

    for (eq_old, eq_new) in equal_ranges {
        for line in &old_lines[old_pos..eq_old.start] {
            out.push(('-', (*line).to_owned()));
            if out.len() >= MAX_RENDER_LINES {
                return out;
            }
        }
        for line in &new_lines[new_pos..eq_new.start] {
            out.push(('+', (*line).to_owned()));
            if out.len() >= MAX_RENDER_LINES {
                return out;
            }
        }
        // Keep up to 2 context lines around each changed hunk.
        let eq_len = eq_old.end.saturating_sub(eq_old.start);
        if eq_len <= 4 {
            for line in &old_lines[eq_old.clone()] {
                out.push((' ', (*line).to_owned()));
                if out.len() >= MAX_RENDER_LINES {
                    return out;
                }
            }
        } else {
            for line in &old_lines[eq_old.start..eq_old.start + 2] {
                out.push((' ', (*line).to_owned()));
            }
            out.push((' ', format!("... ({} unchanged lines) ...", eq_len - 4)));
            for line in &old_lines[eq_old.end - 2..eq_old.end] {
                out.push((' ', (*line).to_owned()));
            }
        }
        old_pos = eq_old.end;
        new_pos = eq_new.end;
    }
    for line in &old_lines[old_pos..] {
        out.push(('-', (*line).to_owned()));
        if out.len() >= MAX_RENDER_LINES {
            return out;
        }
    }
    for line in &new_lines[new_pos..] {
        out.push(('+', (*line).to_owned()));
        if out.len() >= MAX_RENDER_LINES {
            return out;
        }
    }
    out
}

impl BlockView {
    pub(crate) fn from_wire(
        block: &Block,
        route: &Route,
        state_dir: Option<&std::path::Path>,
        font_size: f32,
        draft_checker: DraftConflictChecker,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        match block {
            Block::Terminal { terminal } => {
                let view = cx.new(|cx| {
                    let mut term = NextTerminal::new(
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
                    );
                    term.set_draft_conflict_checker(draft_checker);
                    term
                });
                Self::Terminal { view }
            }
            Block::Diff(diff) => {
                let (structural_hunks, structural_summary) = compute_structural_diff_summary(diff);
                let preview_lines = compute_diff_preview_lines(diff);
                Self::Diff {
                    block: diff.clone(),
                    structural_hunks,
                    structural_summary,
                    preview_lines,
                    side_by_side: false,
                }
            }
            Block::Code(code) => {
                let (editor, baseline) = build_code_editor_state(code, state_dir, window, cx);
                Self::Code {
                    remote_save_target: (code.host_id.clone(), code.path.clone()),
                    editor,
                    baseline,
                    save_conflict: false,
                    block: code.clone(),
                    save_status: None,
                    _subscription: None,
                }
            }
            Block::Markdown(md) => {
                let content = md.content.clone().or_else(|| {
                    md.path
                        .as_deref()
                        .and_then(|p| load_text_for_block(md.host_id.as_deref(), p, state_dir))
                });
                let readonly_view = content
                    .as_deref()
                    .map(|text| new_readonly_markdown_view(text, cx));
                Self::Markdown {
                    block: md.clone(),
                    readonly_view,
                }
            }
            Block::Document(doc) => {
                let workbench =
                    resolve_block_host(doc.host_id.as_deref(), state_dir).and_then(|host| {
                        WorkbenchDocumentView::try_open(
                            host,
                            std::path::Path::new(&doc.path),
                            window,
                            cx,
                        )
                    });
                let preview = if workbench.is_none() {
                    load_text_for_block(doc.host_id.as_deref(), &doc.path, state_dir).map(|text| {
                        cx.new(|cx| {
                            let mut state = EditorState::new(window, cx).line_number(true);
                            state.set_value(text, window, cx);
                            state
                        })
                    })
                } else {
                    None
                };
                Self::Document {
                    block: doc.clone(),
                    workbench,
                    preview,
                }
            }
            Block::Webview(web) => {
                let host_id = FoundationHostId::LOCAL;
                let url = web.url.clone();
                let title = web.title.clone();
                let browser = cx
                    .new(|cx| BrowserView::new(host_id, url, title, RouteGuard::Open, window, cx));
                Self::Webview {
                    block: web.clone(),
                    browser,
                }
            }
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
                    structural_summary,
                    preview_lines,
                    ..
                },
                Block::Diff(updated),
            ) => {
                *existing = updated.clone();
                let (count, summary) = compute_structural_diff_summary(updated);
                *structural_hunks = count;
                *structural_summary = summary;
                *preview_lines = compute_diff_preview_lines(updated);
            }
            (
                Self::Code {
                    block: existing,
                    remote_save_target,
                    ..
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
            (
                Self::Document {
                    block: existing, ..
                },
                Block::Document(updated),
            ) => {
                *existing = updated.clone();
            }
            (
                Self::Webview {
                    block: existing, ..
                },
                Block::Webview(updated),
            ) => {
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

fn compute_structural_diff_summary(diff: &DiffBlock) -> (usize, Vec<String>) {
    let (Some(orig), Some(modif)) = (diff.original_text.as_deref(), diff.modified_text.as_deref())
    else {
        return (0, Vec::new());
    };
    let Some(lang) = lyrel_content_diff::language_for_path(&diff.path) else {
        return (0, Vec::new());
    };
    let Ok(doc) = lyrel_content_diff::structured_diff(
        lang,
        orig,
        modif,
        lyrel_content_diff::PaintingPreset::Minimal,
    ) else {
        return (0, Vec::new());
    };
    let count = doc.operations.len();
    let summary = doc
        .operations
        .iter()
        .take(12)
        .map(|op| format!("{op:?}"))
        .collect();
    (count, summary)
}

/// Callback invoked when a `Plugin` Block TSP button emits an interaction event.
pub(crate) type PluginBlockEventHandler =
    Arc<dyn Fn(BlockId, String, Value, &mut App) + Send + Sync>;

/// Callback invoked when the user parks a terminal pane into the Parked Deck.
pub(crate) type ParkTerminalHandler = Arc<dyn Fn(Entity<NextTerminal>, &mut Window, &mut App)>;

/// Desktop workspace canvas backed by `lyrel-runtime` `Workspaces` authority
/// and live v4 `WORKSPACE_EVENTS` streaming.
pub(crate) struct RoamingWorkspace {
    state_dir: Option<PathBuf>,
    route: Route,
    font_size: f32,
    layout: WorkspaceLayout,
    views: BTreeMap<BlockId, BlockView>,
    local: ClientLocalViewState,
    zoomed_block: Option<BlockId>,
    pip_block: Option<BlockId>,
    revealed_header_block: Option<BlockId>,
    focus_history: Vec<BlockId>,
    focus_history_cursor: usize,
    active_split_drag: Option<(Vec<bool>, WireAxis, f32, f32, u16)>,
    canvas_size: gpui_kit::Size<gpui_kit::Pixels>,
    on_park_terminal: Option<ParkTerminalHandler>,
    on_plugin_event: Option<PluginBlockEventHandler>,
    plugin_events_tx: smol::channel::Sender<(BlockId, String, Value)>,
    plugin_events_rx: Option<smol::channel::Receiver<(BlockId, String, Value)>>,
}

impl RoamingWorkspace {
    pub(crate) fn new(
        workspace_id: WorkspaceId,
        owner_host: HostId,
        state_dir: Option<PathBuf>,
        route: Route,
        font_size: f32,
    ) -> Self {
        let (plugin_events_tx, plugin_events_rx) = smol::channel::unbounded();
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
            zoomed_block: None,
            pip_block: None,
            revealed_header_block: None,
            focus_history: Vec::new(),
            focus_history_cursor: 0,
            active_split_drag: None,
            canvas_size: gpui_kit::size(gpui_kit::px(1200.), gpui_kit::px(800.)),
            on_park_terminal: None,
            on_plugin_event: None,
            plugin_events_tx,
            plugin_events_rx: Some(plugin_events_rx),
        }
    }

    pub(crate) fn set_park_handler(&mut self, handler: ParkTerminalHandler) {
        self.on_park_terminal = Some(handler);
    }

    pub(crate) fn toggle_zoom(&mut self, cx: &mut Context<Self>) -> bool {
        if self.zoomed_block.is_some() {
            self.zoomed_block = None;
            cx.notify();
            return false;
        }
        if self.views.len() <= 1 {
            return false;
        }
        let target = self
            .local
            .focused_block
            .filter(|id| self.views.contains_key(id))
            .or_else(|| self.views.keys().next().copied());
        self.zoomed_block = target;
        cx.notify();
        self.zoomed_block.is_some()
    }

    pub(crate) fn is_zoomed(&self) -> bool {
        self.zoomed_block
            .is_some_and(|id| self.views.contains_key(&id))
    }

    pub(crate) fn park_block(
        &mut self,
        block_id: BlockId,
        cx: &mut Context<Self>,
    ) -> Option<Entity<NextTerminal>> {
        let terminal = match self.views.get(&block_id) {
            Some(BlockView::Terminal { view }) => view.clone(),
            _ => return None,
        };
        if self.zoomed_block == Some(block_id) {
            self.zoomed_block = None;
        }
        self.close_block(block_id, cx);
        Some(terminal)
    }

    pub(crate) fn restore_parked_terminal(
        &mut self,
        terminal: Entity<NextTerminal>,
        axis: WireAxis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> BlockId {
        let block_id = Uuid::new_v4();
        let term_id = terminal
            .read(cx)
            .identity_live()
            .unwrap_or(lyrel_wire::terminal::Terminal {
                id: block_id,
                generation: Uuid::new_v4(),
            });
        let block = Block::Terminal { terminal: term_id };
        self.views.insert(
            block_id,
            BlockView::Terminal {
                view: terminal.clone(),
            },
        );
        self.layout.blocks.insert(block_id, block);
        self.layout.root = Some(match self.layout.root.take() {
            None => LayoutNode::Leaf { block_id },
            Some(existing) => LayoutNode::Split {
                axis,
                ratio_bps: 5000,
                first: Box::new(existing),
                second: Box::new(LayoutNode::Leaf { block_id }),
            },
        });
        self.layout.layout_rev += 1;
        self.zoomed_block = None;
        self.local.focused_block = Some(block_id);
        let focus = terminal.read(cx).terminal_focus_handle();
        window.focus(&focus, cx);
        cx.notify();
        block_id
    }

    pub(crate) fn mount_initial_terminal(
        &mut self,
        block_id: BlockId,
        terminal: Entity<NextTerminal>,
        cx: &mut Context<Self>,
    ) {
        let checker = self.local.draft_conflict_checker();
        terminal.update(cx, |term, _| term.set_draft_conflict_checker(checker));
        self.views
            .insert(block_id, BlockView::Terminal { view: terminal });
        if self.layout.root.is_none() {
            self.layout.root = Some(LayoutNode::Leaf { block_id });
        }
        self.local.focused_block = Some(block_id);
        cx.notify();
    }

    pub(crate) fn set_font_size(&mut self, font_size: f32, cx: &mut Context<Self>) {
        self.font_size = font_size;
        for view in self.views.values() {
            if let BlockView::Terminal { view } = view {
                view.update(cx, |term, cx| term.set_font_size(font_size, cx));
            }
        }
        cx.notify();
    }

    pub(crate) fn open_local_path(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_path_on_host(Some("local".into()), path, window, cx);
    }

    pub(crate) fn open_path_on_host(
        &mut self,
        host_id: Option<HostId>,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path_str = path.to_string_lossy().into_owned();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        if matches!(ext.as_deref(), Some("html" | "htm" | "xhtml"))
            && cx.has_global::<crate::ui::browser::HtmlPreviewService>()
            && let Some(host) = resolve_block_host(host_id.as_deref(), self.state_dir.as_deref())
        {
            let svc = cx
                .global::<crate::ui::browser::HtmlPreviewService>()
                .clone();
            if let Ok(mount) = svc.mount_in_app(host, &path) {
                let url = mount.url().to_owned();
                let title = path.file_name().map(|n| n.to_string_lossy().into_owned());
                let block_id = self.open_webview_url(url, title, window, cx);
                if let Some(BlockView::Webview { browser, .. }) = self.views.get(&block_id) {
                    browser.update(cx, |b, _| b.set_html_mount(mount));
                }
                return;
            }
        }
        let block = match ext.as_deref() {
            Some("md" | "markdown") => {
                let mut md = MarkdownBlock::new(Some(path_str.clone()));
                md.host_id = host_id;
                md.title = path.file_name().map(|n| n.to_string_lossy().into_owned());
                Block::Markdown(md)
            }
            Some(
                "pdf" | "epub" | "csv" | "tsv" | "drawio" | "sqlite" | "sqlite3" | "db" | "svg"
                | "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "json" | "toml"
                | "yaml" | "yml" | "xml",
            ) => {
                let mut doc = DocumentBlock::new(path_str.clone());
                doc.host_id = host_id;
                doc.mime = ext.clone();
                Block::Document(doc)
            }
            _ => {
                let mut code = CodeBlock::new(path_str.clone());
                code.host_id = host_id;
                code.language = lyrel_content_diff::language_for_path(&path_str).map(str::to_owned);
                Block::Code(code)
            }
        };
        self.insert_block(block, WireAxis::Horizontal, 5000, window, cx);
    }

    pub(crate) fn open_diff_block(
        &mut self,
        path: impl Into<String>,
        staged: bool,
        original_text: Option<String>,
        modified_text: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> BlockId {
        let mut diff = DiffBlock::new(path);
        diff.staged = staged;
        diff.original_text = original_text;
        diff.modified_text = modified_text;
        self.insert_block(Block::Diff(diff), WireAxis::Horizontal, 5000, window, cx)
    }

    pub(crate) fn open_new_terminal(
        &mut self,
        axis: WireAxis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> BlockId {
        let block_id = Uuid::new_v4();
        let checker = self.local.draft_conflict_checker();
        let term = cx.new(|cx| {
            let mut t = NextTerminal::new(
                self.route.clone(),
                Ok(lyrel_wire::terminal::Launch {
                    argv: Vec::new(),
                    cwd: None,
                    size: next_terminal::INITIAL_SIZE,
                }),
                None,
                self.font_size,
                window,
                cx,
            );
            t.set_draft_conflict_checker(checker);
            t
        });
        let terminal_id = lyrel_wire::terminal::Terminal {
            id: Uuid::new_v4(),
            generation: Uuid::new_v4(),
        };
        self.layout.blocks.insert(
            block_id,
            Block::Terminal {
                terminal: terminal_id,
            },
        );
        self.views
            .insert(block_id, BlockView::Terminal { view: term });
        let anchor = self.local.focused_block;
        self.layout.root = Some(match self.layout.root.take() {
            Some(existing) => split_leaf_in_node(existing, anchor, axis, 5000, block_id),
            None => LayoutNode::Leaf { block_id },
        });
        self.zoomed_block = None;
        self.local.focused_block = Some(block_id);
        cx.notify();
        block_id
    }

    pub(crate) fn close_block(&mut self, block_id: BlockId, cx: &mut Context<Self>) -> bool {
        if self.views.remove(&block_id).is_none() {
            return false;
        }
        self.layout.blocks.remove(&block_id);
        if self.pip_block == Some(block_id) {
            self.pip_block = None;
        }
        if self.revealed_header_block == Some(block_id) {
            self.revealed_header_block = None;
        }
        self.focus_history.retain(|id| *id != block_id);
        self.focus_history_cursor = self
            .focus_history_cursor
            .min(self.focus_history.len().saturating_sub(1));
        self.layout.root = self
            .layout
            .root
            .take()
            .and_then(|root| remove_block_from_node(root, block_id));
        if self.local.focused_block == Some(block_id) {
            self.local.focused_block = self.views.keys().next().copied();
        }
        cx.notify();
        true
    }

    pub(crate) fn focused_terminal(&self) -> Option<Entity<NextTerminal>> {
        if let Some(focused) = self.local.focused_block
            && let Some(BlockView::Terminal { view }) = self.views.get(&focused)
        {
            return Some(view.clone());
        }
        self.views.values().find_map(|view| match view {
            BlockView::Terminal { view } => Some(view.clone()),
            _ => None,
        })
    }

    pub(crate) fn block_summaries(&self) -> Vec<(BlockId, String, bool)> {
        self.views
            .iter()
            .map(|(id, view)| {
                let label = match view {
                    BlockView::Terminal { .. } => "Terminal".to_string(),
                    BlockView::Diff { block, .. } => format!("Diff · {}", block.path),
                    BlockView::Code { block, .. } => {
                        let dirty = self
                            .local
                            .has_dirty_draft(block.host_id.as_deref(), &block.path);
                        let name = std::path::Path::new(&block.path)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| block.path.clone());
                        if dirty { format!("{name} *") } else { name }
                    }
                    BlockView::Markdown { block, .. } => block
                        .title
                        .clone()
                        .or_else(|| block.path.clone())
                        .unwrap_or_else(|| "Markdown".into()),
                    BlockView::Document { block, .. } => std::path::Path::new(&block.path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| block.path.clone()),
                    BlockView::Webview { block, .. } => block
                        .title
                        .clone()
                        .unwrap_or_else(|| format!("Web · {}", block.url)),
                    BlockView::Plugin { block } => block.title.clone(),
                    BlockView::Unknown { block } => block.kind.clone(),
                };
                (*id, label, self.local.focused_block == Some(*id))
            })
            .collect()
    }

    pub(crate) fn focus_block(&mut self, block_id: BlockId, cx: &mut Context<Self>) {
        if self.views.contains_key(&block_id) {
            self.record_focus_visit(block_id);
            self.local.focused_block = Some(block_id);
            cx.notify();
        }
    }

    pub(crate) fn focus_block_in_window(
        &mut self,
        block_id: BlockId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus_target = self.views.get(&block_id).map(|view| match view {
            BlockView::Terminal { view } => Some(view.read(cx).terminal_focus_handle()),
            _ => None,
        });
        if let Some(maybe_fh) = focus_target {
            self.record_focus_visit(block_id);
            self.local.focused_block = Some(block_id);
            if let Some(fh) = maybe_fh {
                window.focus(&fh, cx);
            }
            cx.notify();
        }
    }

    fn record_focus_visit(&mut self, block_id: BlockId) {
        if self.focus_history.get(self.focus_history_cursor) == Some(&block_id) {
            return;
        }
        if self.focus_history_cursor + 1 < self.focus_history.len() {
            self.focus_history.truncate(self.focus_history_cursor + 1);
        }
        if self.focus_history.last() != Some(&block_id) {
            self.focus_history.push(block_id);
        }
        self.focus_history_cursor = self.focus_history.len().saturating_sub(1);
    }

    pub(crate) fn navigate_focus_back(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        while self.focus_history_cursor > 0 {
            self.focus_history_cursor -= 1;
            let target = self.focus_history[self.focus_history_cursor];
            if self.views.contains_key(&target) {
                self.local.focused_block = Some(target);
                if let Some(BlockView::Terminal { view }) = self.views.get(&target) {
                    let fh = view.read(cx).terminal_focus_handle();
                    window.focus(&fh, cx);
                }
                cx.notify();
                return true;
            }
        }
        false
    }

    pub(crate) fn navigate_focus_forward(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        while self.focus_history_cursor + 1 < self.focus_history.len() {
            self.focus_history_cursor += 1;
            let target = self.focus_history[self.focus_history_cursor];
            if self.views.contains_key(&target) {
                self.local.focused_block = Some(target);
                if let Some(BlockView::Terminal { view }) = self.views.get(&target) {
                    let fh = view.read(cx).terminal_focus_handle();
                    window.focus(&fh, cx);
                }
                cx.notify();
                return true;
            }
        }
        false
    }

    pub(crate) fn reveal_focused_pane_header(&mut self, cx: &mut Context<Self>) {
        let target = self
            .local
            .focused_block
            .or_else(|| self.views.keys().next().copied());
        self.revealed_header_block = if self.revealed_header_block == target {
            None
        } else {
            target
        };
        cx.notify();
    }

    pub(crate) fn all_terminals(&self) -> Vec<Entity<NextTerminal>> {
        self.views
            .values()
            .filter_map(|v| match v {
                BlockView::Terminal { view } => Some(view.clone()),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn restart_focused_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = self
            .local
            .focused_block
            .or_else(|| self.views.keys().next().copied())
        else {
            return false;
        };
        let (cwd, shell) = match self.views.get(&target) {
            Some(BlockView::Terminal { view }) => {
                let term = view.read(cx);
                let cwd = term.cwd().cloned();
                let shell = term
                    .shell_name()
                    .map(|s| (s.to_owned(), Vec::new()))
                    .or_else(|| {
                        cx.try_global::<lyrel_ui_base::config::Config>()
                            .and_then(|c| {
                                c.shell
                                    .as_ref()
                                    .map(|s| (s.program.clone(), s.args.clone()))
                            })
                    });
                (cwd, shell)
            }
            _ => return false,
        };
        let launch = next_terminal::launch(cwd, shell);
        let checker = self.local.draft_conflict_checker();
        let fresh = cx.new(|cx| {
            let mut t =
                NextTerminal::new(self.route.clone(), launch, None, self.font_size, window, cx);
            t.set_draft_conflict_checker(checker);
            t
        });
        let fh = fresh.read(cx).terminal_focus_handle();
        self.views
            .insert(target, BlockView::Terminal { view: fresh });
        window.focus(&fh, cx);
        cx.notify();
        true
    }

    pub(crate) fn extract_focused_terminal_for_tab(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<Entity<NextTerminal>> {
        if self.views.len() <= 1 {
            return None;
        }
        let target = self
            .local
            .focused_block
            .or_else(|| self.views.keys().next().copied())?;
        self.park_block(target, cx)
    }

    pub(crate) fn toggle_pip_focused(&mut self, cx: &mut Context<Self>) -> bool {
        if self.pip_block.is_some() {
            return self.restore_pip(cx);
        }
        if self.views.len() <= 1 {
            return false;
        }
        let Some(target) = self
            .local
            .focused_block
            .filter(|id| self.views.contains_key(id))
        else {
            return false;
        };
        self.layout.root = self
            .layout
            .root
            .take()
            .and_then(|root| remove_block_from_node(root, target));
        self.pip_block = Some(target);
        if self.zoomed_block == Some(target) {
            self.zoomed_block = None;
        }
        cx.notify();
        true
    }

    pub(crate) fn restore_pip(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(pip_id) = self.pip_block.take() else {
            return false;
        };
        if !self.views.contains_key(&pip_id) {
            return false;
        }
        self.layout.root = Some(match self.layout.root.take() {
            Some(existing) => LayoutNode::Split {
                axis: WireAxis::Horizontal,
                ratio_bps: 5500,
                first: Box::new(existing),
                second: Box::new(LayoutNode::Leaf { block_id: pip_id }),
            },
            None => LayoutNode::Leaf { block_id: pip_id },
        });
        self.local.focused_block = Some(pip_id);
        cx.notify();
        true
    }

    pub(crate) fn open_new_pip_terminal(
        &mut self,
        cwd: Option<PathBuf>,
        shell: Option<(String, Vec<String>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> BlockId {
        if self.pip_block.is_some() {
            let _ = self.restore_pip(cx);
        }
        let block_id = Uuid::new_v4();
        let launch = next_terminal::launch(cwd, shell);
        let checker = self.local.draft_conflict_checker();
        let terminal = cx.new(|cx| {
            let mut view =
                NextTerminal::new(self.route.clone(), launch, None, self.font_size, window, cx);
            view.set_draft_conflict_checker(checker);
            view
        });
        let fh = terminal.read(cx).terminal_focus_handle();
        window.focus(&fh, cx);
        self.layout.blocks.insert(
            block_id,
            Block::Terminal {
                terminal: lyrel_wire::terminal::Terminal {
                    id: Uuid::new_v4(),
                    generation: Uuid::new_v4(),
                },
            },
        );
        self.views
            .insert(block_id, BlockView::Terminal { view: terminal });
        self.pip_block = Some(block_id);
        self.record_focus_visit(block_id);
        self.local.focused_block = Some(block_id);
        cx.notify();
        block_id
    }

    pub(crate) fn focus_cycle_block(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self.leaf_order();
        if ids.len() <= 1 {
            return;
        }
        let current = self
            .local
            .focused_block
            .and_then(|id| ids.iter().position(|k| *k == id))
            .unwrap_or(0);
        let next = if forward {
            (current + 1) % ids.len()
        } else {
            (current + ids.len() - 1) % ids.len()
        };
        self.focus_block_in_window(ids[next], window, cx);
    }

    pub(crate) fn leaf_order(&self) -> Vec<BlockId> {
        let mut out = Vec::new();
        if let Some(root) = &self.layout.root {
            collect_leaf_order(root, &mut out);
        }
        if out.is_empty() {
            out.extend(self.views.keys().copied());
        }
        out
    }

    pub(crate) fn focus_direction(
        &mut self,
        dx: i32,
        dy: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(root) = &self.layout.root else {
            return false;
        };
        let mut rects = Vec::new();
        collect_leaf_rects(root, 0.0, 0.0, 1.0, 1.0, &mut rects);
        if rects.len() <= 1 {
            return false;
        }
        let current_id = self
            .local
            .focused_block
            .or_else(|| rects.first().map(|r| r.0))
            .unwrap();
        let Some(&(_, cx0, cy0, cx1, cy1)) = rects.iter().find(|r| r.0 == current_id) else {
            return false;
        };
        let cmx = (cx0 + cx1) * 0.5;
        let cmy = (cy0 + cy1) * 0.5;
        let mut best: Option<(BlockId, f32)> = None;
        for &(id, x0, y0, x1, y1) in &rects {
            if id == current_id {
                continue;
            }
            let mx = (x0 + x1) * 0.5;
            let my = (y0 + y1) * 0.5;
            let valid = if dx < 0 {
                x1 <= cx0 + 0.01 && (y0 < cy1 && y1 > cy0)
            } else if dx > 0 {
                x0 >= cx1 - 0.01 && (y0 < cy1 && y1 > cy0)
            } else if dy < 0 {
                y1 <= cy0 + 0.01 && (x0 < cx1 && x1 > cx0)
            } else {
                y0 >= cy1 - 0.01 && (x0 < cx1 && x1 > cx0)
            };
            if !valid {
                continue;
            }
            let dist = (mx - cmx).hypot(my - cmy);
            if best.is_none_or(|(_, d)| dist < d) {
                best = Some((id, dist));
            }
        }
        if let Some((target, _)) = best {
            self.zoomed_block = None;
            self.focus_block_in_window(target, window, cx);
            true
        } else {
            false
        }
    }

    pub(crate) fn best_fit_axis(&self) -> WireAxis {
        let Some(root) = &self.layout.root else {
            return WireAxis::Horizontal;
        };
        let mut rects = Vec::new();
        collect_leaf_rects(root, 0.0, 0.0, 1.0, 1.0, &mut rects);
        let target = self
            .local
            .focused_block
            .or_else(|| rects.first().map(|r| r.0));
        if let Some(id) = target
            && let Some(&(_, x0, y0, x1, y1)) = rects.iter().find(|r| r.0 == id)
        {
            let w = (x1 - x0) * self.canvas_size.width.as_f32().max(1.0);
            let h = (y1 - y0) * self.canvas_size.height.as_f32().max(1.0);
            return if w >= h {
                WireAxis::Horizontal
            } else {
                WireAxis::Vertical
            };
        }
        WireAxis::Horizontal
    }

    pub(crate) fn resize_focused_pane(
        &mut self,
        axis: WireAxis,
        delta_bps: i32,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = self.local.focused_block else {
            return false;
        };
        let Some(root) = self.layout.root.as_mut() else {
            return false;
        };
        if resize_ancestor_split(root, target, axis, delta_bps) {
            cx.notify();
            true
        } else {
            false
        }
    }

    pub(crate) fn swap_focused_pane(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        let ids = self.leaf_order();
        if ids.len() <= 1 {
            return false;
        }
        let Some(cur_id) = self.local.focused_block else {
            return false;
        };
        let Some(idx) = ids.iter().position(|id| *id == cur_id) else {
            return false;
        };
        let other_idx = if forward {
            (idx + 1) % ids.len()
        } else {
            (idx + ids.len() - 1) % ids.len()
        };
        let other_id = ids[other_idx];
        if let Some(root) = self.layout.root.as_mut() {
            swap_leaf_ids(root, cur_id, other_id);
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn has_running_terminal(&self, cx: &gpui_kit::App) -> bool {
        self.views.values().any(|v| match v {
            BlockView::Terminal { view } => view.read(cx).is_running(),
            _ => false,
        })
    }

    pub(crate) fn park_focused_block(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<Entity<NextTerminal>> {
        let target = self
            .local
            .focused_block
            .or_else(|| self.views.keys().next().copied())?;
        self.park_block(target, cx)
    }

    pub(crate) fn close_focused_block(&mut self, cx: &mut Context<Self>) -> bool {
        let target = self
            .local
            .focused_block
            .or_else(|| self.views.keys().next().copied());
        match target {
            Some(id) => self.close_block(id, cx),
            None => false,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.views.is_empty()
    }

    pub(crate) fn open_new_terminal_with_shell(
        &mut self,
        axis: WireAxis,
        cwd: Option<PathBuf>,
        shell: Option<(String, Vec<String>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> BlockId {
        let block_id = Uuid::new_v4();
        let launch = next_terminal::launch(cwd, shell);
        let terminal = cx.new(|cx| {
            let mut view =
                NextTerminal::new(self.route.clone(), launch, None, self.font_size, window, cx);
            view.set_draft_conflict_checker(self.local.draft_conflict_checker());
            view
        });
        let fh = terminal.read(cx).terminal_focus_handle();
        window.focus(&fh, cx);
        let wire_block = Block::Terminal {
            terminal: lyrel_wire::terminal::Terminal {
                id: Uuid::new_v4(),
                generation: Uuid::new_v4(),
            },
        };
        self.layout.blocks.insert(block_id, wire_block);
        self.views
            .insert(block_id, BlockView::Terminal { view: terminal });
        let anchor = self.local.focused_block;
        self.layout.root = Some(match self.layout.root.take() {
            None => LayoutNode::Leaf { block_id },
            Some(existing) => split_leaf_in_node(existing, anchor, axis, 5000, block_id),
        });
        self.zoomed_block = None;
        self.local.focused_block = Some(block_id);
        cx.notify();
        block_id
    }

    pub(crate) fn route(&self) -> &Route {
        &self.route
    }

    pub(crate) fn state_dir(&self) -> Option<&std::path::Path> {
        self.state_dir.as_deref()
    }

    fn insert_block(
        &mut self,
        block: Block,
        axis: WireAxis,
        ratio_bps: u16,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> BlockId {
        let block_id = Uuid::new_v4();
        let checker = self.local.draft_conflict_checker();
        let mut view = BlockView::from_wire(
            &block,
            &self.route,
            self.state_dir.as_deref(),
            self.font_size,
            checker,
            window,
            cx,
        );
        self.wire_code_draft_subscription(&mut view, cx);
        self.layout.blocks.insert(block_id, block);
        self.views.insert(block_id, view);
        let anchor = self.local.focused_block;
        self.layout.root = Some(match self.layout.root.take() {
            Some(existing) => split_leaf_in_node(existing, anchor, axis, ratio_bps, block_id),
            None => LayoutNode::Leaf { block_id },
        });
        self.zoomed_block = None;
        self.local.focused_block = Some(block_id);
        cx.notify();
        block_id
    }

    pub(crate) fn open_webview_url(
        &mut self,
        url: String,
        title: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> BlockId {
        let mut web = WebviewBlock::new(url);
        web.title = title;
        self.insert_block(Block::Webview(web), WireAxis::Horizontal, 5500, window, cx)
    }

    fn wire_code_draft_subscription(&self, view: &mut BlockView, cx: &mut Context<Self>) {
        match view {
            BlockView::Code {
                block,
                editor,
                _subscription,
                ..
            } if !block.read_only => {
                let host_id = block.host_id.clone();
                let path = block.path.clone();
                *_subscription = Some(cx.subscribe(editor, move |this, editor, event, cx| {
                    if matches!(event, InputEvent::Change) {
                        let content = editor.read(cx).value().to_string();
                        this.local
                            .set_draft(host_id.clone(), path.clone(), content, true);
                        cx.notify();
                    }
                }));
            }
            BlockView::Webview { browser, .. } => {
                let weak_ws = cx.entity().downgrade();
                browser.update(cx, |b, _| {
                    b.set_share_handler(Arc::new(move |payload, cx| {
                        let _ = weak_ws.update(cx, |ws, cx| {
                            if let Some(term) = ws.focused_terminal() {
                                term.update(cx, |t, cx| t.send_text(&payload, cx));
                            }
                        });
                    }));
                });
            }
            _ => {}
        }
    }

    pub(crate) fn save_code_block(
        &mut self,
        block_id: BlockId,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        self.save_code_block_with_policy(block_id, false, cx)
    }

    /// Saves a Code block through `Host::write_document` (which runs conditional
    /// `StartSave` + `BULK` + `FinishSave` on `NextRemoteHost` and SHA-256
    /// baseline verification on `LocalHost`). Pass `force = true` only after
    /// the user explicitly acknowledges an on-disk conflict.
    pub(crate) fn save_code_block_with_policy(
        &mut self,
        block_id: BlockId,
        force: bool,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let (host_id, path, content, baseline) = match self.views.get(&block_id) {
            Some(BlockView::Code {
                block,
                editor,
                remote_save_target,
                baseline,
                ..
            }) => {
                if block.read_only {
                    anyhow::bail!("code block {} is read-only", block.path);
                }
                (
                    remote_save_target.0.clone(),
                    remote_save_target.1.clone(),
                    editor.read(cx).value().to_string(),
                    *baseline,
                )
            }
            _ => anyhow::bail!("block {block_id} is not a code block"),
        };
        let host = resolve_block_host(host_id.as_deref(), self.state_dir.as_deref())
            .ok_or_else(|| anyhow::anyhow!("host {:?} is unavailable for save", host_id))?;
        let effective_baseline = if force {
            WriteBaseline::Overwrite
        } else {
            baseline
        };
        match host
            .write_document(
                std::path::Path::new(&path),
                content.as_bytes(),
                effective_baseline,
            )
            .map_err(|err| anyhow::anyhow!("failed to save {path}: {err}"))?
        {
            DocumentWrite::Saved { version, .. } => {
                self.local.set_draft(host_id, path, content, false);
                if let Some(BlockView::Code {
                    baseline: stored,
                    save_conflict,
                    save_status,
                    ..
                }) = self.views.get_mut(&block_id)
                {
                    *stored = WriteBaseline::Version(version);
                    *save_conflict = false;
                    *save_status = Some("Saved".into());
                }
                cx.notify();
                Ok(())
            }
            DocumentWrite::Conflict { .. } => {
                if let Some(BlockView::Code {
                    save_conflict,
                    save_status,
                    ..
                }) = self.views.get_mut(&block_id)
                {
                    *save_conflict = true;
                    *save_status = Some("Conflict: file changed on disk".into());
                }
                cx.notify();
                anyhow::bail!("save conflict: {path} changed on disk since last load")
            }
        }
    }

    pub(crate) fn reload_code_block(
        &mut self,
        block_id: BlockId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let (host_id, path, editor) = match self.views.get(&block_id) {
            Some(BlockView::Code {
                remote_save_target,
                editor,
                ..
            }) => (
                remote_save_target.0.clone(),
                remote_save_target.1.clone(),
                editor.clone(),
            ),
            _ => anyhow::bail!("block {block_id} is not a code block"),
        };
        let (text, new_baseline) =
            load_text_and_baseline(host_id.as_deref(), &path, self.state_dir.as_deref());
        let text = text.unwrap_or_default();
        editor.update(cx, |ed, cx| {
            ed.set_value(text.clone(), window, cx);
        });
        self.local.set_draft(host_id, path, text, false);
        if let Some(BlockView::Code {
            baseline,
            save_conflict,
            save_status,
            ..
        }) = self.views.get_mut(&block_id)
        {
            *baseline = new_baseline;
            *save_conflict = false;
            *save_status = Some("Reloaded".into());
        }
        cx.notify();
        Ok(())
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

    #[cfg(test)]
    pub(crate) fn set_plugin_event_handler(&mut self, handler: PluginBlockEventHandler) {
        self.on_plugin_event = Some(handler);
    }

    fn ensure_plugin_event_loop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rx) = self.plugin_events_rx.take() else {
            return;
        };
        let weak = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                while let Ok((block_id, plugin_id, event)) = rx.recv().await {
                    if weak
                        .update_in(cx, |this, window, cx| {
                            if let Some(handler) = this.on_plugin_event.clone() {
                                handler(block_id, plugin_id, event.clone(), cx);
                            }
                            let _ = this.handle_plugin_button_event(
                                block_id,
                                event,
                                Uuid::new_v4(),
                                window,
                                cx,
                            );
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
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
                let checker = self.local.draft_conflict_checker();
                let mut view = BlockView::from_wire(
                    block,
                    &self.route,
                    self.state_dir.as_deref(),
                    self.font_size,
                    checker,
                    window,
                    cx,
                );
                self.wire_code_draft_subscription(&mut view, cx);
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
            if let Ok(resp) = cx.global::<WindowPluginRuntime>().handle_block_event(
                &plugin_id,
                event.clone(),
                &mut budget,
            ) {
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
                self.layout
                    .blocks
                    .insert(block_id, Block::Plugin(updated.clone()));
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

    fn render_node(
        &self,
        node: &LayoutNode,
        path: Vec<bool>,
        span_x: f32,
        span_y: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        match node {
            LayoutNode::Leaf { block_id } => self.render_block(*block_id, cx),
            LayoutNode::Split {
                axis,
                ratio_bps,
                first,
                second,
            } => {
                let frac = (f32::from((*ratio_bps).clamp(1500, 8500))) / 10_000.0;
                let rest = (1.0 - frac).max(0.15);
                let drag_path = path.clone();
                let reset_path = path.clone();
                let split_axis = *axis;
                let initial_ratio = *ratio_bps;
                let container_span = match split_axis {
                    WireAxis::Horizontal => self.canvas_size.width.as_f32().max(1.0) * span_x,
                    WireAxis::Vertical => self.canvas_size.height.as_f32().max(1.0) * span_y,
                };
                let sash_id = ElementId::Name(SharedString::from(format!(
                    "split-sash-{}",
                    path.iter()
                        .map(|b| if *b { '1' } else { '0' })
                        .collect::<String>()
                )));
                let divider = match split_axis {
                    WireAxis::Horizontal => div()
                        .id(sash_id)
                        .flex_none()
                        .w(gpui_kit::px(5.0))
                        .h_full()
                        .cursor_col_resize()
                        .flex()
                        .justify_center()
                        .hover(|s| s.bg(theme.primary.opacity(0.18)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &gpui_kit::MouseDownEvent, _, cx| {
                                if ev.click_count >= 2 {
                                    if let Some(root) = this.layout.root.as_mut() {
                                        set_split_ratio_at(root, &reset_path, 5000);
                                        cx.notify();
                                    }
                                    return;
                                }
                                this.active_split_drag = Some((
                                    drag_path.clone(),
                                    split_axis,
                                    ev.position.x.as_f32(),
                                    container_span,
                                    initial_ratio,
                                ));
                                cx.stop_propagation();
                            }),
                        )
                        .child(div().w(gpui_kit::px(1.0)).h_full().bg(theme.border)),
                    WireAxis::Vertical => div()
                        .id(sash_id)
                        .flex_none()
                        .h(gpui_kit::px(5.0))
                        .w_full()
                        .cursor_row_resize()
                        .flex()
                        .items_center()
                        .hover(|s| s.bg(theme.primary.opacity(0.18)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &gpui_kit::MouseDownEvent, _, cx| {
                                if ev.click_count >= 2 {
                                    if let Some(root) = this.layout.root.as_mut() {
                                        set_split_ratio_at(root, &reset_path, 5000);
                                        cx.notify();
                                    }
                                    return;
                                }
                                this.active_split_drag = Some((
                                    drag_path.clone(),
                                    split_axis,
                                    ev.position.y.as_f32(),
                                    container_span,
                                    initial_ratio,
                                ));
                                cx.stop_propagation();
                            }),
                        )
                        .child(div().h(gpui_kit::px(1.0)).w_full().bg(theme.border)),
                };
                let mut left_path = path.clone();
                left_path.push(false);
                let mut right_path = path;
                right_path.push(true);
                match split_axis {
                    WireAxis::Horizontal => div()
                        .size_full()
                        .flex()
                        .flex_row()
                        .child(
                            div()
                                .w(gpui_kit::relative(frac))
                                .h_full()
                                .min_w_0()
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .child(self.render_node(
                                    first,
                                    left_path,
                                    span_x * frac,
                                    span_y,
                                    cx,
                                )),
                        )
                        .child(divider)
                        .child(
                            div()
                                .flex_1()
                                .w(gpui_kit::relative(rest))
                                .h_full()
                                .min_w_0()
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .child(self.render_node(
                                    second,
                                    right_path,
                                    span_x * rest,
                                    span_y,
                                    cx,
                                )),
                        )
                        .into_any_element(),
                    WireAxis::Vertical => div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .h(gpui_kit::relative(frac))
                                .w_full()
                                .min_w_0()
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .child(self.render_node(
                                    first,
                                    left_path,
                                    span_x,
                                    span_y * frac,
                                    cx,
                                )),
                        )
                        .child(divider)
                        .child(
                            div()
                                .flex_1()
                                .h(gpui_kit::relative(rest))
                                .w_full()
                                .min_w_0()
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .child(self.render_node(
                                    second,
                                    right_path,
                                    span_x,
                                    span_y * rest,
                                    cx,
                                )),
                        )
                        .into_any_element(),
                }
            }
        }
    }

    fn render_block(&self, block_id: BlockId, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let focused = self.local.focused_block == Some(block_id);
        let multiple = self.views.len() > 1;
        let dim_inactive = multiple
            && !focused
            && cx
                .try_global::<lyrel_ui_base::config::Config>()
                .is_some_and(|c| c.dim_inactive_panes);
        let Some(view) = self.views.get(&block_id) else {
            return div()
                .id(ElementId::Name(SharedString::from(format!(
                    "block-missing-{block_id}"
                ))))
                .size_full()
                .child("Missing block")
                .into_any_element();
        };

        let body: AnyElement = match view {
            BlockView::Terminal { view } => view.clone().into_any_element(),
            BlockView::Diff {
                block,
                structural_hunks,
                structural_summary,
                preview_lines,
                side_by_side,
            } => {
                let header = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "AST Diff · {} (staged={}, structural changes={})",
                                block.path, block.staged, structural_hunks
                            )),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "diff-mode-{block_id}"
                            ))))
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .bg(theme.secondary)
                            .text_xs()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(BlockView::Diff { side_by_side, .. }) =
                                        this.views.get_mut(&block_id)
                                    {
                                        *side_by_side = !*side_by_side;
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(if *side_by_side { "Unified" } else { "Split" }),
                    );
                let mut container = div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .child(header);
                if !structural_summary.is_empty() {
                    container = container.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{} structural changes", structural_summary.len())),
                    );
                }
                if !preview_lines.is_empty() {
                    if *side_by_side {
                        let mut left = div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .p_1()
                            .bg(theme.secondary)
                            .text_xs();
                        let mut right = div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .p_1()
                            .bg(theme.secondary)
                            .text_xs();
                        for (prefix, line) in preview_lines {
                            match *prefix {
                                '-' => {
                                    left = left.child(
                                        div().text_color(theme.danger).child(format!("-{line}")),
                                    );
                                }
                                '+' => {
                                    right = right.child(
                                        div().text_color(theme.success).child(format!("+{line}")),
                                    );
                                }
                                _ => {
                                    left = left.child(
                                        div()
                                            .text_color(theme.muted_foreground)
                                            .child(format!(" {line}")),
                                    );
                                    right = right.child(
                                        div()
                                            .text_color(theme.muted_foreground)
                                            .child(format!(" {line}")),
                                    );
                                }
                            }
                        }
                        container = container.child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .flex()
                                .flex_row()
                                .gap_1()
                                .child(left)
                                .child(right),
                        );
                    } else {
                        let mut diff_body = div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .p_1()
                            .rounded_sm()
                            .bg(theme.secondary)
                            .text_xs();
                        for (prefix, line) in preview_lines {
                            let color = match *prefix {
                                '+' => theme.success,
                                '-' => theme.danger,
                                _ => theme.muted_foreground,
                            };
                            diff_body = diff_body
                                .child(div().text_color(color).child(format!("{prefix}{line}")));
                        }
                        container = container.child(diff_body);
                    }
                }
                container.into_any_element()
            }
            BlockView::Code {
                block,
                editor,
                save_conflict,
                save_status,
                ..
            } => {
                let dirty = self
                    .local
                    .has_dirty_draft(block.host_id.as_deref(), &block.path);
                let host_tag = block
                    .host_id
                    .as_deref()
                    .filter(|h| !is_local_host(Some(h)))
                    .map(|h| format!(" [{h}]"))
                    .unwrap_or_default();
                let status_suffix = save_status
                    .as_deref()
                    .map(|s| format!(" · {s}"))
                    .unwrap_or_default();
                let mut actions = div().flex().flex_row().items_center().gap_1();
                if *save_conflict {
                    actions = actions
                        .child(
                            div()
                                .id(ElementId::Name(SharedString::from(format!(
                                    "force-save-code-{block_id}"
                                ))))
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme.danger)
                                .text_color(theme.danger_foreground)
                                .text_xs()
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        let _ =
                                            this.save_code_block_with_policy(block_id, true, cx);
                                    }),
                                )
                                .child("Force Save"),
                        )
                        .child(
                            div()
                                .id(ElementId::Name(SharedString::from(format!(
                                    "reload-code-{block_id}"
                                ))))
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme.secondary)
                                .text_xs()
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        let _ = this.reload_code_block(block_id, window, cx);
                                    }),
                                )
                                .child("Reload"),
                        );
                } else if !block.read_only && dirty {
                    actions = actions.child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "save-code-{block_id}"
                            ))))
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .bg(theme.primary)
                            .text_color(theme.primary_foreground)
                            .text_xs()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if let Err(err) = this.save_code_block(block_id, cx)
                                        && let Some(BlockView::Code {
                                            save_conflict,
                                            save_status,
                                            ..
                                        }) = this.views.get_mut(&block_id)
                                        && !*save_conflict
                                    {
                                        *save_status = Some(format!("Save error: {err}"));
                                        cx.notify();
                                    }
                                }),
                            )
                            .child("Save"),
                    );
                }
                let header = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "Code · {}{}{}{}",
                                block.path,
                                host_tag,
                                if dirty { " *" } else { "" },
                                status_suffix
                            )),
                    )
                    .child(actions);
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .child(header)
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(Editor::new(editor).h_full().disabled(block.read_only)),
                    )
                    .into_any_element()
            }
            BlockView::Markdown {
                block,
                readonly_view,
            } => {
                let mut box_el = div().size_full().flex().flex_col().gap_1().p_2();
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
            BlockView::Document {
                block,
                workbench,
                preview,
            } => {
                let mut box_el = div().size_full().flex().flex_col().gap_1().p_2().child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "Document · {}{}",
                            block.path,
                            block
                                .mime
                                .as_deref()
                                .map(|m| format!(" ({m})"))
                                .unwrap_or_default()
                        )),
                );
                if let Some(wb) = workbench {
                    box_el = box_el.child(div().flex_1().min_h_0().child(wb.clone()));
                } else if let Some(state) = preview {
                    box_el = box_el.child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(Editor::new(state).h_full().disabled(true)),
                    );
                }
                box_el.into_any_element()
            }
            BlockView::Webview { browser, .. } => browser.clone().into_any_element(),
            BlockView::Plugin { block } => {
                let surface_id = format!("plugin-{block_id}");
                let tx = self.plugin_events_tx.clone();
                let plugin_id = block.plugin_id.clone();
                let on_event: SurfaceEventSink = Arc::new(move |_sid, ev| {
                    let _ = tx.try_send((block_id, plugin_id.clone(), ev));
                });
                div()
                    .size_full()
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

        let is_terminal = matches!(view, BlockView::Terminal { .. });
        let terminal_entity = match view {
            BlockView::Terminal { view } => Some(view.clone()),
            _ => None,
        };
        let is_zoomed = self.zoomed_block == Some(block_id);
        let can_zoom = self.views.len() > 1 || is_zoomed;
        let is_pip = self.pip_block == Some(block_id);
        let can_pip = self.views.len() > 1 || is_pip;
        let ws_weak = cx.entity().downgrade();
        let park_cb = self.on_park_terminal.clone();
        let pane_group = SharedString::from(format!("pane-group-{block_id}"));
        let cfg_opt = cx.try_global::<lyrel_ui_base::config::Config>();
        let header_vis = cfg_opt
            .map(|c| c.pane_header_visibility)
            .unwrap_or_default();
        let header_revealed = self.revealed_header_block == Some(block_id)
            || matches!(
                header_vis,
                lyrel_foundation::core::config::PaneHeaderVisibility::Always
            );
        let allow_hover_reveal = !matches!(
            header_vis,
            lyrel_foundation::core::config::PaneHeaderVisibility::Hidden
        );
        let edge_highlight =
            multiple && focused && cfg_opt.is_some_and(|c| c.active_pane_edge_highlight);
        let edge_color = cfg_opt
            .and_then(|c| c.active_pane_edge_color.as_deref())
            .and_then(parse_hex_rgb)
            .unwrap_or(theme.ring)
            .opacity(
                cfg_opt
                    .map_or(0.65, |c| c.active_pane_edge_opacity)
                    .clamp(0.1, 1.0),
            );

        let pane_actions_pill: Option<AnyElement> = if is_terminal {
            let ws_for_menu = ws_weak.clone();
            let term_for_menu = terminal_entity.clone();
            let park_for_menu = park_cb.clone();
            let btn = Button::new(ElementId::Name(SharedString::from(format!(
                "pane-actions-{block_id}"
            ))))
            .ghost()
            .xsmall()
            .rounded_lg()
            .bg(theme.popover.opacity(0.92))
            .border_1()
            .border_color(theme.border.opacity(0.55))
            .opacity(if header_revealed { 1.0 } else { 0.0 })
            .when(allow_hover_reveal, |b| {
                b.group_hover(pane_group.clone(), |s| s.opacity(1.0))
            })
            .icon(
                Icon::empty()
                    .path("icons/ellipsis.svg")
                    .size(px(12.))
                    .text_color(theme.muted_foreground),
            )
            .accessibility_label(t(L10nKey::PaneMenuTitle))
            .tooltip(t(L10nKey::PaneMenuTitle))
            .dropdown_menu_with_anchor(
                Anchor::TopRight,
                move |menu, _window, _cx| {
                    build_pane_popup_menu(
                        menu,
                        block_id,
                        ws_for_menu.clone(),
                        term_for_menu.clone(),
                        park_for_menu.clone(),
                        is_zoomed,
                        can_zoom,
                        is_pip,
                        can_pip,
                    )
                },
            );
            Some(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "pane-actions-wrap-{block_id}"
                    ))))
                    .absolute()
                    .top(px(4.))
                    .right(px(6.))
                    .p(px(4.))
                    .child(btn)
                    .into_any_element(),
            )
        } else {
            let ws_close = ws_weak.clone();
            Some(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "block-close-{block_id}"
                    ))))
                    .role(Role::Button)
                    .aria_label(t(L10nKey::AppMenuClosePaneTab))
                    .absolute()
                    .top(px(6.))
                    .right(px(8.))
                    .size(px(20.))
                    .rounded_sm()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.muted))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        let _ = ws_close.update(cx, |this, cx| {
                            this.close_block(block_id, cx);
                        });
                    })
                    .child(
                        Icon::empty()
                            .path("icons/close.svg")
                            .size(px(11.))
                            .text_color(theme.muted_foreground),
                    )
                    .into_any_element(),
            )
        };

        let mut frame = div()
            .id(ElementId::Name(SharedString::from(format!(
                "block-{block_id}"
            ))))
            .group(pane_group)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .when(edge_highlight, |d| d.border_1().border_color(edge_color))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.focus_block_in_window(block_id, window, cx);
                }),
            )
            .child(body)
            .children(pane_actions_pill);
        if dim_inactive {
            frame = frame.opacity(0.76);
        }
        if is_terminal {
            let ws_ctx = ws_weak;
            let term_ctx = terminal_entity;
            let park_ctx = park_cb;
            return frame
                .context_menu(move |menu, _window, _cx| {
                    build_pane_popup_menu(
                        menu,
                        block_id,
                        ws_ctx.clone(),
                        term_ctx.clone(),
                        park_ctx.clone(),
                        is_zoomed,
                        can_zoom,
                        is_pip,
                        can_pip,
                    )
                })
                .into_any_element();
        }
        frame.into_any_element()
    }
}

fn parse_hex_rgb(raw: &str) -> Option<gpui_kit::Hsla> {
    let hex = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    if hex.len() != 6 {
        return None;
    }
    let val = u32::from_str_radix(hex, 16).ok()?;
    Some(gpui_kit::rgb(val).into())
}

fn build_pane_popup_menu(
    menu: gpui_kit::component::menu::PopupMenu,
    block_id: BlockId,
    ws: gpui_kit::WeakEntity<RoamingWorkspace>,
    term: Option<Entity<NextTerminal>>,
    park_cb: Option<ParkTerminalHandler>,
    is_zoomed: bool,
    can_zoom: bool,
    is_pip: bool,
    can_pip: bool,
) -> gpui_kit::component::menu::PopupMenu {
    let term_copy = term.clone();
    let term_paste = term.clone();
    let term_find = term.clone();
    let term_composer = term.clone();
    let term_clear = term.clone();
    let term_copy_cwd = term.clone();
    let term_hib = term.clone();
    let term_split_r = term.clone();
    let term_split_d = term.clone();
    let ws_split_r = ws.clone();
    let ws_split_d = ws.clone();
    let ws_zoom = ws.clone();
    let ws_pip = ws.clone();
    let ws_park = ws.clone();
    let ws_restart = ws.clone();
    let ws_close = ws;
    let is_zh = lyrel_ui_base::i18n::current_language_code() == "zh-CN";

    menu.min_w(px(210.))
        .item(
            PopupMenuItem::new(t(L10nKey::AppMenuCopy)).on_click(move |_, _window, cx| {
                if let Some(term) = term_copy.as_ref()
                    && let Some(text) = term.read(cx).selected_text(cx)
                {
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
                }
            }),
        )
        .item(
            PopupMenuItem::new(t(L10nKey::AppMenuPaste)).on_click(move |_, _window, cx| {
                if let Some(term) = term_paste.as_ref() {
                    term.update(cx, |t, cx| t.paste_from_clipboard(cx));
                }
            }),
        )
        .item(
            PopupMenuItem::new(t(L10nKey::AppMenuFind)).on_click(move |_, _window, cx| {
                if let Some(term) = term_find.as_ref() {
                    term.update(cx, |t, cx| t.toggle_find(cx));
                }
            }),
        )
        .item(
            PopupMenuItem::new(if is_zh {
                "命令编辑器"
            } else {
                "Command Composer"
            })
            .on_click(move |_, _window, cx| {
                if let Some(term) = term_composer.as_ref() {
                    term.update(cx, |t, cx| t.toggle_cmd_editor(cx));
                }
            }),
        )
        .item(
            PopupMenuItem::new(t(L10nKey::AppMenuClearScrollback)).on_click(
                move |_, _window, cx| {
                    if let Some(term) = term_clear.as_ref() {
                        term.update(cx, |t, cx| t.clear_scrollback(cx));
                    }
                },
            ),
        )
        .separator()
        .item(
            PopupMenuItem::new(t(L10nKey::AppMenuSplitRight))
                .action(Box::new(SplitRight))
                .on_click(move |_, window, cx| {
                    let cwd = term_split_r
                        .as_ref()
                        .and_then(|t| t.read(cx).cwd().cloned());
                    let shell = cx
                        .try_global::<lyrel_ui_base::config::Config>()
                        .and_then(|c| {
                            c.shell
                                .as_ref()
                                .map(|s| (s.program.clone(), s.args.clone()))
                        });
                    let _ = ws_split_r.update(cx, |this, cx| {
                        this.focus_block(block_id, cx);
                        this.open_new_terminal_with_shell(
                            WireAxis::Horizontal,
                            cwd,
                            shell,
                            window,
                            cx,
                        );
                    });
                }),
        )
        .item(
            PopupMenuItem::new(t(L10nKey::AppMenuSplitDown))
                .action(Box::new(SplitDown))
                .on_click(move |_, window, cx| {
                    let cwd = term_split_d
                        .as_ref()
                        .and_then(|t| t.read(cx).cwd().cloned());
                    let shell = cx
                        .try_global::<lyrel_ui_base::config::Config>()
                        .and_then(|c| {
                            c.shell
                                .as_ref()
                                .map(|s| (s.program.clone(), s.args.clone()))
                        });
                    let _ = ws_split_d.update(cx, |this, cx| {
                        this.focus_block(block_id, cx);
                        this.open_new_terminal_with_shell(
                            WireAxis::Vertical,
                            cwd,
                            shell,
                            window,
                            cx,
                        );
                    });
                }),
        )
        .item(
            PopupMenuItem::new(if is_zoomed {
                t(L10nKey::CmdZoomPane)
            } else {
                t(L10nKey::AppMenuZoomPane)
            })
            .action(Box::new(ToggleMaximizePane))
            .disabled(!can_zoom)
            .on_click(move |_, _window, cx| {
                let _ = ws_zoom.update(cx, |this, cx| {
                    this.focus_block(block_id, cx);
                    this.toggle_zoom(cx);
                });
            }),
        )
        .item(
            PopupMenuItem::new(t(L10nKey::PanePark))
                .disabled(park_cb.is_none())
                .on_click(move |_, window, cx| {
                    let parked = ws_park
                        .update(cx, |this, cx| this.park_block(block_id, cx))
                        .ok()
                        .flatten();
                    if let (Some(terminal), Some(cb)) = (parked, park_cb.as_ref()) {
                        cb(terminal, window, cx);
                    }
                }),
        )
        .item(
            PopupMenuItem::new(if is_pip {
                if is_zh {
                    "退出画中画"
                } else {
                    "Restore from PiP"
                }
            } else if is_zh {
                "画中画悬浮"
            } else {
                "Picture-in-Picture"
            })
            .disabled(!can_pip)
            .on_click(move |_, _window, cx| {
                let _ = ws_pip.update(cx, |this, cx| {
                    this.focus_block(block_id, cx);
                    if is_pip {
                        this.restore_pip(cx);
                    } else {
                        this.toggle_pip_focused(cx);
                    }
                });
            }),
        )
        .separator()
        .item(
            PopupMenuItem::new(t(L10nKey::AppMenuCopyWorkingDirectory))
                .action(Box::new(CopyWorkingDirectory))
                .on_click(move |_, _window, cx| {
                    if let Some(term) = term_copy_cwd.as_ref()
                        && let Some(cwd) = term.read(cx).cwd()
                    {
                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                            cwd.to_string_lossy().into_owned(),
                        ));
                    }
                }),
        )
        .item(
            PopupMenuItem::new(if is_zh {
                "重启终端 Shell"
            } else {
                "Restart Shell"
            })
            .on_click(move |_, window, cx| {
                let _ = ws_restart.update(cx, |this, cx| {
                    this.focus_block(block_id, cx);
                    this.restart_focused_terminal(window, cx);
                });
            }),
        )
        .item(
            PopupMenuItem::new(if is_zh {
                "休眠 / 唤醒终端"
            } else {
                "Hibernate / Wake"
            })
            .on_click(move |_, _window, cx| {
                if let Some(term) = term_hib.as_ref() {
                    term.update(cx, |t, cx| {
                        if t.is_hibernated() {
                            t.wake(cx);
                        } else {
                            t.hibernate(cx);
                        }
                    });
                }
            }),
        )
        .separator()
        .item(
            PopupMenuItem::new(t(L10nKey::AppMenuClosePaneTab)).on_click(move |_, _window, cx| {
                let _ = ws_close.update(cx, |this, cx| {
                    this.close_block(block_id, cx);
                });
            }),
        )
}

fn split_leaf_in_node(
    node: LayoutNode,
    target: Option<BlockId>,
    axis: WireAxis,
    ratio_bps: u16,
    new_block_id: BlockId,
) -> LayoutNode {
    fn try_split(
        node: LayoutNode,
        target: BlockId,
        axis: WireAxis,
        ratio_bps: u16,
        new_block_id: BlockId,
    ) -> (LayoutNode, bool) {
        match node {
            LayoutNode::Leaf { block_id } if block_id == target => (
                LayoutNode::Split {
                    axis,
                    ratio_bps,
                    first: Box::new(LayoutNode::Leaf { block_id }),
                    second: Box::new(LayoutNode::Leaf {
                        block_id: new_block_id,
                    }),
                },
                true,
            ),
            LayoutNode::Leaf { block_id } => (LayoutNode::Leaf { block_id }, false),
            LayoutNode::Split {
                axis: a,
                ratio_bps: r,
                first,
                second,
            } => {
                let (left, hit) = try_split(*first, target, axis, ratio_bps, new_block_id);
                if hit {
                    return (
                        LayoutNode::Split {
                            axis: a,
                            ratio_bps: r,
                            first: Box::new(left),
                            second,
                        },
                        true,
                    );
                }
                let (right, hit) = try_split(*second, target, axis, ratio_bps, new_block_id);
                (
                    LayoutNode::Split {
                        axis: a,
                        ratio_bps: r,
                        first: Box::new(left),
                        second: Box::new(right),
                    },
                    hit,
                )
            }
        }
    }
    if let Some(target_id) = target {
        let (updated, hit) = try_split(node, target_id, axis, ratio_bps, new_block_id);
        if hit {
            return updated;
        }
        return LayoutNode::Split {
            axis,
            ratio_bps,
            first: Box::new(updated),
            second: Box::new(LayoutNode::Leaf {
                block_id: new_block_id,
            }),
        };
    }
    LayoutNode::Split {
        axis,
        ratio_bps,
        first: Box::new(node),
        second: Box::new(LayoutNode::Leaf {
            block_id: new_block_id,
        }),
    }
}

fn set_split_ratio_at(node: &mut LayoutNode, path: &[bool], ratio_bps: u16) {
    match (node, path.split_first()) {
        (LayoutNode::Split { ratio_bps: r, .. }, None) => {
            *r = ratio_bps.clamp(1500, 8500);
        }
        (LayoutNode::Split { first, second, .. }, Some((&go_right, rest))) => {
            if go_right {
                set_split_ratio_at(second, rest, ratio_bps);
            } else {
                set_split_ratio_at(first, rest, ratio_bps);
            }
        }
        _ => {}
    }
}

fn collect_leaf_order(node: &LayoutNode, out: &mut Vec<BlockId>) {
    match node {
        LayoutNode::Leaf { block_id } => out.push(*block_id),
        LayoutNode::Split { first, second, .. } => {
            collect_leaf_order(first, out);
            collect_leaf_order(second, out);
        }
    }
}

fn collect_leaf_rects(
    node: &LayoutNode,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    out: &mut Vec<(BlockId, f32, f32, f32, f32)>,
) {
    match node {
        LayoutNode::Leaf { block_id } => out.push((*block_id, x0, y0, x1, y1)),
        LayoutNode::Split {
            axis,
            ratio_bps,
            first,
            second,
        } => {
            let frac = (f32::from((*ratio_bps).clamp(1500, 8500))) / 10_000.0;
            match axis {
                WireAxis::Horizontal => {
                    let mid = x0 + (x1 - x0) * frac;
                    collect_leaf_rects(first, x0, y0, mid, y1, out);
                    collect_leaf_rects(second, mid, y0, x1, y1, out);
                }
                WireAxis::Vertical => {
                    let mid = y0 + (y1 - y0) * frac;
                    collect_leaf_rects(first, x0, y0, x1, mid, out);
                    collect_leaf_rects(second, x0, mid, x1, y1, out);
                }
            }
        }
    }
}

fn contains_leaf(node: &LayoutNode, target: BlockId) -> bool {
    match node {
        LayoutNode::Leaf { block_id } => *block_id == target,
        LayoutNode::Split { first, second, .. } => {
            contains_leaf(first, target) || contains_leaf(second, target)
        }
    }
}

fn resize_ancestor_split(
    node: &mut LayoutNode,
    target: BlockId,
    axis: WireAxis,
    delta_bps: i32,
) -> bool {
    match node {
        LayoutNode::Leaf { .. } => false,
        LayoutNode::Split {
            axis: a,
            ratio_bps,
            first,
            second,
        } => {
            let in_first = contains_leaf(first, target);
            let in_second = !in_first && contains_leaf(second, target);
            if !in_first && !in_second {
                return false;
            }
            if (in_first && resize_ancestor_split(first, target, axis, delta_bps))
                || (in_second && resize_ancestor_split(second, target, axis, delta_bps))
            {
                return true;
            }
            if *a == axis {
                let signed = if in_first { delta_bps } else { -delta_bps };
                let next = (i32::from(*ratio_bps) + signed).clamp(1500, 8500) as u16;
                *ratio_bps = next;
                return true;
            }
            false
        }
    }
}

fn swap_leaf_ids(node: &mut LayoutNode, a: BlockId, b: BlockId) {
    match node {
        LayoutNode::Leaf { block_id } => {
            if *block_id == a {
                *block_id = b;
            } else if *block_id == b {
                *block_id = a;
            }
        }
        LayoutNode::Split { first, second, .. } => {
            swap_leaf_ids(first, a, b);
            swap_leaf_ids(second, a, b);
        }
    }
}

fn remove_block_from_node(node: LayoutNode, target: BlockId) -> Option<LayoutNode> {
    match node {
        LayoutNode::Leaf { block_id } => {
            if block_id == target {
                None
            } else {
                Some(LayoutNode::Leaf { block_id })
            }
        }
        LayoutNode::Split {
            axis,
            ratio_bps,
            first,
            second,
        } => {
            let left = remove_block_from_node(*first, target);
            let right = remove_block_from_node(*second, target);
            match (left, right) {
                (Some(a), Some(b)) => Some(LayoutNode::Split {
                    axis,
                    ratio_bps,
                    first: Box::new(a),
                    second: Box::new(b),
                }),
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            }
        }
    }
}

impl Render for RoamingWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_plugin_event_loop(window, cx);
        let content = if let Some(zoomed) = self.zoomed_block
            && self.views.contains_key(&zoomed)
        {
            self.render_block(zoomed, cx)
        } else if let Some(root) = &self.layout.root {
            self.render_node(root, Vec::new(), 1.0, 1.0, cx)
        } else {
            div().size_full().into_any_element()
        };
        let pip_overlay = self
            .pip_block
            .filter(|id| self.views.contains_key(id))
            .map(|pip_id| {
                let theme = cx.theme();
                let title = match self.views.get(&pip_id) {
                    Some(BlockView::Terminal { view }) => view.read(cx).title().to_owned(),
                    _ => "PiP".to_owned(),
                };
                div()
                    .id("roaming-pip-overlay")
                    .absolute()
                    .bottom(px(14.))
                    .right(px(16.))
                    .w(px(380.))
                    .h(px(240.))
                    .rounded_md()
                    .border_1()
                    .border_color(theme.ring)
                    .bg(theme.popover)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .h(px(24.))
                            .px_2()
                            .flex()
                            .items_center()
                            .justify_between()
                            .bg(theme.secondary)
                            .border_b_1()
                            .border_color(theme.border)
                            .text_xs()
                            .child(
                                div()
                                    .truncate()
                                    .text_color(theme.foreground)
                                    .child(format!("PiP · {title}")),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        Button::new("roaming-pip-restore")
                                            .ghost()
                                            .xsmall()
                                            .label("⤢")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.restore_pip(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("roaming-pip-close")
                                            .ghost()
                                            .xsmall()
                                            .label("×")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.close_block(pip_id, cx);
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(self.render_block(pip_id, cx)),
                    )
                    .into_any_element()
            });
        let weak = cx.weak_entity();
        div()
            .id("roaming-workspace-canvas")
            .relative()
            .size_full()
            .on_mouse_move(cx.listener(|this, ev: &gpui_kit::MouseMoveEvent, _, cx| {
                let Some((ref path, axis, start_pos, span, initial_ratio)) = this.active_split_drag
                else {
                    return;
                };
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.active_split_drag = None;
                    return;
                }
                let cur = match axis {
                    WireAxis::Horizontal => ev.position.x.as_f32(),
                    WireAxis::Vertical => ev.position.y.as_f32(),
                };
                let delta_bps = (((cur - start_pos) / span.max(1.0)) * 10_000.0).round() as i32;
                let next_ratio = (i32::from(initial_ratio) + delta_bps).clamp(1500, 8500) as u16;
                let path = path.clone();
                if let Some(root) = this.layout.root.as_mut() {
                    set_split_ratio_at(root, &path, next_ratio);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.active_split_drag = None;
                }),
            )
            .child(
                gpui_kit::canvas(
                    move |bounds, _, cx| {
                        let size = bounds.size;
                        let _ = weak.update(cx, |this, _| {
                            if (this.canvas_size.width - size.width).abs() > gpui_kit::px(1.)
                                || (this.canvas_size.height - size.height).abs() > gpui_kit::px(1.)
                            {
                                this.canvas_size = size;
                            }
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(content)
            .children(pip_overlay)
            .into_any_element()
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
            RoamingWorkspace::new(workspace_id, remote_host.clone(), None, Route::Local, 14.0)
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
            this.local_mut().folded_ranges.insert(code_id, vec![(1, 5)]);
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
            let code_view = this
                .views()
                .get(&code_id)
                .expect("code block must remain open");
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
            RoamingWorkspace::new(workspace_id, "local-host".into(), None, Route::Local, 14.0)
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
        assert_eq!(
            safe.len(),
            1,
            "unsafe top-level media node must be filtered out"
        );
        assert_eq!(
            safe[0].c.len(),
            2,
            "unsafe nested web node must be filtered out"
        );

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

        ws.read_with(cx, |this, _| match this.views().get(&plugin_block_id) {
            Some(BlockView::Plugin { block }) => {
                assert_eq!(block.block_rev, 1);
                assert_eq!(block.payload["last_event"]["ev"], "rerun");
            }
            _ => panic!("expected updated Plugin block view"),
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

    #[gpui_kit::test]
    fn rendered_plugin_block_button_event_dispatches_and_draft_checker_reflects_dirty_state(
        cx: &mut TestAppContext,
    ) {
        init_gpui(cx);
        let workspace_id = Uuid::new_v4();
        let plugin_block_id = Uuid::new_v4();
        let seen = Arc::new(std::sync::Mutex::new(Vec::<(BlockId, String, Value)>::new()));
        let seen_clone = seen.clone();

        let (ws, cx) = cx.add_window_view(|_window, _cx| {
            let mut ws =
                RoamingWorkspace::new(workspace_id, "local".into(), None, Route::Local, 14.0);
            ws.set_plugin_event_handler(Arc::new(move |bid, pid, ev, _cx| {
                seen_clone.lock().unwrap().push((bid, pid, ev));
            }));
            ws
        });

        let plugin = PluginBlock::new(
            "deploy-card",
            "action_card",
            "Deploy",
            vec![json!({
                "id": "btn-deploy",
                "k": "button",
                "p": { "label": "Deploy Now", "ev": "deploy" }
            })],
            json!({ "ready": true }),
        );
        let mut blocks = BTreeMap::new();
        blocks.insert(plugin_block_id, Block::Plugin(plugin));
        let layout = WorkspaceLayout {
            workspace_id,
            owner_host: "local".into(),
            layout_rev: 1,
            root: Some(LayoutNode::Leaf {
                block_id: plugin_block_id,
            }),
            blocks,
        };

        let checker = ws.update_in(cx, |this, window, cx| {
            this.apply_remote_layout(layout, window, cx);
            this.local_mut()
                .set_draft(Some("local".into()), "src/main.rs", "unsaved", true);
            this.local().draft_conflict_checker()
        });
        assert!(checker(Some("local"), "src/main.rs"));
        assert!(!checker(Some("local"), "src/other.rs"));

        // Render once to start the live plugin event loop, then simulate button sink dispatch.
        cx.run_until_parked();
        ws.update(cx, |this, _| {
            this.plugin_events_tx
                .try_send((
                    plugin_block_id,
                    "deploy-card".into(),
                    json!({ "ev": "deploy", "id": "btn-deploy" }),
                ))
                .expect("enqueue plugin button event");
        });
        cx.run_until_parked();

        assert_eq!(seen.lock().unwrap().len(), 1);
        ws.read_with(cx, |this, _| match this.views().get(&plugin_block_id) {
            Some(BlockView::Plugin { block }) => {
                assert_eq!(block.block_rev, 1);
                assert_eq!(block.payload["last_event"]["ev"], "deploy");
            }
            _ => panic!("expected updated Plugin block after button click dispatch"),
        });
    }

    #[gpui_kit::test]
    fn code_block_tracks_live_draft_and_saves_to_disk(cx: &mut TestAppContext) {
        init_gpui(cx);
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("sample.rs");
        std::fs::write(&file_path, "fn main() {}\n").unwrap();

        let workspace_id = Uuid::new_v4();
        let (ws, cx) = cx.add_window_view(|_window, _cx| {
            RoamingWorkspace::new(workspace_id, "local".into(), None, Route::Local, 14.0)
        });

        let (block_id, editor) = ws.update_in(cx, |this, window, cx| {
            this.open_local_path(file_path.clone(), window, cx);
            let bid = *this.views().keys().next().expect("opened code block");
            let editor = match this.views().get(&bid) {
                Some(BlockView::Code { editor, .. }) => editor.clone(),
                _ => panic!("expected Code block"),
            };
            (bid, editor)
        });
        cx.run_until_parked();

        // Mutate the editor OUTSIDE `ws.update_in` using `replace` (matching real user
        // edit, unlike `set_value` which is programmatic load) so `InputEvent::Change` fires.
        editor.update_in(cx, |ed, window, cx| {
            ed.replace("fn main() { println!(\"saved\"); }\n", window, cx);
        });
        cx.run_until_parked();

        let path_str = file_path.to_string_lossy().into_owned();
        ws.read_with(cx, |this, _| {
            assert!(
                this.local().has_dirty_draft(Some("local"), &path_str),
                "editing a Code block must live-mark client-local DocumentDraft as dirty"
            );
        });

        ws.update(cx, |this, cx| {
            this.save_code_block(block_id, cx).unwrap();
        });

        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            "fn main() { println!(\"saved\"); }\nfn main() {}\n"
        );
        ws.read_with(cx, |this, _| {
            assert!(
                !this.local().has_dirty_draft(Some("local"), &path_str),
                "saving must clear dirty draft flag"
            );
        });
    }

    #[test]
    fn diff_preview_uses_real_aligned_hunks_with_context() {
        let mut diff = DiffBlock::new("src/lib.rs");
        diff.original_text = Some("line1\nline2\nold_line\nline4\n".into());
        diff.modified_text = Some("line1\nline2\nnew_line\nline4\n".into());
        let lines = compute_diff_preview_lines(&diff);
        assert!(lines.contains(&(' ', "line1".into())));
        assert!(lines.contains(&('-', "old_line".into())));
        assert!(lines.contains(&('+', "new_line".into())));
        assert!(lines.contains(&(' ', "line4".into())));
    }

    #[gpui_kit::test]
    fn code_block_conditional_save_detects_external_disk_conflict(cx: &mut TestAppContext) {
        init_gpui(cx);
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("conflict.rs");
        std::fs::write(&file_path, "fn v1() {}\n").unwrap();

        let workspace_id = Uuid::new_v4();
        let (ws, cx) = cx.add_window_view(|_window, _cx| {
            RoamingWorkspace::new(workspace_id, "local".into(), None, Route::Local, 14.0)
        });

        let (block_id, editor) = ws.update_in(cx, |this, window, cx| {
            this.open_local_path(file_path.clone(), window, cx);
            let bid = *this.views().keys().next().expect("opened code block");
            let editor = match this.views().get(&bid) {
                Some(BlockView::Code { editor, .. }) => editor.clone(),
                _ => panic!("expected Code block"),
            };
            (bid, editor)
        });
        cx.run_until_parked();

        // Simulate concurrent external modification on disk.
        std::fs::write(&file_path, "fn external_edit() {}\n").unwrap();

        editor.update_in(cx, |ed, window, cx| {
            ed.replace("fn local_edit() {}\n", window, cx);
        });
        cx.run_until_parked();

        let err = ws
            .update(cx, |this, cx| this.save_code_block(block_id, cx))
            .expect_err("conditional save must reject when disk version changed");
        assert!(err.to_string().contains("conflict"), "err={err}");
        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            "fn external_edit() {}\n",
            "conflicting conditional save must not overwrite disk file"
        );

        // Explicit Force Save (`WriteBaseline::Overwrite`) succeeds and updates baseline.
        ws.update(cx, |this, cx| {
            this.save_code_block_with_policy(block_id, true, cx)
                .unwrap();
        });
        assert!(
            std::fs::read_to_string(&file_path)
                .unwrap()
                .contains("local_edit")
        );
    }

    #[gpui_kit::test]
    fn structured_and_binary_extensions_route_to_document_blocks(cx: &mut TestAppContext) {
        init_gpui(cx);
        let dir = tempfile::tempdir().unwrap();
        let json_path = dir.path().join("settings.json");
        let csv_path = dir.path().join("data.csv");
        std::fs::write(&json_path, r#"{"k":"v"}"#).unwrap();
        std::fs::write(&csv_path, "a,b\n1,2\n").unwrap();

        let workspace_id = Uuid::new_v4();
        let (ws, cx) = cx.add_window_view(|_window, _cx| {
            RoamingWorkspace::new(workspace_id, "local".into(), None, Route::Local, 14.0)
        });
        ws.update_in(cx, |this, window, cx| {
            this.open_local_path(json_path, window, cx);
            this.open_local_path(csv_path, window, cx);
            assert_eq!(this.views().len(), 2);
            assert!(
                this.views()
                    .values()
                    .all(|v| matches!(v, BlockView::Document { .. })),
                "JSON and CSV files must route to Document blocks (lyrel-workbench-editor)"
            );
        });
    }
}
