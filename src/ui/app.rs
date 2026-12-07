use crate::ui::notification_history::NotificationWindowExt as _;
use crate::ui::program_attention::TerminalViewProgramSource as _;
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::{
    App, Axis, Bounds, Context, Entity, Focusable, Pixels, PromptLevel, Subscription, Window, div,
    img, point, prelude::*, px, size,
};
use lyrel_core::core::machine::TabId;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::core::shells::ShellInventory;
use crate::core::window_state::{WindowGeometry as _, WindowState};
use crate::daemon::protocol::{RemoteKind, ShellSpec};
use crate::daemon::spawn::DaemonMismatch;
use crate::ui::forwards::Forwarding;
use crate::ui::pane::{CloseOutcome, Dir, Pane, PaneSlot};
use crate::ui::scm::ScmIntent;
use crate::ui::search::{
    ActionCatalog, ChromeState, CommandKind, SearchCatalog, SearchEvent, SearchState, SearchTab,
    SearchView, SessionHistory, TerminalCatalog,
};
use crate::ui::session_lifecycle::{
    self, SessionLifecycle, SessionRestore, WindowDeparture, split_machine_held, tab_to_session,
};
use crate::ui::settings::SettingsSection;
use crate::ui::settings_window::SettingsWindow;
use crate::ui::tab::presentation::{OpenedFrom, SpawnAs, inherited_start_dir};
use lyrel_core::core::config::{CursorStyle as ConfigCursorStyle, NewTabPosition, RightPanelTab};
use crate::legacy_terminal::forward_client::ForwardClient;
use crate::legacy_terminal::view::{ChildExited, TerminalView};
use lyrel_ui_base::actions::*;
use lyrel_ui_base::config::Config;
use lyrel_ui_base::host_registry::HostId;
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt, t_plural};
use crate::legacy_terminal::route::ForwardRoute;
use lyrel_ui_base::session::{Session, SessionTab, WorkspaceId, WorkspaceStore};
mod actions;
mod composition;
mod editor_links;
mod editor_navigation;
mod editor_panel;
mod editor_render;
mod file_tree_bridge;
mod initialization;
mod next_terminal_binding;
pub(in crate::ui) use next_terminal_binding::ssh_host as next_ssh_host;
mod pane_binding;
pub(crate) use pane_binding::PendingTerminalRequest;
mod settings_bridge;
pub(crate) mod workbench_layout;
mod workspace_input;
use crate::ui::theme::{apply_theme, set_menus};

use crate::ui::window_chrome::{ChromeCommand, WindowChrome, window_controls_drawn};

/// Where a row taken out of the new-tab menu lands.
///
/// Windows Terminal's rule, and the reason this is a parameter rather than two
/// menus: the same list of shells and hosts serves both, and ⌥ at click time
/// picks between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpawnWhere {
    NewTab,
    /// Beside the pane in front of the user, on [`Axis::Horizontal`] — the
    /// side `SplitRight` already puts a pane on. Deliberately not Windows
    /// Terminal's aspect-ratio guess: a split that lands somewhere different
    /// depending on the shape of the pane cannot be aimed.
    Split,
}

impl SpawnWhere {
    /// Read off the live keyboard state at click time. The menu hands its
    /// handler a synthetic click with no modifiers on it, so there is nowhere
    /// else the ⌥ the user is holding can be found.
    pub(crate) fn from_modifiers(mods: gpui_kit::Modifiers) -> Self {
        if mods.alt {
            SpawnWhere::Split
        } else {
            SpawnWhere::NewTab
        }
    }
}

// The steppers clamp to the same range `sanitize` allows, defined in
// lyrel-core next to the validation: a local, narrower pair used to push a
// config-legal value the wrong way — `font_size: 50` shrank to 48 on "+",
// and the result was written back to the file (#550).
pub(crate) use lyrel_core::core::config::{FONT_SIZE_MAX, FONT_SIZE_MIN};

pub(crate) const FONT_SIZE_STEP: f32 = 1.0;

pub(crate) const UI_FONT_SIZE_STEP: f32 = 1.0;

pub(crate) const EDITOR_FONT_SIZE_STEP: f32 = 1.0;

pub(crate) const LINE_HEIGHT_STEP: f32 = 0.05;

/// How long ⌘⇧T waits for this window's queued edits to reach the machine
/// before asking it for the newest closed tab: polls of [`REOPEN_SETTLE_POLL`].
/// A close is one round trip; two seconds covers a slow link without making a
/// wedged one hang the keypress.
const REOPEN_SETTLE_POLLS: u32 = 40;
const REOPEN_SETTLE_POLL: std::time::Duration = std::time::Duration::from_millis(50);

const RESIZE_STEP: f32 = 0.05;

/// The narrowest the terminal column may be squeezed to by the panels beside
/// it: roughly forty columns at the default font, which is a prompt with room
/// to read what it printed.
pub(crate) const TERMINAL_MIN_W: f32 = 360.;

/// Half the period of the home page's cursor, near enough the terminal's own
/// 530ms that the two do not read as different clocks.
pub(crate) const HOME_CURSOR_BLINK_MS: u64 = 600;

/// How wide one side panel may grow, given the floor under the terminal and the
/// floor under the *other* panel.
///
/// Each panel used to cap itself at half the window and know nothing about the
/// other, so the two of them could take the whole of it between them — two
/// halves leave nothing. On a 720-point window with both open the terminal was
/// left about 260 points, twenty-odd columns of the one pane the window exists
/// to show, and dragging either panel wider took the difference out of it.
/// Reserving the terminal's floor and the other panel's floor first means the
/// pane the user came for is spoken for before either panel is, and the cap
/// that comes out of it bounds the drag and the layout alike — so a panel
/// dragged to its limit stays where it was dropped instead of springing back.
///
/// The half-window cap stays, and this takes whichever of the two binds harder.
/// It is the one that binds on a wide window, where the reservation alone would
/// have *raised* the ceiling — on a 1440-point window it works out to 864, so
/// dropping it would have let a panel grow past where it could before under
/// cover of a change that is only meant to take width away from panels.
///
/// `others_floor` is the sum of the floors under every *other* column that is
/// open — the panel opposite, and the document column when a file or a diff is
/// docked. It is zero for each of them that is closed, which is why this takes
/// floors rather than reading them: only the caller knows what is up.
pub(crate) fn side_panel_max(viewport: f32, own_floor: f32, others_floor: f32) -> f32 {
    (viewport - TERMINAL_MIN_W - others_floor)
        .min(viewport * SIDE_PANEL_MAX_RATIO)
        .max(own_floor)
}

/// The half of the window neither panel may grow past on its own.
const SIDE_PANEL_MAX_RATIO: f32 = 0.5;

/// The narrowest a docked document column may be squeezed to: the header, a
/// readable run of about thirty columns, and the status bar under them. Below
/// this a file is a ribbon of hyphenated fragments and the column is worth
/// less than the terminal width it costs.
pub(crate) const DOCUMENT_MIN_W: f32 = 280.;

/// How wide the docked document column is, given the width the terminal and the
/// document share — the window less the sidebar and the right panel — and the
/// share of it the user asked for.
///
/// `None` is the narrow-window answer: there is no way to give both the
/// terminal and a document a width worth reading, so the caller falls back to
/// filling the workspace for this frame. That fallback is *derived*, never
/// stored — widening the window docks again on the next frame, and the user's
/// saved `document_layout` is untouched throughout.
///
/// The named two-thirds deliberately runs past the half-window cap the side
/// panels obey. That cap is there so neither *panel* can dominate a wide
/// display; the document is the thing the user is reading, and an increment
/// that silently became a half on every window wider than about 720 points of
/// body would be a lie. The terminal's floor still binds.
pub(crate) fn document_column_px(body: f32, ratio: f32) -> Option<f32> {
    if !body.is_finite() || body < TERMINAL_MIN_W + DOCUMENT_MIN_W {
        return None;
    }
    let ratio = if ratio.is_finite() { ratio } else { 0.5 };
    Some((body * ratio).clamp(DOCUMENT_MIN_W, body - TERMINAL_MIN_W))
}

const DOCS_URL: &str = "https://github.com/dlivxpr/lyrel#readme";
const PROJECT_URL: &str = "https://github.com/dlivxpr/lyrel";
const ISSUES_URL: &str = "https://github.com/dlivxpr/lyrel/issues/new";

/// 保存窗口可见内容的边界，供下次启动恢复位置与尺寸。
/// Windows/macOS 后端的 `inner_window_bounds` 默认与窗口边界一致。
fn window_bounds_to_remember(window: &Window) -> Bounds<Pixels> {
    window.inner_window_bounds().get_bounds()
}

use crate::ui::tab::{OverlayTop, Tab, TabSet};

pub(crate) struct Renaming {
    /// The tab being renamed, by tree id rather than index: an index drifts
    /// the moment any other tab closes or the strip reorders, which used to
    /// force every unrelated tab event to throw the half-typed name away —
    /// and left a window where the commit landed on the wrong tab (#598).
    pub(crate) tab: lyrel_core::core::machine::TabId,
    pub(crate) input: Entity<InputState>,
    /// What the box was prefilled with, so a commit can tell an untouched box
    /// from a typed one. The box is seeded with the label already on screen,
    /// which means it is never empty and every commit would otherwise store a
    /// name — including the ones the user never typed.
    prefill: String,
    _subs: Vec<Subscription>,
}

pub(crate) struct WorkspaceRename {
    pub(crate) input: Entity<InputState>,
    _subs: Vec<Subscription>,
}

pub(crate) struct GroupRename {
    /// The pinned group being renamed. By id, so a rename that lands after
    /// another window reordered or renamed the groups still names this one.
    pub(crate) group: crate::core::group_key::GroupId,
    pub(crate) input: Entity<InputState>,
    pub(crate) _subs: Vec<Subscription>,
}

pub struct LyrelApp {
    pub(crate) tabs: TabSet,
    pub(crate) pending_notification_source: Option<crate::ui::notification_history::Source>,
    pub(crate) font_size: f32,
    pub(crate) line_height: f32,
    pub(crate) font_family: String,
    pub(crate) font_family_bold: Option<String>,
    pub(crate) font_family_italic: Option<String>,
    pub(crate) font_fallbacks: Vec<String>,
    pub(crate) font_features: Option<gpui_kit::FontFeatures>,
    terminal_cursor_style: ConfigCursorStyle,
    terminal_scrollback_limit: usize,
    _config_watch: Subscription,
    _keystroke_watch: Subscription,
    _activation_watch: Subscription,
    /// Replays the app-owned window material after a DPI change; see
    /// `ui::theme::replay_window_backdrop_on_scale_change`.
    _bounds_watch: Subscription,
    _git_status_watch: Subscription,
    _diff_scm_watch: Subscription,
    _pane_liveness_watch: Subscription,
    _caffeine_watch: Subscription,
    _appearance_watch: Subscription,
    pub(crate) search: SearchState,
    /// Preset that was live when the search's theme picker started previewing.
    /// `Some` means the theme on screen is a preview that was never written to
    /// disk, and closing the search without confirming puts this one back.
    theme_preview_restore: Option<String>,
    pub(crate) session: SessionLifecycle,
    pub(crate) renaming: Option<Renaming>,
    pub(crate) worktree_prompt: Option<crate::ui::worktree_prompt::WorktreePrompt>,
    pub(crate) remote_dir_browser: Option<crate::ui::remote_dir_browser::WorkbenchDirBrowser>,
    pub(crate) remote_dir_browser_seq: u64,
    /// The worktree removal confirmation, while it shows. Both Git menus —
    /// the Changes panel's branch menu and the status bar's checkout menu —
    /// open it for the checkout their removal entry names (#352).
    pub(crate) worktree_removal: Option<crate::ui::worktree_picker::WorktreeRemoval>,
    pub(crate) status_checkout_focus: gpui_kit::FocusHandle,
    pub(crate) maximized: Option<Entity<TerminalView>>,
    /// Tabs currently executing two-phase hibernation on the daemon.
    /// Keeps `on_child_exited` from treating phase-2 process stops as unexpected exits.
    pub(crate) hibernating_tabs: std::collections::HashSet<lyrel_core::core::machine::TabId>,
    pub(crate) mod_hint_badges: bool,
    /// Generation that owns the pending badge fade-out, independent of later
    /// modifier events which only invalidate the hold-to-reveal timer.
    pub(crate) mod_hint_fade_generation: Option<u64>,
    pub(crate) mod_hint_gen: u64,
    pub(crate) home_focus: gpui_kit::FocusHandle,
    workspace_input: Option<workspace_input::WorkspaceInput>,
    /// Whether the home page's cursor block is on this half-second.
    ///
    /// A `bool` a timer flips, not a per-frame animation — the same shape the
    /// terminal's own cursor uses. `with_animation(...).repeat()` asks for a
    /// frame sixty times a second to change one glyph's opacity twice, and the
    /// home page is otherwise perfectly still: it cost more than a live
    /// terminal did, on a window with nothing open in it.
    pub(crate) home_cursor_on: bool,
    /// The blink phase of a working agent's status dot. Driven by the same
    /// half-second tick as the home cursor, and only while some tab has an
    /// agent at work — two repaints a second, not an animation's sixty.
    pub(crate) working_dot_on: bool,
    pub(crate) shells: ShellInventory,
    pub(crate) shells_host: HostId,
    pub(crate) loopback_panel: Forwarding,
    pub(crate) sftp_panel: crate::ui::sftp::SftpPanelState,
    pub(crate) right_panel: crate::ui::right_panel::RightPanelState,
    pub(crate) scm: crate::ui::scm::ScmPanelState,
    pub(crate) github: crate::ui::github::GitHubPanelState,
    /// In-flight diff probes and their coalesced follow-up refreshes, keyed
    /// by `(host, cwd, source)`. The tracker owns the policy — what may
    /// spawn, what coalesces, what landing is allowed to install — so the app
    /// only supplies the registry lookup and the spawn itself.
    pub(crate) diff_probes: crate::ui::diff_probe::DiffProbeTracker,
    /// In-flight structural reads for the Content-aware diff view, keyed by
    /// `(host, cwd, source, path, epoch)`. Same policy split as the probes:
    /// the tracker decides, the app supplies the registry and the spawn.
    pub(crate) content_fetches: crate::ui::content_diff::ContentFetchTracker,
    pub(crate) file_tree: Entity<crate::ui::file_tree::FileTree>,
    _file_tree_events: Subscription,
    _file_tree_observer: Subscription,
    pub(crate) panel_search: crate::ui::panel_search::PanelSearchState,
    /// The Activity Monitor's per-pane UI state — filter field, sibling
    /// sort, and the expanded/selected sets. The snapshot itself lives in
    /// `right_panel`, shared with Info's Ports section.
    pub(crate) monitor: crate::ui::panel_monitor::MonitorState,
    pub(crate) editor: Entity<lyrel_workbench_editor::code_editor::EditorPanelState>,
    code_blocks: std::collections::HashMap<workbench_layout::CodeView, workbench_layout::CodeBlock>,
    workbench_layout: Option<(
        WorkspaceId,
        lyrel_core::core::machine::workbench::WorkbenchLayout,
    )>,
    _editor_events: Subscription,
    _editor_observer: Subscription,
    pub(crate) sidebar_width: Rc<Cell<f32>>,
    pub(crate) sidebar_dragging: Rc<Cell<bool>>,
    last_settings_location: (SettingsSection, gpui_kit::Point<gpui_kit::Pixels>),
    pub(crate) right_panel_width: Rc<Cell<f32>>,
    pub(crate) right_panel_dragging: Rc<Cell<bool>>,
    /// The docked document column's share of the terminal column, live. Held
    /// beside the config value rather than in it for the same reason the two
    /// panel widths are: a drag writes this cell on every mouse move and the
    /// config once, on mouse up.
    pub(crate) document_ratio: Rc<Cell<f32>>,
    pub(crate) document_dragging: Rc<Cell<bool>>,
    pub(crate) right_panel_visible: bool,
    pub(crate) right_panel_tab: RightPanelTab,
    /// The browser's one address field and the row it lives in (#391).
    pub(crate) browser_chrome: Option<crate::ui::browser::BrowserChrome>,
    /// Window-level coordination between covering overlays and native child
    /// surfaces (#391; #403 extends the cover sources).
    pub(crate) surface_coordinator: crate::ui::surface_coordinator::SurfaceCoordinator,
    pub(crate) right_panel_nav_focus: gpui_kit::FocusHandle,
    pub(crate) right_panel_nav_return: Option<gpui_kit::FocusHandle>,
    pub(crate) right_panel_nav_wait: Cell<u8>,
    pub(crate) right_panel_nav_renders: Cell<u8>,
    /// The Session History tool's view state: which directory it follows and
    /// the listing bound to it. The list's keyboard stop lives beside it.
    pub(crate) session_history: crate::ui::session_history::SessionHistoryPanel,
    pub(crate) session_history_focus: gpui_kit::FocusHandle,
    pub(crate) sidebar_collapsed: bool,
    /// Panel boundary slides in flight, one slot per `PanelBoundary`. A toggle
    /// flips the settled state immediately and parks the visual seam's journey
    /// here; see `crate::ui::panel_slide`.
    pub(crate) panel_slides: crate::ui::panel_slide::PanelSlides,
    pub(crate) document_motion: crate::ui::document_column::DocumentMotion,
    pub(crate) sidebar_scroll: gpui_kit::ScrollHandle,
    /// The sidebar row or group header brought into view the next time it is
    /// drawn. Read by the row/header, not by `activate`: a new tab has no row
    /// yet, and the list's children are groups, so a tab index is no child
    /// index. Keyed by the tab or group identity, not its position, so a
    /// reorder or close in between cannot point it at another tab.
    pub(crate) sidebar_reveal: Rc<RefCell<Option<crate::ui::tab_sidebar::SidebarNavTarget>>>,
    /// The one keyboard Tab stop for the visible terminal-tab sidebar. Focus
    /// stays here while arrow keys rove a domain-keyed active descendant, so
    /// activating a tab does not hand the keyboard to its shell.
    pub(crate) sidebar_nav_focus: gpui_kit::FocusHandle,
    /// The row or group header the sidebar's roving focus ring is on. Keyed by
    /// domain identity rather than a slot: insertion, close, regrouping and
    /// reorder all move rows without changing what this names.
    pub(crate) sidebar_nav_target: Option<crate::ui::tab_sidebar::SidebarNavTarget>,
    pub(crate) reorder: Rc<RefCell<Option<crate::ui::reorder::Reorder>>>,
    pub(crate) pane_drag: crate::ui::pane_drag::PaneDragState,
    /// Pane whose header is temporarily revealed via `RevealPaneHeader`.
    pub(crate) revealed_pane_header: Option<gpui_kit::EntityId>,
    /// One-shot flag asking `pane_drag::handle` to focus the revealed header.
    pub(crate) pending_focus_pane_header: Option<gpui_kit::EntityId>,
    pub(crate) parked_deck: Entity<crate::ui::parked_deck::ParkedDeck>,
    _parked_deck_sub: Subscription,
    /// Where a tab held over the layout would be grafted in, as the last
    /// painted frame read it. The same bargain the pane drag's landing keeps:
    /// offered only once the tree agrees it changes something, so releasing
    /// over a highlight always does what the highlight showed.
    pub(crate) tab_merge: Cell<
        Option<(
            lyrel_core::core::machine::TabId,
            crate::ui::pane_drag::DropZone<gpui_kit::EntityId>,
        )>,
    >,
    /// 左侧标签行的上一帧几何；折叠分组中未绘制的行不接受拖放。
    pub(crate) sidebar_slots: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    /// Where each pinned group's block was drawn last frame, so a tab held
    /// over one can be told which group it is over. Only pinned groups are
    /// here: an auto group's membership is decided by cwd, so dropping a tab
    /// into one has no meaning to record.
    pub(crate) sidebar_group_slots:
        Rc<RefCell<Vec<(crate::core::group_key::GroupId, Bounds<Pixels>)>>>,
    /// Where the divider between the pinned groups and the rest was drawn
    /// last frame. Everything below it is auto grouping's: a tab dropped
    /// there leaves its pinned group, and an auto group's header lifted
    /// above it is pinned.
    pub(crate) sidebar_divider: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// This workspace's pinned groups and folds, as the machine tree holds
    /// them. Adopted from every pull and every `GroupsChanged`, and pushed
    /// back as one `WorkspaceSetGroups` whenever this window edits it.
    pub(crate) sidebar_groups: crate::core::group_key::WorkspaceGroups,
    /// Session-row and group-disclosure motion: which rows are arriving or
    /// leaving, which groups are opening or shutting, and what the leaving
    /// rows last showed. The work-area render feeds it a membership diff
    /// each frame and the sidebar render paints what it returns; nothing
    /// outside `tab_sidebar` touches it. RefCell, like the slot rectangles
    /// beside it: render is `&self`, and the diff has to happen where the
    /// frame is built.
    pub(crate) sidebar_motion: RefCell<crate::ui::tab_sidebar::SidebarMotion>,
    /// Where the active tab's panes were last drawn, which is the frame of
    /// reference a drag's landing is worked out in.
    pub(crate) pane_area: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(crate) pane_ghost: crate::ui::pane_ghost::PaneGhostState,
    pub(crate) remote_input_notice: crate::ui::notice::NoticeSlot,
    pub(crate) ssh_status_notice: crate::ui::notice::NoticeSlot,
    pub(crate) pending_handoffs: Rc<RefCell<crate::ui::pending_pane::PendingHandoffs>>,
    pub(crate) title_bridge: crate::ui::title_bridge::TitleBridgeState,
    pub(crate) file_search: Entity<InputState>,
    _file_search_sub: Subscription,
    pub(crate) settings: Option<Entity<SettingsWindow>>,
    settings_events: Option<Subscription>,
    /// The window settings are drawn in, and the workspace window that opened
    /// it (where focus goes back to on close). `None` while settings is shut —
    /// and always in tests, which keep drawing settings over the workspace so
    /// they can drive it through the one test window they have.
    pub(crate) settings_window: Option<(gpui_kit::AnyWindowHandle, gpui_kit::AnyWindowHandle)>,
    pub(crate) ssh_prompt: crate::ui::ssh_prompt::SshPromptState,
    /// A close question is on screen. It carries no target: the answer acts on
    /// the tab or pane captured when the question was raised, not on whatever
    /// the app happens to be pointing at by the time it is answered.
    pub(crate) close_prompt_open: bool,
    window_bounds: Bounds<Pixels>,
    pub(crate) workspace: WorkspaceId,
    pub(crate) workspace_rename: Option<WorkspaceRename>,
    pub(crate) group_rename: Option<GroupRename>,
    window_title: std::cell::RefCell<String>,
    pub(crate) status_clock: Entity<crate::ui::status_bar::Clock>,
    /// The shared host-metrics sampler this window demands; held only while
    /// the title bar or the monitor shows its host (#373).
    pub(crate) metric_view: Option<Entity<crate::ui::host_metrics::HostMetricsView>>,
    /// The Lyrel component-usage sampler the monitor's resource section
    /// demands; held only while that section is on screen (#377). The title
    /// bar never holds it, so it never pays for process sampling.
    pub(crate) lyrel_usage_view: Option<Entity<crate::ui::lyrel_usage::LyrelUsageView>>,
    pub(crate) disk_view: Option<Entity<crate::ui::host_disk::HostDiskView>>,
    pub(crate) notification_bell: Entity<crate::ui::notification_history::NotificationBell>,
    _notification_bell_sub: Subscription,
    pub(crate) program_attention: crate::ui::program_attention::ProgramAttention,
    pub(crate) status_document_focus: Option<(TabId, bool)>,
    pub(crate) connect: crate::ui::remote_workspace::connection::WindowConnection,
    pub(crate) switcher: Option<crate::ui::switcher::Switcher>,
    pub(crate) host_snapshots: std::collections::HashMap<
        lyrel_ui_base::host_registry::HostId,
        crate::ui::switcher::HostSnapshot,
    >,
    /// Errors reported for a remote host that should be shown inside that host's
    /// switcher group instead of as a global modal or toast.
    pub(crate) remote_host_errors: std::collections::HashMap<String, String>,
    /// Parked switcher groups (#485) whose notice the user dismissed by key —
    /// the entries stay, only the "will not reconnect" block is hidden.
    pub(crate) parked_dismissed: std::collections::HashSet<String>,
    /// Launched exact Antigravity resumes whose native conversation identity
    /// has not been observed yet (#385). A different reported id is a failed
    /// exact resume; the pane itself is left alone.
    pub(crate) exact_resumes: Vec<crate::ui::agent_launch::ExactResumeExpectation>,
    /// Coding agents discovered on the active connected Managed Remote host via
    /// `Host::resolve_executable`, scoped to `remote_agents_host`.
    pub(crate) remote_agents_host: lyrel_ui_base::host_ops::HostId,
    pub(crate) remote_agents: Vec<crate::core::cli_agent::CLIAgent>,
    pub(crate) remote_agents_seq: u64,
    /// Why the window opened with no terminal in it. Shown on the home screen,
    /// which is otherwise indistinguishable from having closed everything.
    pub(crate) startup_error: Option<gpui_kit::SharedString>,
}

/// What a raised close question is about. Tabs are named by their id, not their
/// index: a tab that exits on its own while the question is on screen shifts
/// every index after it, and answering "Close" must not then end a bystander.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseConfirm {
    /// Ask the user if `confirm_close` requires it; if accepted normally, retain in daemon.
    Ask,
    /// Already confirmed for normal close (retain in daemon pending-close when supported).
    Retain,
    /// Explicitly confirmed as "Terminate now" — bypass pending-close retention and kill immediately.
    TerminateNow,
}

impl CloseConfirm {
    fn is_confirmed(self) -> bool {
        !matches!(self, Self::Ask)
    }

