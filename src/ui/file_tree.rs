use crate::ui::notification_history::NotificationWindowExt as _;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use crate::core::git::status::{DecoStatus, DirRollup, StatusIndex};
use crate::ui::file_copy;
use crate::ui::panel_search::PanelSearchRow;
use crate::ui::right_panel::{ROW_FILL_RADIUS, ROW_GLYPH, ROW_INSET, git_badge};
use crate::ui::scm::status::{status_color, status_glyph};
use crate::ui::window_chrome::CONTENT_INSET;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, ExternalPaths, FocusHandle, Focusable, KeyDownEvent,
    MouseButton, PromptLevel, SharedString, Subscription, Window, div, px,
};
use lyrel_ui_base::file_drag::RemotePathDrag;
use lyrel_ui_base::host_ops::{ByHost, HostId, HostOps, InFlight, SharedHost, WatchSub};
use lyrel_ui_base::host_registry::HostRegistry;
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};

pub(crate) mod lifecycle;
mod operations;
pub(crate) mod selection;
mod transfers;
mod viewport;
use viewport::{DerivedRows, PresentedRow, TreeLayout};

#[cfg(test)]
pub(crate) mod selection_tests;

#[cfg(test)]
mod cwd_tests;

#[cfg(test)]
mod refresh_tests;

#[cfg(test)]
mod standalone_tests;

#[cfg(test)]
pub(crate) mod read_probe;
#[cfg(test)]
use read_probe::{InstanceTicket, ReadKind, ReadProbe};

// The tree is laid out the way every other list in this panel is: the column
// sits `CONTENT_INSET` in and each row pads itself a further `ROW_INSET`, so a
// depth-0 chevron lands on the panel's 20px text column — the search glyph's —
// while the row's hover and selection fill bleeds past it to 12. Depth is
// added on top of that inset, so `INDENT` is the step between levels and
// nothing else: 16, which puts a child's chevron under its parent's folder
// glyph.
//
// It used to run its own pair of numbers instead — a `px_1()` column and a 6px
// row — which put the tree's names 2px left of the search field directly above
// them and let a selected row's fill reach twice as close to the panel edge as
// an Info or Source Control row's. Two adjacent left edges that disagree by
// 2px is the one misalignment a reader can actually catch, because the search
// glyph sits right there to compare against.
const INDENT: f32 = 16.0;

/// Room under the last row, so the tree does not end flush on the window's
/// bottom edge.
const TREE_PAD_BOTTOM: f32 = 16.;

/// Maximum child rows rendered inside one temporary animated disclosure clip
/// so huge directories never construct thousands of unvirtualized elements
/// during the 90ms clip. Once settled, `ListState` splices in all virtualized
/// rows seamlessly.
const MAX_ANIMATED_DISCLOSURE_ROWS: usize = 64;

/// How tall a tree row is.
const TREE_ROW_H: f32 = 26.;

/// The disclosure chevron's column, drawn on folders and left empty on files
/// so every name at one depth starts at the same x.
const CHEVRON_W: f32 = 10.;

/// The gap between a row's chevron, icon and name.
const TREE_GAP: f32 = 6.;

/// Where a row's label starts, measured from the row's own inset.
const LABEL_LEAD: f32 = CHEVRON_W + TREE_GAP + ROW_GLYPH + TREE_GAP;

const REFRESH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(200);

const SEARCH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(200);

const SEARCH_LIMIT: usize = 200;

const SEARCH_MAX_DIRS: usize = 2000;

#[derive(Clone, PartialEq)]
pub(crate) struct TreeEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub ignored: bool,
}

struct Landed {
    superseded: bool,
    changed: bool,
}

#[derive(Clone, PartialEq)]
pub(crate) struct TreeRow {
    pub entry: TreeEntry,
    pub depth: usize,
    pub is_root: bool,
    pub expanded: bool,
    /// Stands in for the children of `entry` when there are none to draw.
    /// Without it, a directory still being listed, one that is genuinely empty,
    /// one whose contents are all hidden, and one the OS refused to read all
    /// render as the same nothing.
    pub note: Option<TreeNote>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TreeNote {
    Loading,
    Empty,
    HiddenOnly,
    Unreadable,
    /// The search stopped at `SEARCH_LIMIT`; the list is a prefix, not the
    /// whole answer, and has to say so.
    SearchCapped,
    /// The search never ran to an answer — the host refused it or the link to
    /// it went away. An empty list here means nothing at all.
    SearchFailed,
}

/// `landed` is how many entries the listing returned, or `None` when nothing
/// has come back yet — which is the whole difference between "empty" and
/// "still working". A non-zero count with no visible rows means the hidden
/// filter took them all, and calling that "empty" is a lie the user can
/// disprove with one keystroke.
fn dir_note(unreadable: bool, landed: Option<usize>) -> TreeNote {
    match (unreadable, landed) {
        (true, _) => TreeNote::Unreadable,
        (false, None) => TreeNote::Loading,
        (false, Some(0)) => TreeNote::Empty,
        (false, Some(_)) => TreeNote::HiddenOnly,
    }
}

pub(crate) enum TreeEdit {
    NewFile {
        dir: PathBuf,
        input: Entity<InputState>,
    },
    NewFolder {
        dir: PathBuf,
        input: Entity<InputState>,
    },
    Rename {
        path: PathBuf,
        input: Entity<InputState>,
    },
}

impl TreeEdit {
    fn input(&self) -> &Entity<InputState> {
        match self {
            TreeEdit::NewFile { input, .. }
            | TreeEdit::NewFolder { input, .. }
            | TreeEdit::Rename { input, .. } => input,
        }
    }

    fn host_dir(&self) -> &Path {
        match self {
            TreeEdit::NewFile { dir, .. } | TreeEdit::NewFolder { dir, .. } => dir,
            TreeEdit::Rename { path, .. } => path.parent().unwrap_or(path),
        }
    }
}

type DirKey = (HostId, PathBuf);

/// One adapter lifetime, not just its stable machine id. Only in-flight work
/// holds tickets; the tree retains only the current watch Host.
#[derive(Clone)]
pub(crate) struct ReadAuthority {
    host: SharedHost,
    generation: u64,
}

impl ReadAuthority {
    pub(crate) fn is_current(&self, tree: &FileTree, cx: &App) -> bool {
        self.generation == tree.watch_generation
            && HostRegistry::lookup(cx, self.host.id())
                .is_some_and(|host| Arc::ptr_eq(&host, &self.host))
    }
}

#[derive(Default)]
struct SearchState {
    generation: u64,
    context: Option<(HostId, Vec<PathBuf>)>,
    pending: String,
    hidden: bool,
    hits: Vec<TreeEntry>,
    /// Whether the last search came back as a failure rather than as no hits.
    /// The two used to print the same "Nothing matches …", which is the same
    /// lie `unreadable` was added to stop a directory listing from telling.
    failed: bool,
}

impl SearchState {
    fn retarget(&mut self, query: &str, show_hidden: bool) -> Option<u64> {
        if self.pending == query && self.hidden == show_hidden {
            return None;
        }
        self.generation += 1;
        self.pending = query.to_string();
        self.hidden = show_hidden;
        if query.is_empty() {
            self.hits.clear();
            self.failed = false;
            return None;
        }
        Some(self.generation)
    }

    fn accept(&mut self, generation: u64, ok: bool, hits: Vec<TreeEntry>) -> bool {
        if self.generation != generation {
            return false;
        }
        self.hits = hits;
        self.failed = !ok;
        true
    }

    fn restart(&mut self) {
        self.generation += 1;
        self.pending.clear();
        self.failed = false;
    }
}

/// Cross-panel intents from the standalone [`FileTree`] entity to the app.
///
/// The tree owns its caches, scheduling and rendering; anything that needs the
/// editor, the terminals, the sidebar or the SCM cache travels through this
/// seam. The app subscribes once at bootstrap
/// (`LyrelApp::watch_file_tree`), the way it already does for the editor
/// panel's events.
#[derive(Debug)]
pub(crate) enum FileTreeEvent {
    /// A row's default gesture: open the file in the editor panel.
    OpenFile { path: PathBuf },
    /// Open an HTML preview file in the Side Panel Browser (#420).
    OpenInBrowser { host: HostId, path: PathBuf },
    /// Open an HTML preview file in the OS default browser (#420).
    OpenInSystemBrowser { host: HostId, path: PathBuf },
    /// A rename landed; the editor must retarget the buffers and selection it
    /// keys by canonical path.
    PathMoved {
        host: HostId,
        from: PathBuf,
        to: PathBuf,
    },
    /// A delete landed; the editor must drop whatever it held at that path.
    PathRemoved { host: HostId, path: PathBuf },
    /// Debounced, instance-verified filesystem events the SCM cache has no
    /// other way to hear about. Applying them (stale marking, refresh) is the
    /// tree's own job; the app announces them to source control.
    FsEvents {
        host: HostId,
        paths: HashSet<PathBuf>,
    },
    /// `cd <dir>` in the active terminal, then return focus to it.
    CdHere { dir: PathBuf },
    /// Paste `@<path> ` into the running coding agent.
    AttachToAgent { path: PathBuf },
    /// Pin `dir` as a sidebar group.
    PinFolder { dir: PathBuf },
    /// Paste the shell-quoted path into the active terminal.
    InsertPath { path: PathBuf },
    /// The tree took a directory row while the search field was non-empty:
    /// reveal the directory and retire the query.
    ClearSearch,
    /// The watched host instance changed: retire any in-flight panel search.
    HostRebound,
    /// `roots`, `expanded` or `selected` changed inside the tree; the app
    /// mirrors the view state into the active tab's code record.
    ViewStateChanged,
    /// A quick-open index walk the tree scheduled and landed is ready for the
    /// key it walked. The app repaints its open search when the key still
    /// names the folders the panes are in now.
    FileIndexLanded {
        key: lyrel_ui_base::file_search::IndexKey,
    },
    /// An inline operation failed on its host; the tree cannot raise the
    /// toast itself, so the shell turns the pair into the notification.
    OperationFailed {
        title: String,
        error: std::io::Error,
    },
}

/// The per-frame presentation the app hands the tree before mounting it.
///
/// Everything here is a fact the tree cannot know on its own: which host the
/// window spawns on, what the shared search field holds, which decorations the
/// SCM cache produced for this frame, and how panel-search rows render. The
/// tree's own state (roots, expansion, selection, caches) stays inside the
/// entity; this struct only carries the frame's inputs in.
pub(crate) struct FileTreeView {
    pub(crate) host: HostId,
    pub(crate) active_host: Option<SharedHost>,
    pub(crate) query: String,
    pub(crate) searching: bool,
    /// The workspace's name for the machine the tree lists, for a prompt that
    /// has to say what it is about to change.
    pub(crate) machine_label: SharedString,
    pub(crate) decor: Decorations,
    pub(crate) contents: Rc<Vec<PanelSearchRow>>,
    /// The Files tab's "In file contents" section stays the panel search's
    /// renderer; the tree only holds the callback so its virtual list can draw
    /// those rows lazily, the way the app always has.
    pub(crate) render_content_row: Rc<dyn Fn(&PanelSearchRow, &mut App) -> AnyElement>,
}

impl Default for FileTreeView {
    fn default() -> Self {
        Self {
            host: HostId::LOCAL,
            active_host: None,
            query: String::new(),
            searching: false,
            machine_label: SharedString::default(),
            decor: Vec::new(),
            contents: Rc::new(Vec::new()),
            render_content_row: Rc::new(|_, _| div().into_any_element()),
        }
    }
}

impl FileTreeView {
    /// Whether two frames carry the same render inputs. The app rebuilds this
    /// struct on every render, so repeats are detected by identity — the
    /// decoration `Arc`s and the contents `Rc` come out of caches and keep
    /// their addresses while nothing changed. `render_content_row` is rebuilt
    /// every render too and only captures the app handle, so it never decides
    /// sameness.
    fn same_frame(&self, other: &FileTreeView) -> bool {
        self.host == other.host
            && self
                .active_host
                .as_ref()
                .map(|host| (host.id(), Arc::as_ptr(host)))
                == other
                    .active_host
                    .as_ref()
                    .map(|host| (host.id(), Arc::as_ptr(host)))
            && self.query == other.query
            && self.searching == other.searching
            && self.machine_label == other.machine_label
            && self.decor.len() == other.decor.len()
            && self.decor.iter().zip(other.decor.iter()).all(
                |((path, index), (other_path, other_index))| {
                    path == other_path && Arc::ptr_eq(index, other_index)
                },
            )
            && Rc::ptr_eq(&self.contents, &other.contents)
    }
}

/// The Files tab's file tree: an independent GPUI entity owning its directory
/// caches, in-flight loads, watcher lifecycle, debounced searches, inline file
/// operations, virtual-list geometry and rendering.
///
/// The tree used to be a `FileTreeState` field on `LyrelApp` with its logic
/// split across `impl LyrelApp` methods in this module. Everything the tree
/// needs to decide on its own now lives here; the only things that leave it
/// are the cross-panel intents in [`FileTreeEvent`].
pub(crate) struct FileTree {
    children: ByHost<PathBuf, Vec<TreeEntry>>,
    loads: InFlight<DirKey>,
    /// Directories whose last listing came back as a failure rather than as an
    /// empty result. `read_dir` used to be `unwrap_or_default()`ed, so a
    /// permission-denied folder was indistinguishable from an empty one.
    unreadable: HashSet<DirKey>,
    stale: HashSet<DirKey>,
    repo_roots: ByHost<PathBuf, PathBuf>,
    /// A project root's real path, where it differs from the root as spelled
    /// (`/tmp/x` → `/private/tmp/x`, a symlinked checkout). The editor opens
    /// files by their real path, so this is how a file finds the root it is
    /// under — see [`FileTree::project_spelling`].
    root_aliases: ByHost<PathBuf, PathBuf>,
    repo_root_loads: InFlight<DirKey>,
    search: SearchState,
    /// Every file under the project, for the search's Files tab
    /// (`ui::search::files`). Kept here, beside the tree it is a flat copy of,
    /// so it outlives the search it was walked for.
    quick_open: lifecycle::FileIndexStore,
    #[cfg(test)]
    pub(crate) read_probe: ReadProbe,
    pub(crate) show_hidden: bool,
    editing: Option<TreeEdit>,
    editing_subs: Vec<Subscription>,
    watch: Option<Arc<WatchSub>>,
    watch_host: Option<SharedHost>,
    watch_generation: u64,
    watch_opening: bool,
    watch_busy: bool,
    watch_dirty: bool,
    watched: HashSet<PathBuf>,
    /// Watcher batches carry the `SharedHost` instance that produced them, not
    /// just its id: the debounce pump re-verifies instance identity before
    /// applying anything, so events from a retired adapter cannot invalidate
    /// or reload the connection that replaced it.
    events_tx: smol::channel::Sender<(SharedHost, Vec<PathBuf>)>,
    pub(crate) focus_handle: FocusHandle,
    derived_rows: RefCell<Option<DerivedRows>>,
    layout: Option<TreeLayout>,
    list: gpui_kit::ListState,
    geometry: Option<(gpui_kit::Pixels, gpui_kit::Pixels, SharedString)>,
    /// The active tab's view of the tree. The app seeds this from the tab's
    /// code record on tab switches and mirrors it back on `ViewStateChanged`,
    /// so per-tab expansion and selection survive the way they always have.
    roots: Vec<PathBuf>,
    expanded: HashSet<PathBuf>,
    selected: selection::TreeSelection,
    /// Bumped on tab switches and root changes so newly seeded trees start
    /// settled without animating against stale disclosure keys.
    disclosure_epoch: u64,
    /// Snapshot of `expanded` from the previous non-searching render pass so
    /// any expand/collapse mutation automatically enters adaptive disclosure.
    prev_expanded: HashSet<PathBuf>,
    /// Directories whose disclosure transition is currently in flight.
    active_disclosures: HashSet<PathBuf>,
    /// The row a reveal asked for, and how many renders it has left to be
    /// found in. Owned here, not by the right panel: the list and the rows
    /// both belong to the tree.
    reveal: Option<(PathBuf, u8)>,
    /// The frame's presentation inputs, pushed by the app before mounting.
    view: FileTreeView,
    /// Dirty-buffer checks for the row dots. Injected by the app at bootstrap
    /// so the tree never holds an `LyrelApp` reference.
    editor: Option<gpui_kit::WeakEntity<lyrel_workbench_editor::code_editor::EditorPanelState>>,
    /// Active and recent streaming remote uploads/downloads with progress & cancel UI.
    transfers: transfers::FileTransferTray,
    /// Per-render sequence & prepainted bounds for side-panel title bridge (#583).
    bridge_render_seq: u64,
    bridge_row_bounds:
        Rc<RefCell<std::collections::HashMap<PathBuf, (u64, gpui_kit::Bounds<gpui_kit::Pixels>)>>>,
    bridge_viewport_bounds: Rc<std::cell::Cell<Option<gpui_kit::Bounds<gpui_kit::Pixels>>>>,
    #[cfg(test)]
    reveal_hook: Option<Rc<dyn Fn(&Path)>>,
    #[cfg(test)]
    last_download_notice_click: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
    #[cfg(test)]
    test_download_dir: Option<PathBuf>,
}

impl gpui_kit::EventEmitter<FileTreeEvent> for FileTree {}

/// The two Hosts a cross-tree copy runs between: where the entries are read
/// from and where they are written. Both ends are the same type, so the pair
/// travels as one named value — a swapped call site is a reversed copy, and
/// with two bare `SharedHost` arguments nothing stops it compiling.
#[derive(Clone)]
pub(crate) struct CopyEnds {
    pub(crate) from: SharedHost,
    pub(crate) to: SharedHost,
}

impl Focusable for FileTree {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl FileTree {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _ = window;
        let (tx, rx) = smol::channel::unbounded::<(SharedHost, Vec<PathBuf>)>();
        cx.spawn(async move |tree, cx| {
            while let Ok((host, first)) = rx.recv().await {
                cx.background_executor().timer(REFRESH_DEBOUNCE).await;
                // Batch per adapter instance: two hosts can report the same
                // wire paths, and a retired instance must not be able to
                // poison the replacement that took its id.
                let mut changed: Vec<(SharedHost, HashSet<PathBuf>)> =
                    vec![(host, first.into_iter().collect())];
                while let Ok((host, more)) = rx.try_recv() {
                    match changed
                        .iter_mut()
                        .find(|(held, _)| Arc::ptr_eq(held, &host))
                    {
                        Some((_, paths)) => paths.extend(more),
                        None => changed.push((host, more.into_iter().collect())),
                    }
                }
                let ok = tree.update(cx, |_tree, cx| {
                    for (host, paths) in changed {
                        // The watcher pump checked the instance when the batch
                        // was queued; a reconnect inside the debounce window
                        // must still be able to retire it.
                        if !HostRegistry::lookup(cx, host.id())
                            .is_some_and(|live| Arc::ptr_eq(&live, &host))
                        {
                            continue;
                        }
                        cx.emit(FileTreeEvent::FsEvents {
                            host: host.id(),
                            paths,
                        });
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();
        let list = gpui_kit::ListState::new(0, gpui_kit::ListAlignment::Top, px(TREE_ROW_H * 4.))
            .with_uniform_item_height(px(TREE_ROW_H));
        let tree = cx.entity().downgrade();
        list.set_scroll_handler(move |_, _, cx| {
            let _ = tree.update(cx, |tree, _| {
                tree.reveal = None;
            });
        });
        Self {
            watch_host: None,
            watch_generation: 0,
            children: ByHost::default(),
            loads: InFlight::default(),
            unreadable: HashSet::new(),
            stale: HashSet::new(),
            repo_roots: ByHost::default(),
            root_aliases: ByHost::default(),
            repo_root_loads: InFlight::default(),
            search: SearchState::default(),
            quick_open: Default::default(),
            #[cfg(test)]
            read_probe: ReadProbe::default(),
            show_hidden: false,
            editing: None,
            editing_subs: Vec::new(),
            watch: None,
            watch_opening: false,
            watch_busy: false,
            watch_dirty: false,
            watched: HashSet::new(),
            events_tx: tx,
            focus_handle: cx.focus_handle(),
            derived_rows: RefCell::new(None),
            layout: None,
            list,
            geometry: None,
            roots: Vec::new(),
            expanded: HashSet::new(),
            selected: selection::TreeSelection::default(),
            disclosure_epoch: 0,
            prev_expanded: HashSet::new(),
            active_disclosures: HashSet::new(),
            reveal: None,
            view: FileTreeView::default(),
            editor: None,
            transfers: transfers::FileTransferTray::default(),
            bridge_render_seq: 0,
            bridge_row_bounds: Rc::new(RefCell::new(std::collections::HashMap::new())),
            bridge_viewport_bounds: Rc::new(std::cell::Cell::new(None)),
            #[cfg(test)]
            reveal_hook: None,
            #[cfg(test)]
            last_download_notice_click: None,
            #[cfg(test)]
            test_download_dir: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_download_dir(&mut self, dir: PathBuf) {
        self.test_download_dir = Some(dir);
    }

    pub(crate) fn resolved_download_dir(&self) -> PathBuf {
        #[cfg(test)]
        if let Some(dir) = &self.test_download_dir {
            return dir.clone();
        }
        crate::ui::sftp::local_download_dir()
    }

    pub(crate) fn visible_row_bounds(
        &self,
        path: &Path,
    ) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
        let rows = self.bridge_row_bounds.borrow();
        let &(seq, bounds) = rows.get(path)?;
        if seq != self.bridge_render_seq {
            return None;
        }
        let viewport = self.bridge_viewport_bounds.get()?;
        crate::ui::title_bridge::bounds_visible_in_viewport(bounds, viewport).then_some(bounds)
    }

    /// The editor entity, injected at bootstrap, for the row dirty dots.
    pub(crate) fn set_editor(
        &mut self,
        editor: gpui_kit::WeakEntity<lyrel_workbench_editor::code_editor::EditorPanelState>,
    ) {
        self.editor = Some(editor);
    }

    /// The frame's presentation inputs. Called by the app each render, before
    /// the tree element is mounted. This runs inside the app's render: a
    /// notify here is only owed when the inputs actually changed — an
    /// unconditional one feeds the app observer and repaints forever.
    pub(crate) fn sync_view(&mut self, view: FileTreeView, cx: &mut Context<Self>) {
        let changed = !self.view.same_frame(&view);
        self.view = view;
        if changed {
            cx.notify();
        }
    }

    pub(crate) fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    pub(crate) fn expanded(&self) -> &HashSet<PathBuf> {
        &self.expanded
    }

    /// Point the tree at `roots`. The app computes them from the panes'
    /// working directories; the tree clears its selection and marks every
    /// cached listing stale when they change. Returns whether they changed.
    pub(crate) fn set_roots(&mut self, roots: Vec<PathBuf>, cx: &mut Context<Self>) -> bool {
        if roots == self.roots {
            return false;
        }
        self.roots = roots;
        self.selected.clear();
        self.disclosure_epoch = self.disclosure_epoch.wrapping_add(1);
        self.active_disclosures.clear();
        self.prev_expanded = self.expanded.clone();
        if let Some((path, _)) = self.reveal.clone() {
            let path = self.project_spelling(self.view.host, &self.roots, &path);
            if self.roots.iter().any(|r| path.starts_with(r)) {
                self.selected.single(self.view.host, path);
            }
        }
        self.invalidate_all();
        cx.emit(FileTreeEvent::ViewStateChanged);
        true
    }

    pub(crate) fn selected(&self) -> &selection::TreeSelection {
        &self.selected
    }

    /// Adopt a tab's stored view state. Called when the active tab changes so
    /// per-tab expansion and selection survive the switch; a tab with no code
    /// record shows a collapsed tree.
    pub(crate) fn seed_tab_view(
        &mut self,
        view: Option<(Vec<PathBuf>, HashSet<PathBuf>, selection::TreeSelection)>,
    ) {
        match view {
            Some((roots, expanded, selected)) => {
                self.expanded = expanded;
                self.selected = selected;
                if self.roots != roots {
                    self.roots = roots;
                    self.invalidate_all();
                }
            }
            None => {
                self.expanded = HashSet::new();
                self.selected = selection::TreeSelection::default();
            }
        }
        self.disclosure_epoch = self.disclosure_epoch.wrapping_add(1);
        self.active_disclosures.clear();
        self.prev_expanded = self.expanded.clone();
        self.invalidate_rows();
    }

    /// `path` relative to the first of the tree's roots it sits under.
    pub(crate) fn path_under_root(&self, path: &Path) -> Option<PathBuf> {
        self.roots
            .iter()
            .find_map(|r| path.strip_prefix(r).ok())
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_path_buf())
    }

    pub(crate) fn host_matches(&self, host: &SharedHost) -> bool {
        self.watch_host
            .as_ref()
            .is_some_and(|held| Arc::ptr_eq(held, host))
    }

    pub(crate) fn read_authority(&self, host: &SharedHost) -> ReadAuthority {
        ReadAuthority {
            host: host.clone(),
            generation: self.watch_generation,
        }
    }

    /// The live host for the window the tree is presented in.
    pub(crate) fn active_host(&self, cx: &App) -> Option<SharedHost> {
        HostRegistry::lookup(cx, self.view.host)
    }

    /// Points the tree at `path`: opens every directory above it, selects it,
    /// and asks the column to scroll it into view.
    ///
    /// Quiet on purpose — it does not open the panel or steal focus. A file
    /// link's answer is the file itself, in the editor; the tree following
    /// along is context, and context that shoves the layout around while you
    /// are reading is not worth having. The app uses [`Self::reveal_path`] and
    /// decides whether the tree is the answer.
    /// Returns whether the tree could hold it — a path outside every root has
    /// no row to scroll to. An empty root list is not that: it means the panel
    /// has never drawn and does not know its roots yet, and the request
    /// outlives the render that fills them in.
    pub(crate) fn reveal_path(&mut self, path: &Path, cx: &mut Context<Self>) -> bool {
        let host = self.view.host;
        self.reveal_path_on_host(host, path, cx)
    }

    pub(crate) fn reveal_path_on_host(
        &mut self,
        host: HostId,
        path: &Path,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.view.host != host {
            self.view.host = host;
        }
        let roots = self.roots.clone();
        let path = &self.project_spelling(host, &roots, path);
        if !roots.is_empty() && !roots.iter().any(|root| path.starts_with(root)) {
            return false;
        }
        // `path` itself, not its parent: a directory link wants opening, and a
        // file in `expanded` is inert — only directory rows consult that set.
        self.reveal_dir(path, cx);
        if !self.selected.contains(host, path) {
            self.selected.single(host, path.to_path_buf());
        }
        self.reveal = Some((
            path.to_path_buf(),
            crate::ui::right_panel::TREE_REVEAL_RENDERS,
        ));
        cx.emit(FileTreeEvent::ViewStateChanged);
        cx.notify();
        true
    }

    /// Opens `dir` and every directory between it and its root, and asks the
    /// column to scroll it into view.
    fn reveal_dir(&mut self, dir: &Path, cx: &mut Context<Self>) {
        if self.expand_ancestors(dir) {
            cx.emit(FileTreeEvent::ViewStateChanged);
        }
    }

    /// Opens `dir` and every directory between it and its root. Returns
    /// whether that changed anything, so a caller inside a render can decide
    /// whether the frame it is drawing is already out of date.
    fn expand_ancestors(&mut self, dir: &Path) -> bool {
        let Some(root) = self.roots.iter().find(|r| dir.starts_with(r)).cloned() else {
            return false;
        };
        let mut opened = false;
        for a in dir.ancestors().take_while(|a| a.starts_with(&root)) {
            opened |= self.expanded.insert(a.to_path_buf());
        }
        if opened {
            // Programmatic reveal jumps straight to the target row so
            // `scroll_to_reveal_item` can locate deep descendants immediately.
            self.prev_expanded = self.expanded.clone();
        }
        opened
    }

    pub(crate) fn toggle_expand(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let host = self.view.host;
        if !self.expanded.remove(dir) {
            self.expanded.insert(dir.to_path_buf());
            self.invalidate_dir(host, dir);
        }
        cx.emit(FileTreeEvent::ViewStateChanged);
        cx.notify();
    }

    /// A row's default gesture: selection follows the click; directories
    /// toggle (or reveal while searching), files open in the editor.
    fn activate(
        &mut self,
        row_path: &Path,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host = self.view.host;
        self.selected.single(host, row_path.to_path_buf());
        if is_dir && self.view.searching {
            self.reveal_dir(row_path, cx);
            cx.emit(FileTreeEvent::ClearSearch);
            cx.emit(FileTreeEvent::ViewStateChanged);
            cx.notify();
            return;
        }
        if is_dir {
            self.toggle_expand(row_path, cx);
        } else {
            cx.emit(FileTreeEvent::OpenFile {
                path: row_path.to_path_buf(),
            });
        }
        let _ = window;
        cx.notify();
    }

    fn open_file(&mut self, path: &Path, cx: &mut Context<Self>) {
        cx.emit(FileTreeEvent::OpenFile {
            path: path.to_path_buf(),
        });
    }

    fn open_in_browser(&mut self, path: &Path, cx: &mut Context<Self>) {
        cx.emit(FileTreeEvent::OpenInBrowser {
            host: self.view.host,
            path: path.to_path_buf(),
        });
    }

    fn open_in_system_browser(&mut self, path: &Path, cx: &mut Context<Self>) {
        cx.emit(FileTreeEvent::OpenInSystemBrowser {
            host: self.view.host,
            path: path.to_path_buf(),
        });
    }

    fn cd_here(&mut self, dir: &Path, cx: &mut Context<Self>) {
        cx.emit(FileTreeEvent::CdHere {
            dir: dir.to_path_buf(),
        });
    }

    fn attach_to_agent(&mut self, path: &Path, cx: &mut Context<Self>) {
        cx.emit(FileTreeEvent::AttachToAgent {
            path: path.to_path_buf(),
        });
    }

    fn pin_folder(&mut self, dir: &Path, cx: &mut Context<Self>) {
        cx.emit(FileTreeEvent::PinFolder {
            dir: dir.to_path_buf(),
        });
    }

    fn insert_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        cx.emit(FileTreeEvent::InsertPath {
            path: path.to_path_buf(),
        });
    }

    pub(crate) fn sync_host(&mut self, host: &SharedHost) -> bool {
        if self.host_matches(host) {
            return false;
        }
        let had_host = self.watch_host.is_some();
        self.watch_host = Some(host.clone());
        self.watch_generation += 1;
        self.watch = None;
        self.watch_opening = false;
        self.watch_busy = false;
        self.watch_dirty = false;
        self.watched.clear();
        if had_host {
            // Evict only the authority being acquired. Other Hosts' browsing
            // data and tab-owned selection/expansion remain untouched.
            let id = host.id();
            self.children.clear_host(id);
            self.repo_roots.clear_host(id);
            self.root_aliases.clear_host(id);
            // Every old ticket uses the retired generation. Drop its pending
            // ownership now; a late callback must not finish a replacement key.
            self.loads = InFlight::default();
            self.repo_root_loads = InFlight::default();
            self.stale.retain(|(host, _)| *host != id);
            self.unreadable.retain(|(host, _)| *host != id);
            self.search.restart();
            self.search.context = None;
            self.search.hits.clear();
            self.retire_file_index();
            self.invalidate_rows();
        }
        true
    }

    /// Watch the union of the tree's roots and expanded directories on
    /// `host`, opening or retargeting the watcher as needed.
    pub(crate) fn sync_watch_to_view(&mut self, host: SharedHost, cx: &mut Context<Self>) {
        let union: HashSet<PathBuf> = self
            .roots
            .iter()
            .chain(self.expanded.iter())
            .cloned()
            .collect();
        if union != self.watched
            || !self
                .watch_host
                .as_ref()
                .is_some_and(|watched_host| Arc::ptr_eq(watched_host, &host))
        {
            self.sync_watch(host, union, cx);
        }
    }

    pub(crate) fn sync_watch(
        &mut self,
        host: SharedHost,
        dirs: HashSet<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.sync_host(&host);
        self.watched = dirs;
        let want: Vec<PathBuf> = self.watched.iter().cloned().collect();
        if let Some(sub) = self.watch.clone() {
            if self.watch_busy {
                self.watch_dirty = true;
                return;
            }
            self.watch_busy = true;
            let authority = self.read_authority(&host);
            HostOps::run(
                host,
                cx,
                move |_| sub.set_dirs(&want),
                move |tree: &mut FileTree, result: std::io::Result<()>, cx| {
                    if !authority.is_current(tree, cx) {
                        return;
                    }
                    if result.is_ok() {
                        let dirs = tree.watched.clone();
                        let host = tree.watch_host.as_ref().unwrap().id();
                        tree.apply_watched_fs_events(host, &dirs, cx);
                    }
                    if tree.finish_watch_update(result) {
                        let want = tree.watched.clone();
                        let Some(host) = HostRegistry::lookup(cx, tree.view.host) else {
                            return;
                        };
                        tree.sync_watch(host, want, cx);
                    }
                },
            );
            return;
        }
        if self.watch_opening {
            return;
        }
        self.watch_opening = true;
        let host_id = host.id();
        let opened_host = Arc::clone(&host);
        let opened_with = self.watched.clone();
        let authority = self.read_authority(&host);
        HostOps::run(
            host,
            cx,
            {
                let want = want.clone();
                move |h| h.watch(&want).map(Arc::new)
            },
            move |tree: &mut FileTree, result: std::io::Result<Arc<WatchSub>>, cx| {
                if !authority.is_current(tree, cx) {
                    return;
                }
                let Some((events, retry)) =
                    tree.finish_watch_open(result, opened_host, &opened_with)
                else {
                    return;
                };
                tree.apply_watched_fs_events(host_id, &opened_with, cx);
                let watched_host = tree.watch_host.clone();
                cx.spawn(async move |tree, cx| {
                    while let Ok(batch) = events.recv().await {
                        let ok = tree.update(cx, |tree, cx| {
                            if !authority.is_current(tree, cx) {
                                return false;
                            }
                            let Some(host) = watched_host.clone() else {
                                return false;
                            };
                            let _ = tree.events_tx.try_send((host, batch));
                            true
                        });
                        if !matches!(ok, Ok(true)) {
                            break;
                        }
                    }
                })
                .detach();
                if retry {
                    let want = tree.watched.clone();
                    let Some(host) = HostRegistry::lookup(cx, tree.view.host) else {
                        return;
                    };
                    tree.sync_watch(host, want, cx);
                }
            },
        );
    }

    /// The watcher's own `set_dirs` retarget completed: what it now covers is
    /// exactly `watched`, so any cached listing under it may be stale.
    fn apply_watched_fs_events(
        &mut self,
        host: HostId,
        paths: &HashSet<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        cx.emit(FileTreeEvent::FsEvents {
            host,
            paths: paths.clone(),
        });
    }

    pub(crate) fn request_loads(
        &mut self,
        host: &SharedHost,
        roots: &[PathBuf],
        expanded: &HashSet<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        for root in roots {
            self.request_load(host, root.clone(), root.clone(), cx);
            for dir in expanded {
                if dir.starts_with(root) {
                    self.request_load(host, dir.clone(), root.clone(), cx);
                }
            }
        }
    }

    fn request_load(
        &mut self,
        host: &SharedHost,
        dir: PathBuf,
        root: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let id = host.id();
        let key: DirKey = (id, dir.clone());
        let current = self.children.get(id, &dir).is_some() && !self.stale.contains(&key);
        if current || !self.loads.begin(key.clone()) {
            return;
        }
        self.spawn_load(host, dir, root, cx);
    }

    fn spawn_load(
        &mut self,
        host: &SharedHost,
        dir: PathBuf,
        root: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let id = host.id();
        let key: DirKey = (id, dir.clone());
        #[cfg(test)]
        let landing_host = InstanceTicket::of(host);
        let authority = self.read_authority(host);
        HostOps::run(
            host.clone(),
            cx,
            {
                let dir = dir.clone();
                let root = root.clone();
                move |h| {
                    let listing = h.read_dir(&dir, Some(&root));
                    let readable = listing.is_ok();
                    let entries = listing
                        .unwrap_or_default()
                        .into_iter()
                        .map(|e| TreeEntry {
                            path: h.join(&dir, &e.name),
                            name: e.name,
                            is_dir: e.is_dir,
                            ignored: e.ignored,
                        })
                        .collect::<Vec<_>>();
                    (readable, entries)
                }
            },
            move |tree: &mut FileTree, (readable, entries), cx| {
                #[cfg(test)]
                tree.read_probe.record(ReadKind::Directory, landing_host);
                if !authority.is_current(tree, cx) {
                    return;
                }
                let host = tree.active_host(cx);
                let landed = tree.finish_listing(
                    &key,
                    dir.clone(),
                    readable,
                    entries,
                    host.as_ref().map(|host| host.id()),
                );
                if landed.changed {
                    cx.notify();
                }
                if !landed.superseded {
                    return;
                }
                if let Some(host) = host {
                    tree.spawn_load(&host, dir, root, cx);
                }
            },
        );
    }

    fn land_load(
        &mut self,
        key: &DirKey,
        id: HostId,
        dir: PathBuf,
        entries: Vec<TreeEntry>,
    ) -> Landed {
        let changed = self.children.get(id, &dir) != Some(&entries);
        if changed {
            self.invalidate_rows();
        }
        let superseded = land_listing(
            &mut self.loads,
            &mut self.children,
            &mut self.stale,
            key,
            id,
            dir,
            entries,
        );
        Landed {
            superseded,
            changed,
        }
    }

    fn sync_search(
        &mut self,
        host: HostId,
        query: &str,
        roots: &[PathBuf],
        cx: &mut Context<Self>,
    ) {
        if !self
            .search
            .context
            .as_ref()
            .is_some_and(|(id, held)| *id == host && held == roots)
        {
            self.search.restart();
            self.search.hits.clear();
            self.search.context = Some((host, roots.to_vec()));
            self.invalidate_rows();
        }
        let before = self.search.generation;
        let generation = self.search.retarget(query, self.show_hidden);
        if before != self.search.generation {
            self.invalidate_rows();
        }
        let Some(generation) = generation else { return };
        let show_hidden = self.show_hidden;
        let (query, roots) = (query.to_string(), roots.to_vec());
        cx.spawn(async move |tree, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let _ = tree.update(cx, |tree, cx| {
                if !tree.search_is_current(generation) {
                    return;
                }
                let Some(host) = HostRegistry::lookup(cx, host) else {
                    return;
                };
                if tree.sync_host(&host) {
                    cx.emit(FileTreeEvent::HostRebound);
                }
                if !tree.search_is_current(generation) {
                    return;
                }
                #[cfg(test)]
                let landing_host = InstanceTicket::of(&host);
                let authority = tree.read_authority(&host);
                HostOps::run(
                    host,
                    cx,
                    move |h| {
                        // `(ok, hits)` the way `spawn_load` reports a listing:
                        // a search the host refused is not a search with no
                        // hits, and the column has to be able to tell them
                        // apart before it says "Nothing matches".
                        let found =
                            h.search(&roots, &query, SEARCH_LIMIT, SEARCH_MAX_DIRS, show_hidden);
                        let ok = found.is_ok();
                        let hits = found
                            .unwrap_or_default()
                            .into_iter()
                            .map(|hit| TreeEntry {
                                name: hit.name,
                                path: hit.path,
                                is_dir: hit.is_dir,
                                ignored: hit.ignored,
                            })
                            .collect::<Vec<_>>();
                        (ok, hits)
                    },
                    move |tree: &mut FileTree, (ok, hits), cx| {
                        #[cfg(test)]
                        tree.read_probe.record(ReadKind::Names, landing_host);
                        if !authority.is_current(tree, cx) {
                            return;
                        }
                        if tree.finish_search(generation, ok, hits) {
                            cx.notify();
                        }
                    },
                );
            });
        })
        .detach();
    }

    pub(crate) fn visible_rows(
        &self,
        host: HostId,
        roots: &[PathBuf],
        expanded: &HashSet<PathBuf>,
    ) -> Vec<TreeRow> {
        let mut rows = Vec::new();
        for root in roots {
            let name = root
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| root.display().to_string());
            rows.push(TreeRow {
                entry: TreeEntry {
                    name,
                    path: root.clone(),
                    is_dir: true,
                    ignored: false,
                },
                depth: 0,
                is_root: true,
                expanded: true,
                note: None,
            });
            self.flatten_dir(host, root, 1, expanded, &mut rows);
        }
        rows
    }

    fn flatten_dir(
        &self,
        host: HostId,
        dir: &Path,
        depth: usize,
        expanded: &HashSet<PathBuf>,
        out: &mut Vec<TreeRow>,
    ) {
        let Some(entries) = self.children.get(host, &dir.to_path_buf()) else {
            out.push(self.note_row(host, dir, depth, None));
            return;
        };
        let mut shown = 0usize;
        for e in entries {
            if !self.show_hidden && e.name.starts_with('.') {
                continue;
            }
            shown += 1;
            let is_expanded = e.is_dir && expanded.contains(&e.path);
            out.push(TreeRow {
                entry: e.clone(),
                depth,
                is_root: false,
                expanded: is_expanded,
                note: None,
            });
            if is_expanded {
                self.flatten_dir(host, &e.path, depth + 1, expanded, out);
            }
        }
        if shown == 0 {
            out.push(self.note_row(host, dir, depth, Some(entries.len())));
        }
    }

    /// Why an expanded directory drew no children. `landed` is the number of
    /// entries the listing actually returned, or `None` when nothing has landed
    /// yet — that is the difference between "empty" and "still working".
    fn note_row(&self, host: HostId, dir: &Path, depth: usize, landed: Option<usize>) -> TreeRow {
        let key: DirKey = (host, dir.to_path_buf());
        let note = dir_note(self.unreadable.contains(&key), landed);
        TreeRow {
            entry: TreeEntry {
                name: String::new(),
                path: dir.to_path_buf(),
                is_dir: true,
                ignored: false,
            },
            depth,
            is_root: false,
            expanded: false,
            note: Some(note),
        }
    }

    pub(crate) fn invalidate_dir(&mut self, host: HostId, dir: &Path) -> bool {
        let key: DirKey = (host, dir.to_path_buf());
        let cached = self.children.get(host, dir).is_some();
        if cached {
            self.stale.insert(key.clone());
        }
        let pending = self.loads.is_pending(&key);
        self.loads.invalidate(&key);
        cached || pending
    }

    fn gitignore_reaches_tree(&self, host: HostId, paths: &HashSet<PathBuf>) -> bool {
        paths
            .iter()
            .filter(|p| p.file_name().is_some_and(|n| n == ".gitignore"))
            .filter_map(|p| p.parent())
            .any(|dir| {
                self.children
                    .keys()
                    .any(|(id, cached)| id == host && cached.starts_with(dir))
                    || self
                        .loads
                        .pending_keys()
                        .any(|(id, pending)| *id == host && pending.starts_with(dir))
            })
    }

    pub(crate) fn invalidate_all(&mut self) {
        self.stale
            .extend(self.children.keys().map(|(host, dir)| (host, dir.clone())));
        self.loads.invalidate_all();
        self.search.restart();
        self.invalidate_rows();
    }

    fn invalidate_repo_roots(&mut self) -> bool {
        let had = !self.repo_roots.is_empty() || !self.repo_root_loads.is_empty();
        self.repo_roots.clear();
        self.root_aliases.clear();
        self.repo_root_loads.invalidate_all();
        had
    }

    fn optimistic(
        &mut self,
        host: HostId,
        dir: &Path,
        op: &TreeWrite,
        target: &TreeEntry,
    ) -> Option<Vec<TreeEntry>> {
        self.loads.invalidate(&(host, dir.to_path_buf()));
        self.invalidate_rows();
        optimistic_write(&mut self.children, host, dir, op, target)
    }

    fn rollback(&mut self, host: HostId, dir: &Path, before: Option<Vec<TreeEntry>>) {
        self.invalidate_rows();
        rollback_write(&mut self.children, host, dir, before)
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Inline inputs are descendants of this container, but their Enter,
        // selection and navigation keys must never activate a tree row too.
        // In particular, Enter must not collapse the create destination before
        // the input's PressEnter finishes creating its child.
        if !self.focus_handle.is_focused(window) {
            return;
        }
        if self.command_key(ev, window, cx) {
            cx.stop_propagation();
            return;
        }
        let host = self.view.host;
        // Placeholder rows explain an absence; they are not files, so the
        // cursor must not be able to land on one.
        let roots = self.roots.clone();
        let expanded = self.expanded.clone();
        let searching = self.view.searching;
        let rows = self.logical_rows(host, &roots, &expanded, searching);
        if rows.is_empty() {
            return;
        }
        let sel_ix = self.selected.cursor(host).and_then(|s| {
            rows.iter()
                .position(|r| r.note.is_none() && r.entry.path == s)
        });
        let key = ev.keystroke.key.as_str();
        match key {
            "up" | "down" => {
                let next = match (sel_ix, key) {
                    (None, _) => rows.iter().position(|r| r.note.is_none()),
                    (Some(i), "up") => rows[..i].iter().rposition(|r| r.note.is_none()).or(Some(i)),
                    (Some(i), _) => rows[i + 1..]
                        .iter()
                        .position(|r| r.note.is_none())
                        .map(|n| i + 1 + n)
                        .or(Some(i)),
                };
                let Some(next) = next else { return };
                let path = rows[next].entry.path.clone();
                selection::click(
                    &mut self.selected,
                    host,
                    &path,
                    false,
                    ev.keystroke.modifiers.shift,
                    &rows,
                );
                self.reveal = Some((path, crate::ui::right_panel::TREE_REVEAL_RENDERS));
                cx.emit(FileTreeEvent::ViewStateChanged);
                cx.notify();
            }
            "left" => {
                let Some(i) = sel_ix else { return };
                let row = &rows[i];
                let (path, is_dir, expanded_row, is_root) = (
                    row.entry.path.clone(),
                    row.entry.is_dir,
                    row.expanded,
                    row.is_root,
                );
                let parent_in_rows = path
                    .parent()
                    .is_some_and(|p| rows.iter().any(|r| r.entry.path == p));
                if is_dir && expanded_row && !is_root {
                    self.expanded.remove(&path);
                } else if parent_in_rows && let Some(parent) = path.parent() {
                    self.selected.single(host, parent.to_path_buf());
                }
                cx.emit(FileTreeEvent::ViewStateChanged);
                cx.notify();
            }
            "right" => {
                let Some(i) = sel_ix else { return };
                let row = &rows[i];
                if row.entry.is_dir && !row.expanded && !row.is_root {
                    let path = row.entry.path.clone();
                    self.expanded.insert(path);
                    cx.emit(FileTreeEvent::ViewStateChanged);
                    cx.notify();
                }
            }
            "enter" => {
                let Some(i) = sel_ix else { return };
                let (path, is_dir) = (rows[i].entry.path.clone(), rows[i].entry.is_dir);
                self.activate(&path, is_dir, window, cx);
            }
            _ => {}
        }
    }

    fn begin_edit(
        &mut self,
        edit_for: TreeEditKind,
        target: &Path,
        target_is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = match edit_for {
            TreeEditKind::Rename => target
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default(),
            _ => String::new(),
        };
        let input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder(match edit_for {
                TreeEditKind::NewFile => t(L10nKey::FileTreePlaceholderFileName),
                TreeEditKind::NewFolder => t(L10nKey::FileTreePlaceholderFolderName),
                TreeEditKind::Rename => t(L10nKey::FileTreePlaceholderNewName),
            });
            st.set_value(initial, window, cx);
            st
        });
        input.update(cx, |st, cx| st.focus(window, cx));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this: &mut FileTree, _input, ev, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.commit_edit(window, cx),
                InputEvent::Blur => this.cancel_edit(),
                _ => {}
            },
        );
        self.editing_subs = vec![sub];
        let host_dir = if target_is_dir {
            target.to_path_buf()
        } else {
            target.parent().unwrap_or(target).to_path_buf()
        };
        if !matches!(edit_for, TreeEditKind::Rename) {
            self.expanded.insert(host_dir.clone());
        }
        self.editing = Some(match edit_for {
            TreeEditKind::NewFile => TreeEdit::NewFile {
                dir: host_dir,
                input,
            },
            TreeEditKind::NewFolder => TreeEdit::NewFolder {
                dir: host_dir,
                input,
            },
            TreeEditKind::Rename => TreeEdit::Rename {
                path: target.to_path_buf(),
                input,
            },
        });
        cx.emit(FileTreeEvent::ViewStateChanged);
        cx.notify();
    }

    fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.editing.take() else {
            return;
        };
        self.editing_subs.clear();
        let name = edit.input().read(cx).value().trim().to_string();
        if name.is_empty() || name.contains('/') {
            cx.notify();
            return;
        }
        let Some(host) = self.active_host(cx) else {
            return;
        };
        let id = host.id();
        let dir = edit.host_dir().to_path_buf();
        let (new_path, is_dir, op): (PathBuf, bool, TreeWrite) = match &edit {
            TreeEdit::NewFile { dir, .. } => (host.join(dir, &name), false, TreeWrite::NewFile),
            TreeEdit::NewFolder { dir, .. } => (host.join(dir, &name), true, TreeWrite::NewFolder),
            TreeEdit::Rename { path, .. } => {
                let was_dir = self
                    .children
                    .get(id, &dir)
                    .and_then(|entries| entries.iter().find(|e| e.path == *path))
                    .is_some_and(|e| e.is_dir);
                let parent = path.parent().unwrap_or(path);
                (
                    host.join(parent, &name),
                    was_dir,
                    TreeWrite::Rename { from: path.clone() },
                )
            }
        };

        let row = TreeEntry {
            name: name.clone(),
            path: new_path.clone(),
            is_dir,
            ignored: false,
        };
        let rollback = self.optimistic(id, &dir, &op, &row);
        self.selected.single(id, new_path.clone());