    fn terminate_now(self) -> bool {
        matches!(self, Self::TerminateNow)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloseTarget {
    Tab(lyrel_core::core::machine::TabId),
    Pane(gpui_kit::EntityId),
    /// Close Other Tabs, keeping this one.
    OtherTabs(lyrel_core::core::machine::TabId),
    /// Close Tabs to the Right of this one.
    TabsRightOf(lyrel_core::core::machine::TabId),
}

/// Why closing needs a question first. Closing a tab is the highest-frequency
/// destructive key in any terminal, and the product's headline claim is that
/// shells outlive the app — so the one action that permanently ends one has to
/// name what it is about to end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CloseReason {
    LiveSsh,
    Busy(crate::legacy_terminal::view::PaneBusy),
    /// Nothing is running; the user asked to be asked anyway
    /// ([`ConfirmClose::Always`](lyrel_core::core::config::ConfirmClose::Always)).
    Idle,
    /// A bulk close of this many tabs, asked about once for all of them.
    Tabs(usize),
}

/// Whether closing one pane needs a question, and which.
///
/// The SSH warning comes first and is not governed by `mode`: it is an opt-in
/// of its own, and `Never` must not quietly switch it off.
fn close_reason(
    mode: lyrel_core::core::config::ConfirmClose,
    warn_ssh: bool,
    busy: Option<crate::legacy_terminal::view::PaneBusy>,
) -> Option<CloseReason> {
    use lyrel_core::core::config::ConfirmClose;
    if warn_ssh {
        return Some(CloseReason::LiveSsh);
    }
    match mode {
        ConfirmClose::Never => None,
        ConfirmClose::WhenBusy => busy.map(CloseReason::Busy),
        ConfirmClose::Always => Some(busy.map_or(CloseReason::Idle, CloseReason::Busy)),
    }
}

/// The question to put to the user before ending work that is still going on.
fn close_prompt(ends_the_tab: bool, reason: &CloseReason) -> (String, String) {
    use crate::legacy_terminal::view::PaneBusy;
    use lyrel_ui_base::i18n::L10nKey;
    match reason {
        CloseReason::LiveSsh => (
            t(L10nKey::CloseSshConnectionTitle).to_string(),
            t(L10nKey::CloseSshConnectionBody).to_string(),
        ),
        CloseReason::Busy(busy) => {
            let title = match ends_the_tab {
                true => t(L10nKey::CloseTabBusyTitle),
                false => t(L10nKey::ClosePaneBusyTitle),
            };
            let body = match busy {
                PaneBusy::Command(what) => t_fmt(L10nKey::CloseBusyCommandBody, &[("what", what)]),
                PaneBusy::Agent(name) => t_fmt(L10nKey::CloseBusyAgentBody, &[("agent", name)]),
            };
            (title.to_string(), body)
        }
        CloseReason::Idle => {
            let title = match ends_the_tab {
                true => t(L10nKey::CloseTabBusyTitle),
                false => t(L10nKey::ClosePaneBusyTitle),
            };
            (title.to_string(), t(L10nKey::CloseIdleBody).to_string())
        }
        CloseReason::Tabs(count) => (
            lyrel_ui_base::i18n::t_plural(L10nKey::CloseTabsTitle, *count, &[]),
            t(L10nKey::CloseTabsBody).to_string(),
        ),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ForkPlacement {
    NewTab,
    Split { axis: Axis, before: bool },
}

pub(crate) struct TabAgentSession {
    pub(crate) fork_label: Option<&'static str>,
    pub(crate) session_id: Option<String>,
    pub(crate) remote: bool,
}

impl TabAgentSession {
    pub(crate) fn forkable(&self) -> bool {
        self.fork_label.is_some() && self.session_id.is_some() && !self.remote
    }
}

/// What a full-window overlay (settings, the opened file, the diff view)
/// paints between its own fill and its content.
///
/// Those overlays fill opaquely on purpose, so the OS backdrop cannot show
/// through their text — but that fill also sits on top of the background
/// image the workspace root paints, and would erase it for as long as an
/// overlay is open. So each one repaints the image, then the workspace's own
/// translucent fill over it. That second layer is what keeps the overlay
/// readable: it dims the image to exactly the strength it had when these
/// overlays were themselves translucent, before they were made opaque.
///
/// Empty when the theme has no image — then the opaque fill alone is already
/// what the overlay wants, and a second pass of the same paint buys nothing.
pub(crate) fn overlay_surface_layers(cx: &App) -> Vec<gpui_kit::Div> {
    match window_background_image_layer(cx) {
        Some(image) => vec![
            image,
            div()
                .absolute()
                .inset_0()
                .bg(crate::ui::theme::workspace_background(cx)),
        ],
        None => Vec::new(),
    }
}

/// The theme's background image as a full-bleed layer.
pub(crate) fn window_background_image_layer(cx: &App) -> Option<gpui_kit::Div> {
    let image = cx
        .try_global::<lyrel_ui_base::presets::ActiveBackground>()?
        .image
        .clone()?;
    Some(
        div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .opacity(image.opacity)
            .child(
                img(image.path)
                    .size_full()
                    .object_fit(gpui_kit::ObjectFit::Cover),
            ),
    )
}

/// The id the fullscreen hint is pushed under, so that entering again replaces
/// it and leaving takes it away.
struct FullscreenHint;

impl LyrelApp {
    pub(crate) fn save_session(&self, cx: &mut App) {
        session_lifecycle::record_window(
            self.workspace,
            &self.tabs,
            WindowState::from_bounds(self.window_bounds),
            cx,
        );
        crate::ui::tree_sync::sync_window(self, cx);
    }

    pub(crate) fn detach_workspace(&self, cx: &mut App) {
        self.save_session(cx);
        session_lifecycle::depart_window(
            self.workspace,
            &self.tabs,
            &self.session,
            WindowDeparture::Close,
            cx,
        );
    }

    /// Opens a second window, on a workspace of its own.
    ///
    /// A window on *this* workspace is not the other reading of "new window";
    /// it is a thing the app cannot hold. `WindowRegistry` is keyed by
    /// workspace — `window_for`, `app_for`, `unregister` and `rebind` all
    /// address a window by the workspace it shows — and `windows::open`
    /// answers a workspace that already has a window by activating it. Asking
    /// for the current one here would raise the window you are already in.
    ///
    /// So this is the same call the switcher makes for "Open in New Window",
    /// with no workspace named: a fresh one, which is also what a new window
    /// holds everywhere else it is offered.
    pub(crate) fn new_window(&self, cx: &mut App) {
        crate::ui::windows::open(cx, None);
    }

    fn prepare_window_close(&self, cx: &mut App) {
        let last_window = crate::ui::windows::WindowRegistry::count(cx) <= 1;
        self.detach_workspace(cx);
        if last_window {
            session_lifecycle::retire_last_window(cx);
        }
    }

    fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let unsaved = self.editor_unsaved(cx);
        if self.editor_guard_unsaved(
            unsaved,
            lyrel_workbench_editor::code_editor::saving::AfterUnsaved::CloseWindow,
            window,
            cx,
        ) {
            return;
        }
        self.prepare_window_close(cx);
        self.editor
            .update(cx, |editor, cx| editor.lsp_window_closed(cx));
        window.remove_window();
    }

    /// The window close a question about unsaved files was holding up.
    pub(crate) fn close_window_after_unsaved(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_window(window, cx);
    }

    pub(crate) fn teardown_workspace_forwards(&self, cx: &gpui_kit::App) {
        let Some(route) = self
            .tabs
            .iter()
            .flat_map(|tab| tab.pane.terminals())
            .find_map(|leaf| {
                let view = leaf.read(cx);
                let workspace = view.workspace().cloned()?;
                Some(ForwardRoute::new(view.pane_id, Some(workspace)))
            })
        else {
            return;
        };
        cx.background_executor()
            .spawn(async move {
                let left = ForwardClient::teardown(&route);
                if !left.is_empty() {
                    log::warn!("{} forwards survived a workspace teardown", left.len());
                }
            })
            .detach();
    }

    pub(crate) fn stop_workspace(
        &mut self,
        id: WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::ui::windows::confirm_and_stop(cx, window, id);
        cx.notify();
    }

    pub(crate) fn delete_workspace(
        &mut self,
        id: WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::ui::windows::confirm_and_delete(cx, window, id);
        cx.notify();
    }

    pub(crate) fn select_workspace_slot(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((id, _open)) = crate::ui::windows::menu_order(cx).get(index).copied() else {
            return;
        };
        self.reveal_workspace(id, window, cx);
    }

    pub(crate) fn reveal_workspace(
        &mut self,
        id: WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(handle) = crate::ui::windows::WindowRegistry::window_for(cx, id) {
            let _ = handle.update(cx, |_, other, _| other.activate_window());
            return;
        }
        // Switching workspaces happens in place. A second window is something
        // you ask for — with the platform modifier, or "Open in New Window".
        self.switch_workspace(Some(id), window, cx);
    }

    /// Trades this window's workspace for another one. `None` starts a fresh
    /// workspace here rather than opening one in a new window.
    pub(crate) fn switch_workspace(
        &mut self,
        id: Option<WorkspaceId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_workspace_inner(id, true, window, cx);
    }

    /// Switches this window's workspace without taking over remote control
    /// ownership (used by client-local focus history navigation).
    pub(crate) fn switch_workspace_without_takeover(
        &mut self,
        id: WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_workspace_inner(Some(id), false, window, cx);
    }

    fn switch_workspace_inner(
        &mut self,
        id: Option<WorkspaceId>,
        take_control: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = self.workspace;
        if id == Some(previous) {
            return;
        }
        self.workspace_input = None;
        // Anything parked for the workspace we are leaving is now meaningless.
        self.tabs.clear_pending();
        self.pending_notification_source = None;
        if !self.tabs.is_empty() {
            self.save_session(cx);
        }
        session_lifecycle::depart_window(
            previous,
            &self.tabs,
            &self.session,
            WindowDeparture::Switch,
            cx,
        );

        let claimed = WorkspaceStore::claim(cx, id);
        crate::ui::windows::WindowRegistry::rebind(cx, previous, claimed);
        crate::ui::remote_workspace::RemoteLinks::supervise(cx, claimed);
        if take_control {
            // Switching to a workspace is asking for it: if a remote client is
            // driving it, this window takes it over (a no-op for a remote one).
            crate::ui::local_link::LocalLink::open_explicitly(cx, claimed);
        }
        // Forgotten on the way in as well as on the way out. `adopt_workspace`
        // puts the empty session up before the pull below orders the real one,
        // and it saves what it put up: a window showing nothing, syncing
        // against whatever this workspace was left Primed and informed with
        // the last time it was visited, which is a Full diff that closes every
        // tab on the machine (#716). Arriving speaks for nothing until a pull
        // says otherwise.
        crate::ui::tree_sync::forget(cx, claimed);
        self.adopt_workspace(claimed, Session::default(), window, cx);
        if id == Some(claimed) && self.home_focus.is_focused(window) {
            self.workspace_input = Some(workspace_input::WorkspaceInput::begin(claimed));
        }
        // This method runs under the app's own update lease, so the tabs the
        // pull must see are the ones just adopted here — reading the app back
        // out of `cx` (as `tabs_on_screen` would) is an abort in gpui.
        let showing = self.tabs.iter().map(|t| t.id()).collect();
        crate::ui::tree_sync::hydrate_window_with_tabs(cx, claimed, showing);
    }

    pub(crate) fn adopt_workspace(
        &mut self,
        id: WorkspaceId,
        session: Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search.is_open() {
            self.close_search(window, cx);
        }
        let previous_host = self.spawn_host(cx);
        if previous_host != WorkspaceStore::host_of(cx, id) || self.workspace != id {
            self.worktree_prompt = None;
            self.remote_dir_browser = None;
        }
        self.workspace = id;
        self.adopt_tool_layout(id, cx);
        self.rebind_host(previous_host, cx);
        self.refresh_shells(cx);
        let handoff_tab = self.workspace_input.as_ref().and_then(|handoff| {
            handoff
                .requested_tab()
                .or_else(|| session.tabs.get(session.active)?.tree_id)
        });
        let font_size = self.font_size;
        let pane_ws = self.window_workspace(cx);
        let (tabs, active, dropped) = SessionRestore::tabs(
            pane_ws,
            self.workspace,
            Some(session),
            font_size,
            window,
            cx,
        );
        if dropped > 0 {
            window.notify_app(
                crate::ui::notification_history::Notification::warning(t_plural(
                    L10nKey::AppTabsNotRestored,
                    dropped,
                    &[],
                )),
                cx,
            );
        }
        self.tabs.replace(tabs, active);
        self.maximized = None;
        self.wake_active_if_asleep(window, cx);
        self.save_session(cx);
        crate::ui::windows::refresh_menu(cx);
        self.focus_active(window, cx);
        if handoff_tab.is_some() {
            self.claim_pending_tab(window, cx);
        }
        self.bind_workspace_input(handoff_tab, window, cx);
        cx.notify();
    }

    /// Ask the machine to accept the saved layout before any replacement pane
    /// starts. Only a workspace with no daemon entry uses the window's list.
    fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.session.begin_reopen() {
            return;
        }
        if self.undo_next_close(window, cx) {
            self.session.finish_reopen();
            return;
        }
        let Some((client, machine_ws)) = crate::ui::tree_sync::closed_tabs_link(cx, self.workspace)
        else {
            self.session.finish_reopen();
            self.reopen_closed_here(window, cx);
            return;
        };
        let owner = self.workspace;
        let host = WorkspaceStore::host_of(cx, owner);
        let insert_at = self.new_tab_insert_at(cx);
        let undo_supported = crate::ui::tree_sync::supports_undo_close_on(cx, owner);
        cx.spawn_in(window, async move |this, cx| {
            enum ReopenAnswer {
                Undone(Box<lyrel_core::core::machine::UndoneClose>),
                History(Box<lyrel_core::core::machine::ReopenedTab>),
                None,
            }

            let finish_client = client.clone();
            // The close being undone may still be queued for the machine.
            // Asking before it lands would reopen the tab closed before it.
            for _ in 0..REOPEN_SETTLE_POLLS {
                let settled = this
                    .update(cx, |app, cx| {
                        (app.workspace == owner)
                            .then(|| crate::ui::tree_sync::tree_ops_settled(cx, owner))
                    })
                    .ok()
                    .flatten();
                let Some(settled) = settled else {
                    let _ = this.update(cx, |app, _| app.session.finish_reopen());
                    return;
                };
                if settled {
                    break;
                }
                cx.background_executor().timer(REOPEN_SETTLE_POLL).await;
            }
            let Some(answer) = lyrel_ui_base::host_ops::off_thread(move || {
                use lyrel_core::daemon::control::{ControlRequest, ReplyOk};
                if undo_supported {
                    match client.call(ControlRequest::UndoClose {
                        workspace: machine_ws,
                        id: None,
                    })? {
                        ReplyOk::UndoneClose(Some(undone)) => {
                            return Ok(ReopenAnswer::Undone(undone));
                        }
                        ReplyOk::UndoneClose(None) => {}
                        other => {
                            return Err(std::io::Error::other(format!(
                                "UndoClose answered {other:?}"
                            )));
                        }
                    }
                }
                let selected = match client.call(ControlRequest::TabReopen {
                    workspace: machine_ws,
                    tab: None,
                })? {
                    ReplyOk::ReopenedTab(Some(reopened)) => reopened,
                    ReplyOk::ReopenedTab(None) => return Ok(ReopenAnswer::None),
                    other => {
                        return Err(std::io::Error::other(format!(
                            "TabReopen answered {other:?}"
                        )));
                    }
                };
                match client.call(ControlRequest::TabAcceptReopen {
                    workspace: machine_ws,
                    tab: selected.tab.id,
                    attempt: selected.attempt,
                    at: insert_at as u64,
                })? {
                    ReplyOk::ReopenedTab(Some(reopened)) => Ok(ReopenAnswer::History(reopened)),
                    other => Err(std::io::Error::other(format!(
                        "TabAcceptReopen answered {other:?}"
                    ))),
                }
            })
            .await
            else {
                let _ = this.update(cx, |app, _| app.session.finish_reopen());
                return;
            };
            let applied = this.update_in(cx, |app, window, cx| {
                if app.workspace != owner || WorkspaceStore::host_of(cx, owner) != host {
                    return None;
                }
                match answer {
                    Ok(ReopenAnswer::Undone(undone)) => {
                        app.apply_undone_close(*undone, owner, host, machine_ws, window, cx);
                        return None;
                    }
                    Ok(ReopenAnswer::History(reopened)) => {
                        let attempt = reopened.attempt;
                        let existing = app.tabs.iter().position(|tab| tab.id() == reopened.tab.id);
                        if let Some(ix) = existing {
                            app.remember_active_pane(window, cx);
                            app.maximized = None;
                            app.tabs.select(ix);
                            app.focus_active(window, cx);
                            cx.notify();
                            return Some(attempt);
                        }
                        let at = reopened.position.unwrap_or(insert_at as u64) as usize;
                        let at = at.min(app.tabs.len());
                        let st = crate::ui::tree_sync::session_tab_from_reopened(&reopened);
                        crate::ui::tree_sync::note_reopened(
                            cx, owner, host, machine_ws, at, *reopened,
                        );
                        return app
                            .put_back_closed_tab(st, at, window, cx)
                            .ok()
                            .map(|()| attempt);
                    }
                    Ok(ReopenAnswer::None) => app.reopen_closed_here(window, cx),
                    Err(error) => {
                        log::warn!("could not reopen a closed tab: {error}");
                        window.notify_app(
                            crate::ui::notification_history::Notification::error(t(
                                L10nKey::AppReopenTabFailed,
                            )),
                            cx,
                        );
                    }
                }
                None
            });
            if let Ok(Some(attempt)) = applied {
                let finished = lyrel_ui_base::host_ops::off_thread(move || {
                    finish_client.call(
                        lyrel_core::daemon::control::ControlRequest::TabFinishReopen {
                            workspace: machine_ws,
                            attempt,
                        },
                    )
                })
                .await;
                if let Some(Err(error)) = finished {
                    log::warn!("could not confirm delivery of reopened tab: {error}");
                }
            }
            let _ = this.update(cx, |app, _| app.session.finish_reopen());
        })
        .detach();
    }

    fn reopen_closed_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(st) = self.session.take_closed() else {
            return;
        };
        let at = self.new_tab_insert_at(cx);
        if let Err(st) = self.put_back_closed_tab(st, at, window, cx) {
            self.session.remember_close(*st);
        }
    }

    fn apply_undone_close(
        &mut self,
        undone: lyrel_core::core::machine::UndoneClose,
        owner: WorkspaceId,
        host: HostId,
        machine_ws: WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use lyrel_core::core::machine::PendingCloseKind;

        if let PendingCloseKind::Pane {
            tab_id,
            pane_id,
            ref position,
            ..
        } = undone.entry.kind
            && let Some(tab_idx) = self.tabs.iter().position(|t| t.id() == tab_id)
        {
            let snapshot = crate::ui::tree_sync::session_pane_from_record(pane_id, &undone.panes);
            let pane_ws = self.window_workspace(cx);
            if let Some(slot) = SessionRestore::reopen_pane(
                pane_ws,
                self.workspace,
                self.font_size,
                &snapshot,
                window,
                cx,
            ) {
                let target_entity = position
                    .siblings()
                    .iter()
                    .find_map(|sib_id| {
                        self.tabs[tab_idx]
                            .pane
                            .terminals()
                            .into_iter()
                            .find(|v| v.read(cx).pane_id == *sib_id)
                            .map(|v| v.entity_id())
                    })
                    .or_else(|| self.tabs[tab_idx].pane.first_leaf().map(|l| l.entity_id()));
                let axis = match position.axis() {
                    lyrel_core::core::machine::Axis::Horizontal => gpui_kit::Axis::Horizontal,
                    lyrel_core::core::machine::Axis::Vertical => gpui_kit::Axis::Vertical,
                };
                if let Some(anchor) = target_entity {
                    let restored_leaf = slot.clone();
                    if self.tabs[tab_idx]
                        .pane
                        .split_leaf(anchor, axis, position.first(), slot)
                    {
                        self.remember_active_pane(window, cx);
                        self.maximized = None;
                        self.tabs.select(tab_idx);
                        crate::ui::tree_sync::note_undone_pane(
                            cx,
                            owner,
                            host,
                            machine_ws,
                            undone.tab,
                            undone.panes,
                        );
                        self.focus_leaf(&restored_leaf, window, cx);
                        self.save_session(cx);
                        cx.notify();
                        return;
                    }
                }
            }
        }

        let existing = self.tabs.iter().position(|tab| tab.id() == undone.tab.id);
        if let Some(ix) = existing {
            self.remember_active_pane(window, cx);
            self.maximized = None;
            self.tabs.select(ix);
            self.focus_active(window, cx);
            cx.notify();
            return;
        }
        let at = undone.tab_index.min(self.tabs.len());
        let st = crate::ui::tree_sync::session_tab_from_undone(&undone);
        crate::ui::tree_sync::note_undone_tab(
            cx,
            owner,
            host,
            machine_ws,
            at,
            undone.tab,
            undone.panes,
        );
        let _ = self.put_back_closed_tab(st, at, window, cx);
    }

    /// Rebuild a closed tab and open it where a new tab would go. Every pane
    /// asks the daemon for the one it names: attached if it is somehow still
    /// running, otherwise a fresh shell in its cwd opening on its last screen.
    /// Hands the tab back when no pane in it would start.
    fn put_back_closed_tab(
        &mut self,
        st: SessionTab,
        insert_at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), Box<SessionTab>> {
        let pane_ws = self.window_workspace(cx);
        let tab =
            match SessionRestore::reopen(pane_ws, self.workspace, self.font_size, st, window, cx) {
                Ok(tab) => tab,
                Err(st) => {
                    window.notify_app(
                        crate::ui::notification_history::Notification::error(t(
                            L10nKey::AppReopenTabFailed,
                        )),
                        cx,
                    );
                    return Err(st);
                }
            };
        self.remember_active_pane(window, cx);
        self.maximized = None;
        self.tabs.insert(insert_at, tab);
        self.tabs.select(insert_at);
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
        Ok(())
    }

    pub(crate) fn owns_leaf(&self, leaf_id: u64) -> bool {
        self.tabs.iter().any(|t| {
            t.pane
                .leaves()
                .iter()
                .any(|l| l.entity_id().as_u64() == leaf_id)
        })
    }

    pub(crate) fn agent_rows(&self, cx: &App) -> Vec<crate::ui::tray::AgentRow> {
        use crate::core::cli_agent::AgentStatus;
        let now_ms = lyrel_core::core::config::unix_now().saturating_mul(1000);
        let mut agents = Vec::new();
        for tab in &self.tabs {
            for leaf in tab.pane.terminals() {
                let view = leaf.read(cx);
                let Some(agent) = view.agent() else { continue };
                let session = view.agent_session();
                let status = session.as_ref().map_or(AgentStatus::Idle, |s| s.status);
                let since_ms = session.as_ref().and_then(|s| s.since_ms);
                let waited = session
                    .as_ref()
                    .filter(|s| s.status == AgentStatus::Waiting)
                    .and_then(|s| s.status_age_secs(now_ms))
                    .map(crate::ui::home::waiting_for);
                let dir = view
                    .cwd()
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
                let branch = view.git_status(cx).map(|g| g.branch);
                let detail = match (dir, branch) {
                    (Some(dir), Some(branch)) => format!("{dir} @ {branch}"),
                    (Some(dir), None) => dir,
                    (None, _) => String::new(),
                };
                agents.push(crate::ui::tray::AgentRow {
                    leaf_id: leaf.entity_id().as_u64(),
                    agent,
                    status,
                    detail,
                    since_ms,
                    unread: view.agent_result_unread(),
                    waited,
                });
            }
        }
        agents
    }

    /// Use the tray's retained-pane identity and reveal route, including other windows.
    pub(crate) fn focus_next_agent_needing_attention(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let me = cx.entity_id();
        let mut rows = Vec::new();
        let mut seen_self = false;
        // Stable registry/tab/pane order breaks equal and unknown-age ties.
        // Never read this entity through the registry while it is already leased.
        for (_, weak) in crate::ui::windows::WindowRegistry::open_windows(cx) {
            let Some(app) = weak.upgrade() else { continue };
            if app.entity_id() == me {
                seen_self = true;
                rows.extend(self.agent_rows(cx));
            } else {
                rows.extend(app.read(cx).agent_rows(cx));
            }
        }
        if !seen_self {
            rows.extend(self.agent_rows(cx));
        }
        let current = self
            .focused_leaf(window, cx)
            .map(|leaf| leaf.entity_id().as_u64());
        let Some(leaf_id) = crate::ui::tray::next_needing_attention(&rows, current) else {
            window.notify_app(t(L10nKey::AppNoAgentNeedsAttention), cx);
            return;
        };
        if self.owns_leaf(leaf_id) {
            self.handle_tray_action(
                crate::ui::tray::TrayAction::RevealPane { leaf_id },
                window,
                cx,
            );
        } else {
            cx.defer(move |cx| crate::ui::tray::reveal_pane(leaf_id, cx));
        }
    }

    pub(crate) fn handle_tray_action(
        &mut self,
        action: crate::ui::tray::TrayAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::tray::TrayAction;
        fn surface_window(window: &mut Window, cx: &mut App) {
            cx.activate(true);
            window.activate_window();
        }
        match action {
            TrayAction::ShowWindow => surface_window(window, cx),
            TrayAction::RevealPane { leaf_id } => {
                let tab_ix = self.tabs.iter().position(|t| {
                    t.pane
                        .leaves()
                        .iter()
                        .any(|l| l.entity_id().as_u64() == leaf_id)
                });
                if let Some(ix) = tab_ix {
                    self.activate(ix, window, cx);
                    if self
                        .maximized
                        .as_ref()
                        .is_some_and(|m| m.entity_id().as_u64() != leaf_id)
                    {
                        self.maximized = None;
                    }
                    if let Some(leaf) = self.tabs[ix]
                        .pane
                        .leaves()
                        .into_iter()
                        .find(|l| l.entity_id().as_u64() == leaf_id)
                    {
                        self.tabs[ix].remember_leaf(leaf.entity_id());
                        self.focus_leaf(&leaf, window, cx);
                    }
                    cx.notify();
                    surface_window(window, cx);
                }
            }
            TrayAction::SetNotifyMode(mode) => {
                self.update_config(cx, |cfg| cfg.notify_on_command_finish = mode)
            }
            TrayAction::OpenSettings => {
                surface_window(window, cx);
                // Opens it, or brings its window forward — never shuts it.
                if self.settings.is_none() || self.settings_window.is_some() {
                    self.toggle_settings(window, cx);
                }
            }
            TrayAction::CheckForUpdates => {
                surface_window(window, cx);
                self.check_for_updates_now(window, cx);
            }
            // One exit path with one meaning: quit the app and stop the server
            // (after the confirmation that protects running shells). Closing
            // the window is the keep-everything exit — it retires to the tray.
            TrayAction::Quit => self.quit_stop_sessions(window, cx),
        }
    }