        let target = new_path.clone();
        // The same gap `file_tree_delete` closed: on its own, "Permission
        // denied (os error 13)" says neither which file nor what was being
        // done to it, and those are the only two things worth knowing here.
        // A rename is named by the name it is leaving, which is the one still
        // on screen to find.
        let (context, failed_name) = match &edit {
            TreeEdit::Rename { path, .. } => (
                L10nKey::FileTreeRenameFailed,
                path.file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| name.clone()),
            ),
            _ => (L10nKey::FileTreeCreateFailed, name.clone()),
        };
        // A write dispatched before a reconnect must not land its tree
        // mutation, its editor retarget or its selection fix-up on the
        // adapter that replaced the one it was sent to.
        let authority = self.read_authority(&host);
        HostOps::run_in(
            host,
            window,
            cx,
            move |h| match &op {
                TreeWrite::NewFile => h.create_file_new(&target).map(|()| None),
                TreeWrite::NewFolder => h.create_dir(&target, false).map(|()| None),
                // Resolved on either side of the move, in the same trip: the
                // editor keys its buffers on canonical paths, and once the
                // rename lands the old one can no longer be resolved.
                TreeWrite::Rename { from } => {
                    let canon_from = h.canonicalize(from).unwrap_or_else(|_| from.clone());
                    h.rename(from, &target)?;
                    let canon_to = h.canonicalize(&target).unwrap_or_else(|_| target.clone());
                    Ok(Some((canon_from, canon_to)))
                }
                TreeWrite::Delete => h.remove(&target, is_dir).map(|()| None),
            },
            move |tree: &mut FileTree,
                  result: std::io::Result<Option<(PathBuf, PathBuf)>>,
                  window,
                  cx| {
                if !authority.is_current(tree, cx) {
                    return;
                }
                match tree.finish_write(id, &dir, result, rollback) {
                    Ok(moved) => {
                        if let Some((from, to)) = moved {
                            cx.emit(FileTreeEvent::PathMoved { host: id, from, to });
                        }
                        if matches!(edit, TreeEdit::NewFile { .. }) {
                            tree.open_file(&new_path, cx);
                        }
                    }
                    Err(e) => {
                        if tree.selected.cursor(id) == Some(&*new_path) {
                            tree.selected.remove_tree(id, &new_path);
                        }
                        cx.emit(FileTreeEvent::ViewStateChanged);
                        HostOps::notify_err(
                            window,
                            cx,
                            &t_fmt(context, &[("name", &failed_name)]),
                            &e,
                        );
                    }
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    pub(super) fn reveal_local_path(&self, path: &Path, cx: &mut App) {
        let native = lyrel_ui_base::path_display::native_separators(path);
        #[cfg(test)]
        if let Some(hook) = &self.reveal_hook {
            hook(&native);
            return;
        }
        cx.reveal_path(&native);
    }

    pub(super) fn cancel_transfer(&mut self, job_id: u64, cx: &mut Context<Self>) {
        if self.transfers.cancel(job_id) {
            cx.notify();
        }
    }

    /// Resolve which remote paths Download should fetch: if the clicked row is
    /// part of a multi-selection on this host, download all selected targets
    /// (deduplicating nested descendants); otherwise download just the clicked row.
    fn download_targets(&self, clicked: &Path) -> Vec<PathBuf> {
        if self.selected.contains(self.view.host, clicked) {
            let selected = self.targets(true);
            if !selected.is_empty() {
                return selected;
            }
        }
        vec![clicked.to_path_buf()]
    }

    /// Copy one or more selected paths of a remote tree into this machine's
    /// Downloads folder using streaming transfers beyond 63 MiB.
    fn download(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let targets = self.download_targets(path);
        let dir = self.resolved_download_dir();
        self.download_paths_to(targets, dir, window, cx);
    }

    pub(crate) fn download_paths_to(
        &mut self,
        sources: Vec<PathBuf>,
        download_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.active_host(cx) else {
            return;
        };
        self.download_paths_from_host(host, sources, download_dir, window, cx);
    }

    /// Stream one or more paths from an explicit `SharedHost` into `download_dir`
    /// with transfer-tray progress, cancellation, and click-to-reveal completion.
    pub(crate) fn download_paths_from_host(
        &mut self,
        host: SharedHost,
        sources: Vec<PathBuf>,
        download_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if sources.is_empty() {
            return;
        }
        let host_sep = host.separator();
        let label = match sources.as_slice() {
            [one] => lyrel_core::host::path::file_name(one, host_sep)
                .unwrap_or_else(|| one.display().to_string()),
            many => format!(
                "{} (+{})",
                lyrel_core::host::path::file_name(&many[0], host_sep)
                    .unwrap_or_else(|| many[0].display().to_string()),
                many.len() - 1
            ),
        };
        let (job_id, cancel) = self
            .transfers
            .start(transfers::FileTransferKind::Download, label.clone());
        let (prog_tx, prog_rx) = smol::channel::unbounded::<file_copy::TransferProgress>();
        cx.spawn_in(window, async move |tree, cx| {
            while let Ok(mut update) = prog_rx.recv().await {
                while let Ok(newer) = prog_rx.try_recv() {
                    update = newer;
                }
                let ok = tree.update(cx, |this, cx| {
                    this.transfers.update_progress(job_id, update);
                    cx.notify();
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.notify();

        let expected_host = host.clone();
        let dir_for_worker = download_dir.clone();
        HostOps::run_in(
            host,
            window,
            cx,
            move |h| {
                let mut emit = |p: file_copy::TransferProgress| {
                    let _ = prog_tx.try_send(p);
                };
                file_copy::download_paths_streaming(
                    h,
                    &sources,
                    &dir_for_worker,
                    &cancel,
                    &mut emit,
                )
            },
            move |tree: &mut FileTree, result: std::io::Result<Vec<PathBuf>>, window, cx| {
                let still_current = HostRegistry::lookup(cx, expected_host.id())
                    .is_some_and(|live| Arc::ptr_eq(&live, &expected_host));
                if !still_current {
                    tree.transfers.remove(job_id);
                    cx.notify();
                    return;
                }
                match result {
                    Ok(landed) => {
                        let reveal_target = if landed.len() == 1 {
                            landed[0].clone()
                        } else {
                            download_dir.clone()
                        };
                        tree.transfers
                            .finish_done(job_id, Some(reveal_target.clone()));
                        let display_path =
                            lyrel_ui_base::path_display::native_separators(&reveal_target)
                                .display()
                                .to_string();
                        let message = if landed.len() == 1 {
                            t_fmt(L10nKey::FileTreeDownloaded, &[("path", &display_path)])
                        } else {
                            t_fmt(
                                L10nKey::FileTreeDownloadedMany,
                                &[("n", &landed.len().to_string()), ("path", &display_path)],
                            )
                        };
                        let tree_weak = cx.entity().downgrade();
                        let reveal_for_click = reveal_target.clone();
                        let on_click: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(move |_w, cx| {
                            if let Some(tree) = tree_weak.upgrade() {
                                tree.update(cx, |this, cx| {
                                    this.reveal_local_path(&reveal_for_click, cx);
                                });
                            } else {
                                cx.reveal_path(&lyrel_ui_base::path_display::native_separators(
                                    &reveal_for_click,
                                ));
                            }
                        });
                        #[cfg(test)]
                        {
                            tree.last_download_notice_click = Some(Rc::clone(&on_click));
                        }
                        let note = crate::ui::notification_history::Notification::info(message)
                            .on_click(move |_, window, cx| on_click(window, cx));
                        window.notify_app(note, cx);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                        tree.transfers.finish_cancelled(job_id);
                    }
                    Err(e) => {
                        tree.transfers
                            .finish_error(job_id, lyrel_ui_base::host_ops::explain_io(&e));
                        HostOps::notify_err(
                            window,
                            cx,
                            &t_fmt(L10nKey::FileTreeDownloadFailed, &[("name", &label)]),
                            &e,
                        );
                    }
                }
                cx.notify();
            },
        );
    }

    /// Open a local file or folder picker and upload the selected items into
    /// `target_dir` on the active remote host using streaming transfers.
    pub(crate) fn pick_upload(
        &mut self,
        directories: bool,
        target_dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prompt = t(if directories {
            L10nKey::SftpMenuUploadFolders
        } else {
            L10nKey::SftpMenuUploadFiles
        });
        let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: !directories,
            directories,
            multiple: true,
            prompt: Some(prompt.into()),
        });
        cx.spawn_in(window, async move |tree, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            if paths.is_empty() {
                return;
            }
            let _ = tree.update_in(cx, |this, window, cx| {
                this.copy_into(paths, target_dir, false, window, cx);
            });
        })
        .detach();
    }

    /// Copy what was dropped on the tree into `dir`.
    ///
    /// The drop is the whole gesture: the panel does not ask where to put the
    /// files, it puts them where the cursor was. The one question it does ask
    /// is about replacing something already there, and that question is asked
    /// before anything has been written.
    pub(crate) fn drop_paths(
        &mut self,
        sources: Vec<PathBuf>,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.copy_into(sources, dir, false, window, cx);
    }

    pub(crate) fn drop_remote_path(
        &mut self,
        drag: &RemotePathDrag,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(destination) = self.active_host(cx) else {
            return;
        };
        let Some(source) = HostRegistry::lookup(cx, drag.host) else {
            return;
        };
        self.copy_between(
            CopyEnds {
                from: source,
                to: destination,
            },
            vec![drag.path.clone()],
            dir,
            false,
            window,
            cx,
        );
    }

    fn copy_into(
        &mut self,
        sources: Vec<PathBuf>,
        dir: PathBuf,
        overwrite: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if sources.is_empty() {
            return;
        }
        let Some(host) = self.active_host(cx) else {
            return;
        };
        self.copy_between(
            CopyEnds {
                from: HostRegistry::local(cx),
                to: host,
            },
            sources,
            dir,
            overwrite,
            window,
            cx,
        );
    }

    /// Copy `sources` from `ends.from` into `dir` on `ends.to`, asking before
    /// replacing anything that is already there.
    pub(crate) fn copy_between(
        &mut self,
        ends: CopyEnds,
        sources: Vec<PathBuf>,
        dir: PathBuf,
        overwrite: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let CopyEnds {
            from: source,
            to: host,
        } = ends;
        let id = host.id();
        let asked_for = sources.clone();
        let target = dir.clone();
        let replace_ends = CopyEnds {
            from: source.clone(),
            to: host.clone(),
        };
        // Track streaming progress and cancellation in the transfer tray when
        // uploading from local to a remote host (or copying across hosts).
        let track_transfer = source.id() != host.id() && !host.id().is_local();
        let transfer = track_transfer.then(|| {
            let src_sep = source.separator();
            let label = match sources.as_slice() {
                [one] => lyrel_core::host::path::file_name(one, src_sep)
                    .unwrap_or_else(|| one.display().to_string()),
                many if !many.is_empty() => format!(
                    "{} (+{})",
                    lyrel_core::host::path::file_name(&many[0], src_sep)
                        .unwrap_or_else(|| many[0].display().to_string()),
                    many.len() - 1
                ),
                _ => String::new(),
            };
            let (job_id, cancel) = self
                .transfers
                .start(transfers::FileTransferKind::Upload, label);
            let (prog_tx, prog_rx) = smol::channel::unbounded::<file_copy::TransferProgress>();
            cx.spawn_in(window, async move |tree, cx| {
                while let Ok(mut update) = prog_rx.recv().await {
                    while let Ok(newer) = prog_rx.try_recv() {
                        update = newer;
                    }
                    let ok = tree.update(cx, |this, cx| {
                        this.transfers.update_progress(job_id, update);
                        cx.notify();
                    });
                    if ok.is_err() {
                        break;
                    }
                }
            })
            .detach();
            cx.notify();
            (job_id, cancel, prog_tx)
        });
        let job_id = transfer.as_ref().map(|(id, _, _)| *id);
        let worker_cancel = transfer
            .as_ref()
            .map(|(_, c, _)| c.clone())
            .unwrap_or_default();
        let worker_tx = transfer.map(|(_, _, tx)| tx);

        // A copy that outlived its connection must not land its invalidation,
        // its replace prompt or its error toast on the adapter that replaced
        // the one it was sent to.
        let authority = self.read_authority(&host);
        HostOps::run_in(
            host,
            window,
            cx,
            move |h| {
                let mut emit = |p: file_copy::TransferProgress| {
                    if let Some(tx) = &worker_tx {
                        let _ = tx.try_send(p);
                    }
                };
                file_copy::copy_between_hosts_streaming(
                    source.as_ref(),
                    h,
                    &sources,
                    &target,
                    overwrite,
                    &worker_cancel,
                    &mut emit,
                )
            },
            move |tree: &mut FileTree, report: file_copy::DropReport, window, cx| {
                if !authority.is_current(tree, cx) {
                    if let Some(job_id) = job_id {
                        tree.transfers.remove(job_id);
                    }
                    cx.notify();
                    return;
                }
                tree.copied_into(id, &dir, &report);
                if let Some(job_id) = job_id {
                    if !report.conflicts.is_empty() {
                        tree.transfers.remove(job_id);
                    } else if report
                        .errors
                        .iter()
                        .any(|(_, e)| e.kind() == std::io::ErrorKind::Interrupted)
                    {
                        tree.transfers.finish_cancelled(job_id);
                    } else if let Some((_, e)) = report.errors.first() {
                        tree.transfers
                            .finish_error(job_id, lyrel_ui_base::host_ops::explain_io(e));
                    } else {
                        tree.transfers.finish_done(job_id, None);
                    }
                }
                if !report.conflicts.is_empty() {
                    tree.confirm_replace(
                        replace_ends,
                        asked_for,
                        dir,
                        report.conflicts,
                        window,
                        cx,
                    );
                }
                let non_cancel_errors: Vec<_> = report
                    .errors
                    .iter()
                    .filter(|(_, e)| e.kind() != std::io::ErrorKind::Interrupted)
                    .collect();
                if let Some((name, e)) = non_cancel_errors.first() {
                    // One notification for the drop, not one per file: a folder
                    // of unreadable files would otherwise bury the screen.
                    let context = match non_cancel_errors.len() {
                        1 => t_fmt(L10nKey::FileDropFailed, &[("name", name)]),
                        n => t_fmt(
                            L10nKey::FileDropFailedMany,
                            &[("name", name), ("n", &(n - 1).to_string())],
                        ),
                    };
                    HostOps::notify_err(window, cx, &context, e);
                }
                cx.notify();
            },
        );
    }

    fn confirm_replace(
        &mut self,
        ends: CopyEnds,
        sources: Vec<PathBuf>,
        dir: PathBuf,
        conflicts: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = match conflicts.as_slice() {
            [one] => t_fmt(L10nKey::FileDropReplaceTitle, &[("name", one)]),
            many => t_fmt(
                L10nKey::FileDropReplaceManyTitle,
                &[("n", &many.len().to_string())],
            ),
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(t(L10nKey::FileDropReplaceBody)),
            &crate::ui::confirm_answers(t(L10nKey::FileDropReplace), t(L10nKey::Cancel)),
            cx,
        );
        cx.spawn_in(window, async move |tree, cx| {
            let Ok(0) = answer.await else { return };
            let _ = tree.update_in(cx, |tree, window, cx| {
                tree.copy_between(ends, sources, dir, true, window, cx);
            });
        })
        .detach();
    }
}

impl gpui_kit::Render for FileTree {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.bridge_render_seq = self.bridge_render_seq.wrapping_add(1);
        // Expand first: newly opened ancestors belong to this frame's
        // projection. The reveal has to open its ancestors here rather than
        // where it was asked for: the roots above may only have just landed,
        // and a row whose parent is still collapsed is a row `visible_rows`
        // will not produce and the scroll below will never find.
        if let Some((path, _)) = self.reveal.clone()
            && self.expand_ancestors(&path)
        {
            cx.emit(FileTreeEvent::ViewStateChanged);
        }
        let (roots, expanded) = (self.roots.clone(), self.expanded.clone());
        let query = self.view.query.clone();
        let host = self.view.active_host.clone();
        let host_id = self.view.host;
        if let Some(host) = host.clone() {
            self.sync_watch_to_view(host, cx);
        }
        self.sync_search(host_id, &query, &roots, cx);
        let searching = self.view.searching;
        if !searching && let Some(host) = &host {
            self.request_loads(host, &roots, &expanded, cx);
        }
        let logical = self.logical_rows(host_id, &roots, &expanded, searching);
        let mut disclosure_map = std::collections::HashMap::new();
        if searching {
            self.active_disclosures.clear();
            self.prev_expanded = expanded.clone();
        } else {
            let prev_expanded = std::mem::replace(&mut self.prev_expanded, expanded.clone());
            for dir in expanded.symmetric_difference(&prev_expanded) {
                self.active_disclosures.insert(dir.clone());
            }
            if !self.active_disclosures.is_empty() {
                let dir_depths: std::collections::HashMap<PathBuf, usize> = logical
                    .iter()
                    .filter(|r| r.note.is_none() && r.entry.is_dir && !r.is_root)
                    .map(|r| (r.entry.path.clone(), r.depth))
                    .collect();
                let candidates: Vec<PathBuf> = self.active_disclosures.iter().cloned().collect();
                for dir in candidates {
                    let Some(&depth) = dir_depths.get(&dir) else {
                        self.active_disclosures.remove(&dir);
                        continue;
                    };
                    let was_expanded = prev_expanded.contains(&dir);
                    let is_expanded = expanded.contains(&dir);
                    let mut child_rows = Vec::new();
                    self.flatten_dir(host_id, &dir, depth + 1, &expanded, &mut child_rows);
                    let total_rows = child_rows.len();
                    let disclosure_id = SharedString::from(format!(
                        "file-tree-disclosure-{}-{:?}-{}",
                        self.disclosure_epoch,
                        host_id,
                        dir.display()
                    ));
                    let state = crate::ui::tree_disclosure::sample_from(
                        disclosure_id,
                        was_expanded,
                        is_expanded,
                        total_rows,
                        window,
                        cx,
                    );
                    if state.animating {
                        child_rows.truncate(MAX_ANIMATED_DISCLOSURE_ROWS);
                        disclosure_map.insert(
                            dir,
                            viewport::DirDisclosure {
                                state,
                                rows: child_rows,
                            },
                        );
                    } else {
                        self.active_disclosures.remove(&dir);
                    }
                }
            }
        }
        let contents = Rc::clone(&self.view.contents);
        let rows = self.sync_tree_layout(
            Rc::clone(&logical),
            contents,
            searching,
            &disclosure_map,
            cx,
        );
        let disclosures = Rc::new(disclosure_map);
        if self.list.is_scrollbar_dragging() {
            self.reveal = None;
        }
        if let Some((path, left)) = self.reveal.clone() {
            let ix = rows.iter().position(|row| matches!(row,
                PresentedRow::Tree(n) if logical[*n].note.is_none() && logical[*n].entry.path == path));
            if let Some(ix) = ix {
                if self.geometry.is_some() {
                    self.list.scroll_to_reveal_item(ix);
                } else {
                    self.list.scroll_to(gpui_kit::ListOffset {
                        item_ix: ix,
                        offset_in_item: px(0.),
                    });
                }
                // ListState can locate unpainted rows using its size estimate;
                // a found logical row needs only one reveal, never a scroll lock.
                self.reveal = None;
            } else {
                self.reveal = left.checked_sub(1).map(|left| (path, left));
            }
        }
        let tree = cx.entity().downgrade();
        let render_row = Rc::clone(&self.view.render_content_row);
        let list = gpui_kit::list(self.list.clone(), move |ix, window, cx| {
            tree.update(cx, |this, cx| {
                let child = match &rows[ix] {
                    PresentedRow::Tree(n) => {
                        let row = &logical[*n];
                        let deco = row_decoration(&this.view.decor, &row.entry);
                        let progress = if row.is_root {
                            1.0
                        } else if let Some(disc) = disclosures.get(&row.entry.path) {
                            disc.state.progress
                        } else if row.expanded {
                            1.0
                        } else {
                            0.0
                        };
                        v_flex()
                            .children(this.render_tree_row(row, deco, progress, window, cx))
                            .into_any_element()
                    }
                    PresentedRow::Disclosure { dir, .. } => {
                        if let Some(disc) = disclosures.get(dir) {
                            let mut sub = v_flex();
                            for child_row in &disc.rows {
                                let deco = row_decoration(&this.view.decor, &child_row.entry);
                                let progress = if child_row.is_root {
                                    1.0
                                } else if let Some(nested) = disclosures.get(&child_row.entry.path)
                                {
                                    nested.state.progress
                                } else if child_row.expanded {
                                    1.0
                                } else {
                                    0.0
                                };
                                sub = sub.children(
                                    this.render_tree_row(child_row, deco, progress, window, cx),
                                );
                            }
                            let natural_h = disc.rows.len() as f32 * TREE_ROW_H;
                            let subtree_id =
                                SharedString::from(format!("tree-subtree-{}", dir.display()));
                            crate::ui::tree_disclosure::wrap_children(
                                subtree_id, disc.state, natural_h, sub,
                            )
                        } else {
                            div().into_any_element()
                        }
                    }
                    PresentedRow::Names(found) => search_section_heading(
                        t(L10nKey::PanelFilesNameMatches),
                        Some(found.to_string()),
                        cx,
                    ),
                    PresentedRow::Contents(row) => render_row(row, cx),
                    PresentedRow::Gap => div().h(px(SEARCH_SECTION_GAP)).into_any_element(),
                    PresentedRow::Blank => div()
                        .px(px(ROW_INSET))
                        .py_4()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t(L10nKey::OpenFileFromTree))
                        .into_any_element(),
                };
                // List owns scrolling; each measured item owns horizontal inset.
                div().px(px(CONTENT_INSET)).child(child).into_any_element()
            })
            .unwrap_or_else(|_| div().into_any_element())
        })
        .size_full()
        .pb(px(TREE_PAD_BOTTOM));
        let tree = cx.entity().downgrade();
        let font = cx.theme().font_family.clone();
        let previous_geometry = self.geometry.clone();
        let geometry = gpui_kit::canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let key = (bounds.size.width, window.rem_size(), font.clone());
                if previous_geometry.as_ref() == Some(&key) {
                    return;
                }
                let tree = tree.clone();
                cx.defer(move |cx| {
                    let _ = tree.update(cx, |tree, cx| {
                        if tree.geometry.as_ref() != Some(&key) {
                            tree.geometry = Some(key);
                            // GPUI invalidates sizes when width changes. Seed lazy
                            // extents again after that layout; never measure_all.
                            tree.list.remeasure();
                            tree.list.clone().with_uniform_item_height(px(TREE_ROW_H));
                            cx.notify();
                        }
                    });
                });
            },
        )
        .absolute()
        .inset_0();
        let root_for_drop = roots.first().cloned();
        let column = v_flex()
            .id("right-panel-tree-rows")
            .relative()
            .flex_1()
            .min_h_0()
            .map(|column| {
                #[cfg(test)]
                {
                    use gpui_kit::test::TestSupportExt;
                    column.test_support()
                }
                #[cfg(not(test))]
                {
                    column
                }
            })
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.on_key_down(ev, window, cx);
            }))
            .child(list)
            .child(geometry)
            // Everything the rows do not cover — the gap below the last one,
            // and the whole column while the tree is still empty — belongs to
            // the top of the tree. A row under the cursor wins: gpui hands a
            // drop to the innermost target first, and it stops there.
            .when_some(root_for_drop, |d, root| {
                let remote_root = root.clone();
                d.drag_over::<ExternalPaths>(|s, _, _, cx| {
                    s.bg(cx.theme().drag_border.opacity(0.06))
                })
                .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                    this.drop_paths(paths.paths().to_vec(), root.clone(), window, cx);
                }))
                .drag_over::<RemotePathDrag>(|s, _, _, cx| {
                    s.bg(cx.theme().drag_border.opacity(0.06))
                })
                .on_drop(cx.listener(
                    move |this, drag: &RemotePathDrag, window, cx| {
                        this.drop_remote_path(drag, remote_root.clone(), window, cx);
                    },
                ))
            });
        let viewport_cell = self.bridge_viewport_bounds.clone();
        let tree_body = v_flex()
            .flex_1()
            .min_h_0()
            .size_full()
            .relative()
            .child(
                gpui_kit::canvas(
                    move |bounds, _window, _cx| viewport_cell.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(lyrel_ui_base::scrollbar::with_vertical_scrollbar(
                "right-panel-tree-scrollbar",
                column,
                &self.list,
            ));
        let tray = self.transfers.render(window, cx);
        v_flex()
            .flex_1()
            .min_h_0()
            .size_full()
            .child(tree_body)
            .children(tray)
    }
}