    fn quit_stop_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.activate(true);
        window.activate_window();
        // Unsaved editor buffers are asked about first, in the window that
        // holds them. Quitting ends every window, so another window's
        // buffers count as much as this one's: hand the quit over to it, and
        // it asks about its own before carrying the quit on.
        let unsaved = self.editor_unsaved(cx);
        if self.editor_guard_unsaved(
            unsaved,
            lyrel_workbench_editor::code_editor::saving::AfterUnsaved::Quit,
            window,
            cx,
        ) {
            return;
        }
        let me = cx.entity_id();
        let elsewhere = crate::ui::windows::WindowRegistry::open_windows(cx)
            .into_iter()
            .filter_map(|(ws, app)| Some((ws, app.upgrade()?)))
            .find(|(_, app)| app.entity_id() != me && !app.read(cx).editor_unsaved(cx).is_empty());
        if let Some((ws, app)) = elsewhere
            && let Some(handle) = crate::ui::windows::WindowRegistry::window_for(cx, ws)
        {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    app.update(cx, |app, cx| app.quit_stop_sessions(window, cx));
                });
            });
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            t(lyrel_ui_base::i18n::L10nKey::QuitStopServerTitle),
            Some(t(lyrel_ui_base::i18n::L10nKey::QuitStopServerBody)),
            &crate::ui::confirm_answers(
                t(lyrel_ui_base::i18n::L10nKey::QuitAndStop),
                t(lyrel_ui_base::i18n::L10nKey::Cancel),
            ),
            cx,
        );
        cx.spawn(async move |_this, cx| {
            if !matches!(answer.await, Ok(0)) {
                return;
            }
            cx.background_spawn(async { crate::daemon::spawn::stop() })
                .await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    /// The quit a question about unsaved files was holding up.
    pub(crate) fn quit_after_unsaved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quit_stop_sessions(window, cx);
    }

    pub(crate) fn restart_window_daemon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(remote) = WorkspaceStore::remote_ref(cx, self.workspace) else {
            self.restart_daemon(window, cx);
            return;
        };
        let target = remote.target.clone();
        let label = crate::ui::desktop_lookups::route_label(cx, &remote);
        if !target.hosts_our_server() {
            window.notify_app(
                t_fmt(L10nKey::AppRestartServerNoServer, &[("label", &label)]),
                cx,
            );
            return;
        }
        // A server the other side of a dialect bump has nothing to restart
        // *into*: the binary this build launches was never installed over
        // there, and the installer now refuses rather than killing the one
        // that is running. Updating is the move that works, so offer that,
        // under its own name and with its own warning about ending sessions.
        if let Some(crate::ui::remote_workspace::RemoteStatus::ServerMismatch(refusal)) =
            self.remote_status(cx)
        {
            let action = crate::ui::remote_workspace::mismatch_action_key(&refusal);
            self.confirm_replace_remote_server(target, label, action, window, cx);
            return;
        }
        self.confirm_restart_remote_server(target, label, window, cx);
    }

    /// The palette's "Update lyrel server" for this computer. The app bundle
    /// already carries the new server, so updating it is restarting onto this
    /// build — the same restart, with the same confirmation, as everywhere
    /// else. Only when the running server is already this build is there
    /// nothing to do, and then the user is told so rather than asked to end
    /// their shells for no change.
    fn update_local_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::daemon::spawn::local_daemon_is_this_build() {
            window.notify_app(
                t_fmt(
                    L10nKey::AppLocalServerAlreadyCurrent,
                    &[("build", env!("CARGO_PKG_VERSION"))],
                ),
                cx,
            );
            return;
        }
        self.restart_daemon(window, cx);
    }

    /// The same for the machine this window's workspace lives on. The palette
    /// only offers it there, but the row can outlive a workspace switch, so the
    /// checks are made again rather than trusted.
    fn update_window_remote_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(remote) = WorkspaceStore::remote_ref(cx, self.workspace) else {
            self.update_local_server(window, cx);
            return;
        };
        let target = remote.target.clone();
        let label = crate::ui::desktop_lookups::route_label(cx, &remote);
        if !target.hosts_our_server() {
            window.notify_app(
                t_fmt(L10nKey::AppRestartServerNoServer, &[("label", &label)]),
                cx,
            );
            return;
        }
        self.confirm_update_remote_server(target, label, window, cx);
    }

    /// Updates the managed remote `lyrel-server` owning `host_id`. Never falls
    /// back to `update_local_server`: an unmanaged pane adapter (`SftpHost`) or
    /// local host cannot trigger a local daemon restart from a remote-server
    /// upgrade affordance (#526).
    pub(crate) fn update_remote_server_for_host(
        &mut self,
        host_id: HostId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if host_id.is_local() {
            return;
        }
        if lyrel_ui_base::host_registry::HostRegistry::lookup(cx, host_id)
            .is_some_and(|host| !host.is_machine_host())
        {
            return;
        }
        let Some(remote) = WorkspaceStore::remote_ref(cx, self.workspace)
            .filter(|remote| remote.host_id() == host_id)
            .or_else(|| {
                WorkspaceStore::all(cx)
                    .views
                    .iter()
                    .filter(|view| view.open)
                    .filter_map(|view| view.host.as_ref())
                    .find(|remote| remote.host_id() == host_id)
                    .cloned()
            })
        else {
            return;
        };
        let target = remote.target.clone();
        let label = crate::ui::desktop_lookups::route_label(cx, &remote);
        if !target.hosts_our_server() {
            window.notify_app(
                t_fmt(L10nKey::AppRestartServerNoServer, &[("label", &label)]),
                cx,
            );
            return;
        }
        self.confirm_update_remote_server(target, label, window, cx);
    }

    pub(crate) fn restart_daemon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Two different actions wearing one name. Where the service can rewrite
        // itself in place, nothing in a pane is interrupted and promising the
        // user a bloodbath would be a lie that costs them the feature; where it
        // cannot, every running command really does end, and that is the one
        // thing they need to be told before they agree.
        let in_place =
            crate::daemon::spawn::local_daemon_supports(crate::daemon::protocol::FEATURE_HANDOFF);
        let answer = window.prompt(
            PromptLevel::Warning,
            t(L10nKey::AppRestartServerTitle),
            Some(t(if in_place {
                L10nKey::AppRestartServerBodyInPlace
            } else {
                L10nKey::AppRestartServerBody
            })),
            &crate::ui::confirm_answers(
                t(L10nKey::AppRestart),
                t(lyrel_ui_base::i18n::L10nKey::Cancel),
            ),
            cx,
        );
        cx.spawn(async move |this, cx| {
            if !matches!(answer.await, Ok(0)) {
                return;
            }
            let _ = this.update_in(cx, |this, _window, cx| this.restart_daemon_confirmed(cx));
        })
        .detach();
    }

    fn restart_daemon_confirmed(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if this
                .update_in(cx, |this, _window, cx| {
                    this.save_session(cx);
                    this.maximized = None;
                    this.tabs.clear();
                    this.tabs.select(0);
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
            let restarted = cx
                .background_spawn(async move {
                    // The same test that chose the dialog's copy chooses the
                    // action, because the copy is a promise. A daemon that
                    // advertises the handoff was described as replacing itself
                    // with nothing interrupted — if that fails, the failure is
                    // shown, not silently traded for the restart that kills
                    // every pane the user was just told would live. The
                    // stop-and-start path is only taken where its bloodbath is
                    // what the dialog actually said.
                    if crate::daemon::spawn::local_daemon_supports(
                        crate::daemon::protocol::FEATURE_HANDOFF,
                    ) {
                        crate::daemon::spawn::hand_off()
                    } else {
                        crate::daemon::spawn::restart()
                    }
                })
                .await;
            Self::settle_after_restart(this, restarted, cx).await;
        })
        .detach();
    }

    /// Put the window back together once the restart has been attempted, either
    /// way it went.
    ///
    /// Split into three steps because the middle one must not run with this
    /// window's entity leased. `resync_after_local_daemon_change` takes the
    /// whole `App` and rebuilds *every* local window from the tree, and the
    /// first thing it asks each one is which tabs it is showing — which it gets
    /// by reading that window's `LyrelApp` back out of the registry. Called from
    /// inside `update_in`, the window it reaches for first is the one already
    /// leased to the closure, and gpui's answer to a double lease is a panic
    /// that takes the process with it: clicking Restart Server made the whole
    /// app vanish.
    async fn settle_after_restart(
        this: gpui_kit::WeakEntity<Self>,
        restarted: anyhow::Result<()>,
        cx: &mut gpui_kit::AsyncApp,
    ) {
        // A refused handoff leaves the daemon exactly as it was, still serving
        // the panes this window just dropped. Leaving it at the error here
        // strands them: every restore path is tree-driven, and the next sync of
        // this emptied window would diff into "close every tab" against the
        // mirror — deleting the pane records under the still-running shells, or
        // the whole workspace if the user simply closes the window first (#554).
        // So the resync below runs either way; this step only says so on screen.
        if this
            .update_in(cx, |this, window, cx| {
                if let Err(e) = &restarted {
                    log::error!("restart background service failed, resyncing from the tree: {e}");
                    let text = t_fmt(
                        L10nKey::AppRestartServerFailed,
                        &[("error", &e.to_string())],
                    );
                    this.startup_error = Some(gpui_kit::SharedString::from(text.clone()));
                    window.notify_app(text, cx);
                }
            })
            .is_err()
        {
            return;
        }

        // The link we held pointed at the server we just killed; the reconnect
        // finds a new process whose registry knows nothing about these panes.
        // The helper drops the dead link first — a pull sent down it dies on a
        // dead socket before the reader notices — and rebuilds every local
        // window from the tree. Where the restart failed and the daemon is
        // really gone, the pull misses and the rehydration debt keeps the empty
        // window from being pushed back up.
        //
        // The invalidating helper, not the one the reconnect uses: nothing here
        // handshaked a link. Half of `hand_off`'s failures happen *after* the
        // exec — a daemon that never started listening again is gone, and the
        // client we still hold points at its socket, which `is_connected` keeps
        // calling good until its reader sees the EOF.
        cx.update(crate::ui::tree_sync::resync_after_local_daemon_change);

        let _ = this.update_in(cx, |this, window, cx| {
            this.focus_active(window, cx);
            cx.notify();
        });
    }

    fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        let size = size.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
        self.font_size = size;
        let px_size = px(size);
        for tab in &self.tabs {
            for leaf in tab.pane.terminals() {
                leaf.update(cx, |v, cx| {
                    v.font_size = px_size;
                    cx.notify();
                });
            }
        }
        let cfg = cx.global_mut::<Config>();
        cfg.font_size = size;
        self.persist_settings_config(cx);
        cx.notify();
    }

    pub(crate) fn change_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.set_font_size(self.font_size + delta, cx);
    }

    pub(crate) fn reset_font_size(&mut self, cx: &mut Context<Self>) {
        self.set_font_size(Config::default().font_size, cx);
    }

    pub(crate) fn set_preset(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .settings
            .as_ref()
            .is_some_and(|view| view.read(cx).theme_draft_dirty())
        {
            let id = id.to_owned();
            self.open_settings_then(window, cx, move |view, window, cx| {
                view.set_preset(&id, window, cx)
            });
            return;
        }
        // A confirmed pick ends any preview: there is nothing left to roll back.
        self.theme_preview_restore = None;
        self.write_preset(id, cx);
        self.apply_theme_change(true, window, cx);
    }

    /// Points whichever preset slot is live at `id`, in memory only.
    fn write_preset(&mut self, id: &str, cx: &mut Context<Self>) {
        let dark_now = crate::ui::theme::system_dark(cx);
        let cfg = cx.global_mut::<Config>();
        if !cfg.theme_follow_system {
            cfg.theme_preset = id.to_string();
        } else if dark_now {
            cfg.theme_preset_dark = id.to_string();
        } else {
            cfg.theme_preset_light = id.to_string();
        }
    }

    /// Shows a preset for as long as the palette's theme picker is open, so
    /// arrowing through the list is how you find out what a theme looks like.
    /// Nothing is written to `config.json` until the pick is confirmed.
    pub(crate) fn preview_preset(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.theme_preview_restore.is_none() {
            self.theme_preview_restore = Some(crate::ui::theme::effective_preset_id(cx));
        }
        self.write_preset(id, cx);
        self.apply_theme_change(false, window, cx);
    }

    /// Puts back the preset that was live before the preview started. A no-op
    /// when nothing is being previewed.
    pub(crate) fn cancel_preset_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.theme_preview_restore.take() else {
            return;
        };
        self.write_preset(&id, cx);
        self.apply_theme_change(false, window, cx);
    }

    fn apply_terminal_config_to_panes(&self, config: &Config, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            for leaf in tab.pane.terminals() {
                leaf.update(cx, |v, cx| {
                    v.terminal.apply_user_config(config);
                    cx.notify();
                });
            }
        }
    }

    pub(crate) fn forward_route(&self, pane_id: u64, cx: &gpui_kit::App) -> ForwardRoute {
        let workspace = self
            .tabs
            .iter()
            .flat_map(|tab| tab.pane.terminals())
            .find_map(|leaf| {
                let view = leaf.read(cx);
                (view.pane_id == pane_id).then(|| view.workspace().cloned())?
            });
        ForwardRoute::new(pane_id, workspace)
    }

    pub(crate) fn refresh_managed_forwards(&mut self, pane_id: u64, cx: &mut Context<Self>) {
        let route = self.forward_route(pane_id, cx);
        self.loopback_panel.refresh(&route);
        cx.notify();
    }

    pub(crate) fn add_managed_forward(
        &mut self,
        pane_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let route = self.forward_route(pane_id, cx);
        self.loopback_panel.apply(&route, window, cx);
        cx.notify();
    }

    pub(crate) fn remove_managed_forward(
        &mut self,
        pane_id: u64,
        forward_id: u64,
        cx: &mut Context<Self>,
    ) {
        let route = self.forward_route(pane_id, cx);
        self.loopback_panel.remove(&route, forward_id);
        cx.notify();
    }

    pub(crate) fn set_managed_forward_enabled(
        &mut self,
        pane_id: u64,
        forward_id: u64,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let route = self.forward_route(pane_id, cx);
        match self.loopback_panel.set_enabled(&route, forward_id, enabled) {
            Ok(Some(forward)) => self.remember_forward_enabled(pane_id, &forward, enabled, cx),
            Ok(None) => {}
            Err(e) => window.notify_app(
                lyrel_ui_base::host_ops::failure(
                    t_fmt(L10nKey::ForwardSwitchFailed, &[("error", &e.to_string())]),
                    &e,
                ),
                cx,
            ),
        }
        cx.notify();
    }

    fn remember_forward_enabled(
        &mut self,
        pane_id: u64,
        forward: &crate::daemon::protocol::ManagedForward,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let profile_id = self
            .tabs
            .iter()
            .flat_map(|tab| tab.pane.terminals())
            .find_map(|leaf| {
                let view = leaf.read(cx);
                (view.pane_id == pane_id).then(|| view.ssh_spec()?.profile_id.clone())?
            })
            .and_then(|id| uuid::Uuid::parse_str(&id).ok());
        let Some(profile_id) = profile_id else {
            return;
        };
        let saved = cx
            .global::<Config>()
            .ssh_profiles
            .iter()
            .find(|p| p.id == profile_id)
            .and_then(|p| crate::ui::forwards::saved_rule_index(&p.forwards, forward, enabled));
        let Some(idx) = saved else {
            return;
        };
        self.update_config(cx, |cfg| {
            if let Some(rule) = cfg
                .ssh_profiles
                .iter_mut()
                .find(|p| p.id == profile_id)
                .and_then(|p| p.forwards.get_mut(idx))
            {
                rule.enabled = enabled;
            }
        });
    }

    pub(crate) fn show_ssh_forwards(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Whatever the panel would let this pane forward, which is a wider set
        // than "a connected native-ssh pane": a pane in a remote workspace
        // forwards over the workspace's own connection, and the command used
        // to do nothing at all there while the panel beside it worked.
        let Some(ctx) = self.pane_forward_ctx(window, cx) else {
            return;
        };
        if ctx.route.is_none() {
            return;
        }
        self.set_right_panel_tab(lyrel_core::core::config::RightPanelTab::Info, window, cx);
        if !self.loopback_panel.is_open_for(ctx.pane_id) {
            self.toggle_managed_forward_form(ctx.pane_id, window, cx);
        }
    }

    pub(crate) fn toggle_managed_forward_form(
        &mut self,
        pane_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.loopback_panel.is_open_for(pane_id) {
            self.close_managed_forward_form(window, cx);
            return;
        }
        let route = self.forward_route(pane_id, cx);
        self.loopback_panel
            .open(pane_id, &route, window, cx, Self::add_managed_forward);
        cx.notify();
    }

    pub(crate) fn close_managed_forward_form(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.loopback_panel.close(window, cx) {
            self.focus_active(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_left_panel(&mut self, cx: &mut Context<Self>) {
        self.sidebar_collapsed = !self.sidebar_collapsed;
        let collapsed = self.sidebar_collapsed;
        self.update_config(cx, |cfg| cfg.sidebar_collapsed = collapsed);
        self.begin_panel_slide(crate::ui::panel_slide::PanelBoundary::Left, !collapsed, cx);
        cx.notify();
    }

    pub(crate) fn left_panel_open(&self, _cx: &gpui_kit::App) -> bool {
        !self.sidebar_collapsed && !self.tabs.is_empty()
    }

    pub(crate) fn sync_window_title(&self, window: &mut Window, cx: &App) {
        let title = WorkspaceStore::all(cx)
            .get(self.workspace)
            .filter(|w| crate::ui::machine_mirror::pane_count(cx, w).unwrap_or(0) > 0)
            .and_then(|w| crate::ui::machine_mirror::display_name(cx, w))
            .unwrap_or_else(|| "lyrel".to_string());
        if *self.window_title.borrow() == title {
            return;
        }
        window.set_window_title(&title);
        *self.window_title.borrow_mut() = title;
    }

    pub(crate) fn focus_active(&self, window: &mut Window, cx: &mut App) {
        self.sync_window_title(window, cx);
        // Only where the page is drawn: with settings in a window of its own,
        // its handle focused in the workspace window is focus on nothing
        // there, and every shortcut in the workspace goes dead.
        let settings_here = self
            .settings_window
            .is_none_or(|(settings, _)| settings == window.window_handle());
        if let Some(focus) = self
            .settings
            .as_ref()
            .filter(|_| settings_here)
            .and_then(|view| {
                view.read(cx)
                    .active_settings()
                    .map(|state| state.focus_handle.clone())
            })
        {
            window.focus(&focus, cx);
            return;
        }
        let Some(tab) = self.tabs.get(self.tabs.active_index()) else {
            window.focus(&self.home_focus, cx);
            return;
        };
        if let Some(overlay) = tab.diff_overlay.as_ref() {
            window.focus(&overlay.focus_handle, cx);
            return;
        }
        if let Some(leaf) = tab.focus_target(cx) {
            let handle = leaf.focus_handle(cx);
            window.focus(&handle, cx);
        } else if !tab.parked_slots(cx).is_empty() {
            self.sync_parked_deck(window, cx);
            self.parked_deck.update(cx, |deck, cx| {
                deck.focus(Some(deck.focus_handle(cx)), window, cx)
            });
        }
    }

    /// Sample which pane holds focus right now and record it against the
    /// active tab.
    ///
    /// A sample only ever writes the truth, but it can only write it when
    /// there is one to read: with focus one handle off the panes it finds no
    /// leaf and leaves the field alone. That is why it is no longer the only
    /// writer (see [`LyrelApp::remember_focused_leaf`]) — it stays because the
    /// callers below want the answer settled at a named moment, before a pane
    /// is detached or a tab is torn down and the layout stops being able to
    /// answer at all.
    pub(crate) fn remember_active_pane(&mut self, window: &Window, cx: &App) {
        let active = self.tabs.active_index();
        if let Some(tab) = self.tabs.get_mut(active) {
            tab.remember_focus(window, cx);
        }
    }

    /// Record `leaf` as the pane its tab comes back to, as focus arrives in it.
    ///
    /// Sampling at switch time asks which leaf holds focus *at that instant*,
    /// and by then focus is routinely somewhere else: the switcher's own
    /// search input, a palette that just closed, the tab strip, a pane
    /// restored and never clicked. The sample then wrote nothing and the tab
    /// kept a stale pane — or the `None` it was born with — and came back to
    /// its first leaf instead of the one the reader was working in (#843).
    ///
    /// Focus-in is the one moment that knows the answer without having to
    /// guess when to look, so it is the primary writer now. The tab is found
    /// by the leaf rather than assumed to be the active one: a pane dragged
    /// into another tab is focused after the move, and it is the tab holding
    /// it now that has to remember it.
    pub(crate) fn remember_focused_leaf(&mut self, leaf: gpui_kit::EntityId, cx: &mut App) {
        if let Some(tab) = self.tabs.remember_leaf(leaf) {
            self.status_document_focus = Some((tab, false));
            let pane_id = self
                .tabs
                .iter()
                .find(|t| t.id() == tab)
                .and_then(|t| t.pane.leaves().into_iter().find(|s| s.entity_id() == leaf))
                .and_then(|s| s.terminal().map(|t| t.read(cx).pane_id));
            crate::ui::focus_history::FocusHistory::record(
                cx,
                crate::ui::focus_history::FocusEntry {
                    workspace: self.workspace,
                    tab,
                    leaf,
                    pane_id,
                },
            );
        }
    }

    /// The Context Pane: the last valid terminal pane of the active
    /// Workspace — the single subject the Side Panel tools (Info, Changes,
    /// GitHub, Files) and the bottom Git indicator describe.
    ///
    /// The answer is *derived*, never remembered. A terminal leaf holding
    /// keyboard focus wins; otherwise the leaf its tab last came back to;
    /// otherwise the first visible leaf. Because every read walks the live
    /// tab, a pane that was closed, or that belongs to a Workspace this
    /// window no longer shows, can never supply the data — and focusing a
    /// document, a menu or the panel itself changes nothing. Focusing a
    /// different terminal pane is the only thing that moves it.
    ///
    /// This is the canonical resolution path: tool data sources and the
    /// status bar read it instead of re-deriving their own pane, so all of
    /// them agree by construction.
    pub(crate) fn context_pane(&self, window: &Window, cx: &App) -> Option<Entity<TerminalView>> {
        self.tabs
            .get(self.tabs.active_index())?
            .detail_pane(window, cx)
    }

    /// Toggle fullscreen, and say how to leave it on the way in.
    ///
    /// Only on the way in, and only from the action: entering is an instant in
    /// which the window buttons disappear, and a window that starts fullscreen
    /// because the setting says so is not a surprise anybody needs explaining.
    /// The chord comes from the keymap rather than from a string, because it is
    /// `F11` on Windows and Linux, `Cmd+Enter` on macOS, and either of them may
    /// have been rebound.
    ///
    /// The hint carries an id of its own, which is what keeps a held-down
    /// `F11` to one notice rather than a column of identical ones: pushing
    /// under an id already on screen replaces that one. Leaving through the
    /// action takes it back too, so a quick in-and-out does not leave the way
    /// out on screen after it has been taken. Leaving some other way — a
    /// window manager with a chord of its own — just lets it time out, which
    /// is a second or two of a stale notice and not worth watching every
    /// frame for.
    fn toggle_fullscreen(&self, window: &mut Window, cx: &mut App) {
        let entering = !window.is_fullscreen();
        window.toggle_fullscreen();
        window.remove_notification::<FullscreenHint>(cx);
        // Nothing disappeared where there were no buttons to begin with, so
        // there is nothing to explain.
        if !entering || !window_controls_drawn(false) {
            return;
        }
        let hint = match crate::ui::home::key_hint("ToggleFullscreen", cx) {
            Some(chord) => t_fmt(L10nKey::AppFullscreenEntered, &[("key", &chord)]),
            // Rebound to nothing at all: still worth saying the buttons are gone,
            // just without naming a key that would not work.
            None => t(L10nKey::AppFullscreenEnteredNoKey).to_string(),
        };
        window.notify_app(
            crate::ui::notification_history::Notification::new()
                .id::<FullscreenHint>()
                .message(hint),
            cx,
        );
    }

    pub(crate) fn focus_leaf(&self, leaf: &PaneSlot, window: &mut Window, cx: &mut App) {
        let handle = leaf.focus_handle(cx);
        window.focus(&handle, cx);
    }

    pub(super) fn land_pane(
        &mut self,
        pending: &Entity<crate::ui::pending_pane::PendingPane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::pending_pane::PendingLaunch;
        let machine = pending.read(cx).title();
        let installation = pending.update(cx, |pending, cx| {
            pending.take_installation(&self.tabs, self.workspace, window, cx)
        });
        let Some(installation) = installation else {
            return;
        };
        let restored = installation.restored();
        let (view, was_focused, launch) = installation.into_parts();
        Self::watch_terminal(&view, window, cx);
        if let Some(info) = view.read(cx).restore_unsupported().cloned() {
            let (workspace, pane, route) = {
                let view = view.read(cx);
                (view.owner_workspace(), view.pane_id, view.pane_route())
            };
            window.notify_app(
                crate::ui::notification_history::Notification::warning(t_fmt(
                    L10nKey::PaneRestoreNeedsDaemonUpdate,
                    &[
                        ("build", info.build.as_str()),
                        ("protocol", &info.protocol.to_string()),
                    ],
                ))
                .pane(workspace, pane, route.is_local()),
                cx,
            );
        }
        let slot = PaneSlot::Ready(view.clone());
        self.replace_pane_slot(pending.entity_id(), slot.clone(), cx);
        match launch {
            PendingLaunch::None => {}
            PendingLaunch::Command(command, agent) => {
                crate::ui::agent_launch::run_known_agent_when_ready(&slot, command, agent, cx)
            }
            PendingLaunch::Prepared(command) => {
                crate::ui::agent_launch::run_prepared_when_ready(&slot, command, cx)
            }
            PendingLaunch::HistoryPrepared(command, prepared) => {
                let mut prepared = *prepared;
                prepared.command = Some(command);
                self.run_history_prepared_when_ready(slot.clone(), prepared, window, cx)
            }
            PendingLaunch::Resume {
                agent,
                session,
                argv,
                scope,
            } => {
                Self::restore_agent_in_pane(
                    agent,
                    session,
                    argv,
                    scope.map(|s| *s),
                    view.clone(),
                    window,
                    cx,
                );
            }
        }
        if was_focused {
            self.focus_leaf(&slot, window, cx);
        }
        self.deliver_workspace_input(
            pending.entity_id(),
            &view,
            was_focused && restored,
            window,
            cx,
        );
        self.pending_handoffs
            .borrow_mut()
            .begin(view.entity_id(), machine, cx);
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn replace_pane_slot(
        &mut self,
        old: gpui_kit::EntityId,
        new: PaneSlot,
        cx: &mut App,
    ) {
        let remote = WorkspaceStore::all(cx)
            .get(self.workspace)
            .is_some_and(|w| w.is_remote());
        let mut promote_pip = None;
        let new_leaf = new.entity_id();
        let new_pane_id = new.terminal().map(|t| t.read(cx).pane_id);
        if let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|tab| tab.pane.leaves().iter().any(|slot| slot.entity_id() == old))
        {
            tab.remap_slot(old, &new, remote, cx);
            if tab.take_pending_pip(old) {
                promote_pip = Some(tab.id());
            }
        }
        crate::ui::focus_history::FocusHistory::remap_leaf(cx, old, new_leaf, new_pane_id);
        self.tabs.replace_leaf(old, new);
        if let Some(tab_id) = promote_pip
            && let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id() == tab_id)
        {
            tab.toggle_pip(new_leaf, Some(new_leaf), self.workspace, cx);
        }
    }

    fn refresh_git_status_all(&mut self, cx: &mut Context<Self>) {
        for leaf in self.tabs.iter().flat_map(|tab| tab.pane.terminals()) {
            leaf.update(cx, |view, cx| view.refresh_git_status_now(cx));
        }
    }

    pub(crate) fn new_tab_insert_at(&self, cx: &App) -> usize {
        match cx.global::<Config>().new_tab_position {
            NewTabPosition::AfterCurrent => (self.tabs.active_index() + 1).min(self.tabs.len()),
            NewTabPosition::End => self.tabs.len(),
        }
    }

    /// ⌘T. From an SSH pane it dials the same host again, the way ⌘D does:
    /// a local shell opened from one would land in a directory the pane never
    /// showed, and in Ungrouped rather than under the host the user was on.
    /// The new session starts in the far directory the pane was in, as a
    /// local ⌘T starts in the local one.
    pub(crate) fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|t| t.pane.focused_or_first(window, cx))
            .map(|view| {
                let view = view.read(cx);
                let remote = view
                    .remote_context()
                    .filter(|r| matches!(r.kind, RemoteKind::Ssh | RemoteKind::NativeSsh));
                (view.ssh_spec(), remote, view.cwd())
            });
        match source {
            Some((Some(spec), remote, cwd)) => {
                let start_dir = inherited_start_dir(OpenedFrom::SameSshHost, cwd, true);
                let place = self.spawn_group(None, cx).on_host(remote.map(|r| r.target));
                let spec = crate::ui::ssh_connect::resolve_persisted_ssh_spec(spec, cx);
                let before = self.tabs.len();
                self.open_native_ssh_tab(spec, start_dir, window, cx);
                if self.tabs.len() > before
                    && let Some(tab) = self.tabs.get(self.tabs.active_index())
                {
                    place.seat(tab);
                    self.save_session(cx);
                }
            }
            // A shell that ssh'd onward from a local prompt: the far side is
            // only reachable by typing the same command again, from the
            // directory it was typed in.
            Some((None, Some(remote), cwd)) if remote.kind == RemoteKind::Ssh => {
                let line = crate::ui::scm::data::shell_quote(&remote.argv);
                let place = self.spawn_group(None, cx).on_host(Some(remote.target));
                if let Some(slot) = self.new_tab_slot(cwd, None, window, cx) {
                    if let Some(tab) = self.tabs.get(self.tabs.active_index()) {
                        place.seat(tab);
                        self.save_session(cx);
                    }
                    crate::ui::agent_launch::run_when_ready(&slot, line, cx);
                }
            }
            _ => self.new_tab_with_shell(None, window, cx),
        }
    }

    pub(crate) fn new_tab_at(
        &mut self,
        cwd: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_tab_with_cwd(Some(cwd), None, window, cx);
    }

    /// Opens a new local shell in `cwd`, then types a command only after the
    /// pane exists. LaunchServices uses this for a script/executable selected
    /// in Finder and for `x-man-page:` requests.
    ///
    /// A tab that did not open takes the command with it. `new_tab_with_cwd`
    /// returns early when the spawn fails or the workspace cannot host a local
    /// shell, and writing anyway would type the command into whatever pane was
    /// focused before — a shell the user is mid-line in, or an agent.
    pub(crate) fn new_tab_running(
        &mut self,
        cwd: std::path::PathBuf,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.new_tab_slot(Some(cwd), None, window, cx) else {
            log::warn!("no tab opened for requested command; not writing it to another pane");
            return;
        };
        crate::ui::agent_launch::run_when_ready(&slot, command, cx);
    }

    /// Uses the terminal that a newly-created window already opened. This keeps
    /// a cold LaunchServices request to one tab rather than creating the
    /// window's default shell and then a second shell for the requested item.
    pub(crate) fn run_in_active_terminal(&self, command: &str, window: &Window, cx: &mut App) {
        if let Some(slot) = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|tab| tab.pane.focused_or_first_slot(window, cx))
        {
            crate::ui::agent_launch::run_when_ready(&slot, command.to_string(), cx);
        }
    }

    pub(crate) fn new_tab_with_shell(
        &mut self,
        shell: Option<ShellSpec>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = self.tabs.get(self.tabs.active_index()).and_then(|t| {
            t.pane
                .focused_or_first(window, cx)
                .and_then(|leaf| leaf.read(cx).spawnable_cwd())
        });
        self.new_tab_with_cwd(cwd, shell, window, cx);
    }

    /// A shell taken out of the new-tab menu, wherever the ⌥ key said to put
    /// it.
    pub(crate) fn open_shell(
        &mut self,
        shell: Option<ShellSpec>,
        at: SpawnWhere,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match at {
            SpawnWhere::NewTab => self.new_tab_with_shell(shell, window, cx),
            SpawnWhere::Split => {
                self.split_into(Axis::Horizontal, Some(SpawnAs::Shell(shell)), window, cx)
            }
        }
    }

    fn new_tab_with_cwd(
        &mut self,
        cwd: Option<std::path::PathBuf>,
        shell: Option<ShellSpec>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_tab_slot(cwd, shell, window, cx);
    }

    /// [`Self::new_tab_with_cwd`], answering with the pane it opened — `None`
    /// when nothing opened, so a caller about to type into the new pane has
    /// nothing to type into rather than whatever was focused before.
    pub(crate) fn new_tab_slot(
        &mut self,
        cwd: Option<std::path::PathBuf>,
        shell: Option<ShellSpec>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneSlot> {
        if !self.guard_local_spawn(window, cx) {
            return None;
        }
        if let Some(slot) = Self::next_shell_slot(
            self.workspace,
            self.window_workspace(cx).as_ref(),
            cwd.as_deref(),
            shell.as_ref(),
            self.font_size,
            window,
            cx,
        ) {
            self.insert_terminal_tab(slot.clone(), cwd.as_deref(), window, cx);
            return Some(slot);
        }
        let group = self.spawn_group(cwd.as_deref(), cx);
        let tab = Self::new_terminal(
            PendingTerminalRequest::shell(
                self.window_workspace(cx),
                Some(self.workspace),
                self.font_size,
                cwd,
                None,
                shell,
            ),
            window,
            cx,
        );
        // Something opened, so whatever the last failure was is stale.
        self.startup_error = None;
        self.remember_active_pane(window, cx);
        self.maximized = None;
        let insert_at = self.new_tab_insert_at(cx);
        let new_tab = Tab::new(Pane::leaf(tab.clone()));
        group.seat(&new_tab);
        self.tabs.insert(insert_at, new_tab);
        self.tabs.select(insert_at);
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
        Some(tab)
    }

    /// A tab dialling `spec`, whose shell starts in `remote_start_dir` on the
    /// far host. A connection opened from a saved host or quick connect
    /// passes `None`: the pane in front belongs to some other machine (usually
    /// this one), and its directory means nothing over there.
    pub(crate) fn open_native_ssh_tab(
        &mut self,
        spec: Box<crate::daemon::protocol::NativeSshSpec>,
        remote_start_dir: Option<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open_next_bare_terminal(&spec, remote_start_dir.as_deref(), window, cx) {
            return;
        }
        let view = Self::new_terminal_native(
            self.font_size,
            self.workspace,
            remote_start_dir,
            spec,
            window,
            cx,
        );
        self.remember_active_pane(window, cx);
        self.maximized = None;
        let insert_at = self.new_tab_insert_at(cx);
        self.tabs.insert(insert_at, Tab::new(Pane::leaf(view)));
        self.tabs.select(insert_at);
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn respawn_native_ssh_in_place(
        &mut self,
        dead: &Entity<TerminalView>,
        spec: Box<crate::daemon::protocol::NativeSshSpec>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The far shell's last report, not a local path: a native SSH pane's
        // cwd only ever comes from OSC 7 sent across the link.
        let remote_start_dir = dead.read(cx).cwd();
        let fresh = Self::new_terminal_native(
            self.font_size,
            self.workspace,
            remote_start_dir,
            spec,
            window,
            cx,
        );
        self.replace_pane_slot(dead.entity_id(), fresh.clone(), cx);
        self.maximized = None;
        self.focus_leaf(&fresh, window, cx);
        self.save_session(cx);
        cx.notify();
    }

    /// Resolve the captured pane identity before a menu command. If that pane
    /// went away, never redirect the command to a neighbouring/local shell.
    pub(crate) fn focus_pane_command_target(
        &mut self,
        pane: gpui_kit::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(slot) = self.tabs.select_pane(pane) else {
            return false;
        };
        if self
            .maximized
            .as_ref()
            .is_some_and(|view| view.entity_id() != pane)
        {
            self.maximized = None;
        }
        self.focus_leaf(&slot, window, cx);
        true
    }

    pub(crate) fn pane_menu(
        &self,
        pane: gpui_kit::EntityId,
        mut menu: gpui_kit::component::menu::PopupMenu,
        app: &Entity<Self>,
        cx: &App,
    ) -> gpui_kit::component::menu::PopupMenu {
        use gpui_kit::component::menu::PopupMenuItem;
        let Some(tab) = self.tabs.iter().find(|tab| {
            tab.pane
                .leaves()
                .iter()
                .any(|slot| slot.entity_id() == pane)
        }) else {
            return menu;
        };
        let (ready, live, multiple, pip) = tab.pane_command_state(pane, cx);
        let has_other_awake_tabs = self.tabs.iter().any(|other| {
            other.id() != tab.id() && !other.is_asleep() && other.pane.first_leaf().is_some()
        });
        let zoomed = self
            .maximized
            .as_ref()
            .is_some_and(|view| view.entity_id() == pane);
        let entries: [(L10nKey, Option<Box<dyn gpui_kit::Action>>, bool, bool); 19] = [
            (
                L10nKey::AppMenuPaste,
                Some(Box::new(crate::legacy_terminal::view::PasteText)),
                !live,
                false,
            ),
            (
                L10nKey::CmdInsertPathOrFile,
                Some(Box::new(InsertPathOrFile)),
                !live,
                false,
            ),
            (
                L10nKey::CmdGoToDirectory,
                Some(Box::new(GoToDirectory)),
                !ready,
                false,
            ),
            (
                L10nKey::AppMenuSplitRight,
                Some(Box::new(SplitRight)),
                !ready,
                false,
            ),
            (
                L10nKey::AppMenuSplitDown,
                Some(Box::new(SplitDown)),
                !ready,
                false,
            ),
            (
                L10nKey::CmdSplitBestFit,
                Some(Box::new(SplitBestFit)),
                !ready,
                false,
            ),
            (
                L10nKey::PaneNewPip,
                Some(Box::new(NewPipPane)),
                !ready,
                false,
            ),
            (
                if pip {
                    L10nKey::PaneRestorePip
                } else {
                    L10nKey::PaneEnterPip
                },
                Some(Box::new(TogglePanePip)),
                !live,
                pip,
            ),
            (L10nKey::PanePark, Some(Box::new(ParkPane)), !ready, false),
            (
                L10nKey::CmdZoomPane,
                Some(Box::new(ToggleMaximizePane)),
                !ready || !multiple,
                zoomed,
            ),
            (
                L10nKey::PaneMoveToTab,
                Some(Box::new(MovePaneToTab)),
                !multiple && !has_other_awake_tabs,
                false,
            ),
            (L10nKey::PaneMenuTitle, None, false, false),
            (
                L10nKey::PaneFindScrollback,
                Some(Box::new(lyrel_ui_base::actions::FindInTerminal)),
                !ready,
                false,
            ),
            (
                L10nKey::PaneOpenScrollback,
                Some(Box::new(OpenScrollbackInEditor)),
                !ready,
                false,
            ),
            (
                L10nKey::PaneClearScreen,
                Some(Box::new(ClearPaneScreen)),
                !ready,
                false,
            ),
            (
                L10nKey::PaneClearAll,
                Some(Box::new(crate::legacy_terminal::view::ClearScrollback)),
                !ready,
                false,
            ),
            (
                L10nKey::PaneRestartShell,
                Some(Box::new(RestartPaneShell)),
                !ready,
                false,
            ),
            (L10nKey::PaneMenuTitle, None, false, false),
            (
                L10nKey::PaneClose,
                Some(Box::new(CloseActiveTab)),
                false,
                false,
            ),
        ];
        menu = menu.scrollable(true).max_h(cx.theme().font_size * 28.);
        for (label, action, disabled, checked) in entries {
            let Some(action) = action else {
                menu = menu.separator();
                continue;
            };
            let app = app.downgrade();
            let dispatch = action.boxed_clone();
            let item = if cfg!(target_os = "macos")
                && label == L10nKey::AppMenuPaste
                && crate::ui::keymap::effective_key("PasteText", cx).is_none()
            {
                // macOS handles Cmd+V in the terminal's raw command-key path.
                pane_menu_item_with_hint(label, Some("secondary-v"))
            } else {
                PopupMenuItem::new(t(label))
            };
            menu = menu.item(
                item.action(action)
                    .disabled(disabled)
                    .checked(checked)
                    .on_click(move |_, window, cx| {
                        let targeted = app
                            .update(cx, |app, cx| {
                                app.focus_pane_command_target(pane, window, cx)
                            })
                            .unwrap_or(false);
                        if targeted {
                            window.dispatch_action(dispatch.boxed_clone(), cx);
                        }
                    }),
            );
        }
        menu
    }

    pub(crate) fn toggle_pane_pip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let candidate = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|tab| tab.command_target(window, cx))
            .map(|slot| slot.entity_id());
        let from = candidate.and_then(|id| self.pane_spatial_bounds(id, window, cx));
        let Some(target) = self
            .tabs
            .active_mut()
            .and_then(|tab| tab.toggle_focused_pip(self.workspace, window, cx))
        else {
            return;
        };
        self.maximized = None;
        self.pane_drag.borrow_mut().take();
        self.finish_pane_ghost(target.entity_id(), from, window, cx);
        self.focus_leaf(&target, window, cx);
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn restore_pane_pip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let candidate = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|tab| tab.pip_slot(cx))
            .map(|slot| slot.entity_id());
        let from = candidate.and_then(|id| self.pane_spatial_bounds(id, window, cx));
        let Some(pip) = self
            .tabs
            .active_mut()
            .and_then(|tab| tab.restore_pip(self.workspace, window, cx))
        else {
            return;
        };
        self.maximized = None;
        self.pane_drag.borrow_mut().take();
        self.finish_pane_ghost(pip.entity_id(), from, window, cx);
        self.focus_leaf(&pip, window, cx);
        self.save_session(cx);
        cx.notify();
    }

    fn park_active_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let slot = self.tabs.get(self.tabs.active_index()).and_then(|tab| {
            tab.pane
                .focused_leaf(window, cx)
                .or_else(|| tab.focus_target(cx))
        });
        if let Some(slot) = slot {
            self.park_pane(slot.entity_id(), window, cx);
        }
    }

    pub(crate) fn park_pane(
        &mut self,
        target: gpui_kit::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = self.pane_spatial_bounds(target, window, cx);
        let Some(fallback) = self
            .tabs
            .active_mut()
            .and_then(|tab| tab.park(target, self.workspace, cx))
        else {
            return;
        };
        self.maximized = None;
        self.pane_drag.borrow_mut().take();
        self.finish_pane_ghost(target, from, window, cx);
        self.sync_parked_deck(window, cx);
        if let Some(slot) = fallback {
            self.focus_leaf(&slot, window, cx);
        } else {
            self.parked_deck.update(cx, |deck, cx| {
                deck.focus(Some(deck.focus_handle(cx)), window, cx)
            });
        }
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn restore_parked(
        &mut self,
        target: gpui_kit::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = self.pane_spatial_bounds(target, window, cx);
        let Some(slot) = self
            .tabs
            .active_mut()
            .and_then(|tab| tab.restore_parked(target, self.workspace, cx))
        else {
            return;
        };
        self.maximized = None;
        // A restore out of a filling document must reveal the pane: dock the
        // document instead. The document stays open with its content,
        // undo history and selection untouched.
        if self.document_layout(cx) == lyrel_core::core::config::DocumentLayout::Fill {
            self.set_document_layout(lyrel_core::core::config::DocumentLayout::Dock, cx);
        }
        self.finish_pane_ghost(target, from, window, cx);
        self.sync_parked_deck(window, cx);
        self.focus_leaf(&slot, window, cx);
        self.save_session(cx);
        cx.notify();
    }

    fn preview_parked_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let first = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|tab| tab.parked_slots(cx).into_iter().next())
            .map(|slot| slot.entity_id());
        let Some(pane) = first else {
            return;
        };
        self.preview_parked_target(pane, window, cx);
    }

    pub(crate) fn preview_parked_target(
        &mut self,
        pane: gpui_kit::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_parked_deck(window, cx);
        let trigger = window.focused(cx);
        self.parked_deck.update(cx, |deck, cx| {
            deck.preview(pane.as_u64(), trigger, window, cx)
        });
    }

    pub(crate) fn parked_pane_title(view: &TerminalView, cwd: &str) -> String {
        use lyrel_core::core::program_status::plain_program_text;
        use lyrel_core::core::tab_view::{
            is_shell_program_title, strip_host_prefix, strip_status_mark,
        };

        if let Some(title) = view
            .agent_session()
            .and_then(|session| session.readout.session_title)
            .map(|title| plain_program_text(&title))
            .filter(|title| !title.trim().is_empty())
        {
            return title;
        }
        if let Some(title) = view.with_program_status(|status| {
            let record = status.representative()?;
            [record.title(), record.app()]
                .into_iter()
                .flatten()
                .map(plain_program_text)
                .find(|text| !text.trim().is_empty())
        }) {
            return title;
        }
        if let Some(agent) = view.agent() {
            return crate::ui::tab_strip::agent_tab_label(agent).to_owned();
        }

        let directory = cwd
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or(cwd);
        if let Some(title) = view.stated_title().filter(|t| !is_shell_program_title(t)) {
            let title = strip_host_prefix(strip_status_mark(title)).trim();
            // An integrated shell's prompt title is a path, even after the
            // next command starts. Use its basename as the idle fallback.
            if !title.is_empty()
                && (directory.is_empty()
                    || title
                        .trim_end_matches(['/', '\\'])
                        .rsplit(['/', '\\'])
                        .next()
                        != Some(directory))
            {
                return plain_program_text(title);
            }
        }
        let command = view.terminal.running_command();
        if !command.is_empty()
            && let Ok(line) = percent_encoding::percent_decode_str(&command).decode_utf8()
            && let Some(program) = lyrel_core::core::cli_agent::launch_program(&line)
            && let Some(name) = program.rsplit(['/', '\\']).next().filter(|n| !n.is_empty())
        {
            // Shell arguments can contain credentials or prompt bodies.
            return plain_program_text(name);
        }
        if directory.is_empty() {
            crate::legacy_terminal::view::DEFAULT_TITLE.to_owned()
        } else {
            plain_program_text(directory)
        }
    }

    fn sync_parked_deck(&self, window: &mut Window, cx: &mut App) {
        use crate::ui::parked_deck::{ParkedCard, ParkedDeckLabels};
        let tab = self.tabs.get(self.tabs.active_index());
        let cards = tab
            .into_iter()
            .flat_map(|tab| tab.parked_slots(cx))
            .filter_map(|slot| {
                Some(match &slot {
                    PaneSlot::Ready(view) => {
                        let view = view.read(cx);
                        let cwd = view
                            .cwd()
                            .map(|path| path.display().to_string())
                            .unwrap_or_default();
                        let title = Self::parked_pane_title(view, &cwd);
                        let card = ParkedCard::new(
                            slot.entity_id().as_u64(),
                            title,
                            cwd,
                            !view.terminal.exited,
                        );
                        if view.ssh_disconnected() && !view.terminal.exited {
                            card.with_status(t(L10nKey::SwitcherStatusNotConnected))
                        } else {
                            card
                        }
                    }
                    PaneSlot::Connecting(pending) => pending.read(cx).parked_card(slot.entity_id()),
                    PaneSlot::Next(_) => return None,
                })
            })
            .collect();
        let tab_id = tab.map(|tab| tab.id());
        self.parked_deck.update(cx, |deck, cx| {
            deck.set_tab(tab_id, cx);
            deck.set_labels(
                ParkedDeckLabels::new(
                    t(L10nKey::ParkedDeckTitle),
                    t(L10nKey::ParkedRestore),
                    t(L10nKey::ParkDropTarget),
                    t(L10nKey::ParkedAlive),
                    t(L10nKey::ParkedExited),
                )
                .with_more(t(L10nKey::ParkedMore), t(L10nKey::ParkedOverflowHint)),
                cx,
            );
            deck.sync_cards(cards, window, cx);
        });
    }

    pub(crate) fn refocus_parked_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for tab in &mut self.tabs {
            tab.discard_parked_zoom(cx);
        }
        if self.maximized.as_ref().is_some_and(|view| {
            self.tabs
                .get(self.tabs.active_index())
                .is_some_and(|tab| tab.is_parked_slot(&PaneSlot::Ready(view.clone()), cx))
        }) {
            self.maximized = None;
        }
        let hidden_focused = self.tabs.get(self.tabs.active_index()).is_some_and(|tab| {
            tab.pane
                .focused_leaf(window, cx)
                .is_some_and(|slot| tab.is_parked_slot(&slot, cx))
        });
        if hidden_focused {
            self.maximized = None;
            self.focus_active(window, cx);
        }
    }

    fn open_scrollback_in_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.focused_leaf(window, cx) else {
            return;
        };
        let text = view.read(cx).scrollback_text();
        self.editor_open_scrollback(text, window, cx);
    }

    fn restart_pane_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.focused_leaf(window, cx) else {
            return;
        };
        let pane = view.entity_id();
        let answer = window.prompt(
            PromptLevel::Warning,
            t(L10nKey::PaneRestartShell),
            Some(t(L10nKey::PaneRestartShellDetail)),
            &crate::ui::confirm_answers(t(L10nKey::AppRestart), t(L10nKey::Cancel)),
            cx,
        );
        cx.spawn(async move |app, cx| {
            if matches!(answer.await, Ok(0)) {
                let _ = app.update_in(cx, |app, window, cx| {
                    app.restart_pane_shell_confirmed(pane, window, cx);
                });
            }
        })
        .detach();
    }

    fn restart_pane_shell_confirmed(
        &mut self,
        pane: gpui_kit::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dead) = self
            .tabs
            .iter()
            .flat_map(|tab| tab.pane.terminals())
            .find(|view| view.entity_id() == pane)
        else {
            return;
        };
        let view = dead.read(cx);
        let route = view.pane_route();
        let old_id = view.pane_id;
        let fresh = match view.ssh_spec() {
            Some(spec) => Self::new_terminal_native(
                self.font_size,
                self.workspace,
                view.cwd(),
                crate::ui::ssh_connect::resolve_persisted_ssh_spec(spec, cx),
                window,
                cx,
            ),
            None => {
                let workspace = view.workspace().cloned();
                // A remote route must resolve before anything is replaced. A
                // disconnected host is not permission to start a local shell.
                if let Some(workspace) = &workspace
                    && let Err(error) = workspace.route_header()
                {
                    window.notify_app(error.to_string(), cx);
                    return;
                }
                let cwd = view.cwd();
                let shell = view.shell_spec();
                Self::new_terminal(
                    PendingTerminalRequest::shell(
                        workspace,
                        Some(self.workspace),
                        self.font_size,
                        cwd,
                        None,
                        shell,
                    ),
                    window,
                    cx,
                )
            }
        };
        self.replace_pane_slot(pane, fresh.clone(), cx);
        Self::kill_pane_off_thread(route, old_id, cx);
        self.maximized = None;
        if self.tabs.get(self.tabs.active_index()).is_some_and(|tab| {
            tab.pane
                .leaves()
                .iter()
                .any(|slot| slot.entity_id() == fresh.entity_id())
        }) {
            self.focus_leaf(&fresh, window, cx);
        }
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn split(&mut self, axis: Axis, window: &mut Window, cx: &mut Context<Self>) {
        self.split_into(axis, None, window, cx);
    }

    fn best_fit_axis_for_active_pane(&self, window: &Window, cx: &App) -> Option<Axis> {
        let tab = self.tabs.get(self.tabs.active_index())?;
        let target = tab
            .command_target(window, cx)
            .or_else(|| tab.pane.first_leaf())?;
        let area = self
            .pane_area
            .get()
            .map(|bounds| bounds.size)
            .unwrap_or_else(|| window.viewport_size());
        let area_w = f32::from(area.width);
        let area_h = f32::from(area.height);
        let (w, h) = if self
            .maximized
            .as_ref()
            .is_some_and(|leaf| leaf.entity_id() == target.entity_id())
        {
            (area_w, area_h)
        } else {
            let pip_id = tab.pip_slot(cx).map(|slot| slot.entity_id());
            let rects = tab.pane.leaf_rects_without(&|slot| {
                tab.is_parked_slot(slot, cx) || pip_id == Some(slot.entity_id())
            });
            let rect = rects
                .into_iter()
                .find(|(slot, _)| slot.entity_id() == target.entity_id())
                .or_else(|| {
                    tab.pane
                        .leaf_rects()
                        .into_iter()
                        .find(|(slot, _)| slot.entity_id() == target.entity_id())
                })
                .map(|(_, rect)| rect);
            match rect {
                Some(rect) => (rect.w * area_w, rect.h * area_h),
                None => (area_w, area_h),
            }
        };
        Some(if w >= h {
            Axis::Horizontal
        } else {
            Axis::Vertical
        })
    }

    pub(crate) fn split_best_fit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(axis) = self.best_fit_axis_for_active_pane(window, cx) else {
            return;
        };
        self.split(axis, window, cx);
    }

    pub(crate) fn new_pip_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab_id) = self.tabs.get(self.tabs.active_index()).map(Tab::id) else {
            return;
        };
        let Some(new) = self.split_slot(Axis::Horizontal, None, None, window, cx) else {
            return;
        };
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id() == tab_id) else {
            return;
        };
        // Reuse the single-PiP-per-tab model: restore any previous PiP pane to
        // tiled layout before promoting the newly created pane.
        tab.restore_pip(self.workspace, window, cx);
        match &new {
            PaneSlot::Ready(_) => {
                tab.clear_pending_pip();
                tab.toggle_pip(new.entity_id(), Some(new.entity_id()), self.workspace, cx);
            }
            PaneSlot::Connecting(_) => {
                tab.set_pending_pip(new.entity_id());
            }
            PaneSlot::Next(_) => return,
        }
        self.maximized = None;
        self.pane_drag.borrow_mut().take();
        self.focus_leaf(&new, window, cx);
        self.save_session(cx);
        cx.notify();
    }

    /// `spawn` of `None` is what ⌘D has always done: copy the pane being split
    /// — same shell, or the same host dialled again. A `Some` names the new
    /// pane outright, which is how a row taken out of the new-tab menu with ⌥
    /// held lands beside the current pane instead of in a tab of its own.
    pub(crate) fn split_into(
        &mut self,
        axis: Axis,
        spawn: Option<SpawnAs>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.split_slot(axis, spawn, None, window, cx);
    }

    /// [`Self::split_into`], answering with the pane it placed, or `None`
    /// when nothing was placed. `cwd` overrides the directory the split would
    /// inherit from its source pane — history restoration passes the saved
    /// session's source directory so the new pane lands where the session
    /// belongs, not wherever the busy pane happened to be.
    pub(crate) fn split_slot(
        &mut self,
        axis: Axis,
        spawn: Option<SpawnAs>,
        cwd: Option<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneSlot> {
        let active = self.tabs.get(self.tabs.active_index())?;
        if let Some(PaneSlot::Next(source)) = active.command_target(window, cx) {
            let tab = active.id();
            if !self.guard_local_spawn(window, cx) {
                return None;
            }
            return self.split_next_slot(tab, source, axis, spawn, cwd.as_deref(), window, cx);
        }
        let workspace_override = cwd.as_ref().map(|_| self.window_workspace(cx));
        let request = self.tabs.get(self.tabs.active_index())?.prepare_split(
            spawn,
            cwd.as_deref(),
            window,
            cx,
        )?;
        if !self.guard_local_spawn(window, cx) {
            return None;
        }
        let (tab_id, target, spawn, cwd, workspace) = request.into_parts();
        let workspace = workspace_override.unwrap_or(workspace);
        let new = match spawn {
            SpawnAs::Ssh(spec) => {
                Self::new_terminal_native(self.font_size, self.workspace, cwd, spec, window, cx)
            }
            SpawnAs::Shell(shell) => Self::new_terminal(
                PendingTerminalRequest::shell(
                    workspace,
                    Some(self.workspace),
                    self.font_size,
                    cwd,
                    None,
                    shell,
                ),
                window,
                cx,
            ),
        };
        let tab = self.tabs.iter_mut().find(|tab| tab.id() == tab_id)?;
        if !tab.split_pane(target, axis, false, new.clone()) {
            return None;
        }
        self.maximized = None;
        self.focus_leaf(&new, window, cx);
        self.save_session(cx);
        cx.notify();
        Some(new)
    }

    fn close_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_pane_with_mode(CloseConfirm::Ask, window, cx);
    }

    /// `confirmed` is set only by the answer to this pane's own close question,
    /// so it travels with the close rather than being read back off shared
    /// state a second, unrelated close could have overwritten.
    fn close_pane_inner(&mut self, confirmed: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.close_pane_with_mode(
            if confirmed {
                CloseConfirm::Retain
            } else {
                CloseConfirm::Ask
            },
            window,
            cx,
        );
    }

    fn close_pane_with_mode(
        &mut self,
        mode: CloseConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let confirmed = mode.is_confirmed();
        let Some(slot) = self.tabs.get(self.tabs.active_index()).and_then(|tab| {
            tab.pane
                .focused_leaf(window, cx)
                .or_else(|| tab.focus_target(cx))
        }) else {
            return;
        };
        let pane = slot.entity_id();
        self.focus_pane_command_target(pane, window, cx);
        // Closing the last pane closes the tab, and with it the files only
        // this tab's editor shows.
        if !confirmed
            && self
                .tabs
                .get(self.tabs.active_index())
                .is_some_and(|tab| tab.pane.leaves().len() <= 1)
        {
            let unsaved = self.editor_unsaved_in_tab(self.tabs.active_index(), cx);
            if self.editor_guard_unsaved(
                unsaved,
                lyrel_workbench_editor::code_editor::saving::AfterUnsaved::ClosePane(pane),
                window,
                cx,
            ) {
                return;
            }
        }
        if !confirmed && let Some(reason) = self.focused_pane_close_reason(window, cx) {
            self.ask_before_closing(CloseTarget::Pane(pane), reason, window, cx);
            return;
        }
        if let PaneSlot::Next(view) = slot {
            self.close_next_leaf(self.tabs.active_index(), view, mode, window, cx);
            return;
        }
        self.maximized = None;
        let focused = self.tabs.get(self.tabs.active_index()).and_then(|tab| {
            tab.pane
                .leaves()
                .into_iter()
                .find(|l| l.contains_focused(window, cx))
                .and_then(|l| l.terminal().cloned())
        });
        let outcome = match self.tabs.active_mut() {
            Some(tab) => tab.pane.close_focused(window, cx),
            None => return,
        };
        match outcome {
            // The last pane takes its tab with it. The question was already
            // asked about this very pane, so carry the answer across rather
            // than letting the tab re-derive the same reason and ask again.
            CloseOutcome::RemoveSelf => {
                self.close_tab_with_mode(self.tabs.active_index(), mode, window, cx);
            }
            CloseOutcome::NotFound => {
                let single = self
                    .tabs
                    .get(self.tabs.active_index())
                    .is_some_and(|tab| tab.pane.leaves().len() <= 1);
                if single {
                    self.close_tab_with_mode(self.tabs.active_index(), mode, window, cx);
                }
            }
            CloseOutcome::Collapsed => {
                let mut retained_pane: Option<u64> = None;
                if let Some(leaf) = &focused {
                    let view = leaf.read(cx);
                    let pane_id = view.pane_id;
                    let route = view.pane_route();
                    let is_ssh = view.ssh_spec().is_some();
                    self.program_attention.forget(view.program_source());
                    let remote = WorkspaceStore::all(cx)
                        .get(self.workspace)
                        .is_some_and(|w| w.is_remote());
                    let machine_held = !remote || !is_ssh;
                    if !mode.terminate_now()
                        && machine_held
                        && crate::ui::tree_sync::retains_pending_pane(cx, self.workspace, pane_id)
                    {
                        crate::ui::tree_sync::retire_pane(
                            cx,
                            self.workspace,
                            crate::ui::tree_sync::RetiringPane {
                                pane: pane_id,
                                route,
                            },
                        );
                        retained_pane = Some(pane_id);
                    } else {
                        Self::kill_pane_off_thread(route, pane_id, cx);
                    }
                }
                // A split pane went away with its agents; re-evaluate the hold.
                crate::ui::caffeine::CaffeineState::agents_changed(cx);
                crate::ui::system_badge::SystemBadgeState::refresh_deferred(cx);
                self.focus_active(window, cx);
                self.save_session(cx);
                if let Some(pane_id) = retained_pane
                    && let Some(unsent) = crate::ui::tree_sync::take_unsent_pane_retirement(
                        cx,
                        self.workspace,
                        pane_id,
                    )
                {
                    Self::kill_pane_off_thread(unsent.route, unsent.pane, cx);
                }
                cx.notify();
            }
        }
    }

    /// The pane close a question about unsaved files was holding up.
    pub(crate) fn close_pane_after_unsaved(
        &mut self,
        pane: gpui_kit::EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.focus_pane_command_target(pane, window, cx) {
            self.close_pane_inner(false, window, cx);
        }
    }

    fn on_child_exited(
        &mut self,
        view: Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = view.entity_id();
        let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.pane.leaves().iter().any(|l| l.entity_id() == id))
        else {
            return;
        };
        if self.hibernating_tabs.contains(&self.tabs[index].id()) {
            return;
        }
        if view.read(cx).ssh_disconnected() {
            cx.notify();
            return;
        }
        match self.tabs[index].pane.close_leaf(view.entity_id()) {
            // Not the asking close: the pane is already gone, so there is no
            // tab left to keep open if the answer were Cancel. Unsaved editor
            // files it had are handed to the tab in front instead (see
            // `editor_sync`).
            CloseOutcome::RemoveSelf => self.close_tab_inner(index, true, window, cx),
            CloseOutcome::NotFound => {}
            CloseOutcome::Collapsed => {
                self.program_attention
                    .forget(view.read(cx).program_source());
                crate::ui::system_badge::SystemBadgeState::refresh_deferred(cx);
                Self::kill_pane_off_thread(view.read(cx).pane_route(), view.read(cx).pane_id, cx);
                if index == self.tabs.active_index() {
                    self.maximized = None;
                    self.focus_active(window, cx);
                }
                self.save_session(cx);
                cx.notify();
            }
        }
    }

    fn cycle_pane(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(leaf) = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|tab| tab.cycle_focus(forward, window, cx))
        else {
            return;
        };
        self.maximized = None;
        self.focus_leaf(&leaf, window, cx);
        cx.notify();
    }

    fn focus_pane_dir(&mut self, dir: Dir, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self
            .tabs
            .active_mut()
            .and_then(|tab| tab.directional_focus(dir, window, cx))
        else {
            return;
        };
        self.maximized = None;
        self.focus_leaf(&target, window, cx);
        cx.notify();
    }

    fn find_focus_target_in_tabs(
        tabs: &TabSet,
        entry: crate::ui::focus_history::FocusEntry,
        cx: &App,
    ) -> Option<(usize, PaneSlot)> {
        let index = tabs.iter().position(|tab| tab.id() == entry.tab)?;
        let tab = &tabs[index];
        if tab.is_asleep() {
            return None;
        }
        let slot = tab.pane.leaves().into_iter().find(|slot| {
            !tab.is_parked_slot(slot, cx)
                && (slot.entity_id() == entry.leaf
                    || (entry.pane_id.is_some()
                        && slot.terminal().map(|t| t.read(cx).pane_id) == entry.pane_id))
        })?;
        Some((index, slot))
    }

    fn is_focus_target_live(&self, entry: crate::ui::focus_history::FocusEntry, cx: &App) -> bool {
        if entry.workspace == self.workspace {
            return Self::find_focus_target_in_tabs(&self.tabs, entry, cx).is_some();
        }
        if let Some(other_app) = crate::ui::windows::WindowRegistry::app_for(cx, entry.workspace)
            .and_then(|weak| weak.upgrade())
        {
            return Self::find_focus_target_in_tabs(&other_app.read(cx).tabs, entry, cx).is_some();
        }
        let Some(view) = WorkspaceStore::all(cx).get(entry.workspace) else {
            return false;
        };
        if let Some((tabs, _)) = crate::ui::machine_mirror::tab_views_for(cx, entry.workspace)
            && !tabs.iter().any(|tab| tab.id == entry.tab)
        {
            return false;
        }
        if let Some(pane_id) = entry.pane_id
            && let Some(panes) = crate::ui::machine_mirror::pane_ids(cx, view)
            && !panes.contains(&pane_id)
        {
            return false;
        }
        true
    }

    pub(crate) fn focus_history_target(
        &mut self,
        target: crate::ui::focus_history::FocusEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((tab_index, slot)) = Self::find_focus_target_in_tabs(&self.tabs, target, cx)
        else {
            return false;
        };
        if tab_index != self.tabs.active_index() {
            self.activate_tab(tab_index, false, window, cx);
        }
        if self
            .maximized
            .as_ref()
            .is_some_and(|max| max.entity_id() != slot.entity_id())
        {
            self.maximized = None;
        }
        self.tabs.remember_leaf(slot.entity_id());
        self.focus_leaf(&slot, window, cx);
        cx.notify();
        true
    }

    pub(crate) fn navigate_focus(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) =
            crate::ui::focus_history::FocusHistory::step(cx, forward, |entry, cx| {
                self.is_focus_target_live(entry, cx)
            })
        else {
            return;
        };
        if target.workspace == self.workspace {
            self.focus_history_target(target, window, cx);
            return;
        }
        if let Some(other_handle) =
            crate::ui::windows::WindowRegistry::window_for(cx, target.workspace)
            && let Some(other_app) =
                crate::ui::windows::WindowRegistry::app_for(cx, target.workspace)
                    .and_then(|weak| weak.upgrade())
        {
            let _ = other_handle.update(cx, |_, other_window, cx| {
                other_app.update(cx, |app, cx| {
                    app.focus_history_target(target, other_window, cx);
                });
                other_window.activate_window();
            });
            return;
        }
        self.switch_workspace_without_takeover(target.workspace, window, cx);
        self.activate_tree_tab(target.tab, window, cx);
    }

    fn resize_pane(&mut self, dir: Dir, window: &mut Window, cx: &mut Context<Self>) {
        let changed = self
            .tabs
            .get(self.tabs.active_index())
            .is_some_and(|tab| tab.resize_pane(dir, RESIZE_STEP, window, cx));
        if changed {
            self.save_session(cx);
            cx.notify();
        }
    }

    fn swap_pane(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .tabs
            .active_mut()
            .is_some_and(|tab| tab.swap_pane(forward, window, cx))
        {
            self.maximized = None;
            self.save_session(cx);
            cx.notify();
        }
    }

    fn dragged_parking_pane(&self, cx: &App) -> Option<gpui_kit::EntityId> {
        let tab = self.tabs.get(self.tabs.active_index())?;
        let source = crate::ui::pane_drag::lifted(&self.pane_drag)
            .or_else(|| tab.pip_interaction.dragged_pane())?;
        tab.pane
            .leaves()
            .into_iter()
            .find(|slot| slot.entity_id() == source && !tab.is_parked_slot(slot, cx))
            .map(|slot| slot.entity_id())
    }

    /// Cancel whatever drag is in flight — a pane on its way to a landing or
    /// a terminal tab on its way to a new order. Escape, capture loss, tab
    /// switches and window deactivation only cancel; a finished drag is the
    /// release's to land.
    fn cancel_pane_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pane_drag.borrow_mut().take();
        // A tab drag cancelled mid-flight must not leave the pending order or
        // the merge offer the last previewed frame recorded: letting go
        // later, anywhere, would land them. Taking the drag drops the pending
        // order with it; the merge offer outlives the drag, so it goes too.
        self.reorder.borrow_mut().take();
        self.tab_merge.take();
        if let Some(tab) = self.tabs.get(self.tabs.active_index()) {
            tab.pip_interaction.cancel();
        }
        cx.stop_active_drag(window);
        window.release_pointer();
        self.parked_deck.update(cx, |deck, cx| {
            deck.set_drop_target(false, cx);
        });
        cx.notify();
    }

    /// A release, not the disappearance of GPUI's drag, authorizes a mutation.
    /// Escape, capture loss, tab switches and window deactivation only cancel.
    fn pane_drag_capture(&self, cx: &Context<Self>) -> gpui_kit::AnyElement {
        let weak = cx.entity().downgrade();
        gpui_kit::canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let release = weak.clone();
                window.on_mouse_event(move |event: &gpui_kit::MouseUpEvent, phase, window, cx| {
                    if !phase.capture() || event.button != gpui_kit::MouseButton::Left {
                        return;
                    }
                    let _ = release.update(cx, |app, cx| {
                        let Some(source) = app.dragged_parking_pane(cx) else {
                            return;
                        };
                        // The painted ellipse parks; its clipped envelope's
                        // empty corners cancel; anywhere else the gesture
                        // keeps whatever landing it was over.
                        let (in_target, in_envelope) = {
                            let deck = app.parked_deck.read(cx);
                            (
                                deck.drop_target_contains(event.position),
                                deck.drop_target_covers(event.position),
                            )
                        };
                        if in_target {
                            if let Some(tab) = app.tabs.get(app.tabs.active_index()) {
                                tab.pip_interaction.cancel();
                            }
                            app.park_pane(source, window, cx);
                            cx.stop_active_drag(window);
                            cx.stop_propagation();
                        } else if in_envelope {
                            // Empty corners of the parking affordance must not unexpectedly split a pane.
                            app.cancel_pane_drag(window, cx);
                            cx.stop_propagation();
                        } else if crate::ui::pane_drag::lifted(&app.pane_drag).is_some() {
                            // Re-read the release position; a stale highlighted frame cannot park or rearrange.
                            crate::ui::pane_drag::clear_landing(&app.pane_drag);
                            let _ = app.pane_landing_offer(window, cx);
                            let landing = crate::ui::pane_drag::take_landing(&app.pane_drag);
                            let tiled = app.tabs.get(app.tabs.active_index()).is_some_and(|tab| {
                                !tab.pip_slot(cx)
                                    .is_some_and(|slot| slot.entity_id() == source)
                            });
                            if tiled && let Some((at, _)) = app.detach_slot(window, cx) {
                                app.detach_pane(source, at, window, cx);
                            } else if let Some((from, zone)) = landing {
                                app.drop_pane(from, zone, window, cx);
                            }
                            cx.stop_active_drag(window);
                            cx.stop_propagation();
                            cx.notify();
                        }
                        app.parked_deck.update(cx, |deck, cx| {
                            deck.set_drop_target(false, cx);
                        });
                    });
                });
                let movement = weak.clone();
                window.on_mouse_event(
                    move |event: &gpui_kit::MouseMoveEvent, phase, window, cx| {
                        if phase.capture()
                            && event.pressed_button != Some(gpui_kit::MouseButton::Left)
                        {
                            let _ = movement.update(cx, |app, cx| {
                                if crate::ui::pane_drag::lifted(&app.pane_drag).is_some()
                                    || app
                                        .tabs
                                        .get(app.tabs.active_index())
                                        .is_some_and(|tab| tab.pip_interaction.has_gesture())
                                {
                                    app.cancel_pane_drag(window, cx);
                                }
                            });
                        }
                    },
                );
                let exit = weak.clone();
                window.on_mouse_event(move |_: &gpui_kit::MouseExitEvent, phase, window, cx| {
                    if !phase.capture() {
                        return;
                    }
                    let _ = exit.update(cx, |app, cx| {
                        if crate::ui::pane_drag::lifted(&app.pane_drag).is_some()
                            || app
                                .tabs
                                .get(app.tabs.active_index())
                                .is_some_and(|tab| tab.pip_interaction.has_gesture())
                        {
                            app.cancel_pane_drag(window, cx);
                        }
                    });
                });
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    /// The patch of the layout a pane being dragged would land on, lit up.
    ///
    /// Also records that landing as the one a drop would take, so the drop and
    /// the highlight can never disagree: a zone the tree refuses to carry out
    /// is neither drawn nor remembered, and releasing over it does nothing.
    fn pane_landing(&self, window: &mut Window, cx: &mut App) -> Option<gpui_kit::AnyElement> {
        let rect = self.pane_landing_offer(window, cx)?;
        // The highlight glides between the targets the pointer crosses rather
        // than jumping; with motion reduced the transition resolves to its
        // target on the frame it changes, so the feedback stays direct.
        let shown = crate::ui::pane_drag::glide(&self.pane_drag)
            .map(|glide| {
                gpui_kit::base::transition(
                    (glide, "pane-drop-preview"),
                    rect,
                    crate::ui::pane_drag::glide_transition(cx),
                    window,
                    cx,
                )
            })
            .unwrap_or(rect);
        let area = self.pane_area.get()?;

        let accent = cx.theme().drag_border;
        Some(
            div()
                .id("pane-drop-preview")
                .test_support()
                .absolute()
                .left(shown.origin.x - area.origin.x)
                .top(shown.origin.y - area.origin.y)
                .w(shown.size.width)
                .h(shown.size.height)
                .rounded(px(6.))
                .border_2()
                .border_color(accent)
                .bg(accent.opacity(0.15))
                .into_any_element(),
        )
    }

    /// Where a pane being dragged would land right now, remembered as the
    /// landing a drop would take.
    ///
    /// Split from the highlight so the release path can re-read the offer for
    /// the position the button came up at without painting anything.
    fn pane_landing_offer(&self, window: &Window, cx: &App) -> Option<Bounds<Pixels>> {
        use crate::ui::pane_drag;

        let from = pane_drag::lifted(&self.pane_drag)?;
        let area = self.pane_area.get()?;
        let tab = self.tabs.get(self.tabs.active_index())?;
        // The parking target is on screen for the whole drag, so only the
        // pointer actually inside its envelope displaces the split preview:
        // outside it, a pane drag still reads as the rearrangement it is.
        if self.maximized.is_some()
            || tab
                .pip_slot(cx)
                .is_some_and(|slot| slot.entity_id() == from)
            || self
                .parked_deck
                .read(cx)
                .drop_target_covers(window.mouse_position())
        {
            return None;
        }
        let leaves = tab.pane.leaves();
        let slot = leaves.iter().find(|l| l.entity_id() == from)?;
        let bounds = pane_drag::leaf_bounds(&tab.pane, area);
        let zone = pane_drag::zone_at(area, &bounds, window.mouse_position())?;
        // The zone comes back naming its target by position, which only means
        // anything against this frame's leaves. Drawn against the panes here,
        // and remembered as the panes so the drop that reads it back a frame
        // later is looking for the same ones.
        let here = zone.map(|i| leaves.get(i).cloned())?;
        let pinned = zone.map(|i| leaves.get(i).map(|l| l.entity_id()))?;
        let rect = pane_drag::landing(&tab.pane, slot, here, area)?;
        pane_drag::set_landing(&self.pane_drag, pinned);
        Some(rect)
    }

    /// The patch of the layout a tab held over it would be grafted into, lit
    /// up — and, while that is on offer, the strip held still underneath it.
    ///
    /// A tab is dragged with the same grip that reorders it, so the two
    /// readings share one gesture: over the strip or the sidebar it is a
    /// reorder, out over the panes it is a merge. Suspending the reorder is
    /// what keeps the drop from being both.
    fn tab_landing(&self, window: &mut Window, cx: &mut App) -> Option<gpui_kit::AnyElement> {
        self.tab_merge.set(None);
        let dragged = crate::ui::reorder::dragged_tab(&self.reorder);
        let offer = dragged.and_then(|id| self.tab_landing_rect(id, window));
        crate::ui::reorder::suspend(&self.reorder, offer.is_some());
        let (zone, rect) = offer?;
        let area = self.pane_area.get()?;
        self.tab_merge.set(Some((dragged?, zone)));
        // The same glide the pane preview rides: the highlight follows the
        // pointer across targets, and with motion reduced it is drawn at its
        // target on the frame it changes.
        let shown = crate::ui::reorder::glide(&self.reorder)
            .map(|glide| {
                gpui_kit::base::transition(
                    (glide, "tab-drop-preview"),
                    rect,
                    crate::ui::pane_drag::glide_transition(cx),
                    window,
                    cx,
                )
            })
            .unwrap_or(rect);

        let accent = cx.theme().drag_border;
        Some(
            div()
                .id("tab-drop-preview")
                .test_support()
                .absolute()
                .left(shown.origin.x - area.origin.x)
                .top(shown.origin.y - area.origin.y)
                .w(shown.size.width)
                .h(shown.size.height)
                .rounded(px(6.))
                .border_2()
                .border_color(accent)
                .bg(accent.opacity(0.15))
                .into_any_element(),
        )
    }

    /// Where the tab `id` would land in the tab on screen, if it can land there
    /// at all — it cannot land in itself, and there is nothing to land in while
    /// a pane is zoomed over the layout.
    fn tab_landing_rect(
        &self,
        id: lyrel_core::core::machine::TabId,
        window: &Window,
    ) -> Option<(
        crate::ui::pane_drag::DropZone<gpui_kit::EntityId>,
        Bounds<Pixels>,
    )> {
        use crate::ui::pane_drag;

        if self.maximized.is_some() {
            return None;
        }
        let area = self.pane_area.get()?;
        let host = self.tabs.get(self.tabs.active_index())?;
        if host.id() == id {
            return None;
        }
        let sub = &self.tabs.iter().find(|t| t.id() == id)?.pane;
        let leaves = host.pane.leaves();
        let bounds = pane_drag::leaf_bounds(&host.pane, area);
        let zone = pane_drag::tab_zone_at(area, &bounds, window.mouse_position())?;
        // Named by pane rather than by position for the drop a frame later,
        // the same way a pane drag's landing is.
        let here = zone.map(|i| leaves.get(i).cloned())?;
        let pinned = zone.map(|i| leaves.get(i).map(|l| l.entity_id()))?;
        let rect = pane_drag::graft_landing(&host.pane, sub, here, area)?;
        Some((pinned, rect))
    }

    /// Merges a dragged tab into the tab on screen, where the last painted
    /// frame said it would go.
    ///
    /// The panes come across as they were arranged, and the tab they came from
    /// goes away with them — nothing is killed and nothing is respawned, so a
    /// shell mid-command carries on through the move. What the source tab held
    /// besides panes is the tab's own: its name goes, and its overlays come
    /// along only where the tab receiving them has none of its own to lose.
    fn merge_tab(
        &mut self,
        source: lyrel_core::core::machine::TabId,
        zone: crate::ui::pane_drag::DropZone<gpui_kit::EntityId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((merged_id, first)) = self.tabs.merge_panes(source, zone) else {
            return;
        };
        self.editor_forget_tab(merged_id, cx);
        if self
            .renaming
            .as_ref()
            .is_some_and(|r| !self.tabs.iter().any(|t| t.id() == r.tab))
        {
            self.renaming = None;
        }
        self.maximized = None;
        if let Some(leaf) = first {
            self.focus_leaf(&leaf, window, cx);
        }
        self.save_session(cx);
        cx.notify();
    }

    /// The caret between two tabs where a pane carried up to the strip — or
    /// out to the sidebar — would become a tab of its own.
    ///
    /// The reverse of grafting a tab in, and read the same way: offered only
    /// when the drop would change something, which for a detach means the pane
    /// has somewhere to leave. The last pane in a tab is already a tab, so
    /// nothing lights up for it.
    fn detach_caret(&self, window: &Window, cx: &App) -> Option<gpui_kit::AnyElement> {
        let pane = crate::ui::pane_drag::lifted(&self.pane_drag)?;
        let tab = self.tabs.get(self.tabs.active_index())?;
        if tab.pane.leaves().len() < 2
            || tab
                .pip_slot(cx)
                .is_some_and(|slot| slot.entity_id() == pane)
        {
            return None;
        }
        if !tab.pane.leaves().iter().any(|l| l.entity_id() == pane) {
            return None;
        }
        // The pane's own landing is read later in the frame and answers nothing
        // while the pointer is up here, so the two are never both on offer;
        // the drop takes this one first regardless.
        let (_, caret) = self.detach_slot(window, cx)?;

        let accent = cx.theme().drag_border;
        Some(
            div()
                .absolute()
                .left(caret.origin.x)
                .top(caret.origin.y)
                .w(caret.size.width)
                .h(caret.size.height)
                .rounded_full()
                .bg(accent)
                .into_any_element(),
        )
    }

    /// Which gap between tabs the pointer is in, as the tab a newcomer would
    /// be inserted before and the caret marking it — on the strip, or on the
    /// sidebar, whichever the pointer is over.
    ///
    /// `viewport` and the pointer are both in the window's outer coordinates.
    fn detach_slot(&self, window: &Window, cx: &App) -> Option<(usize, Bounds<Pixels>)> {
        /// How far above its first row the sidebar's band starts, so the gap
        /// over that row is inside it.
        const BAND_REACH: f32 = 6.;

        let pointer = window.mouse_position();
        if !self.sidebar_open(cx) {
            return None;
        }
        let viewport = window.viewport_size();
        let band = |drawn: &[(usize, Bounds<Pixels>)]| {
            let top = drawn.iter().map(|(_, b)| b.origin.y).reduce(Pixels::min)?;
            let left = drawn.iter().map(|(_, b)| b.origin.x).reduce(Pixels::min)?;
            let right = drawn
                .iter()
                .map(|(_, b)| b.origin.x + b.size.width)
                .reduce(Pixels::max)?;
            Some(Bounds {
                origin: point(left, top - px(BAND_REACH)),
                size: size(
                    right - left,
                    (viewport.height - top + px(BAND_REACH)).max(px(0.)),
                ),
            })
        };
        let measured = |slots: &[Bounds<Pixels>]| -> Vec<(usize, Bounds<Pixels>)> {
            slots
                .iter()
                .enumerate()
                .filter(|(_, b)| b.size.width > px(0.) && b.size.height > px(0.))
                .map(|(i, b)| (i, *b))
                .collect()
        };
        let mut drawn = measured(&self.sidebar_slots.borrow());
        if !band(&drawn).is_some_and(|bounds| bounds.contains(&pointer)) {
            return None;
        }
        drawn.sort_by(|(_, a), (_, b)| a.origin.y.as_f32().total_cmp(&b.origin.y.as_f32()));

        let row: Vec<Bounds<Pixels>> = drawn.iter().map(|(_, b)| *b).collect();
        let (gap, caret) = crate::ui::pane_drag::insertion(&row, Axis::Vertical, pointer)?;
        let at = drawn.get(gap).map(|(i, _)| *i).unwrap_or(self.tabs.len());
        Some((at, caret))
    }

    /// Takes a dragged pane out of its tab and gives it one of its own, where
    /// the last painted frame's caret said.
    ///
    /// Nothing is spawned and nothing is killed: the pane that leaves is the
    /// same pane, still running whatever it was running.
    pub(crate) fn detach_pane(
        &mut self,
        pane: gpui_kit::EntityId,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Which pane the tab being left comes back to, settled while the one
        // that is leaving is still in it to be ruled out.
        self.remember_active_pane(window, cx);
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        let Some(slot) = tab.detach_pane(pane) else {
            return;
        };
        let cwd = slot
            .terminal()
            .and_then(|view| view.read(cx).spawnable_cwd());
        let group = self.spawn_group(cwd.as_deref(), cx);
        let fresh = Tab::new(crate::ui::pane::Pane::leaf(slot));
        group.seat(&fresh);
        let at = at.min(self.tabs.len());
        self.tabs.insert(at, fresh);
        self.maximized = None;
        self.tabs.select(at);
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
    }

    /// Puts a dragged pane down where the last painted frame said it would go.
    ///
    /// Both ends of the drop are named by pane rather than by position, so a
    /// pane that closed between the frame that offered the landing and this one
    /// leaves the drop with nothing to land against, and it is refused.
    pub(crate) fn drop_pane(
        &mut self,
        from: gpui_kit::EntityId,
        zone: crate::ui::pane_drag::DropZone<gpui_kit::EntityId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        let Some(moved) = tab.drop_pane(from, zone) else {
            return;
        };
        self.maximized = None;
        self.begin_drop_landing_pulse(moved.entity_id(), window, cx);
        self.focus_leaf(&moved, window, cx);
        self.save_session(cx);
        cx.notify();
    }

    /// Activates the tab carrying `id`. A workspace this window just switched
    /// to hydrates its tabs asynchronously, so when the tab is not here yet the
    /// request is parked and claimed on the frame it arrives.
    pub(crate) fn activate_tree_tab(
        &mut self,
        id: lyrel_core::core::machine::TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(handoff) = self.workspace_input.as_mut() {
            handoff.request_tab(id);
        }
        if let Some(index) = self.tabs.request(id) {
            self.activate(index, window, cx);
        }
    }

    fn claim_pending_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.claim_pending() else {
            return;
        };
        self.activate(index, window, cx);
    }

    /// Declare which terminals are actually painted. Parked sessions keep
    /// processing output, but their wakeups must not dirty the whole window.
    fn declare_displayed_panes(&self, cx: &App) {
        let active = self.tabs.active_index();
        crate::legacy_terminal::lifecycle::declare_displayed(
            cx,
            self.tabs.iter().enumerate().flat_map(|(i, tab)| {
                tab.pane.leaves().into_iter().filter_map(move |slot| {
                    let id = slot.terminal()?.entity_id();
                    Some((id, i == active && !tab.is_parked_slot(&slot, cx)))
                })
            }),
        );
    }

    /// The neighbouring tab in the order the strip shows them, wrapping at
    /// the ends — no switcher, no MRU (#867). "Shows" matters with the
    /// sidebar grouping tabs: the next row is not always the next index.
    fn cycle_tab(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let order = self.visual_tab_order(cx);
        if let Some(next) = self.tabs.next_in(&order, forward) {
            self.sidebar_motion.borrow_mut().mark_keyboard_tab_switch();
            self.activate(next, window, cx);
        }
    }

    /// Reorders the active tab one slot — the keyboard form of the drag that
    /// the strip and the sidebar both do. Left is back along the order and
    /// right is forward (on a left tab bar that reads as up and down), and
    /// both wrap: past the last tab the first one follows, so a tab can walk
    /// the whole list without letting go of the key. On a left tab bar the
    /// list is the tab's own sidebar group: the grouping keys off the tab,
    /// not its position, so a step out of the group would move nothing.
    fn move_tab(&mut self, right: bool, cx: &mut Context<Self>) {
        let run = self.tab_run(self.tabs.active_index(), cx);
        if let Some(permutation) = self.tabs.move_permutation(&run, right) {
            self.apply_tab_order(&permutation, cx);
        }
    }

    pub(crate) fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.activate_tab(index, true, window, cx);
    }

    /// Activates a tab from the sidebar's roving navigation. The session is
    /// switched exactly as [`Self::activate`] switches it, but keyboard focus
    /// stays in the sidebar so Up/Down, Home/End and Enter can carry on.
    pub(crate) fn activate_from_sidebar_navigation(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_motion.borrow_mut().mark_keyboard_tab_switch();
        self.activate_tab(index, false, window, cx);
        if !self.sidebar_nav_focus.is_focused(window) {
            window.focus(&self.sidebar_nav_focus, cx);
        }
    }

    /// The one activation path. `focus_content` is what separates a click or
    /// shortcut, which hands the keyboard to the pane (or the file tree, when
    /// the document column owns the screen), from sidebar navigation, which
    /// activates a session without leaving its roving Tab stop.
    fn activate_tab(
        &mut self,
        index: usize,
        focus_content: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A tab is woken by being looked at, the way a browser reloads a
        // discarded tab when it is selected: a tab on screen is always a
        // running one, so there is no third state to draw. A wake that fails
        // leaves the tab asleep and the window where it was.
        if self.tabs.get(index).is_some_and(Tab::is_asleep) && !self.wake_tab(index, window, cx) {
            return;
        }
        if index < self.tabs.len() && index != self.tabs.active_index() {
            self.cancel_pane_drag(window, cx);
            self.tabs.activate(index, &mut self.maximized, window, cx);
            self.tabs[index].clear_manual_unread();
            self.seed_file_tree_tab_view(cx);
            self.maybe_refresh_diff_overlay(cx);
            *self.sidebar_reveal.borrow_mut() = Some(
                crate::ui::tab_sidebar::SidebarNavTarget::Tab(self.tabs[index].id()),
            );
            if !focus_content {
                self.sync_window_title(window, cx);
            } else if self.code_panel_visible() {
                self.file_tree_refresh_roots(window, cx);
                self.file_tree
                    .update(cx, |tree, cx| tree.focus_handle(cx).focus(window, cx));
            } else {
                self.focus_active(window, cx);
            }
            self.save_session(cx);
            cx.notify();
        }
    }

    /// Whether tab `index` can be put to sleep right now (#762).
    ///
    /// Not while it is connecting: a pane still on its way has no id the
    /// machine knows, so it would be lost rather than stopped. Not with a
    /// native SSH pane in a remote window either — that pane runs on this
    /// computer, beyond the reach of the machine asked to stop the tab. Not on
    /// a machine whose server cannot do it. And not the one tab left awake:
    /// the window has to have something on screen, and looking at a tab is
    /// what wakes it.
    pub(crate) fn can_hibernate_tab(&self, index: usize, cx: &App) -> bool {
        if let Some(view) = self.tabs.get(index).and_then(Tab::next_terminal) {
            return self.tabs.awake_besides(index).is_some() && view.read(cx).can_hibernate();
        }
        SessionLifecycle::hibernate_successor(&self.tabs, index, self.workspace, cx).is_some()
    }

    /// Put tab `index` to sleep using two-phase hibernation (#545): ask the
    /// daemon to save every pane's terminal history before stopping any
    /// process. Only after the daemon confirms the whole tab hibernated does
    /// the window switch away and release its live pane views; if saving any
    /// pane fails, the tab stays awake and interactive with the concrete
    /// reason and a "Retry hibernate" action.
    pub(crate) fn hibernate_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.tabs.get(index).and_then(Tab::next_terminal).cloned() {
            if self.can_hibernate_tab(index, cx) {
                view.update(cx, |view, cx| view.hibernate(cx));
            }
            return;
        }
        if SessionLifecycle::hibernate_successor(&self.tabs, index, self.workspace, cx).is_none() {
            return;
        }
        let tab_id = self.tabs[index].id();
        if !self.hibernating_tabs.insert(tab_id) {
            return;
        }
        let host = WorkspaceStore::host_of(cx, self.workspace);
        let machine_ws = crate::ui::tree_sync::tree_workspace_id(cx, self.workspace);
        let client = match crate::ui::tree_sync::tree_control_for(cx, host) {
            crate::ui::tree_sync::TreeLink::Ready(client) => client,
            crate::ui::tree_sync::TreeLink::Unserved => {
                self.hibernating_tabs.remove(&tab_id);
                self.notify_hibernate_failed(
                    tab_id,
                    "this machine's server does not serve the workspace tree".to_string(),
                    window,
                    cx,
                );
                return;
            }
            crate::ui::tree_sync::TreeLink::Down => {
                self.hibernating_tabs.remove(&tab_id);
                self.notify_hibernate_failed(
                    tab_id,
                    "control link is disconnected".to_string(),
                    window,
                    cx,
                );
                return;
            }
        };

        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    client.call(
                        lyrel_core::daemon::control::ControlRequest::TabSetHibernated {
                            workspace: machine_ws,
                            tab: tab_id,
                            hibernated: true,
                        },
                    )
                })
                .await;
            let _ = this.update_in(cx, |app, window, cx| {
                app.hibernating_tabs.remove(&tab_id);
                match result {
                    Ok(_) => {
                        let Some(index) = app.tabs.iter().position(|t| t.id() == tab_id) else {
                            return;
                        };
                        if index == app.tabs.active_index()
                            && let Some(next) = app.tabs.awake_besides(index)
                        {
                            app.activate(next, window, cx);
                        }
                        app.put_to_sleep(index, window, cx);
                    }
                    Err(err) => {
                        app.notify_hibernate_failed(tab_id, err.to_string(), window, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn hibernate_tab_by_id(
        &mut self,
        tab_id: lyrel_core::core::machine::TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.tabs.iter().position(|t| t.id() == tab_id) {
            self.hibernate_tab(index, window, cx);
        }
    }

    fn notify_hibernate_failed(
        &self,
        tab_id: lyrel_core::core::machine::TabId,
        reason: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_kit::component::Sizable as _;

        let app = cx.entity().downgrade();
        let note = crate::ui::notification_history::Notification::error(t_fmt(
            L10nKey::TabHibernateFailed,
            &[("reason", reason.as_str())],
        ))
        .action(move |_toast, _window, cx| {
            let app = app.clone();
            gpui_kit::component::button::Button::new("retry-hibernate-tab")
                .label(t(L10nKey::TabHibernateRetry))
                .small()
                .on_click(cx.listener(move |toast, _, window, cx| {
                    toast.dismiss(window, cx);
                    if let Some(app) = app.upgrade() {
                        app.update(cx, |app, cx| {
                            app.hibernate_tab_by_id(tab_id, window, cx);
                        });
                    }
                }))
        });
        window.notify_app(note, cx);
    }

    /// The part of [`Self::hibernate_tab`] that does not ask whether it may:
    /// the tab lets go of its panes and keeps what a wake needs instead.
    fn put_to_sleep(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !SessionLifecycle::sleep(&mut self.tabs, index, window, cx) {
            return;
        }
        self.save_session(cx);
        cx.notify();
    }

    /// Bring a sleeping tab back, through the restore every pane takes after a
    /// reboot: each pane is spawned in its old one's place, opens on the screen
    /// that one left behind, and resumes its agent session when it had one.
    /// Returns whether the tab is awake now; a tab none of whose panes could
    /// be started stays asleep, and says so.
    pub(crate) fn wake_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(tab) = self.tabs.get(index)
            && tab.next_asleep
            && let Some(view) = tab.next_terminal().cloned()
        {
            return view.update(cx, |view, cx| view.wake(cx));
        }
        if self.tabs.get(index).and_then(Tab::asleep_layout).is_none() {
            return true;
        }
        let pane_ws = self.window_workspace(cx);
        if !SessionLifecycle::wake(
            &mut self.tabs,
            index,
            pane_ws,
            self.workspace,
            self.font_size,
            window,
            cx,
        ) {
            window.notify_app(
                crate::ui::notification_history::Notification::error(t(L10nKey::TabWakeFailed)),
                cx,
            );
            return false;
        };
        self.save_session(cx);
        cx.notify();
        true
    }

    /// Wake the tab on screen if it is asleep — for the paths that land on a
    /// tab without going through [`Self::activate`]: a neighbour taking over
    /// from a closed tab, a window restored onto a sleeping one.
    pub(crate) fn wake_active_if_asleep(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .tabs
            .get(self.tabs.active_index())
            .is_some_and(Tab::is_asleep)
        {
            self.wake_tab(self.tabs.active_index(), window, cx);
        }
    }

    /// Whether tab `index` has a pane zoomed over hidden siblings — what the
    /// chrome marks so the state is readable without toggling it (#752).
    ///
    /// Zoom rides with its tab (#599): the active tab's lives in
    /// `self.maximized`, every other tab's is parked in `Tab::zoomed`. Either
    /// can name a pane that exited while nobody was looking, which is why the
    /// answer is asked of the layout rather than of the handle alone.
    pub(crate) fn tab_is_zoomed(&self, index: usize) -> bool {
        let Some(tab) = self.tabs.get(index) else {
            return false;
        };
        let zoom = match index == self.tabs.active_index() {
            true => self.maximized.as_ref(),
            false => tab.zoomed(),
        };
        zoom.is_some_and(|zoom| {
            tab.pane
                .zoom_hides_siblings(|slot| slot.entity_id() == zoom.entity_id())
        })
    }

    /// Zoom the pane being worked in over its siblings, or put the layout back.
    ///
    /// Both directions name the pane outright rather than leaving it to
    /// whatever holds focus at the instant the toggle lands (#869). Un-zooming
    /// hands the tab the pane that was zoomed as its answer before focusing it:
    /// that pane was the only one on screen to work in, and the tab's memory is
    /// written by focus-in alone, which nothing promises has caught up. Zooming
    /// with focus off the panes — a palette just closed, the tab strip — takes
    /// the pane the tab remembers, the one switching back to it would focus,
    /// and not whichever leaf the layout happens to list first.
    pub(crate) fn toggle_maximize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let restoring = self.maximized.is_some();
        let pane_before = self.maximized.as_ref().map(Entity::entity_id).or_else(|| {
            self.tabs
                .get(self.tabs.active_index())
                .and_then(|tab| tab.command_target(window, cx))
                .map(|slot| slot.entity_id())
        });
        let from = pane_before.and_then(|id| self.pane_spatial_bounds(id, window, cx));
        let Some(target) = self
            .tabs
            .active_mut()
            .and_then(|tab| tab.toggle_zoom(&mut self.maximized, window, cx))
        else {
            return;
        };
        let pane_after = pane_before.unwrap_or_else(|| target.entity_id());
        self.finish_pane_ghost(pane_after, from, window, cx);
        if restoring {
            self.focus_active(window, cx);
        } else {
            self.focus_leaf(&target, window, cx);
        }
        cx.notify();
    }

    pub(crate) fn reveal_pane_header(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let slot = self
            .maximized
            .as_ref()
            .map(|leaf| PaneSlot::Ready(leaf.clone()))
            .or_else(|| {
                self.tabs
                    .get(self.tabs.active_index())
                    .and_then(|tab| tab.pane.focused_or_first_slot(window, cx))
            });
        let Some(slot) = slot else {
            return;
        };
        let id = slot.entity_id();
        if self.revealed_pane_header == Some(id) {
            self.revealed_pane_header = None;
            self.pending_focus_pane_header = None;
            window.focus(&slot.focus_handle(cx), cx);
        } else {
            self.revealed_pane_header = Some(id);
            self.pending_focus_pane_header = Some(id);
        }
        cx.notify();
    }

    pub(crate) fn clear_revealed_pane_header(
        &mut self,
        pane: Option<gpui_kit::EntityId>,
        cx: &mut Context<Self>,
    ) {
        let should_clear = match pane {
            Some(id) => self.revealed_pane_header == Some(id),
            None => self.revealed_pane_header.is_some(),
        };
        if should_clear {
            self.revealed_pane_header = None;
            self.pending_focus_pane_header = None;
            cx.notify();
        }
    }

    pub(crate) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tab_with_mode(index, CloseConfirm::Ask, window, cx);
    }

    /// See [`Self::close_pane_inner`] for what `confirmed` carries.
    fn close_tab_inner(
        &mut self,
        index: usize,
        confirmed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tab_with_mode(
            index,
            if confirmed {
                CloseConfirm::Retain
            } else {
                CloseConfirm::Ask
            },
            window,
            cx,
        );
    }

    fn close_tab_with_mode(
        &mut self,
        index: usize,
        mode: CloseConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let confirmed = mode.is_confirmed();
        if index >= self.tabs.len() {
            return;
        }
        if !confirmed {
            let id = self.tabs[index].id();
            let unsaved = self.editor_unsaved_in_tab(index, cx);
            if self.editor_guard_unsaved(
                unsaved,
                lyrel_workbench_editor::code_editor::saving::AfterUnsaved::CloseTab(id),
                window,
                cx,
            ) {
                return;
            }
        }
        if !confirmed && let Some(reason) = self.tab_close_reason(index, cx) {
            let id = self.tabs[index].id();
            self.ask_before_closing(CloseTarget::Tab(id), reason, window, cx);
            return;
        }
        let next = self.tabs[index]
            .pane
            .leaves()
            .into_iter()
            .filter_map(|slot| match slot {
                PaneSlot::Next(view) => Some(view),
                _ => None,
            })
            .collect::<Vec<_>>();
        let retain_next = !mode.terminate_now()
            && !next.is_empty()
            && next.len() == self.tabs[index].pane.leaves().len();
        if !retain_next
            && next
                .iter()
                .any(|view| view.update(cx, |view, cx| view.close_is_pending(cx)))
        {
            return;
        }
        self.maximized = None;
        for leaf in self.tabs[index].pane.terminals() {
            self.program_attention
                .forget(leaf.read(cx).program_source());
        }
        let closing = self.tabs[index].id();
        self.editor_close_tab_files(index, cx);
        self.editor_forget_tab(closing, cx);
        for view in next.iter().filter(|_| !retain_next) {
            if let Some(terminal) = view.read(cx).identity() {
                self.close_next_terminal(terminal, window, cx);
            }
        }
        let worktree_cwd = self.tab_host_cwd(index, window, cx);
        let snapshot = tab_to_session(&self.tabs[index], cx);
        let leaves: Vec<(u64, crate::legacy_terminal::route::PaneRoute, bool)> = self.tabs[index]
            .pane
            .terminals()
            .iter()
            .map(|leaf| {
                let view = leaf.read(cx);
                (view.pane_id, view.pane_route(), view.ssh_spec().is_some())
            })
            .collect();
        // Where the machine keeps closed tabs, the tab is closed into its list
        // and the machine stops the panes: a kill from here would drop the
        // screens a reopen restores from. That happens in the sync the
        // `save_session` below runs, once the tab is gone from the window.
        // Selecting "Terminate now" bypasses pending-close retention and kills
        // processes immediately (#547).
        if next.is_empty() {
            self.session.note_legacy_close();
            crate::ui::tree_sync::intend_close(cx, self.workspace, closing);
        }
        let pending = next.is_empty()
            && !mode.terminate_now()
            && crate::ui::tree_sync::retains_pending_tab(cx, self.workspace, closing);
        let remembered = next.is_empty()
            && !mode.terminate_now()
            && (pending || crate::ui::tree_sync::remembers_closed_tab(cx, self.workspace, closing));
        let remote = WorkspaceStore::all(cx)
            .get(self.workspace)
            .is_some_and(|w| w.is_remote());
        let (held, here) = split_machine_held(remote, &leaves);
        if remembered {
            let retiring = crate::ui::tree_sync::Retiring {
                tab: closing,
                panes: held.iter().map(|(id, _)| *id).collect(),
                route: crate::legacy_terminal::route::PaneRoute::for_workspace(
                    self.window_workspace(cx).as_ref(),
                ),
                pending,
            };
            crate::ui::tree_sync::retire_tab(cx, self.workspace, retiring);
        } else if !mode.terminate_now() && next.is_empty() {
            self.session.remember_close(snapshot.clone());
        }
        for (pane, route) in match remembered {
            true => here,
            false => held.into_iter().chain(here).collect(),
        } {
            Self::kill_pane_off_thread(route, pane, cx);
        }
        // The sidebar's roving focus names tabs by identity, so a close it
        // was standing on has to name the survivor before the row goes. Ask
        // while the closing tab is still there: after the removal its place
        // in the visible order is gone with it.
        let navigation_on_closing = self.sidebar_nav_target.as_ref()
            == Some(&crate::ui::tab_sidebar::SidebarNavTarget::Tab(closing));
        let navigation_successor = navigation_on_closing
            .then(|| self.sidebar_nav_successor_after_close(closing, cx))
            .flatten();
        let sidebar_had_focus = self.sidebar_nav_focus.is_focused(window);
        let removed = self.tabs.remove(index);
        if retain_next {
            self.retain_next_close(removed, index, None, window, cx);
        }
        // The closed tab's Working agents went with it; automatic mode
        // re-evaluates once this update unwinds.
        crate::ui::caffeine::CaffeineState::agents_changed(cx);
        crate::ui::system_badge::SystemBadgeState::refresh_deferred(cx);
        if navigation_on_closing {
            self.sidebar_nav_target = navigation_successor;
            self.sidebar_nav_settle(cx);
        }
        // Only losing the renaming tab itself ends the rename — closing an
        // unrelated tab must not throw the half-typed name away (#598).
        if self
            .renaming
            .as_ref()
            .is_some_and(|r| !self.tabs.iter().any(|t| t.id() == r.tab))
        {
            self.renaming = None;
        }
        self.wake_active_if_asleep(window, cx);
        self.focus_active(window, cx);
        // Closing from inside the sidebar's own keyboard region is still
        // navigation: the row that went may be gone, but the region it
        // belonged to keeps the keyboard. A pointer close took focus onto its
        // button first, so it keeps the existing content-focus outcome.
        if sidebar_had_focus && !self.tabs.is_empty() {
            window.focus(&self.sidebar_nav_focus, cx);
        }
        self.save_session(cx);
        if remembered
            && let Some(unsent) =
                crate::ui::tree_sync::take_unsent_retirement(cx, self.workspace, closing)
        {
            // The sync never got the close to the machine — the link went, or
            // the window was told to re-pull just now. Close it the way a
            // machine without the list would: kept here, ended from here.
            self.session.remember_close(snapshot);
            for pane in unsent.panes {
                Self::kill_pane_off_thread(unsent.route.clone(), pane, cx);
            }
        }
        cx.notify();
        self.offer_worktree_cleanup(worktree_cwd, cx);
    }

    fn offer_worktree_cleanup(
        &mut self,
        cwd: Option<(lyrel_ui_base::host_ops::SharedHost, std::path::PathBuf)>,
        cx: &mut Context<Self>,
    ) {
        let Some((host, cwd)) = cwd else { return };
        let id = host.id();
        let open_cwds: Vec<std::path::PathBuf> = self
            .tabs
            .iter()
            .flat_map(|tab| tab.pane.terminals())
            .filter_map(|leaf| {
                let view = leaf.read(cx);
                (view.host_id() == id).then(|| view.host_cwd())?
            })
            .collect();
        let remove_host = host.clone();
        lyrel_ui_base::host_ops::HostOps::run(
            host,
            cx,
            move |h| {
                crate::core::worktree::managed(h, &cwd)
                    .filter(|wt| !crate::core::worktree::occupied(h, &wt.path, &open_cwds))
            },
            move |_this, found, cx| {
                let Some(wt) = found else { return };
                let path = wt.path.display().to_string();
                let name = wt
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let detail = if wt.dirty {
                    t_fmt(
                        L10nKey::AppWorktreeRemoveDetailDirty,
                        &[("path", &path), ("name", &name)],
                    )
                } else {
                    t_fmt(L10nKey::AppWorktreeRemoveDetailClean, &[("path", &path)])
                };
                let title = t_fmt(L10nKey::AppWorktreeRemoveTitle, &[("branch", &wt.branch)]);
                let level = if wt.dirty {
                    PromptLevel::Warning
                } else {
                    PromptLevel::Info
                };
                let remove_label = if wt.dirty {
                    t(L10nKey::AppWorktreeDiscardAndRemove)
                } else {
                    t(L10nKey::AppWorktreeRemove)
                };
                cx.spawn(async move |this, cx| {
                    let Ok(answer) = this.update_in(cx, |_, window, cx| {
                        window.prompt(
                            level,
                            &title,
                            Some(&detail),
                            &crate::ui::confirm_answers(remove_label, t(L10nKey::AppWorktreeKeep)),
                            cx,
                        )
                    }) else {
                        return;
                    };
                    if !matches!(answer.await, Ok(0)) {
                        return;
                    }
                    let force = wt.dirty;
                    let branch = wt.branch.clone();
                    let _ = this.update_in(cx, |_, window, cx| {
                        lyrel_ui_base::host_ops::HostOps::run_in(
                            remove_host,
                            window,
                            cx,
                            move |h| crate::core::worktree::remove(h, &wt, force),
                            move |_this, result, window, cx| match result {
                                Ok(removed) => window.notify_app(
                                    t_fmt(
                                        if removed.branch_kept {
                                            L10nKey::AppWorktreeRemovedBranchKept
                                        } else {
                                            L10nKey::AppWorktreeRemoved
                                        },
                                        &[("branch", &branch)],
                                    ),
                                    cx,
                                ),
                                Err(e) => window.notify_app(
                                    lyrel_ui_base::host_ops::failure(
                                        t_fmt(
                                            L10nKey::AppWorktreeRemoveFailed,
                                            &[("error", &e.to_string())],
                                        ),
                                        &e,
                                    ),
                                    cx,
                                ),
                            },
                        );
                    });
                })
                .detach();
            },
        );
    }

    pub(crate) fn close_other_tabs(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_other_tabs_inner(index, false, window, cx);
    }

    /// Which of the tabs at `indices` a bulk close takes: all but the ones
    /// whose connection asked to be warned about, or that hold unsaved editor
    /// files — see [`Self::close_other_tabs_inner`].
    fn bulk_closable(&self, indices: impl Iterator<Item = usize>, cx: &App) -> Vec<usize> {
        indices
            .filter(|&i| {
                !self.tab_has_warn_ssh(i, cx) && self.editor_unsaved_in_tab(i, cx).is_empty()
            })
            .collect()
    }

    /// Under [`ConfirmClose::Always`](lyrel_core::core::config::ConfirmClose::Always)
    /// a bulk close is asked about once, for all the tabs it takes; one dialog
    /// per tab would be a question nobody can answer. Answers whether the
    /// question went up, in which case the close waits for it.
    fn ask_before_bulk_close(
        &mut self,
        target: CloseTarget,
        count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let always =
            cx.global::<Config>().confirm_close == lyrel_core::core::config::ConfirmClose::Always;
        if !always || count == 0 {
            return false;
        }
        self.ask_before_closing(target, CloseReason::Tabs(count), window, cx);
        true
    }

    fn close_other_tabs_inner(
        &mut self,
        index: usize,
        confirmed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_other_tabs_with_mode(
            index,
            if confirmed {
                CloseConfirm::Retain
            } else {
                CloseConfirm::Ask
            },
            window,
            cx,
        );
    }

    fn close_other_tabs_with_mode(
        &mut self,
        index: usize,
        mode: CloseConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let confirmed = mode.is_confirmed();
        if index >= self.tabs.len() {
            return;
        }
        if !confirmed {
            let count = self
                .bulk_closable((0..self.tabs.len()).filter(|&i| i != index), cx)
                .len();
            let keep = CloseTarget::OtherTabs(self.tabs[index].id());
            if self.ask_before_bulk_close(keep, count, window, cx) {
                return;
            }
        }
        // A bulk close skips the tabs whose profile asked to be warned about,
        // and closes the rest outright — one dialog per tab is not a question
        // anyone can answer, and only the first would ever get asked. It
        // deliberately does *not* skip merely busy tabs: on a working window
        // that is most of them, and a menu item that quietly closes nothing is
        // worse than one that closes what it says.
        let tab_mode = if mode.terminate_now() {
            CloseConfirm::TerminateNow
        } else {
            CloseConfirm::Retain
        };
        for i in (0..self.tabs.len()).rev() {
            // Unsaved editor files are skipped the same way: a bulk close
            // cannot ask about them one tab at a time, and must not lose them.
            if i == index
                || self.tab_has_warn_ssh(i, cx)
                || !self.editor_unsaved_in_tab(i, cx).is_empty()
            {
                continue;
            }
            self.close_tab_with_mode(i, tab_mode, window, cx);
        }
    }

    pub(crate) fn close_tabs_right_of(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tabs_right_of_inner(index, false, window, cx);
    }

    fn close_tabs_right_of_inner(
        &mut self,
        index: usize,
        confirmed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tabs_right_of_with_mode(
            index,
            if confirmed {
                CloseConfirm::Retain
            } else {
                CloseConfirm::Ask
            },
            window,
            cx,
        );
    }

    fn close_tabs_right_of_with_mode(
        &mut self,
        index: usize,
        mode: CloseConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let confirmed = mode.is_confirmed();
        if !confirmed && let Some(tab) = self.tabs.get(index) {
            let count = self.bulk_closable((index + 1)..self.tabs.len(), cx).len();
            let from = CloseTarget::TabsRightOf(tab.id());
            if self.ask_before_bulk_close(from, count, window, cx) {
                return;
            }
        }
        // Same bargain as `close_other_tabs`.
        let tab_mode = if mode.terminate_now() {
            CloseConfirm::TerminateNow
        } else {
            CloseConfirm::Retain
        };
        for i in ((index + 1)..self.tabs.len()).rev() {
            if self.tab_has_warn_ssh(i, cx) || !self.editor_unsaved_in_tab(i, cx).is_empty() {
                continue;
            }
            self.close_tab_with_mode(i, tab_mode, window, cx);
        }
    }

    pub(crate) fn toggle_mute_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        tab.toggle_muted();
        cx.notify();
    }

    pub(crate) fn is_leaf_tab_muted(&self, leaf: gpui_kit::EntityId) -> bool {
        self.tabs
            .iter()
            .find(|tab| tab.contains_leaf(leaf))
            .is_some_and(Tab::is_muted)
    }

    pub(crate) fn pane_tab_is_muted(window: &Window, cx: &App, leaf: gpui_kit::EntityId) -> bool {
        if let Some(app) = window
            .root::<gpui_kit::component::Root>()
            .flatten()
            .and_then(|root| root.read(cx).view().clone().downcast::<Self>().ok())
        {
            let app = app.read(cx);
            if app.tabs.contains_slot(leaf) {
                return app.is_leaf_tab_muted(leaf);
            }
        }
        if cx.has_global::<crate::ui::windows::WindowRegistry>() {
            return crate::ui::windows::WindowRegistry::live_apps(cx)
                .into_iter()
                .any(|app| app.read(cx).is_leaf_tab_muted(leaf));
        }
        false
    }

    pub(crate) fn mark_tab_unread(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        tab.set_manual_unread(true);
        cx.notify();
    }

    /// A tab's working directory, spelled for the clipboard.
    ///
    /// A cwd on this machine is re-spelled with this OS's separators, because
    /// what goes on the clipboard is meant to be pasted into a shell and a
    /// mixed-separator path is not one Windows will take. A remote pane's cwd
    /// keeps the spelling its own machine uses — it is already native over
    /// there. Both "Copy working directory" entry points (the app-menu action
    /// and the tab context menu) come through here so the two cannot drift.
    pub(crate) fn tab_cwd_text(&self, index: usize, window: &Window, cx: &App) -> Option<String> {
        let leaf = self.tabs.get(index)?.pane.focused_or_first(window, cx)?;
        Self::cwd_text(&leaf, cx)
    }

    /// The Context Pane's working directory, spelled for the clipboard — the
    /// same pane the bottom bar's Git indicator and the Side Panel tools
    /// describe, so the path a user copies is the path the bar shows (#349).
    pub(crate) fn context_cwd_text(&self, window: &Window, cx: &App) -> Option<String> {
        Self::cwd_text(&self.context_pane(window, cx)?, cx)
    }

    fn cwd_text(leaf: &Entity<TerminalView>, cx: &App) -> Option<String> {
        let view = leaf.read(cx);
        let cwd = view.cwd()?;
        Some(match view.local_cwd().is_some() {
            true => lyrel_ui_base::path_display::native_separators(&cwd)
                .display()
                .to_string(),
            false => cwd.display().to_string(),
        })
    }

    pub(crate) fn copy_active_cwd(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(text) = self.context_cwd_text(window, cx) {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
        }
    }

    pub(crate) fn tab_agent_session(
        &self,
        index: usize,
        window: &Window,
        cx: &App,
    ) -> Option<(Entity<TerminalView>, TabAgentSession)> {
        let leaf = self.tabs.get(index)?.pane.focused_or_first(window, cx)?;
        let view = leaf.read(cx);
        let agent = view.agent()?;
        let session = TabAgentSession {
            fork_label: agent.fork_label(),
            session_id: view.agent_session().and_then(|s| s.session_id),
            remote: view.remote_context().is_some(),
        };
        Some((leaf, session))
    }

    pub(crate) fn copy_agent_session_id(
        &mut self,
        index: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self
            .tab_agent_session(index, window, cx)
            .and_then(|(_, s)| s.session_id)
        {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(id));
        }
    }

    pub(crate) fn fork_agent_session(
        &mut self,
        index: usize,
        source: Entity<TerminalView>,
        placement: ForkPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use lyrel_core::host::session_operations::{SessionOperation, SessionOperationKind};
        let view = source.read(cx);
        let Some(agent) = view.agent() else {
            window.notify_app(t(L10nKey::AppPaneNoCodingAgent), cx);
            return;
        };
        if agent.fork_label().is_none() {
            window.notify_app(
                t_fmt(
                    L10nKey::AppForkIndependentUnavailable,
                    &[("name", agent.display_name())],
                ),
                cx,
            );
            return;
        }
        let session = view.agent_session().unwrap_or_default();
        let source_id = if agent == crate::core::cli_agent::CLIAgent::OpenCode {
            session
                .readout
                .opencode_presence
                .as_ref()
                .filter(|p| p.error.is_none())
                .and_then(|p| p.foreground_session_id.clone())
        } else {
            session.session_id.clone()
        };
        let Some(source_id) = source_id else {
            window.notify_app(
                t_fmt(
                    L10nKey::AppForkNoSessionId,
                    &[("name", agent.display_name())],
                ),
                cx,
            );
            return;
        };
        let (Some(host), Some(cwd)) = (view.host(cx), view.host_cwd()) else {
            window.notify_app(t(L10nKey::AppPaneNoKnownDirectory), cx);
            return;
        };
        let shell = view.shell_spec();
        let mut launch_argv = lyrel_core::host::session_operations::launch_context(agent, &session)
            .unwrap_or_else(|| vec![agent.binary().into()]);
        if agent != crate::core::cli_agent::CLIAgent::OpenCode
            && let Some(model) = session.readout.model
        {
            launch_argv.extend(["--model".into(), model]);
        }
        let mut scope = session.readout.session_scope.unwrap_or_default();
        if let Some(context) = &mut scope.opencode {
            context.launch_argv = launch_argv.clone();
        }
        scope.shell_program = shell.as_ref().map(|s| s.program.clone());
        let request = SessionOperation {
            expected_host: view.host_id().0,
            agent,
            kind: SessionOperationKind::Fork,
            source_id,
            cwd,
            launch_argv,
            scope,
        };
        lyrel_ui_base::host_ops::HostOps::run_in(
            host,
            window,
            cx,
            move |host| host.session_operation(&request),
            move |app, result, window, cx| match result {
                Ok(prepared) => {
                    app.open_prepared_fork(index, source, placement, prepared, window, cx)
                }
                Err(error) => app.notify_session_operation_error(error, window, cx),
            },
        );
    }

    fn open_prepared_fork(
        &mut self,
        _index: usize,
        source: Entity<TerminalView>,
        placement: ForkPlacement,
        prepared: lyrel_core::host::session_operations::PreparedSession,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = self.tabs.iter().position(|tab| {
            tab.pane
                .terminals()
                .iter()
                .any(|leaf| leaf.entity_id() == source.entity_id())
        });
        let Some(index) = index.filter(|_| self.spawn_host(cx).0 == prepared.host_id) else {
            self.notify_session_operation_error(
                prepared
                    .opening_failed("the source pane or its host changed while preparing the fork"),
                window,
                cx,
            );
            return;
        };
        let Some(command) = prepared.command.clone() else {
            self.notify_session_operation_error(
                prepared
                    .opening_failed("fork created, but its launch command could not be prepared"),
                window,
                cx,
            );
            return;
        };
        if matches!(placement, ForkPlacement::Split { .. }) {
            self.activate(index, window, cx);
        }
        let shell = source.read(cx).shell_spec();
        let cwd = Some(prepared.cwd.clone());
        let group = self.spawn_group(cwd.as_deref(), cx);
        let new = Self::new_terminal(
            PendingTerminalRequest::shell(
                self.window_workspace(cx),
                Some(self.workspace),
                self.font_size,
                cwd,
                None,
                shell,
            ),
            window,
            cx,
        );
        // A remote workspace's pane is still dialling here; the fork runs
        // the moment it lands.
        if let PaneSlot::Connecting(pending) = &new {
            pending.update(cx, |pending, _| {
                pending.resume_agent(
                    Some(prepared.agent),
                    prepared.target_id.clone(),
                    Some(prepared.launch_argv.clone()),
                    Some(prepared.scope.clone()),
                    prepared.created,
                );
                pending.set_agent_title(prepared.title.clone());
            });
        }
        crate::ui::agent_launch::run_prepared_when_ready(&new, command, cx);

        match placement {
            ForkPlacement::NewTab => {
                self.remember_active_pane(window, cx);
                self.maximized = None;
                let insert_at = self.new_tab_insert_at(cx);
                let tab = Tab::new(Pane::leaf(new));
                group.seat(&tab);
                self.tabs.insert(insert_at, tab);
                self.tabs.select(insert_at);
                self.focus_active(window, cx);
            }
            ForkPlacement::Split { axis, before } => {
                let placed = self.tabs.get_mut(index).is_some_and(|tab| {
                    tab.split_pane(source.entity_id(), axis, before, new.clone())
                });
                if !placed {
                    self.notify_session_operation_error(
                        prepared.opening_failed(
                            "the split destination disappeared before the fork could be seated",
                        ),
                        window,
                        cx,
                    );
                    return;
                }
                self.maximized = None;
                self.focus_leaf(&new, window, cx);
            }
        }
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn fork_active_pane_session(
        &mut self,
        placement: ForkPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|t| t.pane.focused_or_first(window, cx))
        else {
            return;
        };
        self.fork_agent_session(self.tabs.active_index(), source, placement, window, cx);
    }

    pub(crate) fn fork_focused_pane_session(
        &mut self,
        axis: Axis,
        before: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.fork_active_pane_session(ForkPlacement::Split { axis, before }, window, cx);
    }

    pub(crate) fn check_for_updates_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::core::update::spawn_check_forced(cx);
        self.open_settings_section(SettingsSection::About, window, cx);
    }

    fn tab_host_cwd(
        &self,
        index: usize,
        window: &Window,
        cx: &App,
    ) -> Option<(lyrel_ui_base::host_ops::SharedHost, std::path::PathBuf)> {
        let leaf = self.tabs.get(index)?.pane.focused_or_first(window, cx)?;
        let view = leaf.read(cx);
        Some((view.host(cx)?, view.host_cwd()?))
    }

    pub(crate) fn tab_is_in_repo(&self, index: usize, window: &Window, cx: &App) -> bool {
        let Some(leaf) = self
            .tabs
            .get(index)
            .and_then(|t| t.pane.focused_or_first(window, cx))
        else {
            return false;
        };
        let view = leaf.read(cx);
        let Some(cwd) = view.git_status_cwd() else {
            return false;
        };
        cx.try_global::<crate::ui::scm::status_cache::GitStatusCache>()
            .and_then(|cache| cache.known_repo_for(view.host_id(), cwd))
            .flatten()
            .is_some()
    }

    pub(crate) fn new_worktree_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((host, cwd)) = self.tab_host_cwd(index, window, cx) else {
            window.notify_app(t(L10nKey::AppTabNoWorkingDirectory), cx);
            return;
        };
        // The pane `tab_host_cwd` just resolved is the source: a local pane
        // inside a remote workspace has no `PaneWorkspace`, and its `None`
        // pins the new worktree's terminal to the local route rather than
        // the window's.
        let source_workspace = self
            .tabs
            .get(index)
            .and_then(|tab| tab.pane.focused_or_first(window, cx))
            .and_then(|leaf| leaf.read(cx).workspace().cloned());
        self.new_worktree_at(host, cwd, source_workspace, window, cx);
    }

    /// The existing creation flow for `host` + `cwd`'s repository: read the
    /// suggested name/base on the Host, then open the prompt. The worktree
    /// picker (#351) hands over the Context Pane it captured the same way.
    ///
    /// `source_workspace` is the route of the pane the request was started
    /// from — `None` for a local pane, which spawns the worktree's terminal
    /// locally even when the window's workspace itself is remote.
    pub(crate) fn new_worktree_at(
        &mut self,
        host: lyrel_ui_base::host_ops::SharedHost,
        cwd: std::path::PathBuf,
        source_workspace: Option<crate::legacy_terminal::route::PaneWorkspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = self.workspace;
        let sheet_host = host.clone();
        let probe_cwd = cwd.clone();
        lyrel_ui_base::host_ops::HostOps::run_in(
            host,
            window,
            cx,
            move |h| crate::core::worktree::defaults(h, &probe_cwd),
            move |this, result, window, cx| {
                if this.workspace != owner
                    || !crate::ui::worktree_prompt::same_worktree_host(&sheet_host, cx)
                    || !this.worktree_launch_route_current(
                        source_workspace.as_ref(),
                        sheet_host.id(),
                        cx,
                    )
                {
                    return;
                }
                match result {
                    Ok(defaults) => this.open_worktree_prompt(
                        sheet_host,
                        cwd,
                        source_workspace,
                        defaults,
                        window,
                        cx,
                    ),
                    Err(e) => window.notify_app(
                        lyrel_ui_base::host_ops::failure(
                            t_fmt(L10nKey::AppNewWorktreeFailed, &[("error", &e.to_string())]),
                            &e,
                        ),
                        cx,
                    ),
                }
            },
        );
    }

    /// The pane the request was started from decides where the worktree's
    /// terminal spawns — captured as `source_workspace` because a window on
    /// a remote workspace holds local panes too. The route is re-asked of the
    /// store every time it is used, since workspace switching and rebinding
    /// both run while the prompt and its Host ops are in flight: a source
    /// whose logical workspace or Host no longer answers for this window gets
    /// no pane and no external operation on a stale route.
    pub(crate) fn worktree_launch_route_current(
        &self,
        source_workspace: Option<&crate::legacy_terminal::route::PaneWorkspace>,
        host: HostId,
        cx: &App,
    ) -> bool {
        match source_workspace {
            None => host.is_local(),
            Some(source) => {
                source.workspace == self.workspace
                    && source.target.host_id() == host
                    && WorkspaceStore::host_of(cx, self.workspace) == host
            }
        }
    }

    /// Open `wt` in a new tab named after its branch, typing `first` — its
    /// setup and agent — into the shell there. The terminal spawns on the
    /// source pane's route, not the window's: a local pane inside a remote
    /// workspace asked for a local worktree.
    pub(crate) fn open_worktree_tab(
        &mut self,
        wt: crate::core::worktree::NewWorktree,
        first: Option<String>,
        source_workspace: Option<crate::legacy_terminal::route::PaneWorkspace>,
        host: HostId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.worktree_launch_route_current(source_workspace.as_ref(), host, cx) {
            let reason = t(L10nKey::WorktreeRouteChanged);
            window.notify_app(
                lyrel_ui_base::host_ops::failure(
                    t_fmt(L10nKey::AppNewWorktreeFailed, &[("error", reason)]),
                    &reason,
                ),
                cx,
            );
            return;
        }
        let view = Self::new_terminal(
            PendingTerminalRequest::shell(
                source_workspace,
                Some(self.workspace),
                self.font_size,
                Some(wt.path),
                None,
                None,
            ),
            window,
            cx,
        );
        if let Some(first) = first {
            crate::ui::agent_launch::run_when_ready(&view, first, cx);
        }
        self.remember_active_pane(window, cx);
        self.maximized = None;
        let insert_at = self.new_tab_insert_at(cx);
        let mut tab = Tab::new(Pane::leaf(view));
        tab.adopt_name(Some(wt.branch));
        self.tabs.insert(insert_at, tab);
        self.tabs.select(insert_at);
        self.focus_active(window, cx);
        self.save_session(cx);
        cx.notify();
    }

    pub(crate) fn apply_tab_order(&mut self, order: &[usize], cx: &mut Context<Self>) {
        if !self.tabs.reorder(order) {
            return;
        }
        self.save_session(cx);
        cx.notify();
    }

    /// Opens a rename box on the current name, selected and focused, so the
    /// first thing typed replaces it.
    pub(crate) fn rename_box(
        current: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = crate::legacy_terminal::prefill::filled_box(current, window, cx);
        input.update(cx, |state, cx| state.focus(window, cx));
        input
    }

    pub(crate) fn start_rename(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.get(index).is_none() {
            return;
        }
        let current = self.tab_label(&self.tabs[index], index, Some(&*window), cx);
        let prefill = current.to_string();
        let input = Self::rename_box(current, window, cx);
        let subs = vec![cx.subscribe_in(
            &input,
            window,
            |this, _input, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_rename(window, cx),
                _ => {}
            },
        )];
        self.renaming = Some(Renaming {
            tab: self.tabs[index].id(),
            input,
            prefill,
            _subs: subs,
        });
        cx.notify();
    }

    pub(crate) fn start_workspace_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current =
            crate::ui::machine_mirror::display_name_for(cx, self.workspace).unwrap_or_default();
        let input = Self::rename_box(current, window, cx);
        let subs = vec![cx.subscribe_in(
            &input,
            window,
            |this, _input, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.commit_workspace_rename(window, cx)
                }
                _ => {}
            },
        )];
        self.workspace_rename = Some(WorkspaceRename { input, _subs: subs });
        cx.notify();
    }

    pub(crate) fn commit_workspace_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = self.workspace_rename.take() else {
            return;
        };
        let value = rename.input.read(cx).value().trim().to_string();
        let id = self.workspace;
        crate::ui::tree_sync::rename_workspace(cx, id, (!value.is_empty()).then_some(value));
        crate::ui::windows::refresh_menu(cx);
        self.sync_window_title(window, cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        let value = renaming.input.read(cx).value();
        if !self.tabs.rename(renaming.tab, &value, &renaming.prefill) {
            self.focus_active(window, cx);
            cx.notify();
            return;
        }
        self.save_session(cx);
        crate::ui::windows::refresh_menu(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Project only workbench-owned facts; search owns row construction and ranking.
    pub(crate) fn search_input(&self, window: &Window, cx: &App) -> SearchCatalog {
        let actions = ActionCatalog::new(
            ChromeState {
                rail_collapsed: self.sidebar_collapsed,
                right_panel_visible: self.right_panel_visible,
                document_filled: self.document_layout(cx)
                    == lyrel_core::core::config::DocumentLayout::Fill,
                remote_server: WorkspaceStore::remote_ref(cx, self.workspace)
                    .filter(|remote| remote.target.hosts_our_server())
                    .map(|remote| crate::ui::desktop_lookups::route_label(cx, &remote)),
            },
            self.unsaved_ssh_session(window, cx).is_some(),
        )
        .with_editor(self.editor_palette_items(cx), self.editor_can_dispatch(cx));
        let agents = self.offered_agents(cx);
        let terminals = TerminalCatalog::new(self.workspace, &self.shells, &agents)
            .items(|id| self.tab_rows_for(id, true, cx), cx);
        SearchCatalog::new(
            actions,
            terminals,
            self.search_history(window, cx),
            self.file_list_now(cx),
        )
        .query_sessions(
            self.active_host(cx),
            self.tabs
                .iter()
                .flat_map(|tab| tab.pane.terminals())
                .collect(),
            agents,
        )
    }

    fn search_history(&self, window: &Window, cx: &App) -> SessionHistory {
        let focused = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|tab| tab.pane.focused_or_first(window, cx));
        let host = self.spawn_host(cx);
        SessionHistory::new(
            host,
            focused
                .as_ref()
                .and_then(|pane| pane.read(cx).spawnable_cwd()),
            focused.as_ref().and_then(|pane| pane.read(cx).host_cwd()),
            crate::ui::desktop_lookups::home_for_host(cx, host),
        )
    }

    pub(crate) fn toggle_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_open() {
            self.close_search(window, cx);
            return;
        }
        self.open_search(SearchTab::All, "", window, cx);
    }

    /// Open the search on `tab` with `query` already in its field.
    ///
    /// Unlike [`Self::toggle_search`] this always opens. A row that names
    /// what it will show cannot also be the thing that dismisses it, and the
    /// only ways in here are rows like that.
    pub(crate) fn open_search(
        &mut self,
        tab: SearchTab,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_search_with_trigger(
            tab,
            query,
            crate::ui::search::SearchTrigger::Keyboard,
            window,
            cx,
        );
    }

    pub(crate) fn open_search_with_trigger(
        &mut self,
        tab: SearchTab,
        query: &str,
        trigger: crate::ui::search::SearchTrigger,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_worktree_removal(window, cx);
        if self.worktree_removal.is_some() {
            // Keep the confirmation visible while Git is removing a checkout.
            return;
        }
        let catalog = self.search_input(window, cx);
        let view = self.search.open(
            catalog,
            tab,
            query,
            trigger,
            Self::on_search_event,
            window,
            cx,
        );
        if tab.in_editor_row() {
            let tabs = self.editor_search_tabs(cx);
            view.update(cx, |view, cx| view.set_editor_tabs(tabs, cx));
        }
        self.refresh_file_index(window, cx);
        // Search Everywhere paints over the whole work area: native child
        // surfaces give way for as long as it is up (#391's first seam).
        self.set_surface_cover(
            crate::ui::surface_coordinator::CoverSource::SearchEverywhere,
            true,
            cx,
        );
        cx.notify();
    }

    fn on_search_event(
        &mut self,
        view: &Entity<SearchView>,
        ev: &SearchEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.search.owns(view) {
            return;
        }
        match ev {
            SearchEvent::Confirm(kind) => {
                let kind = kind.clone();
                // The picker is already showing this theme; keep it through the
                // close instead of reverting and re-applying it.
                if matches!(kind, CommandKind::SetTheme(_)) {
                    self.theme_preview_restore = None;
                }
                // Likewise the symbol Go to Symbol has the caret on.
                if matches!(
                    kind,
                    CommandKind::GoToSymbol { .. } | CommandKind::GoToLocation { .. }
                ) {
                    self.editor_symbol_preview_commit(cx);
                }
                self.close_search(window, cx);
                self.run_command(kind, window, cx);
            }
            // Done inside the search, which stays open on the list it was.
            SearchEvent::RunInPlace(kind) => self.run_command(kind.clone(), window, cx),
            SearchEvent::RefreshFiles => self.refresh_search_files(window, cx),
            SearchEvent::Dismiss => self.close_search(window, cx),
            SearchEvent::SessionError(error) => {
                self.notify_session_operation_error(error.clone(), window, cx)
            }
            SearchEvent::PreviewTheme(i) => {
                if let Some(id) = lyrel_ui_base::presets::all(cx)
                    .get(*i)
                    .map(|t| t.id.clone())
                {
                    self.preview_preset(&id, window, cx);
                }
            }
            SearchEvent::CancelThemePreview => self.cancel_preset_preview(window, cx),
            SearchEvent::PreviewSymbol { line, column } => {
                self.editor_symbol_preview(*line, *column, cx)
            }
            SearchEvent::PreviewLocation { path, line, column } => {
                self.lsp_preview_location(path, *line, *column, cx)
            }
            // Each editor tab is opened the way its own chord opens it, so
            // it arrives set up: the outline around the caret, the server
            // to ask. Closing first puts back a caret Go to Symbol moved.
            SearchEvent::SwitchEditorTab(tab) => {
                self.close_search(window, cx);
                match tab {
                    SearchTab::Symbols => self.editor_go_to_symbol(window, cx),
                    _ => self.open_search(SearchTab::Files, "", window, cx),
                }
            }
            SearchEvent::ApplyShortcut(edit) => {
                let edit = edit.clone();
                cx.update_global::<Config, _>(|cfg, _| edit.apply(cfg));
                let config = cx.global::<Config>().clone();
                if let Err(error) = config.try_save() {
                    log::warn!("failed to save keybinding from palette: {error}");
                }
                crate::ui::keymap::rebind(cx);
                view.update(cx, |view, cx| view.refresh_keycaps(cx));
                cx.notify();
            }
        }
    }

    pub(crate) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let return_focus = self.search.close(cx);
        // A previewed theme was never persisted: closing the search any way
        // other than confirming the pick puts the old one back.
        self.cancel_preset_preview(window, cx);
        match return_focus {
            Some(focus) => window.focus(&focus, cx),
            None => self.focus_active(window, cx),
        }
        // Nor was a symbol Go to Symbol previewed: the caret goes back, and
        // the keyboard with it to the editor it came from.
        self.editor_symbol_preview_cancel(window, cx);
        self.set_surface_cover(
            crate::ui::surface_coordinator::CoverSource::SearchEverywhere,
            false,
            cx,
        );
        cx.notify();
    }

    pub(crate) fn focused_leaf(&self, window: &Window, cx: &App) -> Option<Entity<TerminalView>> {
        self.tabs.get(self.tabs.active_index()).and_then(|tab| {
            tab.pane
                .focused_leaf(window, cx)
                .or_else(|| tab.focus_target(cx))
                .and_then(|slot| slot.terminal().cloned())
        })
    }

    fn bump_command_frecency(&mut self, kind: &CommandKind, cx: &mut Context<Self>) {
        let Some(id) = kind.id() else { return };
        self.update_config(cx, |cfg| {
            let entry = cfg.command_frecency.entry(id.to_string()).or_default();
            entry.count = entry.count.saturating_add(1);
            entry.last_used = lyrel_core::core::config::unix_now();
        });
    }

    fn run_command(&mut self, kind: CommandKind, window: &mut Window, cx: &mut Context<Self>) {
        use CommandKind::*;
        self.bump_command_frecency(&kind, cx);
        match kind {
            NewTab => self.new_tab(window, cx),
            OpenLegacySessions => crate::ui::legacy_sessions::open(cx),
            NewWorkspace => self.open_workspace_form(window, cx),
            NewWindow => self.new_window(cx),
            OpenWorkspacePicker => self.open_switcher(window, cx),
            StopWorkspace => self.stop_workspace(self.workspace, window, cx),
            DeleteWorkspace => self.delete_workspace(self.workspace, window, cx),
            CloseWindow => self.close_window(window, cx),
            SplitRight => self.split(Axis::Horizontal, window, cx),
            SplitDown => self.split(Axis::Vertical, window, cx),
            SplitBestFit => self.split_best_fit(window, cx),
            RevealPaneHeader => self.reveal_pane_header(window, cx),
            MovePaneToTab => self.move_pane_to_tab(window, cx),
            NewPipPane => self.new_pip_pane(window, cx),
            TogglePanePip => self.toggle_pane_pip(window, cx),
            RestorePanePip => self.restore_pane_pip(window, cx),
            ParkPane => self.park_active_pane(window, cx),
            RestoreParkedPane => self.preview_parked_pane(window, cx),
            OpenScrollbackInEditor => self.open_scrollback_in_editor(window, cx),
            ClearPaneScreen => {
                if let Some(view) = self.focused_leaf(window, cx) {
                    view.update(cx, |view, cx| view.clear_screen(cx));
                }
            }
            RestartPaneShell => self.restart_pane_shell(window, cx),
            JumpToPreviousPrompt => {
                if let Some(view) = self.focused_leaf(window, cx) {
                    view.update(cx, |view, cx| {
                        view.jump_to_previous_prompt(cx);
                    });
                }
            }
            JumpToNextPrompt => {
                if let Some(view) = self.focused_leaf(window, cx) {
                    view.update(cx, |view, cx| {
                        view.jump_to_next_prompt(cx);
                    });
                }
            }
            ClosePane => self.close_pane(window, cx),
            NextPane => self.cycle_pane(true, window, cx),
            PrevPane => self.cycle_pane(false, window, cx),
            FocusPaneLeft => self.focus_pane_dir(Dir::Left, window, cx),
            FocusPaneRight => self.focus_pane_dir(Dir::Right, window, cx),
            FocusPaneUp => self.focus_pane_dir(Dir::Up, window, cx),
            FocusPaneDown => self.focus_pane_dir(Dir::Down, window, cx),
            NavigateFocusBack => self.navigate_focus(false, window, cx),
            NavigateFocusForward => self.navigate_focus(true, window, cx),
            ResizePaneLeft => self.resize_pane(Dir::Left, window, cx),
            ResizePaneRight => self.resize_pane(Dir::Right, window, cx),
            ResizePaneUp => self.resize_pane(Dir::Up, window, cx),
            ResizePaneDown => self.resize_pane(Dir::Down, window, cx),
            SwapPaneNext => self.swap_pane(true, window, cx),
            SwapPanePrev => self.swap_pane(false, window, cx),
            SelectNextTab => self.cycle_tab(true, window, cx),
            SelectPrevTab => self.cycle_tab(false, window, cx),
            FocusTerminalTabNavigation => self.focus_terminal_tab_navigation(window, cx),
            MoveTabLeft => self.move_tab(false, cx),
            MoveTabRight => self.move_tab(true, cx),
            MoveTabToNewWindow => self.move_active_tab_to_new_window(window, cx),
            MoveTabToPreviousWorkspace => {
                self.move_active_tab_to_adjacent_workspace(false, window, cx)
            }
            MoveTabToNextWorkspace => self.move_active_tab_to_adjacent_workspace(true, window, cx),
            ToggleMaximizePane => self.toggle_maximize(window, cx),
            ToggleFullscreen => self.toggle_fullscreen(window, cx),
            ToggleLeftPanel => self.toggle_left_panel(cx),
            ToggleRightPanel => self.toggle_right_panel(cx),
            FocusRightPanelNavigation => self.focus_right_panel_navigation(window, cx),
            ShowRightPanel(tab) => self.set_right_panel_tab(tab, window, cx),
            ResetFontSize => self.reset_font_size(cx),
            FindInTerminal => {
                if self.editor_markdown_search(false, window, cx) {
                    return;
                }
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| view.open_search(window, cx));
                }
            }
            ToggleComposer => {
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| view.toggle_composer(window, cx));
                }
            }
            FindNext => {
                if self.editor_markdown_find_step(true, window, cx) {
                    return;
                }
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| view.find_step(true, cx));
                }
            }
            FindPrevious => {
                if self.editor_markdown_find_step(false, window, cx) {
                    return;
                }
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| view.find_step(false, cx));
                }
            }
            ClearTerminal => {
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| view.clear_scrollback(cx));
                }
            }
            CopyText => {
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| {
                        view.copy_contextual(false, cx);
                    });
                }
            }
            CutText => {
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| {
                        view.cut_contextual(cx);
                    });
                }
            }
            PasteText => {
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| view.paste_from_clipboard(cx));
                }
            }
            SelectAllText => {
                if let Some(leaf) = self.focused_leaf(window, cx) {
                    leaf.update(cx, |view, cx| view.select_all_contextual(cx));
                }
            }
            ReopenClosedTab => self.reopen_closed_tab(window, cx),
            RenameTab => self.start_rename(self.tabs.active_index(), window, cx),
            NewWorktreeTab => self.new_worktree_tab(self.tabs.active_index(), window, cx),
            NewGroup => self.new_empty_group(window, cx),
            OpenFolderAsGroup => self.open_folder_as_group(window, cx),
            CloseOtherTabs => self.close_other_tabs(self.tabs.active_index(), window, cx),
            CloseTabsToTheRight => self.close_tabs_right_of(self.tabs.active_index(), window, cx),
            CopyWorkingDirectory => self.copy_active_cwd(window, cx),
            GoToDirectory => self.go_to_directory(window, cx),
            InsertPathOrFile => self.insert_path_or_file(window, cx),
            MarkTabUnread => self.mark_tab_unread(self.tabs.active_index(), cx),
            MuteTab => self.toggle_mute_tab(self.tabs.active_index(), cx),
            HibernateTab => self.hibernate_tab(self.tabs.active_index(), window, cx),
            ForkAgentSession => self.fork_active_pane_session(ForkPlacement::NewTab, window, cx),
            NewAgentTab => self.new_agent_tab(window, cx),
            FocusNextAgentNeedingAttention => self.focus_next_agent_needing_attention(window, cx),
            // Picked from the palette with ⌥ held, the way a New Tab menu row
            // is: a split beside the focused pane instead of a tab.
            LaunchAgent(agent) => {
                let at = SpawnWhere::from_modifiers(window.modifiers());
                self.launch_agent(agent, at, window, cx)
            }
            CopyAgentSessionId => self.copy_agent_session_id(self.tabs.active_index(), window, cx),
            RenameWorkspace => self.start_workspace_rename(window, cx),
            OpenSettings => self.toggle_settings(window, cx),
            FocusSettingsNavigation => self.open_settings_then(window, cx, |view, window, cx| {
                view.focus_settings_navigation(window, cx)
            }),
            ShowKeyboardShortcuts => {
                self.open_settings_section(SettingsSection::Keybindings, window, cx)
            }
            About => self.open_settings_section(SettingsSection::About, window, cx),
            CheckForUpdates => self.check_for_updates_now(window, cx),
            OpenDocumentation => cx.open_url(DOCS_URL),
            OpenProject => cx.open_url(PROJECT_URL),
            ReportIssue => cx.open_url(ISSUES_URL),
            // Same exit as the tray's: confirm, then stop the server with the
            // app. A bare quit would leave the daemon orphaned behind a dead
            // tray icon.
            Quit => self.quit_stop_sessions(window, cx),
            RestartDaemon => self.restart_window_daemon(window, cx),
            UpdateLocalServer => self.update_local_server(window, cx),
            UpdateRemoteServer => self.update_window_remote_server(window, cx),
            ToggleSftp => self.toggle_sftp(window, cx),
            ShowSshForwards => self.show_ssh_forwards(window, cx),
            ToggleCodePanel => self.toggle_code_panel(window, cx),
            EditorNewMarkdownFile => self.editor_new_markdown_file(window, cx),
            ToggleDocumentFill => self.toggle_document_fill(cx),
            DocumentWidthThird => {
                self.set_document_ratio(lyrel_core::core::config::DOCUMENT_RATIO_THIRD, cx)
            }
            DocumentWidthHalf => {
                self.set_document_ratio(lyrel_core::core::config::DOCUMENT_RATIO_HALF, cx)
            }
            DocumentWidthTwoThirds => {
                self.set_document_ratio(lyrel_core::core::config::DOCUMENT_RATIO_TWO_THIRDS, cx)
            }
            ToggleDocumentPreview => self.toggle_document_preview(window, cx),
            ToggleDocumentWrap => self.toggle_document_wrap(window, cx),
            EditorTransformUppercase => {
                self.editor_dispatch(
                    &lyrel_workbench_editor::code_editor::commands::TransformToUppercase,
                    window,
                    cx,
                );
            }
            EditorTransformLowercase => {
                self.editor_dispatch(
                    &lyrel_workbench_editor::code_editor::commands::TransformToLowercase,
                    window,
                    cx,
                );
            }
            EditorTransformTitleCase => {
                self.editor_dispatch(
                    &lyrel_workbench_editor::code_editor::commands::TransformToTitleCase,
                    window,
                    cx,
                );
            }
            EditorTrimTrailingWhitespace => {
                self.editor_dispatch(
                    &lyrel_workbench_editor::code_editor::commands::TrimTrailingWhitespace,
                    window,
                    cx,
                );
            }
            EditorJoinLines => {
                self.editor_dispatch(
                    &lyrel_workbench_editor::code_editor::commands::JoinLines,
                    window,
                    cx,
                );
            }
            EditorRemoveSurroundingBrackets => {
                self.editor_dispatch(
                    &lyrel_workbench_editor::code_editor::commands::RemoveSurroundingBrackets,
                    window,
                    cx,
                );
            }
            EditorGoToSymbol => self.editor_go_to_symbol(window, cx),
            EditorToggleWorkspaceLsp => self.lsp_toggle_workspace(cx),
            EditorNavigateBack => self.editor_navigate(false, window, cx),
            EditorNavigateForward => self.editor_navigate(true, window, cx),
            EditorFocusLeftGroup => {
                self.editor_focus_group(true, window, cx);
            }
            EditorFocusRightGroup => {
                self.editor_focus_group(false, window, cx);
            }
            FocusDocumentTabNavigation => {
                self.focus_document_tab_navigation(window, cx);
            }
            EditorDocumentOverflow => {
                self.editor_document_overflow(window, cx);
            }
            EditorSplitRight => {
                self.editor_split(window, cx);
            }
            RestartSshSession => self.restart_ssh_session(window, cx),
            SetTheme(i) => {
                if let Some(id) = lyrel_ui_base::presets::all(cx).get(i).map(|t| t.id.clone()) {
                    self.set_preset(&id, window, cx);
                }
            }
            OpenSshConnect(input) => self.open_typed_ssh_connect(&input, window, cx),
            ConnectSavedProfile(id) => self.connect_ssh_profile(id, window, cx),
            // ⌥ held as the row is taken splits, as it does on the menu's row.
            OpenShell(label) => {
                let at = SpawnWhere::from_modifiers(window.modifiers());
                self.open_listed_shell(&label, at, window, cx)
            }
            EditSavedProfile(id) => self.open_ssh_profile_in_settings(id, window, cx),
            QuickConnect(target) => {
                if let Some(qc) = crate::core::ssh_profile::parse_quick_connect(&target) {
                    self.quick_connect(qc, window, cx);
                }
            }
            SaveQuickConnect(target) => self.open_ssh_profile_new_from_target(target, window, cx),
            SaveSshSessionAsHost => self.save_ssh_session_as_host(window, cx),
            OpenSshProfiles => self.open_settings_section(SettingsSection::Ssh, window, cx),
            SendSelectionToAgent => self.send_selection_to_agent(window, cx),
            SendGitDiffToAgent => self.send_git_diff_to_agent(window, cx),
            ScmCommit => self.run_scm_action(ScmIntent::Commit, window, cx),
            ScmStageAll => self.run_scm_action(ScmIntent::StageAll, window, cx),
            ScmUnstageAll => self.run_scm_action(ScmIntent::UnstageAll, window, cx),
            ScmDiscardAll => self.run_scm_action(ScmIntent::DiscardAll, window, cx),
            ScmPush => self.run_scm_action(ScmIntent::Push, window, cx),
            ScmPull => self.run_scm_action(ScmIntent::Pull, window, cx),
            ScmFetch => self.run_scm_action(ScmIntent::Fetch, window, cx),
            ScmSync => self.run_scm_action(ScmIntent::Sync, window, cx),
            ScmCreateBranch => self.run_scm_action(ScmIntent::CreateBranch, window, cx),
            OpenBranchPicker => self.run_scm_action(ScmIntent::CheckoutBranch, window, cx),
            ToggleDiffViewMode => self.toggle_diff_view_mode(cx),
            // Both are the search's own, and handled inside it.
            OpenThemePicker => {}
            SearchHosts => self.open_search(SearchTab::Hosts, "", window, cx),
            QuickOpenFile => self.open_search(SearchTab::Files, "", window, cx),
            OpenFile { path, line, column } => {
                self.open_indexed_file(&path, line, column, window, cx)
            }
            GoToSymbol { line, column } => self.editor_go_to_position(line, column, window, cx),
            GoToLocation { path, line, column } => {
                self.open_file_in_editor_at(&path, Some(line + 1), Some(column + 1), window, cx)
            }
            GoToTab { workspace, tab } => self.go_to_tab(workspace, tab, false, window, cx),
            ResumeSession {
                agent,
                session_id,
                cwd,
                host,
                scope,
            } => self.resume_session(
                crate::ui::agent_launch::ResumeSessionRequest {
                    agent,
                    session_id,
                    cwd,
                    host_id: host,
                    scope,
                    fork: false,
                },
                window,
                cx,
            ),
            ForkSession {
                agent,
                session_id,
                cwd,
                host,
                scope,
            } => self.resume_session(
                crate::ui::agent_launch::ResumeSessionRequest {
                    agent,
                    session_id,
                    cwd,
                    host_id: host,
                    scope,
                    fork: true,
                },
                window,
                cx,
            ),
            CopySessionId(id) => cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(id)),
            HideSession {
                agent,
                session_id,
                cwd,
                host,
                scope,
            } => self.update_config(cx, |cfg| {
                let identity = crate::ui::session_history::SessionIdentity {
                    host,
                    agent,
                    id: session_id,
                    cwd,
                    scope,
                };
                crate::ui::session_history::hide_session(cfg, &identity);
            }),
        }
    }

    pub(crate) fn agent_target_leaf(&self, cx: &App) -> Option<Entity<TerminalView>> {
        let runs_agent = |leaf: &Entity<TerminalView>| leaf.read(cx).agent().is_some();
        if let Some(tab) = self.tabs.get(self.tabs.active_index())
            && let Some(leaf) = tab.pane.terminals().into_iter().find(runs_agent)
        {
            return Some(leaf);
        }
        self.tabs
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != self.tabs.active_index())
            .flat_map(|(_, t)| t.pane.terminals())
            .find(runs_agent)
    }

    fn deliver_agent_prompt(&mut self, prompt: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.agent_target_leaf(cx) else {
            crate::legacy_terminal::desktop_notification::notify_desktop(
                Some("lyrel"),
                t(L10nKey::AppNoRunningCodingAgent),
            );
            return;
        };
        target.read(cx).send_agent_prompt(prompt);
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.pane.terminals().contains(&target))
        {
            self.activate(i, window, cx);
        }
    }

    fn send_selection_to_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|t| t.pane.focused_or_first(window, cx));
        let (selection, cwd) = match &source {
            Some(view) => (view.read(cx).selection_text(), view.read(cx).cwd()),
            None => (None, None),
        };
        let Some(selection) = selection else {
            crate::legacy_terminal::desktop_notification::notify_desktop(
                Some("lyrel"),
                t(L10nKey::AppNothingSelected),
            );
            return;
        };
        let cwd = cwd.map(|c| c.to_string_lossy().into_owned());
        if let Some(prompt) =
            crate::core::agent_prompt::build_selection_prompt(&selection, cwd.as_deref())
        {
            self.deliver_agent_prompt(&prompt, window, cx);
        }
    }

    fn send_git_diff_to_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|t| t.pane.focused_or_first(window, cx));
        let target = pane.and_then(|view| {
            let view = view.read(cx);
            Some((view.host(cx)?, view.host_cwd()?))
        });
        let Some((host, cwd)) = target else {
            crate::legacy_terminal::desktop_notification::notify_desktop(
                Some("lyrel"),
                t(L10nKey::AppPaneNoKnownDirectory),
            );
            return;
        };
        lyrel_ui_base::host_ops::HostOps::run_in(
            host,
            window,
            cx,
            move |h| {
                let run = |args: &[&str]| {
                    h.git(&cwd, args)
                        .ok()
                        .filter(|o| o.success())
                        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                        .unwrap_or_default()
                };
                let diff = format!("{}{}", run(&["diff"]), run(&["diff", "--cached"]));
                (diff, cwd.to_string_lossy().into_owned())
            },
            move |this, (diff, cwd_s), window, cx| {
                match crate::core::agent_prompt::build_diff_review_prompt(&diff, Some(&cwd_s)) {
                    Some(prompt) => this.deliver_agent_prompt(&prompt, window, cx),
                    None => crate::legacy_terminal::desktop_notification::notify_desktop(
                        Some("lyrel"),
                        &t_fmt(L10nKey::AppNoUncommittedChanges, &[("cwd", &cwd_s)]),
                    ),
                }
            },
        );
    }

    pub(crate) fn refresh_locale_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_search.update(cx, |state, cx| {
            state.set_placeholder(t(L10nKey::SearchFiles), window, cx)
        });
        // The remote Files panel is built once with the app, so its placeholder
        // is the one input that would otherwise keep the old language.
        self.sftp_panel.filter_input.update(cx, |state, cx| {
            state.set_placeholder(t(L10nKey::SearchFiles), window, cx)
        });
        cx.notify();
    }

    pub(crate) fn open_ssh_profile_new_from_target(
        &mut self,
        target: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut profile = crate::core::ssh_profile::SshProfile::new(String::new());
        if let Some(qc) = crate::core::ssh_profile::parse_quick_connect(&target) {
            profile.port = qc.port_or_default();
            profile.host = qc.host;
            if let Some(user) = qc.user {
                profile.user = user;
            }
            if profile.name.is_empty() {
                profile.name = profile.host.clone();
            }
        }
        self.open_ssh_profile_form(profile, window, cx);
    }

    fn reload_from_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        apply_theme(Some(window), cx);
        let config = cx.global::<Config>().clone();
        if config.cursor_style != self.terminal_cursor_style
            || config.scrollback_limit != self.terminal_scrollback_limit
        {
            self.terminal_cursor_style = config.cursor_style;
            self.terminal_scrollback_limit = config.scrollback_limit;
            self.apply_terminal_config_to_panes(&config, cx);
        }
        let (font_size, line_height, font_family, font_fallbacks, font_features) = {
            let cfg = cx.global::<Config>();
            (
                cfg.font_size,
                cfg.line_height,
                cfg.font_family.clone(),
                cfg.font_fallbacks.clone(),
                cfg.font_features
                    .as_ref()
                    .map(lyrel_ui_base::config::gpui_font_features),
            )
        };
        self.sidebar_width.set(cx.global::<Config>().sidebar_width);
        self.right_panel_width
            .set(cx.global::<Config>().right_panel_width);
        self.document_ratio
            .set(cx.global::<Config>().document_ratio);
        if font_size != self.font_size {
            self.font_size = font_size;
            let px_size = px(font_size);
            for tab in &self.tabs {
                for leaf in tab.pane.terminals() {
                    leaf.update(cx, |v, cx| {
                        v.font_size = px_size;
                        cx.notify();
                    });
                }
            }
        }
        if line_height != self.line_height {
            self.line_height = line_height;
            for tab in &self.tabs {
                for leaf in tab.pane.terminals() {
                    leaf.update(cx, |v, cx| {
                        v.line_height_mul = line_height;
                        cx.notify();
                    });
                }
            }
        }
        if font_family != self.font_family {
            self.font_family = font_family.clone();
            for tab in &self.tabs {
                for leaf in tab.pane.terminals() {
                    let family = font_family.clone();
                    leaf.update(cx, |v, cx| v.set_font_family(family, cx));
                }
            }
        }
        // A `font_fallbacks` edit on its own reached no live pane at all: the
        // chain is built once per view and from then on only cloned around.
        // `set_font_family` rereads it too, so an edit that moves both ends up
        // building the same chain twice rather than disagreeing about it.
        if font_fallbacks != self.font_fallbacks {
            self.font_fallbacks = font_fallbacks;
            for tab in &self.tabs {
                for leaf in tab.pane.terminals() {
                    leaf.update(cx, |v, cx| {
                        v.reread_fallback_chain(cx);
                        cx.notify();
                    });
                }
            }
        }
        if font_features != self.font_features {
            self.font_features = font_features.clone();
            for tab in &self.tabs {
                for leaf in tab.pane.terminals() {
                    let features = font_features.clone();
                    leaf.update(cx, |v, cx| v.set_font_features(features, cx));
                }
            }
        }
        let (bold, italic) = {
            let cfg = cx.global::<Config>();
            (cfg.font_family_bold.clone(), cfg.font_family_italic.clone())
        };
        if bold != self.font_family_bold {
            self.font_family_bold = bold.clone();
            for tab in &self.tabs {
                for leaf in tab.pane.terminals() {
                    let bold = bold.clone();
                    leaf.update(cx, |v, cx| v.set_font_family_bold(bold, cx));
                }
            }
        }
        if italic != self.font_family_italic {
            self.font_family_italic = italic.clone();
            for tab in &self.tabs {
                for leaf in tab.pane.terminals() {
                    let italic = italic.clone();
                    leaf.update(cx, |v, cx| v.set_font_family_italic(italic, cx));
                }
            }
        }
        let report_mouse = cx.global::<Config>().mouse_reporting;
        let prompt_editor = cx.global::<Config>().prompt_editor;
        for tab in &self.tabs {
            for leaf in tab.pane.terminals() {
                leaf.update(cx, |v, cx| {
                    if v.report_mouse != report_mouse {
                        v.report_mouse = report_mouse;
                        cx.notify();
                    }
                    // A hand edit of `config.json` — or another window's
                    // settings page — has to move a live pane between the
                    // local editor and ZLE too, not just the window that
                    // flipped the switch.
                    v.set_prompt_editor(prompt_editor, cx);
                });
            }
        }
        cx.notify();
    }

    pub(crate) fn tab_ssh_dot(&self, tab: &Tab, cx: &App) -> Option<u32> {
        use crate::daemon::protocol::SshPhase;
        let leaf = tab.pane.first_leaf()?;
        let v = leaf.terminal()?.read(cx);
        if let Some(phase) = v.ssh_phase() {
            let rgb = if v.ssh_disconnected() {
                0xEF4444
            } else {
                match phase {
                    SshPhase::Connecting | SshPhase::Authenticating => 0xF59E0B,
                    SshPhase::Connected => 0x22C55E,
                    SshPhase::Failed { .. } => 0xEF4444,
                }
            };
            Some(rgb)
        } else if v
            .remote_context()
            .is_some_and(|r| r.kind != crate::daemon::protocol::RemoteKind::Wsl)
        {
            Some(0x9CA3AF)
        } else {
            None
        }
    }

    fn leaf_is_warn_ssh(&self, leaf: &Entity<TerminalView>, cx: &App) -> bool {
        use crate::daemon::protocol::SshPhase;
        let v = leaf.read(cx);
        let connected = matches!(v.ssh_phase(), Some(SshPhase::Connected)) && !v.terminal.exited;
        if !connected {
            return false;
        }
        let cfg = cx.global::<Config>();
        let per_profile = v
            .ssh_spec()
            .and_then(|s| s.profile_id.clone())
            .and_then(|id| uuid::Uuid::parse_str(&id).ok())
            .and_then(|id| cfg.ssh_profiles.iter().find(|p| p.id == id))
            .and_then(|p| p.warn_on_close);
        per_profile.unwrap_or(cfg.ssh_warn_on_close)
    }

    /// The app asks every other question of this class through the platform's
    /// own dialog. This one used to be a bespoke in-app card with no scrim, no
    /// Escape and no click-outside — the two buttons were the only way out.
    fn ask_before_closing(
        &mut self,
        target: CloseTarget,
        reason: CloseReason,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.close_prompt_open {
            return;
        }
        self.close_prompt_open = true;
        // ⌘W closes a pane, but when it is the only one in its tab the tab goes
        // with it — the question has to name what actually disappears.
        let ends_the_tab = matches!(target, CloseTarget::Tab(_))
            || self
                .tabs
                .get(self.tabs.active_index())
                .is_some_and(|tab| tab.pane.leaves().len() <= 1);
        let (title, body) = close_prompt(ends_the_tab, &reason);
        let answer = window.prompt(
            PromptLevel::Warning,
            &title,
            Some(&body),
            &[
                gpui_kit::PromptButton::ok(t(lyrel_ui_base::i18n::L10nKey::Close)),
                gpui_kit::PromptButton::new(t(lyrel_ui_base::i18n::L10nKey::TerminateNow)),
                gpui_kit::PromptButton::cancel(t(lyrel_ui_base::i18n::L10nKey::Keep)),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let mode = match answer.await {
                Ok(0) => Some(CloseConfirm::Retain),
                Ok(1) => Some(CloseConfirm::TerminateNow),
                _ => None,
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.close_prompt_open = false;
                // Cancelled, or the window went away with the question open:
                // either way the work carries on.
                let Some(mode) = mode else {
                    cx.notify();
                    return;
                };
                match target {
                    // The tab may have moved, or gone, while the question was
                    // up; find it by id and let it be if it is already closed.
                    CloseTarget::Tab(id) => {
                        if let Some(i) = this.tabs.iter().position(|t| t.id() == id) {
                            this.close_tab_with_mode(i, mode, window, cx);
                        }
                    }
                    CloseTarget::Pane(pane) => {
                        if this.focus_pane_command_target(pane, window, cx) {
                            this.close_pane_with_mode(mode, window, cx);
                        }
                    }
                    CloseTarget::OtherTabs(id) => {
                        if let Some(i) = this.tabs.iter().position(|t| t.id() == id) {
                            this.close_other_tabs_with_mode(i, mode, window, cx);
                        }
                    }
                    CloseTarget::TabsRightOf(id) => {
                        if let Some(i) = this.tabs.iter().position(|t| t.id() == id) {
                            this.close_tabs_right_of_with_mode(i, mode, window, cx);
                        }
                    }
                }
            });
        })
        .detach();
    }

    /// The first reason this pane should not simply vanish.
    fn leaf_close_reason(&self, leaf: &Entity<TerminalView>, cx: &App) -> Option<CloseReason> {
        self.leaf_close_reason_as(cx.global::<Config>().confirm_close, leaf, cx)
    }

    fn leaf_close_reason_as(
        &self,
        mode: lyrel_core::core::config::ConfirmClose,
        leaf: &Entity<TerminalView>,
        cx: &App,
    ) -> Option<CloseReason> {
        close_reason(mode, self.leaf_is_warn_ssh(leaf, cx), leaf.read(cx).busy())
    }

    /// Whether closing this tab would drop a connection the user asked to be
    /// warned about. Narrower than [`Self::tab_close_reason`] on purpose — see
    /// the bulk closes, which skip these and only these.
    fn tab_has_warn_ssh(&self, index: usize, cx: &App) -> bool {
        self.tabs.get(index).is_some_and(|tab| {
            tab.pane
                .terminals()
                .iter()
                .any(|l| self.leaf_is_warn_ssh(l, cx))
        })
    }

    /// The first reason any pane of the tab gives. Under `Always` a busy pane
    /// or a warned connection still names itself — the idle question is only
    /// what is left when no pane has anything more specific to say.
    fn tab_close_reason(&self, index: usize, cx: &App) -> Option<CloseReason> {
        use lyrel_core::core::config::ConfirmClose;
        let mode = cx.global::<Config>().confirm_close;
        let asked_as = match mode {
            ConfirmClose::Always => ConfirmClose::WhenBusy,
            other => other,
        };
        let specific = self
            .tabs
            .get(index)?
            .pane
            .terminals()
            .iter()
            .find_map(|l| self.leaf_close_reason_as(asked_as, l, cx));
        specific.or((mode == ConfirmClose::Always).then_some(CloseReason::Idle))
    }

    fn focused_pane_close_reason(&self, window: &Window, cx: &App) -> Option<CloseReason> {
        let leaf = self
            .tabs
            .get(self.tabs.active_index())?
            .pane
            .focused_or_first(window, cx)?;
        self.leaf_close_reason(&leaf, cx)
    }
}

#[cfg(test)]
pub(crate) mod render_probe {
    use std::cell::Cell;

    thread_local! {
        static DRAWS: Cell<u64> = const { Cell::new(0) };
                                static BUDGET: Cell<Option<u64>> = const { Cell::new(None) };
    }

    pub(crate) fn record() {
        let n = DRAWS.get() + 1;
        DRAWS.set(n);
        if let Some(budget) = BUDGET.get()
            && n > budget
        {
            BUDGET.set(None);
            panic!(
                "the window drew more than {budget} frames without input: it never reached \
                 render idle (issue #243)"
            );
        }
    }

    pub(crate) fn arm(budget: u64) {
        DRAWS.set(0);
        BUDGET.set(Some(budget));
    }

    pub(crate) fn draws() -> u64 {
        DRAWS.get()
    }
}

impl Render for LyrelApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_window(window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::close_reason;
    use super::{
        CloseReason, DOCUMENT_MIN_W, TERMINAL_MIN_W, TabAgentSession, close_prompt,
        document_column_px, side_panel_max,
    };

    const SIDEBAR_MIN: f32 = crate::ui::tab_sidebar::MIN_SIDEBAR_WIDTH;
    const PANEL_MIN: f32 = crate::ui::right_panel::MIN_WIDTH;

    /// Two panels that each cap themselves at half the window leave the
    /// terminal nothing when both are open, so the cap is what is left after
    /// the terminal's floor and the *other* panel's floor — or half the window,
    /// whichever binds harder.
    #[test]
    fn the_terminal_is_spoken_for_before_either_panel_is() {
        // Mid width: the reservation binds, and a panel dragged to it with the
        // other at its floor leaves the terminal exactly its floor. Two halves
        // left it nothing.
        let mid = 900.;
        let sidebar = side_panel_max(mid, SIDEBAR_MIN, PANEL_MIN);
        assert_eq!(sidebar, mid - TERMINAL_MIN_W - PANEL_MIN);
        assert_eq!(mid - sidebar - PANEL_MIN, TERMINAL_MIN_W);

        // With nothing on the other side, half the window already leaves the
        // terminal the other half, so the older cap is the one that binds and
        // a lone panel behaves exactly as it always did.
        assert_eq!(side_panel_max(mid, SIDEBAR_MIN, 0.), mid / 2.);
    }

    /// A docked document is a third column in the same budget, so it has to be
    /// reserved by the two panels the way they already reserve each other —
    /// otherwise a panel dragged to its old limit takes the width out of the
    /// document, which then has nowhere to take it from but the terminal.
    #[test]
    fn a_docked_document_is_reserved_by_the_panels_too() {
        let wide = 1440.;
        let max = side_panel_max(wide, PANEL_MIN, SIDEBAR_MIN + DOCUMENT_MIN_W);
        assert_eq!(
            wide - SIDEBAR_MIN - DOCUMENT_MIN_W - max,
            TERMINAL_MIN_W,
            "a panel at its cap, with both other columns at their floors,              leaves the terminal exactly its floor"
        );
        assert!(
            max < side_panel_max(wide, PANEL_MIN, SIDEBAR_MIN),
            "the reservation only ever takes width away"
        );
    }

    /// The floors are not what the panels are actually drawn at. Both are
    /// draggable and both persist, so the budget has to be fed the live widths
    /// or a widened sidebar is width the terminal silently loses.
    #[test]
    fn widened_panels_still_leave_the_terminal_its_floor() {
        let viewport = 1440.;
        // Both dragged well past their floors, and the document asked for the
        // widest named share there is.
        let body = viewport - 400. - 320.;
        let document = document_column_px(body, 2. / 3.).expect("720 points seats both");
        assert!(
            body - document >= TERMINAL_MIN_W,
            "terminal got {}",
            body - document
        );

        // Squeezed further, the document is the one that gives up first — and
        // then stops existing rather than dropping under its own floor.
        let squeezed = viewport - 600. - 400.;
        assert_eq!(document_column_px(squeezed, 0.5), None);
    }

    /// The reservation must only ever take width away from a panel. On a wide
    /// window it works out *larger* than the half-window cap that was already
    /// there, and letting it win would widen the ceiling instead.
    #[test]
    fn a_wide_window_still_stops_a_panel_at_half_of_it() {
        let wide = 1440.;
        assert!(
            wide - TERMINAL_MIN_W - PANEL_MIN > wide / 2.,
            "otherwise this test is not testing the case it names"
        );
        assert_eq!(side_panel_max(wide, SIDEBAR_MIN, PANEL_MIN), wide / 2.);
        assert_eq!(side_panel_max(wide, PANEL_MIN, SIDEBAR_MIN), wide / 2.);
    }

    /// Below the width where everything fits, the floor wins over the
    /// reservation: a cap under a panel's own minimum would be a panel drawn
    /// narrower than it can be read at, and the terminal — which can reflow —
    /// takes the shortfall instead.
    #[test]
    fn a_window_too_narrow_for_all_three_falls_back_to_the_floors() {
        let narrow = 720.;
        assert_eq!(side_panel_max(narrow, SIDEBAR_MIN, PANEL_MIN), SIDEBAR_MIN);
        assert_eq!(side_panel_max(narrow, PANEL_MIN, SIDEBAR_MIN), PANEL_MIN);
        // Both panels pinned to their floors leaves the terminal the rest —
        // less than its floor, but more than the 260-odd points two saved
        // widths used to leave it.
        assert!(narrow - SIDEBAR_MIN - PANEL_MIN >= 300.);
    }

    #[test]
    fn the_close_question_names_what_it_is_about_to_end() {
        use crate::legacy_terminal::view::PaneBusy;
        lyrel_ui_base::i18n::set_locale("en");

        let build = CloseReason::Busy(PaneBusy::Command("cargo build".into()));
        // The command is in the body, not a generic "are you sure".
        let (title, body) = close_prompt(true, &build);
        assert!(body.contains("cargo build"), "{body}");
        assert!(!body.contains("{what}"), "the placeholder leaked: {body}");
        assert!(title.contains("tab"), "{title}");
        // Same reason, but the pane has siblings: the tab survives, so the
        // question must not claim otherwise.
        let (pane_title, _) = close_prompt(false, &build);
        assert!(pane_title.contains("pane"), "{pane_title}");
        assert_ne!(title, pane_title);

        let agent = CloseReason::Busy(PaneBusy::Agent("Claude Code"));
        let (_, body) = close_prompt(true, &agent);
        assert!(body.contains("Claude Code"), "{body}");
        assert!(!body.contains("{agent}"), "the placeholder leaked: {body}");

        // A live SSH connection keeps its own wording rather than being folded
        // into the busy copy.
        let (ssh_title, ssh_body) = close_prompt(true, &CloseReason::LiveSsh);
        assert_ne!(ssh_title, title);
        assert!(!ssh_body.is_empty());
    }

    /// `WhenBusy` is the question lyrel always asked; `Always` adds one for an
    /// idle shell without hiding what a busy one is doing; `Never` drops the
    /// busy question — and none of them touches the SSH warning, which the
    /// user turned on separately.
    #[test]
    fn each_confirm_mode_asks_what_it_says_and_the_ssh_warning_always_stands() {
        use lyrel_core::core::config::ConfirmClose::{Always, Never, WhenBusy};
        use crate::legacy_terminal::view::PaneBusy;
        let build = || Some(PaneBusy::Command("cargo build".into()));

        assert_eq!(close_reason(WhenBusy, false, None), None);
        assert_eq!(
            close_reason(WhenBusy, false, build()),
            Some(CloseReason::Busy(PaneBusy::Command("cargo build".into())))
        );
        assert_eq!(close_reason(Always, false, None), Some(CloseReason::Idle));
        assert_eq!(
            close_reason(Always, false, build()),
            Some(CloseReason::Busy(PaneBusy::Command("cargo build".into())))
        );
        assert_eq!(close_reason(Never, false, build()), None);
        for mode in [Never, WhenBusy, Always] {
            assert_eq!(
                close_reason(mode, true, build()),
                Some(CloseReason::LiveSsh),
                "{mode:?}"
            );
        }
    }

    #[test]
    fn the_idle_and_bulk_questions_say_what_goes() {
        lyrel_ui_base::i18n::set_locale("en");
        let (tab_title, body) = close_prompt(true, &CloseReason::Idle);
        assert!(tab_title.contains("tab"), "{tab_title}");
        assert!(!body.is_empty());
        let (pane_title, _) = close_prompt(false, &CloseReason::Idle);
        assert!(pane_title.contains("pane"), "{pane_title}");

        let (three, _) = close_prompt(true, &CloseReason::Tabs(3));
        assert_eq!(three, "Close 3 tabs?");
        let (one, _) = close_prompt(true, &CloseReason::Tabs(1));
        assert_eq!(one, "Close 1 tab?");
    }

    #[test]
    fn a_fork_needs_a_command_an_id_and_a_local_pane() {
        let session = |fork_label, session_id: Option<&str>, remote| TabAgentSession {
            fork_label,
            session_id: session_id.map(str::to_string),
            remote,
        };
        assert!(session(Some("Fork Session"), Some("abc"), false).forkable());
        assert!(
            !session(None, Some("abc"), false).forkable(),
            "an agent with no fork command is never forkable"
        );
        assert!(
            !session(Some("Fork Session"), None, false).forkable(),
            "no session id yet — the hooks haven't reported one"
        );
        assert!(
            !session(Some("Fork Session"), Some("abc"), true).forkable(),
            "a remote pane would fork the wrong machine's session"
        );
    }
}