/// The row facts a context menu branches on: which path the menu is for,
/// what kind of entry that path is, and which local-only actions apply.
/// Everything the menu shows is derived from these five values at build time.
struct RowMenuContext<'a> {
    path: &'a Path,
    is_dir: bool,
    is_root: bool,
    show_hidden: bool,
    // The tree lists whatever host the workspace spawns on. Everything in the
    // menu goes through that host except the file-manager action, which only
    // knows this machine: over SSH it would hand Finder a path that is not
    // here — silently opening nothing, or the wrong thing if a local path
    // happens to collide.
    paths_are_local: bool,
    host_sep: char,
}

impl FileTree {
    fn render_tree_row(
        &self,
        row: &TreeRow,
        deco: RowDeco,
        chevron_progress: f32,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let path = row.entry.path.clone();
        let is_dir = row.entry.is_dir;
        let selected = self.selected.contains(self.view.host, &path);
        let muted = cx.theme().muted_foreground;
        let paths_are_local = self.view.host.is_local();
        let host_sep = self
            .active_host(cx)
            .map_or(std::path::MAIN_SEPARATOR, |h| h.separator());

        // A placeholder standing in for children that are not there. Not a
        // file, so it takes none of the row machinery below — no hover, no
        // selection, no context menu, no drag. It does take a drop: it is
        // drawn inside a folder and it is the only thing in an empty one, so
        // letting it fall through to the root would put files somewhere the
        // cursor never was.
        if let Some(note) = row.note {
            let (key, ink) = match note {
                TreeNote::Loading => (L10nKey::TreeDirLoading, muted),
                TreeNote::Empty => (L10nKey::TreeDirEmpty, muted),
                TreeNote::HiddenOnly => (L10nKey::TreeDirHiddenOnly, muted),
                TreeNote::Unreadable => (L10nKey::TreeDirUnreadable, cx.theme().danger),
                TreeNote::SearchCapped => (L10nKey::TreeSearchCapped, muted),
                TreeNote::SearchFailed => (L10nKey::TreeSearchFailed, cx.theme().danger),
            };
            return vec![
                h_flex()
                    // Aligned with the label column of a real row at this
                    // depth: ROW_INSET for the row's own inset, INDENT for the
                    // depth, then the width of the icon and its gap.
                    .pl(px(ROW_INSET + row.depth as f32 * INDENT + LABEL_LEAD))
                    .h(px(TREE_ROW_H))
                    .items_center()
                    .text_xs()
                    .italic()
                    .text_color(ink)
                    .child(match note {
                        TreeNote::SearchCapped => t_fmt(key, &[("n", &SEARCH_LIMIT.to_string())]),
                        _ => t(key).to_string(),
                    })
                    // Every note but the two search ones stands for a real
                    // directory, and carries its path; those stand for the rest
                    // of a search, or for one that never ran, and have nowhere
                    // to put anything.
                    .when(!path.as_os_str().is_empty(), |d| {
                        d.drag_over::<ExternalPaths>(|s, _, _, cx| {
                            s.bg(cx.theme().drag_border.opacity(0.14))
                        })
                        .on_drop(cx.listener({
                            let path = path.clone();
                            move |this, paths: &ExternalPaths, window, cx| {
                                this.drop_paths(paths.paths().to_vec(), path.clone(), window, cx);
                            }
                        }))
                        .drag_over::<RemotePathDrag>(|s, _, _, cx| {
                            s.bg(cx.theme().drag_border.opacity(0.14))
                        })
                        .on_drop(cx.listener({
                            let path = path.clone();
                            move |this, drag: &RemotePathDrag, window, cx| {
                                this.drop_remote_path(drag, path.clone(), window, cx);
                            }
                        }))
                    })
                    .into_any_element(),
            ];
        }

        let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().popover;
        let dirty = self
            .editor
            .as_ref()
            .and_then(|editor| editor.upgrade())
            .is_some_and(|editor| editor.read(cx).is_dirty(self.view.host, &path));

        let renaming = matches!(
            &self.editing,
            Some(TreeEdit::Rename { path: p, .. }) if *p == path
        );

        let icon = if row.is_root {
            IconName::FolderOpen
        } else if is_dir {
            if row.expanded {
                IconName::FolderOpen
            } else {
                IconName::Folder
            }
        } else {
            IconName::File
        };

        let label: AnyElement = if renaming {
            let input = self.editing.as_ref().unwrap().input().clone();
            Input::new(&input).xsmall().into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .text_ellipsis()
                .text_sm()
                .text_color(if selected {
                    gpui_kit::rgb(sf.text_selected).into()
                } else {
                    // Names are the tree's primary content, like sidebar titles.
                    cx.theme().sidebar_foreground
                })
                .when(selected, |d| d.font_weight(gpui_kit::FontWeight::MEDIUM))
                // Ignored entries recede — dimmer ink and a half-strength icon —
                // but stay upright: they are still files you can open.
                .when(row.entry.ignored, |d| d.text_color(muted))
                // Ordinary changes belong in the status badge. Only a conflict
                // should turn an entire filename into an attention signal.
                .when_some(deco.tint, |d, status| {
                    d.when(status == DecoStatus::Conflict, |d| {
                        d.text_color(status_color(status, cx))
                    })
                })
                .when(deco.strike, |d| d.line_through())
                .when(deco.bold, |d| d.font_weight(gpui_kit::FontWeight::SEMIBOLD))
                .when(row.is_root, |d| d.font_weight(gpui_kit::FontWeight::MEDIUM))
                .child(SharedString::from(row.entry.name.clone()))
                .into_any_element()
        };

        let chevron = is_dir
            .then(|| crate::ui::tree_disclosure::chevron(chevron_progress, px(CHEVRON_W), muted));
        let row_el = h_flex()
            .id(SharedString::from(format!("tree-{}", path.display())))
            .map(|row| {
                #[cfg(test)]
                {
                    use gpui_kit::test::TestSupportExt;
                    row.test_support()
                }
                #[cfg(not(test))]
                {
                    row
                }
            })
            .role(gpui_kit::Role::TreeItem)
            .aria_label(SharedString::from(
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string()),
            ))
            .aria_selected(selected)
            .when(is_dir, |r| r.aria_expanded(row.expanded))
            .items_center()
            .relative()
            .gap(px(TREE_GAP))
            .when(!is_dir, |d| {
                let rows = self.bridge_row_bounds.clone();
                let seq = self.bridge_render_seq;
                let row_path = path.clone();
                d.child(
                    gpui_kit::canvas(
                        move |bounds, _window, _cx| {
                            rows.borrow_mut().insert(row_path.clone(), (seq, bounds));
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
            })
            .h(px(TREE_ROW_H))
            .pl(px(ROW_INSET + row.depth as f32 * INDENT))
            .pr(px(ROW_INSET))
            .rounded(ROW_FILL_RADIUS)
            .cursor_pointer()
            .when(selected, |d| d.bg(gpui_kit::rgb(sf.selected)))
            .when(!selected, |d| d.hover(|s| s.bg(gpui_kit::rgb(sf.hover))))
            .child(
                div()
                    .flex_none()
                    .w(px(CHEVRON_W))
                    .flex()
                    .justify_center()
                    .children(chevron),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .justify_center()
                    .when(row.entry.ignored, |d| d.opacity(0.5))
                    .child(Icon::new(icon).size(px(ROW_GLYPH)).text_color(muted)),
            )
            .child(label)
            // A folder with work under it says so with one small dot in the
            // tint of the change — amber for ordinary edits, red for a
            // conflict — rather than a letter it cannot honestly carry.
            .when(is_dir && deco.tint.is_some(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .size(px(5.))
                        .rounded_full()
                        .bg(status_color(deco.tint.unwrap(), cx)),
                )
            })
            // Two indicators, two columns, two shapes. The dot is an unsaved
            // editor buffer and has nothing to do with git; keeping it round and
            // `warning` while the git letter sits in its own trailing cell is
            // what stops the two from ever being read as one.
            .when(dirty, |d| {
                d.child(
                    div()
                        .flex_none()
                        .size(px(6.))
                        .rounded_full()
                        .bg(cx.theme().warning),
                )
            })
            .when_some(deco.badge(), |d, (letter, status)| {
                d.child(git_badge(
                    letter,
                    status_color(status, cx),
                    &cx.theme().mono_font_family,
                ))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener({
                    let path = path.clone();
                    move |this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                        this.focus_handle.focus(window, cx);
                        this.select(&path, ev.modifiers, cx);
                        if !selection::primary_modifier(ev.modifiers) && !ev.modifiers.shift {
                            this.activate(&path, is_dir, window, cx);
                        }
                    }
                }),
            )
            // A row opens on the press, not the click, so it has no click
            // handler for assistive technology's "press" to reach. Give it
            // the same act directly, or VoiceOver could select a file and
            // never open it.
            .on_a11y_action(gpui_kit::AccessibleAction::Click, {
                let path = path.clone();
                let tree = cx.entity().downgrade();
                move |_, window, cx| {
                    let _ = tree.update(cx, |this, cx| {
                        this.focus_handle.focus(window, cx);
                        this.activate(&path, is_dir, window, cx);
                    });
                }
            })
            // A context menu preserves an existing multi-selection; an
            // unselected target becomes the sole selection without opening.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    let path = path.clone();
                    move |this, _, window, cx| {
                        this.focus_handle.focus(window, cx);
                        let host = this.view.host;
                        if !this.selected.contains(host, &path) {
                            this.selected.single(host, path.clone());
                            cx.emit(FileTreeEvent::ViewStateChanged);
                        }
                        cx.notify();
                    }
                }),
            )
            // A local tree's rows are this machine's files, as good as ones
            // dragged in from Finder, and every drop target takes them that
            // way. A remote tree's rows name files on the far machine: they
            // travel as their own type, so no target that reads, uploads or
            // pins local paths can mistake one for a file here.
            .map(|d| {
                let name = row.entry.name.clone();
                let ghost = move |cx: &mut App| {
                    let name = name.clone();
                    cx.new(|_| DragGhost { name })
                };
                match paths_are_local {
                    true => d.on_drag(
                        ExternalPaths(vec![path.clone()].into()),
                        move |_, _, _, cx| ghost(cx),
                    ),
                    false => d.on_drag(
                        RemotePathDrag {
                            host: self.view.host,
                            path: path.clone(),
                            is_dir,
                        },
                        move |_, _, _, cx| ghost(cx),
                    ),
                }
            })
            // The other direction: files dropped on this row are copied in.
            // A folder takes them itself; a file stands in for the folder it
            // is in, which is where "put it next to this one" lands.
            .drag_over::<ExternalPaths>(|s, _, _, cx| s.bg(cx.theme().drag_border.opacity(0.14)))
            .on_drop(cx.listener({
                let dir = match is_dir {
                    true => path.clone(),
                    false => lyrel_core::host::path::parent(&path, host_sep)
                        .unwrap_or_else(|| path.clone()),
                };
                move |this, paths: &ExternalPaths, window, cx| {
                    this.drop_paths(paths.paths().to_vec(), dir.clone(), window, cx);
                }
            }))
            .drag_over::<RemotePathDrag>(|s, _, _, cx| s.bg(cx.theme().drag_border.opacity(0.14)))
            .on_drop(cx.listener({
                let dir = match is_dir {
                    true => path.clone(),
                    false => lyrel_core::host::path::parent(&path, host_sep)
                        .unwrap_or_else(|| path.clone()),
                };
                move |this, drag: &RemotePathDrag, window, cx| {
                    this.drop_remote_path(drag, dir.clone(), window, cx);
                }
            }))
            .context_menu({
                let tree = cx.entity().downgrade();
                let path = path.clone();
                let is_root = row.is_root;
                let show_hidden = self.show_hidden;
                move |menu, _window, cx| {
                    Self::row_context_menu(
                        menu,
                        RowMenuContext {
                            path: &path,
                            is_dir,
                            is_root,
                            show_hidden,
                            paths_are_local,
                            host_sep,
                        },
                        &tree,
                        cx,
                    )
                }
            });

        let mut out: Vec<AnyElement> = vec![row_el.into_any_element()];

        if let Some(edit) = &self.editing {
            let host_matches = match edit {
                TreeEdit::NewFile { dir, .. } | TreeEdit::NewFolder { dir, .. } => *dir == path,
                TreeEdit::Rename { .. } => false,
            };
            if host_matches {
                let input = edit.input().clone();
                out.push(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .pl(px(ROW_INSET + (row.depth + 1) as f32 * INDENT))
                        .pr(px(ROW_INSET))
                        .py_0p5()
                        .child(Input::new(&input).xsmall())
                        .into_any_element(),
                );
            }
        }
        out
    }

    fn row_context_menu(
        menu: PopupMenu,
        row: RowMenuContext,
        tree: &gpui_kit::WeakEntity<Self>,
        cx: &App,
    ) -> PopupMenu {
        let RowMenuContext {
            path,
            is_dir,
            is_root,
            show_hidden,
            paths_are_local,
            host_sep,
        } = row;
        let mut menu = menu.min_w(px(200.));
        let p = path.to_path_buf();
        let can_delete = tree
            .upgrade()
            .is_some_and(|tree| !tree.read(cx).targets(false).is_empty());

        if !is_dir {
            menu = menu.item(
                PopupMenuItem::new(t(L10nKey::FileTreeContextOpen)).on_click({
                    let tree = tree.clone();
                    let p = p.clone();
                    move |_, _window, cx| {
                        let _ = tree.update(cx, |this, cx| this.open_file(&p, cx));
                    }
                }),
            );
            if lyrel_core::core::web::is_html_preview_path(&p) {
                menu = menu
                    .item(
                        PopupMenuItem::new(t(L10nKey::PanelOpenInBrowser)).on_click({
                            let tree = tree.clone();
                            let p = p.clone();
                            move |_, _window, cx| {
                                let _ = tree.update(cx, |this, cx| this.open_in_browser(&p, cx));
                            }
                        }),
                    )
                    .item(
                        PopupMenuItem::new(t(L10nKey::BrowserOpenExternal)).on_click({
                            let tree = tree.clone();
                            let p = p.clone();
                            move |_, _window, cx| {
                                let _ =
                                    tree.update(cx, |this, cx| this.open_in_system_browser(&p, cx));
                            }
                        }),
                    );
            }
        }
        if is_dir {
            menu = menu.item(
                PopupMenuItem::new(t(L10nKey::FileTreeContextCdHere)).on_click({
                    let tree = tree.clone();
                    let p = p.clone();
                    move |_, _window, cx| {
                        let _ = tree.update(cx, |this, cx| this.cd_here(&p, cx));
                    }
                }),
            );
            menu = menu.item(
                PopupMenuItem::new(t(L10nKey::FileTreeContextPinAsGroup)).on_click({
                    let tree = tree.clone();
                    let p = p.clone();
                    move |_, _window, cx| {
                        let _ = tree.update(cx, |this, cx| this.pin_folder(&p, cx));
                    }
                }),
            );
        }
        menu = menu
            .item(
                PopupMenuItem::new(t(L10nKey::FileTreeContextInsertPath)).on_click({
                    let tree = tree.clone();
                    let p = p.clone();
                    move |_, _window, cx| {
                        let _ = tree.update(cx, |this, cx| this.insert_path(&p, cx));
                    }
                }),
            )
            .item(
                PopupMenuItem::new(t(L10nKey::FileTreeContextAttachAgent)).on_click({
                    let tree = tree.clone();
                    let p = p.clone();
                    move |_, _window, cx| {
                        let _ = tree.update(cx, |this, cx| this.attach_to_agent(&p, cx));
                    }
                }),
            )
            .separator()
            .item(
                PopupMenuItem::new(t(L10nKey::FileTreeContextNewFile)).on_click({
                    let tree = tree.clone();
                    let p = p.clone();
                    move |_, window, cx| {
                        let _ = tree.update(cx, |this, cx| {
                            this.begin_edit(TreeEditKind::NewFile, &p, is_dir, window, cx)
                        });
                    }
                }),
            )
            .item(
                PopupMenuItem::new(t(L10nKey::FileTreeContextNewFolder)).on_click({
                    let tree = tree.clone();
                    let p = p.clone();
                    move |_, window, cx| {
                        let _ = tree.update(cx, |this, cx| {
                            this.begin_edit(TreeEditKind::NewFolder, &p, is_dir, window, cx)
                        });
                    }
                }),
            );

        if !is_root {
            menu = menu.item(
                PopupMenuItem::new(t(L10nKey::FileTreeContextRename)).on_click({
                    let tree = tree.clone();
                    let p = p.clone();
                    move |_, window, cx| {
                        let _ = tree.update(cx, |this, cx| {
                            this.begin_edit(TreeEditKind::Rename, &p, is_dir, window, cx)
                        });
                    }
                }),
            );
        }

        menu = menu
            .separator()
            .item(PopupMenuItem::new(t(L10nKey::AppMenuCopy)).on_click({
                let tree = tree.clone();
                move |_, _window, cx| {
                    let _ = tree.update(cx, |this, cx| this.copy_selected(cx));
                }
            }))
            .item(
                PopupMenuItem::new(t(L10nKey::AppMenuPaste))
                    .disabled(!Self::can_paste(cx))
                    .on_click({
                        let tree = tree.clone();
                        let target = p.clone();
                        move |_, window, cx| {
                            let _ = tree.update(cx, |this, cx| {
                                this.paste(Some((target.clone(), is_dir)), window, cx)
                            });
                        }
                    }),
            );

        menu = menu.separator().item(
            PopupMenuItem::new(t(L10nKey::FileTreeContextCopyPath)).on_click({
                // Only a path on this machine gets re-spelled: a remote
                // host's paths are already native over there, and giving
                // them this OS's separators would copy something that names
                // nothing on either machine.
                let text = match paths_are_local {
                    true => lyrel_ui_base::path_display::native_separators(&p)
                        .display()
                        .to_string(),
                    false => p.display().to_string(),
                };
                move |_, _window, cx| {
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.clone()));
                }
            }),
        );
        if paths_are_local {
            menu = menu.item(
                PopupMenuItem::new(crate::ui::right_panel::reveal_label()).on_click({
                    let p = p.clone();
                    move |_, _window, cx| {
                        cx.reveal_path(&lyrel_ui_base::path_display::native_separators(&p));
                    }
                }),
            );
        } else {
            // Reveal's place on a remote tree: the path is not here to show in
            // Finder, so the item that makes sense is the one that brings it
            // here — a folder comes down recursively. A local path is already
            // on this machine and gets Reveal.
            let upload_dir = if is_dir {
                p.clone()
            } else {
                lyrel_core::host::path::parent(&p, host_sep).unwrap_or_else(|| p.clone())
            };
            menu = menu
                .item(PopupMenuItem::new(t(L10nKey::Download)).on_click({
                    let tree = tree.clone();
                    let p = p.clone();
                    move |_, window, cx| {
                        let _ = tree.update(cx, |this, cx| this.download(&p, window, cx));
                    }
                }))
                .item(
                    PopupMenuItem::new(t(L10nKey::SftpMenuUploadFiles)).on_click({
                        let tree = tree.clone();
                        let dir = upload_dir.clone();
                        move |_, window, cx| {
                            let _ = tree.update(cx, |this, cx| {
                                this.pick_upload(false, dir.clone(), window, cx)
                            });
                        }
                    }),
                )
                .item(
                    PopupMenuItem::new(t(L10nKey::SftpMenuUploadFolders)).on_click({
                        let tree = tree.clone();
                        let dir = upload_dir;
                        move |_, window, cx| {
                            let _ = tree.update(cx, |this, cx| {
                                this.pick_upload(true, dir.clone(), window, cx)
                            });
                        }
                    }),
                );
        }

        menu = menu.separator().item(dotfiles_menu_item(show_hidden, tree));

        if can_delete {
            menu = menu
                .separator()
                .item(PopupMenuItem::new(t(L10nKey::Delete)).danger().on_click({
                    let tree = tree.clone();
                    move |_, window, cx| {
                        let _ = tree.update(cx, |this, cx| this.delete_selected(window, cx));
                    }
                }));
        }
        menu
    }
}