#[cfg(test)]
#[path = "app/attention_tests.rs"]
mod attention_tests;

#[cfg(any(test, feature = "native-markdown-tests"))]
pub(crate) mod test_window {
    use crate::ui::app::LyrelApp;
    #[cfg(test)]
    use gpui_kit::Focusable;
    use gpui_kit::{AppContext, Entity, TestAppContext, VisualTestContext};
    use lyrel_ui_base::config::Config;
    use lyrel_ui_base::session::Session;

    pub(crate) fn harness(cx: &mut TestAppContext) -> (Entity<LyrelApp>, VisualTestContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        install_globals(cx);
        open_window_on(cx, None)
    }

    /// The production workbench on an already-claimed workspace — what a
    /// window restored at launch gets, and what the tool-layout persistence
    /// tests (#348) reopen at their simulated relaunch. Callers that simulate
    /// the relaunch itself use [`open_window_on`] so the rest of the app
    /// state — the config above all — survives the "restart".
    #[cfg(test)]
    pub(crate) fn harness_on_workspace(
        cx: &mut TestAppContext,
        workspace: lyrel_ui_base::session::WorkspaceId,
    ) -> (Entity<LyrelApp>, VisualTestContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        install_globals(cx);
        open_window_on(cx, Some(workspace))
    }

    /// The globals every GUI test window needs, installed idempotently.
    fn install_globals(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            #[cfg(test)]
            lyrel_workbench_editor::code_editor::drawio_document::test_support::mark_automated(cx);
            crate::ui::browser::test_support::mark_automated(cx);
            cx.set_global(Config::default());
            if !cx.has_global::<crate::ui::shell_layout::ShellLayoutRuntime>() {
                cx.set_global(crate::ui::shell_layout::ShellLayoutRuntime::builtin_for_tests());
            }
            lyrel_ui_base::host_registry::HostRegistry::insert(
                cx,
                lyrel_core::host::local::shared(),
            );
            crate::ui::keymap::init(cx);
            crate::ui::windows::WindowRegistry::init(cx);
            crate::ui::notification_history::install_source_resolver(cx);
            crate::ui::scm_snapshot::install_scm_snapshot_source(cx);
            lyrel_ui_base::session::install_workspace_store_hooks(
                cx,
                lyrel_ui_base::session::WorkspaceStoreHooks::new()
                    .display_hint(crate::ui::machine_mirror::display_hint),
            );
        });
    }

    /// A production window on `workspace` (`None` opens an unclaimed one),
    /// without touching the app globals — the half of the harness a simulated
    /// relaunch reuses as-is.
    pub(crate) fn open_window_on(
        cx: &mut TestAppContext,
        workspace: Option<lyrel_ui_base::session::WorkspaceId>,
    ) -> (Entity<LyrelApp>, VisualTestContext) {
        let window = cx.add_window(|window, cx| {
            let app = cx
                .new(|cx| LyrelApp::with_session(workspace, Some(Session::default()), window, cx));
            gpui_kit::component::Root::new(app, window, cx)
        });
        window
            .update(cx, |_, window, _| window.activate_window())
            .unwrap();
        cx.background_executor.run_until_parked();
        let app = window
            .update(cx, |root, _, _| {
                root.view()
                    .clone()
                    .downcast::<LyrelApp>()
                    .expect("window root wraps a LyrelApp")
            })
            .unwrap();
        let vcx = VisualTestContext::from_window(window.into(), cx);
        (app, vcx)
    }

    /// A window carrying `n` quiet tabs, active on the first.
    pub(crate) fn harness_with_tabs(
        cx: &mut TestAppContext,
        n: usize,
    ) -> (
        Entity<LyrelApp>,
        VisualTestContext,
        Vec<crate::daemon::transport::Stream>,
    ) {
        use crate::ui::pane::{Pane, PaneSlot};
        use crate::legacy_terminal::view::quiet_test_pane;

        let (app, mut vcx) = harness(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.cursor_blink = false;
            cx.set_global(cfg);
        });
        let streams = app.update_in(&mut vcx, |app, window, cx| {
            let mut streams = Vec::new();
            for i in 0..n {
                let (view, stream) = quiet_test_pane(i as u64 + 1, window, cx);
                LyrelApp::watch_terminal(&view, window, cx);
                app.tabs
                    .push(super::Tab::new(Pane::leaf(PaneSlot::Ready(view))));
                streams.push(stream);
            }
            app.tabs.select(0);
            cx.notify();
            streams
        });
        vcx.background_executor.run_until_parked();
        (app, vcx, streams)
    }

    #[cfg(test)]
    pub(crate) fn harness_with_pane(
        cx: &mut TestAppContext,
    ) -> (
        Entity<LyrelApp>,
        VisualTestContext,
        crate::daemon::transport::Stream,
    ) {
        use crate::ui::pane::{Pane, PaneSlot};
        use crate::legacy_terminal::view::quiet_test_pane;

        let (app, mut vcx) = harness(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.cursor_blink = false;
            cx.set_global(cfg);
        });
        let stream = app.update_in(&mut vcx, |app, window, cx| {
            let (view, stream) = quiet_test_pane(1, window, cx);
            LyrelApp::watch_pane_focus(&view.focus_handle(cx), view.entity_id(), window, cx);
            LyrelApp::watch_terminal_scm(&view, cx);
            app.tabs
                .push(super::Tab::new(Pane::leaf(PaneSlot::Ready(view))));
            app.tabs.select(0);
            cx.notify();
            stream
        });
        vcx.background_executor.run_until_parked();
        (app, vcx, stream)
    }

    #[cfg(test)]
    /// Wait until the window has actually stopped drawing — which is not the
    /// same as having reached the state a test was waiting for.
    ///
    /// Called both after a settle and at the top of `draws_while_idle`: a test
    /// that reaches its state, asserts a few things about it and only then
    /// measures has given the setup more time to land, but not necessarily
    /// enough, and the measurement is the place that cannot afford to be
    /// wrong.
    ///
    /// Both of a `render_idle` test's clocks have to be pumped here, and they
    /// are pumped differently.
    ///
    /// The pane runs its own git pipeline, separate from whatever panel is on
    /// screen, and it hangs off a 300ms timer on the *virtual* clock — so it
    /// never starts at all unless a test advances that clock. It used to be
    /// `draws_while_idle`'s own `advance_clock` that started it, which put the
    /// pane's first real `git` run, and the repaint it lands with, inside the
    /// window being counted. Whether that repaint arrived before or after the
    /// count then came down to how fast git ran, which is why these tests were
    /// green here and red on a loaded CI runner (issue #523).
    ///
    /// What that repaint sets off in turn is timed on the *real* clock: the
    /// landing opens a `GIT_WATCH_DEBOUNCE` burst, and closing the burst costs
    /// another frame 250ms later. So the sleep below is load-bearing too, and
    /// a round that drew nothing is not on its own enough to stop on — a burst
    /// still open is a frame already owed.
    pub(crate) fn quiesce(vcx: &mut VisualTestContext, cwd: Option<&std::path::Path>) {
        use crate::ui::app::render_probe;
        use crate::ui::scm::data::ScmData;
        use crate::ui::scm::status_cache::GitStatusCache;
        use lyrel_ui_base::host_ops::HostId;

        /// How long quiet has to hold before it counts as quiet.
        ///
        /// Real time, and the only defence against the third clock in play:
        /// the kernel's. The file tree keeps a real `inotify`/`FSEvents`
        /// watch, and the writes a test makes while setting up its repository
        /// are still being delivered long after every future the test can wait
        /// on has resolved. They arrive on the channel, sit in a 200ms debounce
        /// on the virtual clock, and are released by the next `advance_clock`
        /// — which, without this, was the measurement's own. Any delivery
        /// restarts the hold, so the wait is as long as the runner needs and
        /// no longer.
        const QUIET_HOLD: std::time::Duration = std::time::Duration::from_millis(400);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut quiet_since: Option<std::time::Instant> = None;
        loop {
            render_probe::arm(u64::MAX);
            vcx.executor()
                .advance_clock(std::time::Duration::from_millis(300));
            vcx.background_executor.run_until_parked();
            let quiet = render_probe::draws() == 0
                && vcx.update(|_, cx| {
                    let owed = cx
                        .try_global::<ScmData>()
                        .is_some_and(ScmData::is_debouncing);
                    let answered = cwd.is_none_or(|cwd| {
                        cx.try_global::<GitStatusCache>()
                            .and_then(|cache| cache.known_repo_for(HostId::LOCAL, cwd))
                            .is_some()
                    });
                    !owed && answered
                });
            match quiet {
                false => quiet_since = None,
                true => {
                    let since = *quiet_since.get_or_insert_with(std::time::Instant::now);
                    if since.elapsed() >= QUIET_HOLD {
                        return;
                    }
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the window never stopped drawing"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod cursor_blink_gpui_tests {
    use super::test_window::harness;
    use crate::ui::pane::{Pane, PaneSlot};
    use gpui_kit::TestAppContext;
    use crate::legacy_terminal::view::quiet_test_pane;
    use lyrel_ui_base::config::Config;

    #[gpui_kit::test]
    fn only_the_focused_pane_advances_its_blink_phase(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.cursor_blink = true;
            cx.set_global(cfg);
        });

        let (left, right, _streams) = app.update_in(&mut vcx, |app, window, cx| {
            let (left, left_stream) = quiet_test_pane(1, window, cx);
            let (right, right_stream) = quiet_test_pane(2, window, cx);
            app.tabs.push(super::Tab::new(Pane::split_node(
                gpui_kit::Axis::Horizontal,
                0.5,
                Pane::leaf(PaneSlot::Ready(left.clone())),
                Pane::leaf(PaneSlot::Ready(right.clone())),
            )));
            app.tabs.select(0);
            let left_focus = left.read(cx).focus_handle.clone();
            left_focus.focus(window, cx);
            cx.notify();
            (left, right, (left_stream, right_stream))
        });
        vcx.background_executor.run_until_parked();

        app.update_in(&mut vcx, |_, window, cx| {
            assert!(left.read(cx).focus_handle.is_focused(window));
            assert!(!right.read(cx).focus_handle.is_focused(window));
            assert!(left.read(cx).cursor_visible());
            assert!(right.read(cx).cursor_visible());
        });

        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(530));
        vcx.background_executor.run_until_parked();

        app.update(&mut vcx, |_, cx| {
            assert!(!left.read(cx).cursor_visible(), "the focused cursor blinks");
            assert!(
                right.read(cx).cursor_visible(),
                "the unfocused cursor must keep a steady phase"
            );
        });
    }
}