fn dotfiles_menu_item(show_hidden: bool, tree: &gpui_kit::WeakEntity<FileTree>) -> PopupMenuItem {
    let tree = tree.clone();
    PopupMenuItem::new(if show_hidden {
        t(L10nKey::FileTreeContextHideDotfiles)
    } else {
        t(L10nKey::FileTreeContextShowDotfiles)
    })
    .on_click(move |_, _window, cx| {
        let _ = tree.update(cx, |this, cx| {
            this.show_hidden = !this.show_hidden;
            cx.notify();
        });
    })
}

#[derive(Clone, Copy, PartialEq)]
enum TreeEditKind {
    NewFile,
    NewFolder,
    Rename,
}

enum TreeWrite {
    NewFile,
    NewFolder,
    Rename { from: PathBuf },
    Delete,
}

/// The rows a search puts in the column, and the note that stands for whatever
/// they do not say by themselves.
fn search_rows(search: &SearchState) -> Vec<TreeRow> {
    let mut rows: Vec<TreeRow> = search
        .hits
        .iter()
        .map(|e| TreeRow {
            entry: e.clone(),
            depth: 0,
            is_root: false,
            expanded: false,
            note: None,
        })
        .collect();
    let note = if search.failed {
        // Ahead of the cap: a failed search has no hits to have capped, and
        // this is the one thing worth saying about it.
        Some(TreeNote::SearchFailed)
    } else if rows.len() >= SEARCH_LIMIT {
        Some(TreeNote::SearchCapped)
    } else {
        None
    };
    if let Some(note) = note {
        rows.push(TreeRow {
            entry: TreeEntry {
                name: String::new(),
                path: PathBuf::new(),
                is_dir: false,
                ignored: false,
            },
            depth: 0,
            is_root: false,
            expanded: false,
            note: Some(note),
        });
    }
    rows
}

pub(crate) fn sort_entries(entries: &mut [TreeEntry]) {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    })
}

fn optimistic_write(
    children: &mut ByHost<PathBuf, Vec<TreeEntry>>,
    host: HostId,
    dir: &Path,
    op: &TreeWrite,
    target: &TreeEntry,
) -> Option<Vec<TreeEntry>> {
    let key = dir.to_path_buf();
    let before = children.get(host, &key).cloned();
    if let Some(mut entries) = children.remove(host, &key) {
        match op {
            TreeWrite::Rename { from } => entries.retain(|e| e.path != *from),
            TreeWrite::Delete => entries.retain(|e| e.path != target.path),
            TreeWrite::NewFile | TreeWrite::NewFolder => {}
        }
        if !matches!(op, TreeWrite::Delete) {
            entries.push(target.clone());
            sort_entries(&mut entries);
        }
        children.insert(host, key, entries);
    }
    before
}

fn rollback_write(
    children: &mut ByHost<PathBuf, Vec<TreeEntry>>,
    host: HostId,
    dir: &Path,
    before: Option<Vec<TreeEntry>>,
) {
    drop(before);
    children.remove(host, &dir.to_path_buf());
}

/// Quote a path for the shell the pane is actually running.
///
/// The rules live in [`crate::core::shell_quote`], shared with the terminal's
/// own path insertion so the two cannot drift apart again (#593).
pub(crate) fn shell_quote_for(path: &Path, shell_program: Option<&str>) -> String {
    crate::core::shell_quote::quote_for_shell(&path.to_string_lossy(), shell_program)
}

fn land_listing(
    loads: &mut InFlight<DirKey>,
    children: &mut ByHost<PathBuf, Vec<TreeEntry>>,
    stale: &mut HashSet<DirKey>,
    key: &DirKey,
    id: HostId,
    dir: PathBuf,
    entries: Vec<TreeEntry>,
) -> bool {
    let superseded = !loads.finish(key);
    children.insert(id, dir, entries);
    stale.remove(key);
    superseded
}

fn dirs_to_relist(paths: &HashSet<PathBuf>, show_hidden: bool) -> HashSet<&Path> {
    paths
        .iter()
        .filter(|p| event_can_change_a_row(p, show_hidden))
        .filter_map(|p| p.parent())
        .collect()
}

/// Every repository behind the tree, paired with the root its index keys are
/// relative to. Built once per render and ordered innermost-first.
pub(crate) type Decorations = Vec<(PathBuf, Arc<StatusIndex>)>;

/// What git says about one row: a letter for the trailing badge and the shape
/// of the name beside it.
///
/// The colour is carried as a `DecoStatus` rather than an `Hsla` so that it
/// resolves through the one table in `scm::status` — the panel, the diff cards
/// and the tree cannot grow three opinions about what "modified" looks like —
/// and so that everything below stays a pure function.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct RowDeco {
    /// Empty wherever no badge is drawn: directories, because a folder is not
    /// "M", and ignored rows, because a tree full of `!` is noise.
    letter: &'static str,
    tint: Option<DecoStatus>,
    strike: bool,
    bold: bool,
}

impl RowDeco {
    fn file(status: DecoStatus) -> RowDeco {
        RowDeco {
            letter: status_glyph(status),
            tint: Some(status),
            // The name says "gone" twice — struck through and greyed — because
            // the row still occupies a slot in a listing that no longer has the
            // file in it.
            strike: status == DecoStatus::Deleted,
            bold: status == DecoStatus::Conflict,
        }
    }

    /// A directory is two states, never seven: work happened under it, or a
    /// conflict is waiting under it. `Modified` and `Conflict` appear here only
    /// as the way to reach `warning` and `danger` through the shared table.
    fn dir(rollup: DirRollup) -> RowDeco {
        let tint = if rollup.conflict {
            Some(DecoStatus::Conflict)
        } else if rollup.changed {
            Some(DecoStatus::Modified)
        } else {
            None
        };
        RowDeco {
            tint,
            ..RowDeco::default()
        }
    }

    /// The badge is laid out only where there is a letter for it, so a tree with
    /// no repository behind it gives up no width.
    fn badge(&self) -> Option<(&'static str, DecoStatus)> {
        let status = self.tint?;
        (!self.letter.is_empty()).then_some((self.letter, status))
    }
}

/// `StatusIndex` is keyed by a repo-root-relative, `/`-separated path. Borrowed
/// rather than built, which on Unix is every row.
fn repo_relative<'a>(root: &Path, path: &'a Path) -> Option<Cow<'a, str>> {
    let rel = path.strip_prefix(root).ok()?.to_str()?;
    if rel.is_empty() {
        // The root row itself, which has no key and nothing worth saying:
        // "this repository contains changes" is not news.
        return None;
    }
    Some(with_forward_slashes(rel, std::path::MAIN_SEPARATOR))
}

/// Split out of `repo_relative` so the Windows separator is reachable from a
/// test on any platform — `strip_prefix` only ever splits on the host's own
/// separator, which leaves a backslash path untestable through the caller.
fn with_forward_slashes(text: &str, sep: char) -> Cow<'_, str> {
    if sep == '/' || !text.contains(sep) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(text.replace(sep, "/"))
}

/// Innermost first, so a submodule nested inside another root answers for its
/// own files instead of the repository that contains it.
pub(crate) fn order_innermost_first(decor: &mut Decorations) {
    decor.sort_by_key(|(root, _)| std::cmp::Reverse(root.as_os_str().len()));
}

/// One hash probe per row and no allocation on the path that matters.
fn row_decoration(decor: &Decorations, entry: &TreeEntry) -> RowDeco {
    // A gitignored row keeps the dimmed ink and icon it already wears and takes
    // nothing else: a letter and a colour would be describing a file the
    // repository is not tracking.
    if entry.ignored {
        return RowDeco::default();
    }
    for (root, index) in decor {
        let Some(rel) = repo_relative(root, &entry.path) else {
            continue;
        };
        return if entry.is_dir {
            index.dir(&rel).map(RowDeco::dir).unwrap_or_default()
        } else {
            // `file` comes back empty once the change count blew past
            // `MAX_DECORATED_FILES`. The rollups survive that, so the folders
            // keep saying where the work is.
            index.file(&rel).map(RowDeco::file).unwrap_or_default()
        };
    }
    RowDeco::default()
}

fn event_can_change_a_row(path: &Path, show_hidden: bool) -> bool {
    show_hidden
        || !path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'))
}

/// Between the Files tab's two search sections.
const SEARCH_SECTION_GAP: f32 = 10.;

/// A heading over one of the Files tab's search sections — "File names",
/// "In file contents" — with its tally at the trailing edge, in caption ink.
pub(crate) fn search_section_heading(label: &str, tally: Option<String>, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    h_flex()
        .flex_none()
        .h(px(22.))
        .px(px(ROW_INSET))
        .items_center()
        .gap(px(8.))
        .text_size(gpui_kit::rems(crate::ui::right_panel::HEADING))
        .text_color(muted)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .child(label.to_string()),
        )
        .children(tally.map(|n| {
            div()
                .flex_none()
                .font_features(crate::ui::theme::tabular_figures())
                .child(n)
        }))
        .into_any_element()
}

struct DragGhost {
    name: String,
}

impl gpui_kit::Render for DragGhost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .rounded(cx.theme().radius)
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .text_sm()
            .child(Icon::new(IconName::File).size(px(ROW_GLYPH)))
            .child(SharedString::from(self.name.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool) -> TreeEntry {
        TreeEntry {
            name: name.to_string(),
            path: PathBuf::from(format!("/x/{name}")),
            is_dir,
            ignored: false,
        }
    }

    #[test]
    fn an_expanded_directory_says_why_it_has_no_children() {
        // Still in flight.
        assert_eq!(dir_note(false, None), TreeNote::Loading);
        // A listing that came back with nothing in it.
        assert_eq!(dir_note(false, Some(0)), TreeNote::Empty);
        // Entries landed, but the hidden filter took every one of them.
        assert_eq!(dir_note(false, Some(3)), TreeNote::HiddenOnly);
        // A directory the OS refused. `read_dir` used to be
        // `unwrap_or_default`ed, so this was byte-identical to Empty.
        assert_eq!(dir_note(true, Some(0)), TreeNote::Unreadable);
        assert_eq!(
            dir_note(true, None),
            TreeNote::Unreadable,
            "a known failure outranks a retry still in flight"
        );
    }

    #[test]
    fn a_failed_search_says_so_instead_of_drawing_no_rows() {
        let mut search = SearchState::default();
        let walk = search.retarget("foo", false).expect("a new query walks");
        search.accept(walk, false, Vec::new());
        assert_eq!(
            search_rows(&search)
                .iter()
                .filter_map(|r| r.note)
                .collect::<Vec<_>>(),
            vec![TreeNote::SearchFailed],
            "without a note the column falls through to \"Nothing matches\""
        );

        // A search that ran and found nothing still draws nothing.
        let walk = search
            .retarget("bar", false)
            .expect("a changed query walks");
        search.accept(walk, true, Vec::new());
        assert!(search_rows(&search).is_empty());
    }

    #[test]
    fn a_listing_superseded_in_flight_is_still_shown() {
        let mut loads: InFlight<DirKey> = InFlight::default();
        let mut children: ByHost<PathBuf, Vec<TreeEntry>> = ByHost::default();
        let id = HostId::LOCAL;
        let dir = PathBuf::from("/home/me");
        let key: DirKey = (id, dir.clone());

        let mut stale: HashSet<DirKey> = HashSet::new();

        assert!(loads.begin(key.clone()), "the listing goes out");
        loads.invalidate(&key);

        let again = land_listing(
            &mut loads,
            &mut children,
            &mut stale,
            &key,
            id,
            dir.clone(),
            vec![entry("src", true)],
        );
        assert!(again, "superseded, so the caller goes round again");
        assert!(
            children.get(id, &dir).is_some(),
            "the snapshot is on screen rather than thrown away"
        );

        assert!(loads.begin(key.clone()));
        let again = land_listing(
            &mut loads,
            &mut children,
            &mut stale,
            &key,
            id,
            dir.clone(),
            vec![entry("src", true)],
        );
        assert!(!again, "nothing superseded it, so one listing is enough");
    }

    #[test]
    fn an_outdated_listing_stays_on_screen_until_its_replacement_lands() {
        let mut loads: InFlight<DirKey> = InFlight::default();
        let mut children: ByHost<PathBuf, Vec<TreeEntry>> = ByHost::default();
        let mut stale: HashSet<DirKey> = HashSet::new();
        let id = HostId::LOCAL;
        let dir = PathBuf::from("/home/me");
        let key: DirKey = (id, dir.clone());

        loads.begin(key.clone());
        land_listing(
            &mut loads,
            &mut children,
            &mut stale,
            &key,
            id,
            dir.clone(),
            vec![entry("src", true)],
        );

        stale.insert(key.clone());
        assert_eq!(
            children.get(id, &dir).map(Vec::len),
            Some(1),
            "the rows are still there to paint"
        );

        let current = children.get(id, &dir).is_some() && !stale.contains(&key);
        assert!(!current, "stale means re-ask");

        loads.begin(key.clone());
        land_listing(
            &mut loads,
            &mut children,
            &mut stale,
            &key,
            id,
            dir.clone(),
            vec![entry("src", true), entry("README", false)],
        );
        assert!(!stale.contains(&key), "the replacement clears the mark");
        assert_eq!(children.get(id, &dir).map(Vec::len), Some(2));
    }

    #[test]
    fn a_directorys_own_event_does_not_relist_it() {
        let batch: HashSet<PathBuf> = [
            PathBuf::from("/home/me/.claude.json"),
            PathBuf::from("/home/me"),
        ]
        .into_iter()
        .collect();

        let dirs = dirs_to_relist(&batch, false);
        assert!(
            !dirs.contains(Path::new("/home/me")),
            "the home listing is not re-fetched for a dot-file write"
        );
        assert!(dirs.contains(Path::new("/home")), "its parent is");

        let batch: HashSet<PathBuf> = [
            PathBuf::from("/home/me/notes.md"),
            PathBuf::from("/home/me"),
        ]
        .into_iter()
        .collect();
        assert!(dirs_to_relist(&batch, false).contains(Path::new("/home/me")));

        let batch: HashSet<PathBuf> = [PathBuf::from("/home/me/.claude.json")]
            .into_iter()
            .collect();
        assert!(dirs_to_relist(&batch, true).contains(Path::new("/home/me")));
        assert!(dirs_to_relist(&batch, false).is_empty());
    }

    #[test]
    fn an_unshown_dot_file_does_not_trigger_a_relist() {
        let hidden = Path::new("/home/me/.claude.json");
        let visible = Path::new("/home/me/src");
        assert!(!event_can_change_a_row(hidden, false));
        assert!(event_can_change_a_row(hidden, true));
        assert!(event_can_change_a_row(visible, false));
        assert!(!event_can_change_a_row(
            Path::new("/home/me/.config"),
            false
        ));
        assert!(event_can_change_a_row(Path::new("/home/me/.config"), true));
    }

    #[test]
    fn sort_puts_dirs_first_then_case_insensitive_names() {
        let mut v = vec![
            entry("zeta.rs", false),
            entry("Alpha", true),
            entry("beta", true),
            entry("Apple.rs", false),
        ];
        sort_entries(&mut v);
        let names: Vec<&str> = v.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Alpha", "beta", "Apple.rs", "zeta.rs"]);
    }

    fn tree_entry(path: &str, is_dir: bool, ignored: bool) -> TreeEntry {
        let path = PathBuf::from(path);
        TreeEntry {
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            path,
            is_dir,
            ignored,
        }
    }

    fn one_repo(paths: &[(&str, DecoStatus)]) -> Decorations {
        let mut index = StatusIndex::default();
        for (path, status) in paths {
            index.insert(path, *status);
        }
        vec![(PathBuf::from("/repo"), Arc::new(index))]
    }

    #[test]
    fn a_row_is_keyed_by_where_it_sits_below_the_repository_root() {
        let root = Path::new("/repo");
        assert!(
            repo_relative(root, Path::new("/repo")).is_none(),
            "the root row has no key of its own"
        );
        assert_eq!(
            repo_relative(root, Path::new("/repo/README.md")).as_deref(),
            Some("README.md")
        );
        assert_eq!(
            repo_relative(root, Path::new("/repo/src/ui/file_tree.rs")).as_deref(),
            Some("src/ui/file_tree.rs")
        );
        assert!(
            repo_relative(root, Path::new("/elsewhere/a.rs")).is_none(),
            "a row outside the repository is not decorated"
        );
        assert!(
            repo_relative(root, Path::new("/repository/a.rs")).is_none(),
            "a shared text prefix is not a shared root"
        );
    }

    #[test]
    fn a_windows_path_is_keyed_with_forward_slashes() {
        assert_eq!(
            with_forward_slashes(r"src\ui\file_tree.rs", '\\'),
            "src/ui/file_tree.rs"
        );
        assert_eq!(with_forward_slashes("README.md", '\\'), "README.md");
        assert_eq!(
            with_forward_slashes("src/ui/file_tree.rs", '/'),
            "src/ui/file_tree.rs"
        );
        // The rows that exist in their thousands must not allocate a key.
        assert!(matches!(
            with_forward_slashes("src/ui/file_tree.rs", '/'),
            Cow::Borrowed(_)
        ));
        assert!(matches!(
            with_forward_slashes("README.md", '\\'),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn every_status_gets_its_letter_and_its_own_name_shape() {
        // (status, letter, bold, struck through)
        let cases = [
            (DecoStatus::Conflict, "U", true, false),
            (DecoStatus::Deleted, "D", false, true),
            (DecoStatus::Added, "A", false, false),
            (DecoStatus::Untracked, "?", false, false),
            (DecoStatus::Modified, "M", false, false),
            (DecoStatus::Renamed, "R", false, false),
        ];
        for (status, letter, bold, strike) in cases {
            let deco = RowDeco::file(status);
            assert_eq!(deco.letter, letter, "{status:?}");
            assert_eq!(
                deco.tint,
                Some(status),
                "{status:?} colours the name through the shared table"
            );
            assert_eq!(deco.bold, bold, "{status:?}");
            assert_eq!(deco.strike, strike, "{status:?}");
            assert_eq!(deco.badge(), Some((letter, status)), "{status:?}");
        }

        let ignored = RowDeco::file(DecoStatus::Ignored);
        assert_eq!(ignored.letter, "");
        assert!(
            ignored.badge().is_none(),
            "a tree full of `!` is noise, not information"
        );
    }

    #[test]
    fn a_folder_is_only_ever_changed_or_conflicted_and_never_lettered() {
        assert_eq!(RowDeco::dir(DirRollup::default()), RowDeco::default());

        let changed = RowDeco::dir(DirRollup {
            changed: true,
            conflict: false,
        });
        assert_eq!(
            changed.tint,
            Some(DecoStatus::Modified),
            "the same warning a modified file wears"
        );
        assert_eq!(changed.letter, "");
        assert!(changed.badge().is_none(), "a folder is not `M`");

        let conflict = RowDeco::dir(DirRollup {
            changed: true,
            conflict: true,
        });
        assert_eq!(
            conflict.tint,
            Some(DecoStatus::Conflict),
            "a conflict below outranks a mere change below"
        );
        assert_eq!(conflict.letter, "");
        assert!(
            !conflict.bold,
            "the folder points; the file inside it shouts"
        );
    }

    #[test]
    fn dropping_the_file_map_leaves_the_folders_decorated() {
        let mut index = StatusIndex::default();
        index.insert("src/ui/a.rs", DecoStatus::Modified);
        index.drop_files();
        let decor: Decorations = vec![(PathBuf::from("/repo"), Arc::new(index))];

        assert_eq!(
            row_decoration(&decor, &tree_entry("/repo/src/ui/a.rs", false, false)),
            RowDeco::default(),
            "no letter survives the circuit breaker"
        );
        assert_eq!(
            row_decoration(&decor, &tree_entry("/repo/src", true, false)).tint,
            Some(DecoStatus::Modified),
            "but the folders still say where the work is"
        );
    }

    #[test]
    fn a_gitignored_row_is_left_with_the_styling_it_already_had() {
        let decor = one_repo(&[("target/debug/app", DecoStatus::Untracked)]);
        assert_eq!(
            row_decoration(&decor, &tree_entry("/repo/target/debug/app", false, false)).letter,
            "?",
            "the same row without the ignore flag is decorated"
        );
        assert_eq!(
            row_decoration(&decor, &tree_entry("/repo/target/debug/app", false, true)),
            RowDeco::default(),
            "dimmed ink and icon are the whole of what an ignored row says"
        );
        assert_eq!(
            row_decoration(&decor, &tree_entry("/repo/target", true, true)),
            RowDeco::default(),
            "and an ignored folder does not get a rollup colour either"
        );
    }

    #[test]
    fn the_innermost_repository_answers_for_its_own_rows() {
        let mut outer = StatusIndex::default();
        outer.insert("vendor/lib/a.rs", DecoStatus::Modified);
        let mut inner = StatusIndex::default();
        inner.insert("a.rs", DecoStatus::Conflict);
        let mut decor: Decorations = vec![
            (PathBuf::from("/repo"), Arc::new(outer)),
            (PathBuf::from("/repo/vendor/lib"), Arc::new(inner)),
        ];
        order_innermost_first(&mut decor);

        assert_eq!(
            row_decoration(&decor, &tree_entry("/repo/vendor/lib/a.rs", false, false)).letter,
            "U",
            "the submodule, not the repository holding it"
        );
        assert_eq!(
            row_decoration(&decor, &tree_entry("/repo/vendor", true, false)).tint,
            Some(DecoStatus::Modified),
            "the outer repository still rolls its own directories up"
        );
        assert_eq!(
            row_decoration(&decor, &tree_entry("/elsewhere/a.rs", false, false)),
            RowDeco::default()
        );
        assert_eq!(
            row_decoration(&decor, &tree_entry("/repo/README.md", false, false)),
            RowDeco::default(),
            "a clean tracked file is left alone"
        );
    }

    #[test]
    fn shell_quote_leaves_safe_paths_and_quotes_the_rest() {
        assert_eq!(shell_quote_for(Path::new("/a/b.txt"), None), "/a/b.txt");
        assert_eq!(shell_quote_for(Path::new("/a dir/f"), None), "'/a dir/f'");
        // An apostrophe is the one character the dialects disagree about, so
        // the shell has to be named — with none given the answer is the
        // platform's, and this assertion is about the POSIX rule.
        assert_eq!(
            shell_quote_for(Path::new("/a'b"), Some("zsh")),
            r"'/a'\''b'"
        );
    }

    #[test]
    fn shell_quote_for_picks_double_quotes_only_for_cmd() {
        let spaced = Path::new("/a dir/f");
        assert_eq!(shell_quote_for(spaced, Some("cmd.exe")), "\"/a dir/f\"");
        assert_eq!(
            shell_quote_for(spaced, Some("C:\\Windows\\System32\\cmd.exe")),
            "\"/a dir/f\"",
            "a full path to cmd still names cmd"
        );
        assert_eq!(shell_quote_for(spaced, Some("CMD.EXE")), "\"/a dir/f\"");
        assert_eq!(
            shell_quote_for(spaced, Some("powershell.exe")),
            "'/a dir/f'"
        );
        assert_eq!(shell_quote_for(spaced, Some("pwsh")), "'/a dir/f'");
        assert_eq!(shell_quote_for(spaced, Some("/bin/bash")), "'/a dir/f'");
        assert_eq!(
            shell_quote_for(spaced, None),
            "'/a dir/f'",
            "an unknown shell keeps the POSIX form"
        );
        assert_eq!(
            shell_quote_for(Path::new("/plain"), Some("cmd.exe")),
            "/plain",
            "a path that needs no quoting stays bare under cmd too"
        );
    }

    #[test]
    fn search_retarget_spawns_once_per_query_and_older_walks_lose() {
        let mut search = SearchState::default();
        let first = search.retarget("fo", false).expect("a new query walks");
        assert!(
            search.retarget("fo", false).is_none(),
            "a repaint mid-walk must not queue a second one"
        );
        let second = search
            .retarget("foo", false)
            .expect("a changed query walks");
        assert_ne!(first, second);

        assert!(
            !search.accept(first, true, vec![entry("stale.rs", false)]),
            "the overtaken walk's hits are dropped"
        );
        assert!(search.accept(second, true, vec![entry("foo.rs", false)]));
        assert_eq!(search.hits.len(), 1);

        let third = search
            .retarget("foo", true)
            .expect("showing dotfiles re-walks");
        assert_ne!(second, third);
        assert!(search.retarget("foo", true).is_none());

        assert!(search.retarget("", true).is_none());
        assert!(search.hits.is_empty());
        search.retarget("foo", true).expect("typing again walks");
        search.restart();
        assert!(search.retarget("foo", true).is_some(), "restart re-walks");
    }

    #[test]
    fn a_search_that_failed_is_not_a_search_with_no_hits() {
        let mut search = SearchState::default();
        let walk = search.retarget("foo", false).expect("a new query walks");
        assert!(search.accept(walk, false, Vec::new()));
        assert!(
            search.failed,
            "an empty list from a host that refused the walk is not an answer"
        );

        // And it is not carried past the query it belongs to.
        let next = search
            .retarget("food", false)
            .expect("a changed query walks");
        assert!(search.accept(next, true, vec![entry("food.rs", false)]));
        assert!(!search.failed);

        let last = search.retarget("foodie", false).expect("and again");
        assert!(search.accept(last, false, Vec::new()));
        assert!(search.failed);
        search.retarget("", false);
        assert!(!search.failed, "an emptied box has nothing to report");
    }

    #[test]
    fn the_tree_reads_the_same_listing_out_of_the_host() {
        let host = lyrel_core::host::local::LocalHost::new();
        let tmp = std::env::temp_dir().join(format!("lyrel-tree-host-{}", std::process::id()));
        let _ = host.remove(&tmp, true);
        host.create_dir(&tmp.join(".git"), true).unwrap();
        host.create_dir(&tmp.join("src"), true).unwrap();
        host.write_file(&tmp.join(".gitignore"), b"*.log\nbuild/\n")
            .unwrap();
        host.write_file(&tmp.join("src/.gitignore"), b"!keep.log\n")
            .unwrap();
        host.write_file(&tmp.join("drop.log"), b"").unwrap();
        host.write_file(&tmp.join("src/keep.log"), b"").unwrap();
        host.write_file(&tmp.join("src/main.rs"), b"").unwrap();

        let list = |dir: &Path| -> Vec<TreeEntry> {
            host.read_dir(dir, Some(&tmp))
                .unwrap()
                .into_iter()
                .map(|e| TreeEntry {
                    path: host.join(dir, &e.name),
                    name: e.name,
                    is_dir: e.is_dir,
                    ignored: e.ignored,
                })
                .collect()
        };
        let ignored = |entries: &[TreeEntry], name: &str| {
            entries
                .iter()
                .find(|e| e.name == name)
                .unwrap_or_else(|| panic!("{name} missing"))
                .ignored
        };
        let top = list(&tmp);
        assert!(ignored(&top, "drop.log"));
        assert!(ignored(&top, ".git"));
        assert!(!ignored(&top, "src"));
        assert_eq!(
            top.iter().find(|e| e.name == "src").unwrap().path,
            tmp.join("src"),
            "entries carry a full path, rebuilt with the host's separator"
        );
        let nested = list(&tmp.join("src"));
        assert!(!ignored(&nested, "keep.log"), "whitelist un-ignores");
        assert!(!ignored(&nested, "main.rs"));

        let hits = host
            .search(
                std::slice::from_ref(&tmp),
                "log",
                SEARCH_LIMIT,
                SEARCH_MAX_DIRS,
                false,
            )
            .unwrap();
        let names: Vec<&str> = hits.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, vec!["keep.log"], "ignored hits stay out of search");

        let hidden = host
            .search(
                std::slice::from_ref(&tmp),
                "log",
                SEARCH_LIMIT,
                SEARCH_MAX_DIRS,
                true,
            )
            .unwrap();
        let mut names: Vec<&str> = hidden.iter().map(|h| h.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, vec!["drop.log", "keep.log"]);

        let _ = host.remove(&tmp, true);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_cycle_cannot_make_the_search_walk_forever() {
        let host = lyrel_core::host::local::LocalHost::new();
        let tmp = std::env::temp_dir().join(format!("lyrel-tree-loop-{}", std::process::id()));
        let _ = host.remove(&tmp, true);
        host.create_dir(&tmp, true).unwrap();
        host.write_file(&tmp.join("needle.rs"), b"").unwrap();
        host.create_dir(&tmp.join("a"), true).unwrap();
        std::os::unix::fs::symlink(tmp.join("a"), tmp.join("a/loop")).unwrap();

        let hits = host
            .search(
                std::slice::from_ref(&tmp),
                "needle",
                SEARCH_LIMIT,
                SEARCH_MAX_DIRS,
                false,
            )
            .expect("the walk terminates rather than recursing forever");
        assert_eq!(
            hits.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(),
            vec!["needle.rs"],
            "breadth-first order finds the shallow hit before the cycle deepens"
        );

        let listed = host.read_dir(&tmp.join("a"), Some(&tmp)).unwrap();
        let link = listed.iter().find(|e| e.name == "loop").expect("link");
        assert!(link.is_dir, "a link to a directory expands as one");
        assert!(link.is_symlink);

        let _ = host.remove(&tmp, true);
    }

    #[test]
    fn a_rejected_write_drops_the_row_it_guessed() {
        let host = HostId::LOCAL;
        let dir = PathBuf::from("/x");
        let mut children: ByHost<PathBuf, Vec<TreeEntry>> = ByHost::default();
        let names = |children: &ByHost<PathBuf, Vec<TreeEntry>>| -> Vec<String> {
            children
                .get(host, &dir)
                .map(|v| v.iter().map(|e| e.name.clone()).collect())
                .unwrap_or_default()
        };
        let seed = |children: &mut ByHost<PathBuf, Vec<TreeEntry>>| {
            children.insert(host, dir.clone(), vec![entry("b.rs", false)]);
        };

        seed(&mut children);
        let new = entry("a.rs", false);
        let before = optimistic_write(&mut children, host, &dir, &TreeWrite::NewFile, &new);
        assert!(before.is_some());
        assert_eq!(names(&children), vec!["a.rs", "b.rs"]);

        seed(&mut children);
        let renamed = TreeEntry {
            name: "z.rs".into(),
            path: PathBuf::from("/x/z.rs"),
            is_dir: false,
            ignored: false,
        };
        optimistic_write(
            &mut children,
            host,
            &dir,
            &TreeWrite::Rename {
                from: PathBuf::from("/x/b.rs"),
            },
            &renamed,
        );
        assert_eq!(names(&children), vec!["z.rs"]);

        seed(&mut children);
        let doomed = entry("b.rs", false);
        optimistic_write(&mut children, host, &dir, &TreeWrite::Delete, &doomed);
        assert!(names(&children).is_empty());

        seed(&mut children);
        let before = optimistic_write(&mut children, host, &dir, &TreeWrite::NewFile, &new);
        rollback_write(&mut children, host, &dir, before);
        assert!(
            children.get(host, &dir).is_none(),
            "a failed write leaves the directory to relist"
        );

        seed(&mut children);
        let before = optimistic_write(&mut children, host, &dir, &TreeWrite::NewFile, &new);
        children.insert(host, dir.clone(), vec![entry("fresh.rs", false)]);
        rollback_write(&mut children, host, &dir, before);
        assert!(
            children.get(host, &dir).is_none(),
            "the stale snapshot never overwrites a newer listing"
        );

        let other = PathBuf::from("/y");
        let before = optimistic_write(&mut children, host, &other, &TreeWrite::NewFile, &new);
        assert!(before.is_none());
        assert!(children.get(host, &other).is_none());
        rollback_write(&mut children, host, &other, before);
        assert!(children.get(host, &other).is_none());
    }
}

#[cfg(test)]
mod render_idle_gpui_tests {
    use super::*;
    use crate::daemon::protocol::DaemonMsg;
    use crate::ui::app::{render_probe, test_window};
    use crate::ui::scm_snapshot::index_of;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use lyrel_core::core::config::RightPanelTab;

    const BUDGET: u64 = 200;

    pub(super) fn serial() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lyrel-idle-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        lyrel_core::core::path_spelling::local_spelling_buf(std::fs::canonicalize(&dir).unwrap())
    }

    pub(super) fn files_panel_on(
        cx: &mut TestAppContext,
        root: &Path,
    ) -> (
        Entity<crate::ui::app::LyrelApp>,
        VisualTestContext,
        crate::daemon::transport::Stream,
    ) {
        let (app, mut vcx, mut pane) = test_window::harness_with_pane(cx);
        DaemonMsg::Cwd(root.to_path_buf())
            .encode(&mut pane)
            .expect("the pane's socket takes the cwd");
        app.update_in(&mut vcx, |app, _, cx| {
            app.right_panel_visible = true;
            app.right_panel_tab = RightPanelTab::Files;
            cx.notify();
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            vcx.background_executor.run_until_parked();
            let rooted = app.update_in(&mut vcx, |app, window, cx| {
                app.file_tree_refresh_roots(window, cx);
                app.tab_code().map(|c| c.roots.clone()).unwrap_or_default()
                    == vec![root.to_path_buf()]
            });
            if rooted {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the pane never reported its cwd"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        loop {
            app.update_in(&mut vcx, |_, _, cx| cx.notify());
            vcx.background_executor.run_until_parked();
            let listed = app.update_in(&mut vcx, |app, _, cx| {
                app.file_tree
                    .read(cx)
                    .children
                    .get(HostId::LOCAL, root)
                    .is_some()
            });
            if listed {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the root was never listed"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        vcx.background_executor.run_until_parked();
        test_window::quiesce(&mut vcx, Some(root));
        (app, vcx, pane)
    }

    pub(super) fn rows(
        app: &Entity<crate::ui::app::LyrelApp>,
        vcx: &mut VisualTestContext,
    ) -> usize {
        app.update_in(vcx, |app, _, cx| {
            let tree = app.file_tree.read(cx);
            let code = app.tab_code().expect("panel state");
            tree.visible_rows(HostId::LOCAL, &code.roots, &code.expanded)
                .iter()
                .filter(|r| r.note.is_none())
                .count()
        })
    }

    fn fs_event(app: &Entity<crate::ui::app::LyrelApp>, vcx: &mut VisualTestContext, path: &Path) {
        app.update_in(vcx, |app, _, cx| {
            app.file_tree_apply_fs_events(HostId::LOCAL, &HashSet::from([path.to_path_buf()]), cx);
        });
    }

    pub(super) fn settle(
        app: &Entity<crate::ui::app::LyrelApp>,
        vcx: &mut VisualTestContext,
        root: &Path,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            vcx.background_executor.run_until_parked();
            let quiet = app.update_in(vcx, |app, _, cx| {
                let tree = app.file_tree.read(cx);
                tree.loads.is_empty() && !tree.stale.iter().any(|(_, dir)| dir.starts_with(root))
            });
            if quiet {
                vcx.background_executor.run_until_parked();
                let animating = app.read_with(vcx, |app, cx| {
                    let tree = app.file_tree.read(cx);
                    !tree.active_disclosures.is_empty() || tree.expanded != tree.prev_expanded
                });
                if animating {
                    use gpui_kit::test::TestWindowExt as _;
                    vcx.update(|window, cx| window.render_frame(cx));
                    vcx.executor()
                        .advance_clock(std::time::Duration::from_millis(200));
                    vcx.update(|window, cx| {
                        window.simulate_next_frame(cx);
                        window.render_frame(cx);
                    });
                    vcx.background_executor.run_until_parked();
                }
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the tree never went quiet");
    }

    /// Runs git with the identity and signing pinned, so the test does not
    /// depend on whatever is in the developer's `~/.gitconfig`.
    fn git(root: &Path, args: &[&str]) -> bool {
        let mut full = vec![
            "-c",
            "user.name=lyrel test",
            "user.email=test@lyrel.invalid",
            "commit.gpgsign=false",
        ];
        full.extend_from_slice(args);
        std::process::Command::new("git")
            .args(&full)
            .current_dir(root)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    /// The status probe only goes out from `render`, so this drives frames
    /// until the index it produces is on the global.
    fn scm_index(
        app: &Entity<crate::ui::app::LyrelApp>,
        vcx: &mut VisualTestContext,
        root: &Path,
    ) -> Arc<StatusIndex> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            app.update_in(vcx, |_, _, cx| cx.notify());
            vcx.background_executor.run_until_parked();
            if let Some(index) = app.update_in(vcx, |_, _, cx| index_of(cx, HostId::LOCAL, root)) {
                return index;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the repository status never landed"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn draws_while_idle(vcx: &mut VisualTestContext) -> u64 {
        test_window::quiesce(vcx, None);
        render_probe::arm(BUDGET);
        vcx.background_executor.run_until_parked();
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(3));
        vcx.background_executor.run_until_parked();
        render_probe::arm(BUDGET);
        // No real-time exposure in the counted window, deliberately. The file
        // tree holds a real filesystem watch, so real time is a channel input
        // arrives on — and a test that spends it here is asking to be handed
        // some. What has to be waited out is waited out in `quiesce` above,
        // where a frame costs nothing.
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(9));
        vcx.background_executor.run_until_parked();
        render_probe::draws()
    }

    #[gpui_kit::test]
    fn a_settled_files_panel_reaches_render_idle(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("settled");
        std::fs::create_dir_all(root.join("src")).unwrap();
        for n in 0..12 {
            std::fs::write(root.join(format!("file{n:02}.rs")), "").unwrap();
        }
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);
        assert!(rows(&app, &mut vcx) > 1, "the tree listed nothing");
        assert_eq!(draws_while_idle(&mut vcx), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn a_decorated_tree_settles_and_then_reaches_render_idle(cx: &mut TestAppContext) {
        let _serial = serial();
        lyrel_ui_base::config::pin_test_config_dir();
        let root = scratch("decorated");
        if !git(&root, &["init", "--quiet"]) {
            return; // no git on this machine
        }
        std::fs::write(root.join("tracked.rs"), "one\n").unwrap();
        assert!(git(&root, &["add", "-A"]));
        assert!(git(&root, &["commit", "--quiet", "-m", "base"]));
        std::fs::write(root.join("tracked.rs"), "one\ntwo\n").unwrap();
        std::fs::write(root.join("loose.rs"), "new\n").unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/deep.rs"), "new\n").unwrap();

        let (app, mut vcx, _pane) = files_panel_on(cx, &root);
        let decor: Decorations = vec![(root.clone(), scm_index(&app, &mut vcx, &root))];
        let deco = |name: &str, is_dir: bool| {
            row_decoration(
                &decor,
                &TreeEntry {
                    name: name.to_string(),
                    path: root.join(name),
                    is_dir,
                    ignored: false,
                },
            )
        };

        assert_eq!(deco("tracked.rs", false).letter, "M");
        assert_eq!(deco("loose.rs", false).letter, "?");
        assert_eq!(
            deco("src", true).tint,
            Some(DecoStatus::Modified),
            "the collapsed folder says there is work under it"
        );
        assert_eq!(
            deco("src", true).letter,
            "",
            "without pretending to be a file"
        );

        settle(&app, &mut vcx, &root);
        assert_eq!(draws_while_idle(&mut vcx), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn a_settled_files_panel_on_an_empty_directory_reaches_render_idle(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("empty");
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);
        assert_eq!(rows(&app, &mut vcx), 1, "the root row and nothing else");
        assert_eq!(draws_while_idle(&mut vcx), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn a_settled_files_panel_on_hidden_only_content_reaches_render_idle(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("hidden");
        std::fs::write(root.join(".hidden"), "").unwrap();
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);
        assert_eq!(rows(&app, &mut vcx), 1, "the dotfile is filtered out");
        assert_eq!(draws_while_idle(&mut vcx), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn an_event_reaching_no_cached_listing_costs_no_frames(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("unlisted");
        for n in 0..12 {
            std::fs::write(root.join(format!("file{n:02}.rs")), "").unwrap();
        }
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);
        let before = rows(&app, &mut vcx);

        render_probe::arm(BUDGET);
        for n in 0..5 {
            let path = root.join(format!("target/debug/artifact{n}.o"));
            std::fs::write(&path, "").unwrap();
            fs_event(&app, &mut vcx, &path);
            settle(&app, &mut vcx, &root);
        }
        assert_eq!(render_probe::draws(), 0, "nothing on screen changed");
        assert_eq!(rows(&app, &mut vcx), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn rewriting_a_file_in_a_displayed_directory_costs_no_frames(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("rewrite");
        for n in 0..12 {
            std::fs::write(root.join(format!("file{n:02}.rs")), "").unwrap();
        }
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);
        let before = rows(&app, &mut vcx);

        render_probe::arm(BUDGET);
        for n in 0..5 {
            let path = root.join("file00.rs");
            std::fs::write(&path, format!("line {n}")).unwrap();
            fs_event(&app, &mut vcx, &path);
            settle(&app, &mut vcx, &root);
        }
        assert_eq!(render_probe::draws(), 0, "the listing came back identical");
        assert_eq!(rows(&app, &mut vcx), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn a_real_change_still_reaches_the_panel(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("realchange");
        for n in 0..12 {
            std::fs::write(root.join(format!("file{n:02}.rs")), "").unwrap();
        }
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);
        let before = rows(&app, &mut vcx);

        let added = root.join("new.rs");
        std::fs::write(&added, "").unwrap();
        fs_event(&app, &mut vcx, &added);
        assert_eq!(
            rows(&app, &mut vcx),
            before,
            "the rows survive the refresh they triggered"
        );
        settle(&app, &mut vcx, &root);
        assert_eq!(rows(&app, &mut vcx), before + 1, "the new file shows up");

        std::fs::remove_file(&added).unwrap();
        fs_event(&app, &mut vcx, &added);
        settle(&app, &mut vcx, &root);
        assert_eq!(rows(&app, &mut vcx), before);
        assert_eq!(draws_while_idle(&mut vcx), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn a_gitignore_that_governs_nothing_cached_costs_no_frames(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("gitignore-unlisted");
        std::fs::write(root.join("main.rs"), "").unwrap();
        std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);

        render_probe::arm(BUDGET);
        for n in 0..5 {
            let path = root.join(format!("node_modules/pkg{n}/.gitignore"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            fs_event(&app, &mut vcx, &path);
            settle(&app, &mut vcx, &root);
        }
        assert_eq!(render_probe::draws(), 0, "it cannot reach a cached listing");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn a_gitignore_in_the_displayed_tree_still_refreshes(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("gitignore-displayed");
        for n in 0..12 {
            std::fs::write(root.join(format!("file{n:02}.rs")), "").unwrap();
        }
        std::fs::write(root.join(".gitignore"), "").unwrap();
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);
        let before = rows(&app, &mut vcx);

        let ignore = root.join(".gitignore");
        std::fs::write(&ignore, "file00.rs\n").unwrap();
        fs_event(&app, &mut vcx, &ignore);
        let marked = app.update_in(&mut vcx, |app, _, cx| {
            app.file_tree
                .read(cx)
                .stale
                .iter()
                .filter(|(_, dir)| dir.starts_with(&root))
                .count()
        });
        assert!(marked > 0, "the batch reached the tree");
        assert_eq!(rows(&app, &mut vcx), before, "rows stay while it re-reads");

        settle(&app, &mut vcx, &root);
        assert_eq!(rows(&app, &mut vcx), before);
        let left = app.update_in(&mut vcx, |app, _, cx| {
            app.file_tree
                .read(cx)
                .stale
                .iter()
                .filter(|(_, dir)| dir.starts_with(&root))
                .count()
        });
        assert_eq!(left, 0, "every marked listing under the root was re-read");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn untracked_paths_leave_no_bookkeeping_behind(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("bookkeeping");
        std::fs::write(root.join("main.rs"), "").unwrap();
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);

        for n in 0..50 {
            let path = root.join(format!("target/debug/obj{n}.o"));
            fs_event(&app, &mut vcx, &path);
        }
        settle(&app, &mut vcx, &root);
        let marks = app.update_in(&mut vcx, |app, _, cx| {
            app.file_tree
                .read(cx)
                .stale
                .iter()
                .filter(|(_, dir)| dir.starts_with(&root))
                .count()
        });
        assert_eq!(marks, 0, "nothing the tree holds was reached");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn a_moved_repository_root_still_gets_its_frame(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("repo-root");
        std::fs::write(root.join("main.rs"), "").unwrap();
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);
        assert!(
            app.update_in(&mut vcx, |app, _, cx| !app
                .file_tree
                .read(cx)
                .repo_roots
                .is_empty()),
            "the panel resolved its pane's root, so there is a cache to clear"
        );

        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(3));
        vcx.background_executor.run_until_parked();
        render_probe::arm(BUDGET);
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(3));
        vcx.background_executor.run_until_parked();
        assert_eq!(render_probe::draws(), 0, "the window is at rest");

        fs_event(&app, &mut vcx, &root.join(".git"));
        vcx.background_executor.run_until_parked();
        assert!(
            render_probe::draws() > 0,
            "clearing the root cache asked for the paint that re-resolves it"
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            vcx.background_executor.run_until_parked();
            if app.update_in(&mut vcx, |app, _, cx| {
                !app.file_tree.read(cx).repo_roots.is_empty()
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the cleared root cache was never re-resolved"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        settle(&app, &mut vcx, &root);
        assert_eq!(
            app.update_in(&mut vcx, |app, _, _cx| app
                .tab_code()
                .map(|c| c.roots.clone())
                .unwrap_or_default()),
            vec![root.clone()],
            "the tree is still rooted where it belongs"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn a_closed_panel_does_no_filesystem_work(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("closed-panel");
        for n in 0..12 {
            std::fs::write(root.join(format!("file{n:02}.rs")), "").unwrap();
        }
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);

        app.update_in(&mut vcx, |app, _, cx| {
            app.right_panel_visible = false;
            cx.notify();
        });
        vcx.background_executor.run_until_parked();

        let path = root.join("file00.rs");
        std::fs::write(&path, "changed").unwrap();
        fs_event(&app, &mut vcx, &path);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < until {
            vcx.background_executor.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let (in_flight, marked) = app.update_in(&mut vcx, |app, _, cx| {
            let tree = app.file_tree.read(cx);
            (
                tree.loads.len(),
                tree.stale
                    .iter()
                    .filter(|(_, dir)| dir.starts_with(&root))
                    .count(),
            )
        });
        assert_eq!(in_flight, 0, "nothing was asked of the host");
        assert!(marked > 0, "but the change was recorded");

        app.update_in(&mut vcx, |app, _, cx| {
            app.right_panel_visible = true;
            cx.notify();
        });
        settle(&app, &mut vcx, &root);
        let left = app.update_in(&mut vcx, |app, _, cx| {
            app.file_tree
                .read(cx)
                .stale
                .iter()
                .filter(|(_, dir)| dir.starts_with(&root))
                .count()
        });
        assert_eq!(left, 0, "the marked listing was re-read on reopening");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn a_searching_tree_does_no_filesystem_work(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("searching-tree");
        for n in 0..12 {
            std::fs::write(root.join(format!("file{n:02}.rs")), "").unwrap();
        }
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);

        app.update_in(&mut vcx, |app, window, cx| {
            app.file_search
                .update(cx, |st, cx| st.set_value("file0", window, cx));
            cx.notify();
        });
        vcx.background_executor.run_until_parked();
        assert!(
            app.update_in(&mut vcx, |app, _, cx| app.file_tree_searching(cx)
                && !app.file_tree_listings_on_screen(cx)),
            "the column is drawn, and what it is drawing is not the listings"
        );

        let path = root.join("file00.rs");
        std::fs::write(&path, "changed").unwrap();
        fs_event(&app, &mut vcx, &path);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < until {
            vcx.background_executor.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let (in_flight, marked) = app.update_in(&mut vcx, |app, _, cx| {
            let tree = app.file_tree.read(cx);
            (
                tree.loads.len(),
                tree.stale
                    .iter()
                    .filter(|(_, dir)| dir.starts_with(&root))
                    .count(),
            )
        });
        assert_eq!(in_flight, 0, "nothing was asked of the host");
        assert!(marked > 0, "but the change was recorded");

        app.update_in(&mut vcx, |app, window, cx| {
            app.file_search
                .update(cx, |st, cx| st.set_value("", window, cx));
            cx.notify();
        });
        settle(&app, &mut vcx, &root);
        let left = app.update_in(&mut vcx, |app, _, cx| {
            app.file_tree
                .read(cx)
                .stale
                .iter()
                .filter(|(_, dir)| dir.starts_with(&root))
                .count()
        });
        assert_eq!(left, 0, "the marked listing was re-read on clearing");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn the_sftp_browser_holding_the_column_counts_as_not_drawn(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("sftp-column");
        for n in 0..12 {
            std::fs::write(root.join(format!("file{n:02}.rs")), "").unwrap();
        }
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);
        let path = root.join("file00.rs");
        std::fs::write(&path, "changed").unwrap();

        let (on_screen, in_flight, marked) = app.update_in(&mut vcx, |app, _, cx| {
            app.sftp_panel.open_pane_id = Some(7);
            let on_screen = app.file_tree_on_screen(cx);
            app.file_tree_apply_fs_events(HostId::LOCAL, &HashSet::from([path.clone()]), cx);
            let tree = app.file_tree.read(cx);
            (
                on_screen,
                tree.loads.len(),
                tree.stale
                    .iter()
                    .filter(|(_, dir)| dir.starts_with(&root))
                    .count(),
            )
        });
        assert!(!on_screen, "the SFTP browser has the column, not the tree");
        assert_eq!(in_flight, 0, "so nothing was asked of the host");
        assert!(marked > 0, "but the change was recorded");

        app.update_in(&mut vcx, |app, _, cx| {
            app.sftp_panel.open_pane_id = None;
            cx.notify();
        });
        settle(&app, &mut vcx, &root);
        let left = app.update_in(&mut vcx, |app, _, cx| {
            app.file_tree
                .read(cx)
                .stale
                .iter()
                .filter(|(_, dir)| dir.starts_with(&root))
                .count()
        });
        assert_eq!(left, 0, "the marked listing was re-read once it came back");
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// The drop end of the panel, driven through the real app: the copy runs on a
/// `HostOps` worker and the tree has to catch up with what it wrote.
///
/// What these cannot reach is the hit test — whether the row under the cursor
/// is the one that gets the drop is decided by gpui's hitbox stack, and there
/// is no headless way to put a cursor over a row.
#[cfg(test)]
mod drop_gpui_tests {
    use super::render_idle_gpui_tests::{files_panel_on, rows, scratch, serial, settle};
    use super::*;
    use gpui_kit::{TestAppContext, VisualTestContext};

    /// The copy runs on a `HostOps` worker — a real OS thread the test
    /// executor does not own, so parking it proves nothing about whether the
    /// worker is done. This waits for the result instead of assuming it.
    fn wait_until(
        vcx: &mut VisualTestContext,
        what: &str,
        mut done: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            vcx.background_executor.run_until_parked();
            if done(vcx) {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[gpui_kit::test]
    fn a_dropped_file_is_copied_in_and_shows_up_in_the_tree(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("drop-lands");
        let from = scratch("drop-source");
        std::fs::write(from.join("note.txt"), "hello").unwrap();
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);
        let before = rows(&app, &mut vcx);

        app.update_in(&mut vcx, |app, window, cx| {
            app.file_tree_drop_paths(vec![from.join("note.txt")], root.clone(), window, cx);
        });
        wait_until(
            &mut vcx,
            "the copied file never contained the complete payload",
            |_| std::fs::read(root.join("note.txt")).is_ok_and(|bytes| bytes == b"hello"),
        );
        settle(&app, &mut vcx, &root);

        assert_eq!(rows(&app, &mut vcx), before + 1, "the tree never caught up");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&from);
    }

    #[gpui_kit::test]
    fn a_drop_over_a_name_that_is_taken_asks_before_it_writes(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("drop-conflict-no");
        std::fs::write(root.join("note.txt"), "old").unwrap();
        let from = scratch("drop-conflict-no-source");
        std::fs::write(from.join("note.txt"), "new").unwrap();
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);

        app.update_in(&mut vcx, |app, window, cx| {
            app.file_tree_drop_paths(vec![from.join("note.txt")], root.clone(), window, cx);
        });
        wait_until(&mut vcx, "it overwrote without asking", |vcx| {
            vcx.has_pending_prompt()
        });
        vcx.simulate_prompt_answer(t(L10nKey::Cancel));
        settle(&app, &mut vcx, &root);

        assert_eq!(
            std::fs::read_to_string(root.join("note.txt")).unwrap(),
            "old",
            "answering no still replaced the file"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&from);
    }

    #[gpui_kit::test]
    fn answering_yes_replaces_what_was_there(cx: &mut TestAppContext) {
        let _serial = serial();
        let root = scratch("drop-conflict-yes");
        std::fs::write(root.join("note.txt"), "old").unwrap();
        let from = scratch("drop-conflict-yes-source");
        std::fs::write(from.join("note.txt"), "new").unwrap();
        let (app, mut vcx, _pane) = files_panel_on(cx, &root);

        app.update_in(&mut vcx, |app, window, cx| {
            app.file_tree_drop_paths(vec![from.join("note.txt")], root.clone(), window, cx);
        });
        wait_until(&mut vcx, "it never asked", |vcx| vcx.has_pending_prompt());
        vcx.simulate_prompt_answer(t(L10nKey::FileDropReplace));
        wait_until(&mut vcx, "the replacement never landed", |_| {
            std::fs::read_to_string(root.join("note.txt")).is_ok_and(|s| s == "new")
        });
        settle(&app, &mut vcx, &root);

        assert_eq!(
            std::fs::read_to_string(root.join("note.txt")).unwrap(),
            "new"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&from);
    }
}