#[cfg(test)]
#[path = "session_lifecycle/tests_ssh_rebuild.rs"]
mod ssh_rebuild_gpui_tests;

#[cfg(test)]
mod ui_font_gpui_tests {
    use crate::ui::settings::test_window::harness;
    use crate::ui::settings::ui_font_default_label;
    use gpui_kit::TestAppContext;
    use gpui_kit::component::Theme;
    use lyrel_ui_base::config::Config;

    /// Picking a face and picking Default back are the same rule read in both
    /// directions. Only one of them used to be spelled: the chrome took the
    /// pick, but clearing it wrote `None` to `config.json` and left the window
    /// in the old face until the next launch — a saved setting that looked
    /// like it had applied instantly and had not.
    #[gpui_kit::test]
    fn clearing_the_interface_font_puts_the_stock_face_back(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        let stock = vcx.update(|_, cx| Theme::global(cx).font_family.clone());

        app.update_in(&mut vcx, |app, window, cx| {
            app.commit_ui_font_family("Courier".to_string(), window, cx);
        });
        vcx.update(|_, cx| {
            assert_eq!(
                cx.global::<Config>().ui_font_family.as_deref(),
                Some("Courier")
            );
            assert_eq!(Theme::global(cx).font_family.as_ref(), "Courier");
        });

        app.update_in(&mut vcx, |app, window, cx| {
            app.commit_ui_font_family(ui_font_default_label().to_string(), window, cx);
        });
        vcx.update(|_, cx| {
            assert_eq!(cx.global::<Config>().ui_font_family, None);
            assert_eq!(
                Theme::global(cx).font_family,
                stock,
                "Default has to hand the interface back to the system face"
            );
        });
    }

    #[gpui_kit::test]
    fn clearing_the_editor_font_puts_the_stock_mono_face_back(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        let stock = vcx.update(|_, cx| Theme::global(cx).mono_font_family.clone());

        app.update_in(&mut vcx, |app, window, cx| {
            app.commit_editor_font_family("JetBrains Mono".to_string(), window, cx);
        });
        vcx.update(|_, cx| {
            assert_eq!(
                cx.global::<Config>().editor_font_family.as_deref(),
                Some("JetBrains Mono")
            );
            assert_eq!(
                lyrel_ui_base::presentation::editor_font_family(cx).as_ref(),
                "JetBrains Mono"
            );
        });

        app.update_in(&mut vcx, |app, window, cx| {
            app.commit_editor_font_family(ui_font_default_label().to_string(), window, cx);
        });
        vcx.update(|_, cx| {
            assert_eq!(cx.global::<Config>().editor_font_family, None);
            assert_eq!(
                lyrel_ui_base::presentation::editor_font_family(cx),
                stock,
                "Default has to hand the editor back to the theme mono face"
            );
        });
    }
}

#[cfg(test)]
mod restart_server_gpui_tests {
    use crate::ui::app::LyrelApp;
    use gpui_kit::{AppContext, TestAppContext};
    use lyrel_ui_base::config::Config;
    use lyrel_ui_base::session::Session;

    /// Clicking Restart Server made the whole app disappear.
    ///
    /// The work that puts the window back together after the restart ends by
    /// rebuilding every local window from the machine tree, and the first thing
    /// that rebuild asks each window is which tabs it is showing — which it
    /// reads back out of the window registry. Run from inside `update_in` on
    /// this window's own entity, the first window it reaches for is the one the
    /// closure already holds leased, and gpui answers a double lease by
    /// panicking, which on the main thread is the process.
    ///
    /// Driven through `settle_after_restart` with a restart that "succeeded",
    /// because the crash is in the part that runs either way, not in the
    /// restart itself.
    #[gpui_kit::test]
    async fn settling_after_a_restart_does_not_lease_the_window_twice(cx: &mut TestAppContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(Config::default());
            if !cx.has_global::<crate::ui::shell_layout::ShellLayoutRuntime>() {
                cx.set_global(crate::ui::shell_layout::ShellLayoutRuntime::builtin_for_tests());
            }
            crate::ui::keymap::init(cx);
            crate::ui::windows::WindowRegistry::init(cx);
            crate::ui::notification_history::install_source_resolver(cx);
        });
        let window = cx.add_window(|window, cx| {
            let app =
                cx.new(|cx| LyrelApp::with_session(None, Some(Session::default()), window, cx));
            gpui_kit::component::Root::new(app, window, cx)
        });
        let app = window
            .update(cx, |root, _, _| {
                root.view()
                    .clone()
                    .downcast::<LyrelApp>()
                    .expect("window root wraps a LyrelApp")
            })
            .unwrap();

        // Registered the way an opened window registers itself: without this
        // the rebuild finds no window to ask and never reaches for the entity,
        // which is the whole thing under test.
        let handle = window.into();
        let weak = app.downgrade();
        app.update(cx, |app, cx| {
            crate::ui::windows::WindowRegistry::register(cx, app.workspace, handle, weak);
        });

        LyrelApp::settle_after_restart(app.downgrade(), Ok(()), &mut cx.to_async()).await;

        assert!(
            app.update(cx, |app, _| app.startup_error.is_none()),
            "a restart reported as successful must not leave an error banner"
        );
    }
}

#[cfg(test)]
mod shell_menu_gpui_tests {
    use crate::ui::app::LyrelApp;
    use gpui_kit::{AppContext, Entity, TestAppContext, VisualTestContext};
    use lyrel_ui_base::config::Config;
    use lyrel_ui_base::session::{
        RemoteRef, RemoteTarget, Session, WindowView, WindowViews, WorkspaceId, WorkspaceStore,
    };

    fn harness(cx: &mut TestAppContext) -> (Entity<LyrelApp>, VisualTestContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(Config::default());
            if !cx.has_global::<crate::ui::shell_layout::ShellLayoutRuntime>() {
                cx.set_global(crate::ui::shell_layout::ShellLayoutRuntime::builtin_for_tests());
            }
            crate::ui::keymap::init(cx);
            crate::ui::windows::WindowRegistry::init(cx);
            crate::ui::notification_history::install_source_resolver(cx);
        });
        let window = cx.add_window(|window, cx| {
            let app =
                cx.new(|cx| LyrelApp::with_session(None, Some(Session::default()), window, cx));
            gpui_kit::component::Root::new(app, window, cx)
        });
        let app = window
            .update(cx, |root, _, _| {
                root.view()
                    .clone()
                    .downcast::<LyrelApp>()
                    .expect("window root wraps a LyrelApp")
            })
            .unwrap();
        let vcx = VisualTestContext::from_window(window.into(), cx);
        (app, vcx)
    }

    fn pump_until(
        app: &Entity<LyrelApp>,
        vcx: &mut VisualTestContext,
        done: impl Fn(&LyrelApp) -> bool,
    ) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            vcx.background_executor.run_until_parked();
            if app.update(vcx, |app, _| done(app)) {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[gpui_kit::test]
    fn a_local_window_lists_this_computers_shells(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        assert!(
            pump_until(&app, &mut vcx, |app| !app.shells.shells.is_empty()),
            "the local probe never landed"
        );
        app.update(&mut vcx, |app, _| {
            assert!(app.shells_host.is_local());
            assert!(
                !app.shells.default_name.is_empty(),
                "the menu has no default to tag"
            );
        });
    }

    #[gpui_kit::test]
    fn an_unreachable_remote_window_offers_no_local_shells(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        assert!(
            pump_until(&app, &mut vcx, |app| !app.shells.shells.is_empty()),
            "the local probe never landed"
        );

        let remote = WindowView::on_remote(RemoteRef::new(
            RemoteTarget::Alias {
                alias: "build-box".into(),
            },
            WorkspaceId::new(),
        ));
        let remote_id = remote.id;
        app.update_in(&mut vcx, |app, window, cx| {
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![remote],
                    active: None,
                },
            );
            app.switch_workspace(Some(remote_id), window, cx);
        });

        assert!(
            pump_until(&app, &mut vcx, |app| !app.shells_host.is_local()),
            "the window never rebound to the remote machine"
        );
        app.update(&mut vcx, |app, _| {
            assert!(
                app.shells.shells.is_empty(),
                "a remote window must not offer this computer's shells: {:?}",
                app.shells.shells
            );
        });
    }
    #[gpui_kit::test]
    fn paste_menu_item_with_hint_exposes_accessibility_label(cx: &mut gpui_kit::TestAppContext) {
        use super::{L10nKey, pane_menu_item_with_hint, t};
        use gpui_kit::component::menu::PopupMenu;
        use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};

        struct MenuHost(gpui_kit::Entity<PopupMenu>);
        impl gpui_kit::Render for MenuHost {
            fn render(
                &mut self,
                _window: &mut gpui_kit::Window,
                _cx: &mut gpui_kit::Context<Self>,
            ) -> impl gpui_kit::IntoElement {
                self.0.clone()
            }
        }

        cx.update(gpui_kit::init);
        let (_, menu_vcx) = cx.add_window_view(|window, cx| {
            MenuHost(PopupMenu::build(window, cx, |menu, _, _| {
                menu.item(pane_menu_item_with_hint(
                    L10nKey::AppMenuPaste,
                    Some("secondary-v"),
                ))
            }))
        });
        menu_vcx.update(|window, cx| window.render_frame(cx));
        menu_vcx.update(|window, _| {
            let paste_item = window.find_by_label(t(L10nKey::AppMenuPaste));
            assert_eq!(paste_item.role(), Some(gpui_kit::Role::MenuItem));
        });
    }
}

fn pane_menu_item_with_hint(
    label: L10nKey,
    hint: Option<&'static str>,
) -> gpui_kit::component::menu::PopupMenuItem {
    gpui_kit::component::menu::PopupMenuItem::element(
        crate::legacy_terminal::view::menus::menu_row_with_hint(t(label), hint),
    )
    .accessibility_label(t(label))
}

#[cfg(test)]
#[path = "tab/tests_rename.rs"]
mod rename_gpui_tests;

// Zoom is a tab's view state: it rides with the tab across a switch, while a
// layout change (drag, split, close) still clears it.
#[cfg(test)]
#[path = "tab/tests_zoom.rs"]
mod zoom_gpui_tests;

#[cfg(test)]
#[path = "session_lifecycle/tests_window.rs"]
mod close_window_action_tests;

#[cfg(test)]
#[path = "tab/tests_focus.rs"]
mod tab_focus_memory_tests;

#[cfg(test)]
#[path = "session_lifecycle/tests_hibernate.rs"]
mod hibernate_gpui_tests;

#[cfg(test)]
#[path = "session_lifecycle/tests_undo_close.rs"]
mod undo_close_gpui_tests;

#[cfg(test)]
#[path = "tab/tests_menu.rs"]
mod pane_menu_tests;

#[cfg(test)]
#[path = "tab/tests_menu_guard.rs"]
mod pane_menu_guard_tests;

#[cfg(test)]
#[path = "tab/tests_pip.rs"]
mod pip_gpui_tests;

#[cfg(test)]
#[path = "tab/tests_pip_menu.rs"]
mod pip_menu_gpui_tests;

#[cfg(test)]
#[path = "tab/tests_pip_remote.rs"]
mod pip_remote_identity_gpui_tests;

#[cfg(test)]
#[path = "tab/tests_pip_native.rs"]
mod pip_native_owned_gpui_tests;

#[cfg(test)]
#[path = "tab/tests_pip_geometry.rs"]
mod pip_geometry_gpui_tests;
#[cfg(test)]
#[path = "tab/tests_sidecar.rs"]
mod sidecar_snapshot_gpui_tests;

#[cfg(test)]
#[path = "tab/tests_parking.rs"]
mod parking_gpui_tests;

#[cfg(test)]
#[path = "tab/tests_drag.rs"]
mod drag_gpui_tests;

#[cfg(test)]
#[path = "tab/tests_quick_pane.rs"]
mod quick_pane_gpui_tests;

#[cfg(test)]
#[path = "tab/tests_pane_chrome.rs"]
mod pane_chrome_gpui_tests;
