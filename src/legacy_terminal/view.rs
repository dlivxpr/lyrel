mod completion_adapter;
mod events;
mod history_adapter;
pub mod input;
mod links;
pub mod menus;
pub mod notices;
mod presentation;
mod prompt;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

use super::remote::PaneEvent;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, h_flex};
use gpui_kit::{
    App, ClipboardItem, Context, ExternalPaths, FocusHandle, Focusable, Font, KeyDownEvent,
    Modifiers, MouseButton, MouseDownEvent, Pixels, ScrollEvent, WeakEntity, Window, actions, div,
    prelude::*, px,
};
use lyrel_ui_base::notification_history::NotificationWindowExt as _;
use rio_vt::crosswords::Mode;
use rio_vt::crosswords::grid::Dimensions;
#[cfg(test)]
use rio_vt::crosswords::grid::Scroll;
use rio_vt::crosswords::pos::{Column, Direction, Pos};
#[cfg(test)]
use rio_vt::crosswords::pos::{Line, Side};

use super::TermSize;
#[cfg(test)]
use super::completion;
use super::completion::state::TerminalCompletion;
use super::element::{GridSnapshot, RenderCell, TerminalElement};
use super::history_session::TerminalHistory;
use super::link::LinkInteraction;
use super::remote::{RelinkLayout, RemoteTerminal};
use super::scrollbar::{GridScroll, TerminalScrollHandle};
use super::search_controller::TerminalSearch;
#[cfg(test)]
use super::typeahead::RawInput;
use lyrel_core::core::config::BellMode;
use lyrel_core::daemon::protocol::{RemoteContext, ShellSpec};
use lyrel_ui_base::actions::{
    CloseActiveTab, CopyLinkPathUnderPointer, CopyLinkUrlUnderPointer, DecreaseFontSize,
    ForkAgentSessionDown, ForkAgentSessionLeft, ForkAgentSessionRight, ForkAgentSessionUp,
    IncreaseFontSize, NewTab, OpenLinkInBrowser, OpenLinkInEditor, OpenLinkInSystemBrowser,
    OpenLinkUnderPointer, OpenLinkWithDefaultApp, RevealLinkUnderPointer, SaveAgentLaunchArgs,
    SendBackTab, SendTab, SplitDown, SplitRight, ToggleMaximizePane,
};
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};

mod clipboard;
pub use clipboard::RemoteDeliveryOutcome;

pub const GRID_PAD_X: f32 = 8.;
pub const GRID_PAD_Y: f32 = 4.;
pub const COMPACT_GRID_PAD_X: f32 = 4.;
pub const COMPACT_GRID_PAD_Y: f32 = 2.;

pub fn grid_padding(density: lyrel_core::core::config::PaneDensity) -> (f32, f32) {
    match density {
        lyrel_core::core::config::PaneDensity::Comfortable => (GRID_PAD_X, GRID_PAD_Y),
        lyrel_core::core::config::PaneDensity::Compact => (COMPACT_GRID_PAD_X, COMPACT_GRID_PAD_Y),
    }
}

pub fn active_grid_padding(cx: &App) -> (f32, f32) {
    let density = cx
        .try_global::<Config>()
        .map(|c| c.pane_density)
        .unwrap_or_default();
    grid_padding(density)
}

actions!(
    terminal,
    [
        CopyText,
        CutText,
        PasteText,
        AlternatePaste,
        SelectAll,
        UndoEdit,
        RedoEdit,
        ClearScrollback,
        InsertNewline,
        InsertNewlineFallback,
        ToggleComposer,
        RunReverseSearchSelection
    ]
);

pub struct ChildExited;

impl gpui_kit::EventEmitter<ChildExited> for TerminalView {}

/// Why a pane cannot take an agent prompt at this moment. The workbench maps
/// each answer to its own wording; the terminal keeps the facts (#393).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentPromptError {
    /// The child process or its link ended.
    Exited,
    /// The pane's Host link is down, so input has nowhere to go.
    HostDisconnected,
    /// Another client is driving the workspace.
    Locked,
}

pub struct AuthPromptReady;

impl gpui_kit::EventEmitter<AuthPromptReady> for TerminalView {}

pub struct AgentSessionChanged;

impl gpui_kit::EventEmitter<AgentSessionChanged> for TerminalView {}

/// The pane's observed agent status moved (Working/Waiting/Done/Idle), where
/// [`AgentSessionChanged`] names an identity move. What a keep-awake
/// controller aggregates; transitions fire here even when the session is the
/// same one.
pub struct AgentStatusChanged;

impl gpui_kit::EventEmitter<AgentStatusChanged> for TerminalView {}

/// A meaningful current-progress change; never a command/agent completion.
pub struct ProgressChanged;
impl gpui_kit::EventEmitter<ProgressChanged> for TerminalView {}

/// Ordered authoritative baseline/live frames, broadcast to independent windows.
pub struct ProgramStatusChanged(pub Vec<lyrel_core::core::program_status::ProgramStatusFrame>);
impl gpui_kit::EventEmitter<ProgramStatusChanged> for TerminalView {}

/// A coding agent started running in this pane: its foreground went from no
/// agent to this one. What quick launch counts as the agent being used.
pub struct AgentDetected(pub lyrel_core::core::cli_agent::CLIAgent);

impl gpui_kit::EventEmitter<AgentDetected> for TerminalView {}

/// A producer used Glyph Protocol against a backend that does not own the
/// glossary. Nothing was rendered or acknowledged; the app tells the user the
/// daemon needs updating instead of leaving a half-working pane.
pub struct GlyphUnsupported;

impl gpui_kit::EventEmitter<GlyphUnsupported> for TerminalView {}

/// A pane attached to an endpoint that predates the validated-title contract.
/// The session stays exactly as it is; the app tells the user that the
/// machine's title facts may not agree with this window's parse until that
/// endpoint is explicitly updated.
pub struct TitleContractUnsupported;

impl gpui_kit::EventEmitter<TitleContractUnsupported> for TerminalView {}

/// A file link the user clicked, on its way to whoever can show it. The
/// terminal resolves the path — it is the only thing that knows the pane's
/// directory and host — and the app opens it, because the editor and the file
/// tree are its to drive. The payload lives in `lyrel_ui_base::desktop_file`,
/// shared with the launchers below it there.
impl gpui_kit::EventEmitter<lyrel_ui_base::desktop_file::OpenFileRequested> for TerminalView {}

/// A loopback link clicked in a managed remote Workspace pane, on its way to
/// the Side Panel browser (#392). The terminal keeps the Host's spelling of
/// the address; the app owns the tab and verifies the forward.
impl gpui_kit::EventEmitter<lyrel_ui_base::web_preview::OpenWebPageRequested> for TerminalView {}

/// A workspace HTML file link clicked or chosen from the context menu (#422),
/// on its way to the Side Panel Browser or System Browser.
impl gpui_kit::EventEmitter<lyrel_ui_base::web_preview::OpenHtmlPreviewRequested> for TerminalView {}

/// A command boundary may have changed a known repository. The shell bumps
/// its epoch without scheduling a second read alongside the badge refresh.
pub struct ScmRepoChanged {
    pub host_id: lyrel_ui_base::host_ops::HostId,
    pub root: std::path::PathBuf,
}

impl gpui_kit::EventEmitter<ScmRepoChanged> for TerminalView {}

/// A request for the cheap repository-badge probe (branch, `+N −M`) for the
/// pane's cwd. The pane keeps its own `git_status_cwd` bookkeeping; the claim
/// against the cache and the `HostOps` dispatch live with the shell wiring,
/// which lands the answer where the tab badge renders from.
pub struct ScmStatusRefreshRequested {
    pub host_id: lyrel_ui_base::host_ops::HostId,
    pub cwd: std::path::PathBuf,
    pub trigger: GitRefresh,
}

impl gpui_kit::EventEmitter<ScmStatusRefreshRequested> for TerminalView {}

/// A steady-state request to revalidate which repository owns the pane's cwd
/// — a nested worktree can appear without a prompt or a write. The pane emits
/// this only while displayed, connected and due; the shell claims the check,
/// dispatches discovery, and follows a changed answer with a
/// [`GitRefresh::Edge`] probe.
pub struct ScmRootRecheckRequested {
    pub host_id: lyrel_ui_base::host_ops::HostId,
    pub cwd: std::path::PathBuf,
}

impl gpui_kit::EventEmitter<ScmRootRecheckRequested> for TerminalView {}

pub struct NativeSshParts {
    terminal: RemoteTerminal,
    pane_id: u64,
    persist: Box<lyrel_core::daemon::protocol::NativeSshSpec>,
    owner: Option<lyrel_ui_base::session::WorkspaceId>,
}

impl NativeSshParts {
    pub fn new(
        terminal: RemoteTerminal,
        pane_id: u64,
        persist: Box<lyrel_core::daemon::protocol::NativeSshSpec>,
        owner: Option<lyrel_ui_base::session::WorkspaceId>,
    ) -> Self {
        Self {
            terminal,
            pane_id,
            persist,
            owner,
        }
    }
    pub fn pane_id(&self) -> u64 {
        self.pane_id
    }
}

/// What a pane is called when nothing running in it has said otherwise.
pub const DEFAULT_TITLE: &str = "lyrel";

/// What a pane is *saying* about itself, if anything — the reading behind
/// [`TerminalView::stated_title`], split out so it can be pinned without a
/// live pane.
///
/// Anything but the placeholder counts. That is wider than "arrived over OSC
/// 0/2" on purpose: an SSH pane answers to the host it dialled and a workspace
/// pane to its workspace's name, and those are names lyrel gave the pane
/// deliberately (#438) rather than the absence of one. The literal string
/// `lyrel` is the only title that says nothing, because it is the app's own
/// name standing in for a pane that has never introduced itself.
pub fn stated_title(title: &str) -> Option<&str> {
    match title {
        "" => None,
        t if t == DEFAULT_TITLE => None,
        t => Some(t),
    }
}

pub struct ShellParts {
    terminal: RemoteTerminal,
    pub pane_id: u64,
    shell_spec: Option<ShellSpec>,
    pub workspace: Option<crate::legacy_terminal::route::PaneWorkspace>,
    pub restored: bool,
    pub owner: Option<lyrel_ui_base::session::WorkspaceId>,
}

impl ShellParts {
    pub fn new(
        terminal: RemoteTerminal,
        pane_id: u64,
        shell_spec: Option<ShellSpec>,
        workspace: Option<crate::legacy_terminal::route::PaneWorkspace>,
        restored: bool,
        owner: Option<lyrel_ui_base::session::WorkspaceId>,
    ) -> Self {
        Self {
            terminal,
            pane_id,
            shell_spec,
            workspace,
            restored,
            owner,
        }
    }
}

#[derive(Default)]
struct FrameFacts {
    alt_screen: bool,
    mouse_mode: bool,
    keyboard_events: bool,
    has_selection: bool,
    reading_identity: Option<(u64, i64, usize, i64, i64)>,
    cursor: Option<(usize, usize)>,
    rows: usize,
    cols: usize,
    display_offset: usize,
}

fn cwd_is_on_host(remote_context: Option<&RemoteContext>) -> bool {
    remote_context.is_none()
}

pub struct TerminalView {
    pub terminal: RemoteTerminal,
    host_id: lyrel_ui_base::host_ops::HostId,
    workspace: Option<crate::legacy_terminal::route::PaneWorkspace>,
    pub pane_id: u64,
    shell_spec: Option<ShellSpec>,
    owner_workspace: Option<lyrel_ui_base::session::WorkspaceId>,
    ssh_spec: Option<Box<lyrel_core::daemon::protocol::NativeSshSpec>>,
    remote_paste: super::paste::RemotePaste,
    remote_upload_next_id: u64,
    remote_uploads: Vec<clipboard::ActiveRemoteUpload>,
    remote_upload_fallback: Option<clipboard::RemoteUploadFallback>,
    draft_submit_epoch: u64,
    pub(crate) composer_submit_epoch: u64,
    pub(crate) pty_input_epoch: u64,
    remote_clipboard_write_in_flight: Option<u64>,
    remote_clipboard_write_generation: u64,
    pub focus_handle: FocusHandle,
    reading_focus: FocusHandle,
    reading_obstruction: std::rc::Rc<std::cell::Cell<Pixels>>,
    pub lifecycle: super::lifecycle::TerminalLifecycle,
    pub font: Font,
    pub font_bold: Option<Font>,
    pub font_italic: Option<Font>,
    font_features: Option<gpui_kit::FontFeatures>,
    pub font_size: Pixels,
    pub line_height_mul: f32,
    pub cell_width: Pixels,
    pub line_height: Pixels,
    /// What the grid's height leaves under its last whole row: rows are
    /// drawn from the top, so this is empty space above the bottom padding.
    pub grid_slack: Pixels,
    /// The grid the last frame painted, and the snapshot that went with it.
    /// A frame that cannot have the terminal lock repaints this rather than
    /// waiting on the pane's reader — see [`TerminalElement::build_grid`].
    /// Owned per pane rather than kept in one shared scratch buffer, because
    /// what makes it reusable is that it is still the *previous frame of this
    /// pane* when the next one starts.
    pub grid_buf: Vec<RenderCell>,
    pub grid_snap: Option<GridSnapshot>,
    /// Render-only grid facts from the last successful nonblocking read.
    /// Input routing still reads the live terminal rather than this snapshot.
    frame: FrameFacts,
    grid_retry: Option<gpui_kit::Task<()>>,
    pub selection_scroll: super::selection_scroll::SelectionScroll,
    /// The effective background last evaluated for DEC mode 2031's dark/light
    /// report. Overrides change it without touching the theme, so both paths
    /// compare against this one value.
    pub color_scheme_bg: rio_vt::config::colors::ColorRgb,
    pub title: String,
    /// A title the pane has been told about but has not adopted yet — see
    /// `set_title_when_settled`. `None` means the tab is showing the newest
    /// title there is.
    pending_title: Option<String>,
    /// The compatibility warning for an older endpoint's title facts is said
    /// once per pane, on the first title that could disagree.
    title_contract_reported: bool,
    /// What the pane is called before anything running in it says otherwise —
    /// and what it goes back to when the program resets the title or the
    /// session ends. "lyrel" for a local shell; for an SSH pane it is the host
    /// it dialled, so a window full of them is still readable (#438); for a
    /// workspace pane it is the workspace's name, set in `set_workspace`.
    pub default_title: String,
    /// The link supervisor asked this pane's machine for a relink and was
    /// refused — the pane is gone at the far end, and asking again can only
    /// repeat the answer. Cleared when a relink is adopted anyway (the manual
    /// reconnect path), which is the one thing that changes the question.
    relink_abandoned: bool,
    /// A relink for this pane is already on the wire. Both askers set it —
    /// the machine-level reconnect and the pump's own sweep — because the
    /// daemon keeps exactly one subscriber per pane and a second `Attach`
    /// kicks the first. Without this the pump would join a dial still in
    /// flight every 250 ms, and a dial can sit for fifteen seconds waiting
    /// for the far end's verdict.
    relink_inflight: bool,
    last_mouse_cell: Option<(usize, usize)>,
    /// Each reported left/middle/right press independently owns its drag/release.
    /// A sidebar or neighbouring pane's gesture is not ours.
    reported_mouse_buttons: u8,
    /// Where the grid sat in the window on the last frame, so an event that
    /// arrives with nothing but a window position — the wheel — can be told
    /// which cell it is over.
    pub cell_geom: Option<super::element::CellGeom>,
    pub links: LinkInteraction,
    pending_link_click_window: Option<gpui_kit::AnyWindowHandle>,
    /// The scrollback bar's end of the grid: where it thinks the viewport is,
    /// and where it has asked for it to go. See [`super::scrollbar`].
    pub scroll_handle: TerminalScrollHandle,
    /// The floating find bar: the live session while the bar is open, the
    /// persisted toggles and last query, and the debounced rescan's epoch and
    /// latch. Every transition goes through [`TerminalSearch`] so a close or
    /// reopen cannot leave a stale rescan armed — see
    /// [`super::search_controller`]. Crate-internal: the pane's own painters
    /// and search logic reach it only through the controller's methods, and
    /// everyone else through the behavioral `search_*` accessors.
    pub(crate) search: TerminalSearch,
    /// The message box docked under an agent, once it has been asked for —
    /// see [`super::composer`].
    pub composer: Option<super::composer::Composer>,
    pub composer_focused: bool,
    pub bell_flash: bool,
    /// Bumped by every bell, so only the timer armed by the latest one clears
    /// the flash: a burst of bells holds one steady flash instead of strobing.
    bell_epoch: u64,
    pub report_mouse: bool,
    last_at_prompt: bool,
    running_since: Option<std::time::Instant>,
    running_title: String,
    running_agent: Option<lyrel_core::core::cli_agent::CLIAgent>,
    agent_activity: super::agent_activity::AgentActivity,
    git_status_cwd: Option<std::path::PathBuf>,
    /// Command completion can fall entirely between foreground polls.
    git_prompt_cycle: u64,
    pub input: super::prompt_input::PromptInput,
    pub history: TerminalHistory,
    /// Native shell-channel history waits for this pane's SSH connection.
    native_history_seed_pending: bool,
    pane_history_seed: Option<(lyrel_ui_base::host_ops::HostId, u64)>,
    pub completion: TerminalCompletion,
    pub integration_notice: Option<String>,
    integration_notice_shown: bool,
    pub created_at: std::time::Instant,
    /// How opaque the pane wants this terminal painted this frame: 1.0 at
    /// rest, [`lyrel_ui_base::pane_dim::INACTIVE_DIM`] for an unfocused pane in a
    /// split, [`lyrel_ui_base::pane_dim::LIFTED_DIM`] while the pane is being
    /// dragged. The pane leaf computes it and stores it here, because the
    /// dim is applied by blending the terminal's own colours toward the
    /// window background instead of the pane's element opacity — an opacity
    /// style would alpha-multiply every quad and path separately, so a
    /// powerline triangle stacked over a segment quad would show the
    /// already-dimmed segment through its own (1-dim) alpha and land with a
    /// visible seam where it meets the segment. The terminal element resets
    /// the field to 1.0 at the end of every paint, so the value never
    /// outlives the frame it was written for.
    pub dim: f32,
}

/// What it takes to open one of a pane's loopback ports from this machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PortRoute {
    /// The port is already reachable here under its own number.
    Direct,
    /// A local forward has to exist first; the pane's `ForwardRoute` builds it.
    Forward,
    /// Another machine's port, with no way to reach it from here.
    #[default]
    Blocked,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LoopbackPlan {
    Direct,
    NoForwardNeeded,
    ForwardOnPane(u64),
    ForwardOnWorkspace(Box<crate::legacy_terminal::route::PaneWorkspace>),
}

/// What a pane's loopback port takes to open, given how its links would be
/// forwarded and whether the daemon listing it is this machine's.
///
/// Deliberately not "is the pane local": a remote pane's :3000 is perfectly
/// reachable once a forward exists, and building that forward is something
/// this app already knows how to do. Answering only "local or not" is what
/// left the Ports list showing a port it then refused to open.
pub fn port_route_of(plan: &LoopbackPlan, local: bool) -> PortRoute {
    match plan {
        // WSL shares this machine's loopback, so its ports are already here
        // under the same number.
        LoopbackPlan::NoForwardNeeded => PortRoute::Direct,
        LoopbackPlan::ForwardOnPane(_) | LoopbackPlan::ForwardOnWorkspace(_) => PortRoute::Forward,
        // No plan and no forwarding: this machine's own ports open, and
        // another machine's do not.
        LoopbackPlan::Direct if local => PortRoute::Direct,
        LoopbackPlan::Direct => PortRoute::Blocked,
    }
}

pub fn loopback_plan(
    enabled: bool,
    workspace: Option<&crate::legacy_terminal::route::PaneWorkspace>,
    remote_kind: Option<lyrel_core::daemon::protocol::RemoteKind>,
    pane_id: u64,
) -> LoopbackPlan {
    if !enabled {
        return LoopbackPlan::Direct;
    }
    if let Some(ws) = workspace {
        if ws.shares_localhost() {
            return LoopbackPlan::NoForwardNeeded;
        }
        if ws.spec.is_none() {
            log::warn!("remote workspace has no connection spec; not forwarding localhost links");
            return LoopbackPlan::Direct;
        }
        return LoopbackPlan::ForwardOnWorkspace(Box::new(ws.clone()));
    }
    match remote_kind {
        Some(lyrel_core::daemon::protocol::RemoteKind::NativeSsh) => {
            LoopbackPlan::ForwardOnPane(pane_id)
        }
        _ => LoopbackPlan::Direct,
    }
}

impl TerminalView {
    /// How forward requests about this pane reach the daemon that owns them —
    /// through the workspace when there is one, and by pane id when there is
    /// not. The Ports list and the port watcher build the same thing.
    pub fn forward_route(&self) -> crate::legacy_terminal::route::ForwardRoute {
        crate::legacy_terminal::route::ForwardRoute::new(self.pane_id, self.workspace.clone())
    }

    fn loopback_plan(&self, cx: &gpui_kit::App) -> LoopbackPlan {
        loopback_plan(
            cx.global::<Config>().ssh_loopback_forward,
            self.workspace.as_ref(),
            self.terminal.remote_context().map(|r| r.kind),
            self.pane_id,
        )
    }

    /// How a loopback port this pane is serving can be reached from here.
    ///
    /// The Ports list asks this about every listener it found, and it is a
    /// different question from "is this pane local": a remote pane's :3000 is
    /// perfectly reachable once a forward exists, and building that forward is
    /// something this app already knows how to do. Answering only "local or
    /// not" is what left the list showing a port it refused to open.
    pub fn port_route(&self, cx: &gpui_kit::App) -> PortRoute {
        port_route_of(&self.loopback_plan(cx), self.host_id().is_local())
    }
}

pub(crate) enum CmdKey {
    Consumed,
    Bubble,
    FallThrough,
}

/// What made a pane ask for a badge probe — the trigger half of the
/// edge/opportunistic/retry transitions in `poll_foreground`. Carried by
/// [`ScmStatusRefreshRequested`] to the shell wiring, which maps it onto the
/// cache's budgets ([`lyrel_ui_base::scm_snapshot::OPPORTUNISTIC_GIT_GAP`] and
/// [`lyrel_ui_base::scm_snapshot::GIT_RETRY_GAP`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GitRefresh {
    Edge,
    Opportunistic,
    /// Nothing happened; the cache just has no answer for this pane's cwd
    /// yet, or the last probe found no repository. Throttled by
    /// [`lyrel_ui_base::scm_snapshot::GIT_RETRY_GAP`].
    Retry,
}

/// The longest command line to put in a confirmation. The shell sends up to
/// 512 bytes; a dialog asking whether to end your work should still read as a
/// sentence.
const BUSY_COMMAND_MAX: usize = 60;

/// Undo the escaping the shell integration applies to an OSC 133;C payload so
/// it cannot break OSC framing: `%` and the four control bytes. Anything else
/// is left exactly as the user typed it.
fn unescape_mark_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let (decoded, width) = match tail.get(..3) {
            Some("%25") => ("%", 3),
            Some("%1B") | Some("%07") | Some("%0D") => ("", 3),
            Some("%0A") => (" ", 3),
            _ => ("%", 1),
        };
        out.push_str(decoded);
        rest = &tail[width..];
    }
    out.push_str(rest);
    out
}

fn clamp_command(cmd: &str) -> String {
    let cmd = cmd.trim();
    match cmd.chars().count() > BUSY_COMMAND_MAX {
        false => cmd.to_string(),
        true => format!(
            "{}…",
            cmd.chars()
                .take(BUSY_COMMAND_MAX)
                .collect::<String>()
                .trim_end()
        ),
    }
}

/// The Windows spelling of a WSL pane's POSIX cwd, for reading rather than
/// writing: the distro's `\\wsl$` share lets local `read_dir` reach the files.
///
/// Everything stays on the share, `/mnt/<drive>` included. Mapping the
/// automount back to the drive letter would list faster, but an absolute
/// word completes against its *cwd's* path prefix (`resolve_dir` keeps the
/// prefix when a rooted word lands on it) — so a drive-spelled cwd would send
/// `ls /etc<Tab>` to `C:\etc` instead of the distro's `/etc`. One prefix,
/// one meaning. A distro name with a path separator cannot name a share.
fn wsl_share_path(distro: &str, posix: &str) -> Option<std::path::PathBuf> {
    if distro.is_empty() || distro.contains(['\\', '/']) {
        return None;
    }
    let rest = posix.strip_prefix('/')?;
    Some(std::path::PathBuf::from(format!(
        r"\\wsl$\{distro}\{}",
        rest.replace('/', "\\")
    )))
}

/// The distro whose `\\wsl$` share holds a pane's filesystem, or `None` when
/// the pane is not a WSL one and Tab belongs to the shell.
///
/// The two kinds of WSL pane are told apart by who reports the distro. A pane
/// that runs `wsl.exe` is tagged by its remote context, and it reaches the
/// distro of whichever machine *hosts* it — so only this machine's panes may
/// take the share; a remote host's same-named distro would list the wrong
/// files. A pane in a WSL workspace is tagged by its workspace target instead,
/// and needs no such check: lyrel reaches those distros by running `wsl.exe`
/// here, so the share is this machine's by construction — even though the
/// pane's host, being the distro's own server, is not `HostId::LOCAL`.
fn wsl_share_distro(
    remote: Option<&lyrel_core::daemon::protocol::RemoteContext>,
    workspace: Option<&crate::legacy_terminal::route::PaneWorkspace>,
    host_is_local: bool,
) -> Option<String> {
    match remote {
        Some(remote) => (remote.kind == lyrel_core::daemon::protocol::RemoteKind::Wsl
            && host_is_local)
            .then(|| remote.target.clone()),
        None => match &workspace?.target {
            lyrel_ui_base::session::RemoteTarget::Wsl { distro } => Some(distro.clone()),
            _ => None,
        },
    }
}

/// The directory the Files panel lists for a pane, spelled so the pane's
/// host can read it — `None` when no spelling can.
///
/// A cwd the host resolves natively is used as-is. Past that, only a pane
/// whose files sit in a WSL distro on this machine has another way in: its
/// POSIX cwd goes through the distro's `\\wsl$` share (#896 — handed to a
/// local `read_dir` raw, `/home/me` is `C:\home\me`, and the panel showed
/// "Could not be read"). A cwd that is already a Windows path came from the
/// Windows side of the pane and is readable as it stands. Anything else — a
/// shell ssh'd onward to a machine lyrel has no link to — has no spelling
/// here, and rooting the tree at it could only list nothing or the wrong
/// machine's files.
fn files_cwd(
    host_cwd: Option<std::path::PathBuf>,
    wsl_distro: Option<&str>,
    cwd: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    if host_cwd.is_some() {
        return host_cwd;
    }
    let distro = wsl_distro?;
    let cwd = cwd?;
    let spelled = cwd.to_string_lossy();
    match spelled.starts_with('/') {
        true => wsl_share_path(distro, &spelled),
        false => Some(cwd),
    }
}

fn fallback_chain(family: &str, configured: &[String]) -> Vec<String> {
    let mut chain = configured.to_vec();
    let mut pin = |name: &str| {
        if family != name && !chain.iter().any(|f| f == name) {
            chain.push(name.to_string());
        }
    };
    for name in lyrel_core::core::config::platform_last_resort_fallbacks() {
        pin(name);
    }
    pin("Hack");
    chain
}

/// Put `chain` on the regular face and on the bold and italic ones.
///
/// Bold and italic never carry a chain of their own — `alt_font` copies theirs
/// off the regular face when they are built — so a rebuild that skipped them
/// would leave two of the three faces resolving against the old chain.
fn apply_fallback_chain(
    chain: Vec<String>,
    font: &mut Font,
    bold: &mut Option<Font>,
    italic: &mut Option<Font>,
) {
    let fallbacks = Some(gpui_kit::FontFallbacks::from_fonts(chain));
    font.fallbacks = fallbacks.clone();
    if let Some(font) = bold {
        font.fallbacks = fallbacks.clone();
    }
    if let Some(font) = italic {
        font.fallbacks = fallbacks;
    }
}

impl TerminalView {
    pub fn from_shell_parts(
        mut parts: ShellParts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        parts.terminal.claim_spawn();
        let mut view = Self::with_terminal(parts.terminal, parts.pane_id, window, cx);
        view.shell_spec = parts.shell_spec;
        view.owner_workspace = parts.owner;
        view.set_workspace(parts.workspace);
        view
    }

    pub fn owner_workspace(&self) -> Option<lyrel_ui_base::session::WorkspaceId> {
        self.owner_workspace
    }

    /// Whether this terminal view currently holds pane input control (#569).
    pub fn is_controlling(&self) -> bool {
        self.terminal.is_controlling()
    }

    /// Explicitly request control takeover on this pane's daemon link (#569).
    pub fn take_control(&mut self, cx: &mut Context<Self>) {
        let allow_write = clipboard::allows_remote_clipboard_write(
            self.workspace.as_ref(),
            self.ssh_spec.as_deref(),
        );
        self.terminal.take_control(allow_write);
        cx.notify();
    }

    pub fn from_native_ssh_parts(
        parts: NativeSshParts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::with_terminal(parts.terminal, parts.pane_id, window, cx);
        if let Some(name) = parts
            .persist
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
        {
            view.default_title = name.to_string();
            view.title = name.to_string();
        }
        view.ssh_spec = Some(parts.persist);
        view.owner_workspace = parts.owner;
        view
    }

    pub fn with_terminal(
        terminal: RemoteTerminal,
        pane_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = cx.global::<Config>();
        let font_family = config.font_family.clone();
        let fallbacks = fallback_chain(&font_family, &config.font_fallbacks);
        let font_size = px(config.font_size);
        let line_height_mul = config.line_height;
        let font_features = config
            .font_features
            .as_ref()
            .map(lyrel_ui_base::config::gpui_font_features);
        let report_mouse = config.mouse_reporting;
        let prompt_editor = config.prompt_editor;
        let agent_activity = super::agent_activity::AgentActivity::new(terminal.reattached());
        let mut font = gpui_kit::font(font_family);
        font.fallbacks = Some(gpui_kit::FontFallbacks::from_fonts(fallbacks.clone()));
        if let Some(features) = &font_features {
            font.features = features.clone();
        }
        let alt_font = |family: &Option<String>| {
            family.as_ref().map(|f| {
                let mut af = gpui_kit::font(f.clone());
                af.fallbacks = Some(gpui_kit::FontFallbacks::from_fonts(fallbacks.clone()));
                if let Some(features) = &font_features {
                    af.features = features.clone();
                }
                af
            })
        };
        let font_bold = alt_font(&config.font_family_bold);
        let font_italic = alt_font(&config.font_family_italic);

        let focus_handle = cx.focus_handle();

        let lifecycle = super::lifecycle::TerminalLifecycle::new(
            &terminal,
            &focus_handle,
            window,
            cx,
            super::lifecycle::LifecycleCallbacks {
                state: |view| &mut view.lifecycle,
                event: Self::handle_event,
                focus: |view, focused, cx| {
                    if focused {
                        view.agent_activity
                            .focused((view.host_id, view.pane_id), cx);
                    } else {
                        view.input.forget_keys();
                        view.input.unmark();
                        view.cancel_pending_link_click();
                    }
                    view.report_focus_change(focused);
                },
                foreground: |view, window, cx| view.poll_foreground(window, cx),
                release_hidden: Self::release_hidden_render_resources,
                deactivate: |view| {
                    view.input.forget_keys();
                    view.cancel_pending_link_click();
                },
                detach: |view| {
                    view.input.forget_keys();
                    view.cancel_pending_link_click();
                    view.grid_snap = None;
                    view.selection_scroll.clear_scrollback();
                    view.terminal.detach_link();
                },
            },
        );

        super::color_scheme::watch(cx);

        window.focus(&focus_handle, cx);

        Self {
            terminal,
            host_id: lyrel_ui_base::host_ops::HostId::LOCAL,
            workspace: None,
            pane_id,
            shell_spec: None,
            owner_workspace: None,
            ssh_spec: None,
            remote_paste: super::paste::RemotePaste::default(),
            remote_upload_next_id: 0,
            remote_uploads: Vec::new(),
            remote_upload_fallback: None,
            draft_submit_epoch: 0,
            composer_submit_epoch: 0,
            pty_input_epoch: 0,
            remote_clipboard_write_in_flight: None,
            remote_clipboard_write_generation: 0,
            focus_handle,
            reading_focus: cx.focus_handle().tab_stop(true),
            reading_obstruction: std::rc::Rc::new(std::cell::Cell::new(px(0.))),
            lifecycle,
            font,
            font_bold,
            font_italic,
            font_features,
            font_size,
            line_height_mul,
            cell_width: px(8.),
            line_height: px(17.),
            grid_slack: px(0.),
            grid_buf: Vec::new(),
            grid_snap: None,
            frame: FrameFacts::default(),
            grid_retry: None,
            selection_scroll: super::selection_scroll::SelectionScroll::default(),
            color_scheme_bg: super::palette::hsla_to_rgb(cx.theme().background),
            title: DEFAULT_TITLE.to_string(),
            pending_title: None,
            title_contract_reported: false,
            default_title: DEFAULT_TITLE.to_string(),
            relink_abandoned: false,
            relink_inflight: false,
            last_mouse_cell: None,
            reported_mouse_buttons: 0,
            cell_geom: None,
            report_mouse,
            links: LinkInteraction::default(),
            pending_link_click_window: None,
            scroll_handle: TerminalScrollHandle::default(),
            search: TerminalSearch::default(),
            dim: 1.,
            composer: None,
            composer_focused: false,
            bell_flash: false,
            bell_epoch: 0,
            last_at_prompt: false,
            running_since: None,
            running_title: String::new(),
            running_agent: None,
            agent_activity,
            git_status_cwd: None,
            git_prompt_cycle: 0,
            input: super::prompt_input::PromptInput::new(prompt_editor),
            history: TerminalHistory::new(),
            native_history_seed_pending: false,
            pane_history_seed: None,
            completion: TerminalCompletion::default(),
            integration_notice: None,
            integration_notice_shown: false,
            created_at: std::time::Instant::now(),
        }
    }

    pub fn cursor_visible(&self) -> bool {
        self.lifecycle.cursor_visible()
    }

    /// Drop rebuildable per-frame render buffers (`grid_buf`, `grid_snap`, and
    /// any pending `grid_retry`) while this pane is hidden. Rebuilt lazily on
    /// the next visible paint. Never calls `cx.notify()`, preserving
    /// hidden-pane output notification gating.
    pub fn release_hidden_render_resources(&mut self) {
        if self.grid_snap.is_some() {
            self.grid_snap = None;
        }
        if !self.grid_buf.is_empty() || self.grid_buf.capacity() > 0 {
            self.grid_buf.clear();
            self.grid_buf.shrink_to_fit();
        }
        if self.grid_retry.is_some() {
            self.grid_retry = None;
        }
    }

    pub fn show_cursor(&mut self) {
        self.lifecycle.show_cursor();
    }

    pub fn set_grid_size(
        &mut self,
        cols: usize,
        rows: usize,
        cell_width: Pixels,
        line_height: Pixels,
        scale: f32,
        cx: &mut Context<Self>,
    ) {
        // A column change reflows every wrapped line, and a match point is an
        // absolute (line, column) against the width it was scanned at — so
        // the highlights keep washing the *old* positions until something
        // rescans. Output rescans them (`Wakeup` → refresh), but a quiet
        // local pane has no output coming: without this the drift outlasts
        // the resize indefinitely (#586). Rescan with the output path's
        // discipline — it keeps the selection and never scrolls. Rows alone
        // reflow nothing, so a height-only drag stays cheap.
        let cols_changed = cols != self.terminal.size().cols;
        if (cols, rows) != (self.terminal.size().cols, self.terminal.size().rows) {
            self.links.invalidate_geometry();
            let term = self.terminal.term.lock();
            self.selection_scroll
                .prepare_resize(&term, &self.terminal, cols, rows);
        }
        self.cell_width = cell_width;
        self.line_height = line_height;
        // Report the cell size to the child in *device* pixels (logical × display
        // scale), so `ws_xpixel`/`ws_ypixel` describe the real framebuffer. A
        // pixel-aware program like terminal-browser renders its frame at that
        // native resolution; painted back into logical-pixel bounds, gpui blits
        // it ~1:1 on the framebuffer instead of upscaling a half-resolution
        // bitmap (which looked soft and magnified on Retina). This is what
        // kitty/ghostty report. `self.cell_width` stays logical — glyph layout
        // and mouse mapping work in logical pixels.
        let scale = if scale.is_finite() && scale > 0. {
            scale
        } else {
            1.
        };
        if self.terminal.resize(
            TermSize::new(cols, rows),
            (cell_width.as_f32() * scale).round().max(1.) as u16,
            (line_height.as_f32() * scale).round().max(1.) as u16,
        ) {
            self.retry_grid_when_available(cx);
        }
        if self
            .selection_scroll
            .reading
            .as_ref()
            .is_some_and(|reading| reading.relocating())
        {
            let grid = self.terminal.term.clone();
            if let Some(mut term) = grid.try_lock() {
                self.selection_scroll
                    .sync_reading(&mut term, &self.terminal);
            } else {
                self.retry_grid_when_available(cx);
            }
        }
        if cols_changed && self.search.is_open() {
            self.refresh_matches_after_output(cx);
        }
    }

    pub fn cwd(&self) -> Option<std::path::PathBuf> {
        self.terminal.foreground_cwd()
    }

    /// The title this pane is showing, or `None` while it is still answering
    /// to the app's own name — see [`stated_title`]. The label ladder reads
    /// this where the machine tree reads
    /// [`PaneRecord::osc_title`](lyrel_core::core::machine::PaneRecord::osc_title),
    /// which is what lets the tab strip and the switcher name a tab the same
    /// way.
    pub fn stated_title(&self) -> Option<&str> {
        stated_title(&self.title)
    }

    /// Seed a title recovered from native history while the pane still shows
    /// its placeholder or a stale shell executable title. A real native title
    /// that arrived during preparation is never overwritten by this fallback.
    pub fn seed_session_title(&mut self, title: &str, cx: &mut Context<Self>) {
        let title = title.trim();
        if title.is_empty()
            || (self.stated_title().is_some()
                && !lyrel_core::core::tab_view::is_shell_program_title(&self.title))
        {
            return;
        }
        self.pending_title = None;
        self.title = title.to_owned();
        cx.notify();
    }

    /// The title waiting for the settle timer — `Some` between the OSC 2
    /// arriving from the PTY and the virtual/wall-clock `TITLE_SETTLE` firing.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pending_title(&self) -> Option<&str> {
        self.pending_title.as_deref()
    }

    /// Sets how opaque the pane wants this terminal painted; the pane leaf
    /// calls this every frame while rendering, and the terminal element
    /// blends its colours toward the window background during paint (see
    /// [`Self::dim`] for why that beats an element-opacity style). The
    /// element resets the value to 1.0 at the end of every paint, so a
    /// render site that forgets to set it gets full brightness next frame —
    /// never a stale dim.
    pub fn set_dim(&mut self, dim: f32) {
        self.dim = dim;
    }

    pub fn remote_context(&self) -> Option<RemoteContext> {
        self.terminal.remote_context()
    }

    pub fn local_cwd(&self) -> Option<std::path::PathBuf> {
        self.paths_are_local().then(|| self.cwd())?
    }

    fn paths_are_local(&self) -> bool {
        self.remote_context().is_none() && self.host_id.is_local()
    }

    /// The directory a `~` in this pane's paths stands for, for anything that
    /// draws one of them shortened.
    ///
    /// The pane's own host answers, never this machine on its behalf (#580).
    /// A shell that has ssh'd somewhere gets no answer at all: the paths it
    /// reports are on a third machine lyrel has no link to, and neither this
    /// laptop's home nor the pane host's describes it — the same reason #568
    /// stopped resolving file links in those panes.
    pub fn display_home(&self, cx: &gpui_kit::App) -> Option<std::path::PathBuf> {
        match self.remote_context().is_some() {
            true => None,
            false => lyrel_ui_base::desktop_lookups::home_for_host(cx, self.host_id),
        }
    }

    pub fn spawnable_cwd(&self) -> Option<std::path::PathBuf> {
        self.remote_context().is_none().then(|| self.cwd())?
    }

    pub fn host(&self, cx: &gpui_kit::App) -> Option<lyrel_ui_base::host_ops::SharedHost> {
        lyrel_ui_base::host_registry::HostRegistry::lookup(cx, self.host_id)
    }

    pub fn host_id(&self) -> lyrel_ui_base::host_ops::HostId {
        self.host_id
    }

    pub fn is_native_ssh(&self) -> bool {
        self.remote_context()
            .is_some_and(|ctx| ctx.kind == lyrel_core::daemon::protocol::RemoteKind::NativeSsh)
    }

    /// The host that owns file links opened from this pane.
    ///
    /// For Native SSH panes, file links resolve and open over the pane's
    /// `SftpHost` rather than the local workspace host.
    pub fn link_host_id(&self) -> lyrel_ui_base::host_ops::HostId {
        if self.is_native_ssh() {
            let route = crate::legacy_terminal::route::SftpRoute::new(self.pane_id, self.workspace.clone());
            lyrel_ui_base::host_ops::HostId::from_connection_key(&route.connection_key())
        } else {
            self.host_id
        }
    }

    pub fn owns_link_host(&self, host_id: lyrel_ui_base::host_ops::HostId) -> bool {
        host_id == self.host_id || host_id == self.link_host_id()
    }

    pub(super) fn link_host(
        &self,
        cx: &mut gpui_kit::App,
    ) -> Option<lyrel_ui_base::host_ops::SharedHost> {
        if self.is_native_ssh() {
            let route = crate::legacy_terminal::route::SftpRoute::new(self.pane_id, self.workspace.clone());
            let id = lyrel_ui_base::host_ops::HostId::from_connection_key(&route.connection_key());
            return Some(
                lyrel_ui_base::host_registry::HostRegistry::lookup(cx, id).unwrap_or_else(|| {
                    let host: lyrel_ui_base::host_ops::SharedHost =
                        std::sync::Arc::new(crate::legacy_terminal::sftp_host::SftpHost::new(route));
                    lyrel_ui_base::host_registry::HostRegistry::insert(cx, host.clone());
                    host
                }),
            );
        }
        self.host(cx)
    }

    pub(super) fn local_wsl_distro(&self) -> Option<String> {
        self.host_id.is_local().then(|| {
            wsl_share_distro(
                self.remote_context().as_ref(),
                self.workspace.as_ref(),
                true,
            )
        })?
    }

    pub fn workspace(&self) -> Option<&crate::legacy_terminal::route::PaneWorkspace> {
        self.workspace.as_ref()
    }

    pub fn set_workspace(&mut self, workspace: Option<crate::legacy_terminal::route::PaneWorkspace>) {
        self.host_id = workspace
            .as_ref()
            .map_or(lyrel_ui_base::host_ops::HostId::LOCAL, |w| {
                w.target.host_id()
            });
        // The pane answers to its workspace's name from here on: untitled tabs
        // show it, and a dead link's "— disconnected" suffix hangs off it
        // instead of the bare app name.
        if let Some(label) = workspace.as_ref().and_then(|w| w.label.clone()) {
            if self.title == self.default_title {
                self.title = label.clone();
            }
            self.default_title = label;
        }
        self.workspace = workspace;
        self.links.invalidate_geometry();
    }

    pub fn pane_route(&self) -> crate::legacy_terminal::route::PaneRoute {
        crate::legacy_terminal::route::PaneRoute::for_workspace(self.workspace.as_ref())
    }

    fn accepts_input(&self, cx: &gpui_kit::App) -> bool {
        // A local pane has no `PaneWorkspace`, but the window that owns it can
        // still have been taken over by a remote client.
        let Some(ws) = self
            .workspace()
            .map(|w| w.workspace)
            .or(self.owner_workspace)
        else {
            return true;
        };
        lyrel_ui_base::desktop_lookups::accepts_input(cx, ws)
    }

    pub fn relink_plan(&self) -> (u64, TermSize, u16, u16) {
        (
            self.pane_id,
            self.terminal.size(),
            self.cell_width.as_f32().round() as u16,
            self.line_height.as_f32().round() as u16,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn adopt_relink(
        &mut self,
        stream: lyrel_core::daemon::transport::Stream,
        buffered: Vec<u8>,
        route: &crate::legacy_terminal::route::PaneRoute,
        layout: RelinkLayout,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        self.adopt_relink_with_version(stream, buffered, route, layout, None, cx)
    }

    pub fn adopt_relink_with_version(
        &mut self,
        stream: lyrel_core::daemon::transport::Stream,
        buffered: Vec<u8>,
        route: &crate::legacy_terminal::route::PaneRoute,
        layout: RelinkLayout,
        version: Option<lyrel_core::daemon::protocol::DaemonVersion>,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        self.input.forget_keys();
        self.remote_clipboard_write_generation =
            self.remote_clipboard_write_generation.wrapping_add(1);
        self.remote_clipboard_write_in_flight = None;
        self.terminal
            .adopt_relink_with_version(stream, buffered, route, layout, version)?;
        self.grid_snap = None;
        self.grid_buf.clear();
        self.selection_scroll.clear_presented();
        self.selection_scroll.clear_scrollback();
        self.relink_abandoned = false;
        self.relink_inflight = false;
        self.title = self.default_title.clone();
        cx.notify();
        Ok(())
    }

    pub fn detach_link(&mut self, cx: &mut Context<Self>) {
        self.terminal.detach_link();
        cx.notify();
    }

    pub fn host_cwd(&self) -> Option<std::path::PathBuf> {
        self.cwd_is_on_host().then(|| self.cwd())?
    }

    fn cwd_is_on_host(&self) -> bool {
        cwd_is_on_host(self.remote_context().as_ref())
    }

    pub fn agent(&self) -> Option<lyrel_core::core::cli_agent::CLIAgent> {
        self.terminal.foreground_agent()
    }

    pub fn agent_session(&self) -> Option<lyrel_core::core::cli_agent::AgentSessionState> {
        self.terminal.agent_session()
    }

    pub fn progress(&self) -> Option<lyrel_core::daemon::protocol::PaneProgress> {
        self.terminal.progress()
    }

    pub fn with_program_status<R>(
        &self,
        read: impl FnOnce(&lyrel_core::core::program_status::ProgramStatusClient) -> R,
    ) -> R {
        self.terminal.with_program_status(read)
    }

    /// What this pane is in the middle of, when it can say so. `None` means
    /// either nothing is running or the shell never told us — and a terminal
    /// that guessed would raise this question on every single close.
    pub fn busy(&self) -> Option<PaneBusy> {
        use lyrel_core::core::cli_agent::AgentStatus;
        // `Done` is the opposite of busy: the turn is over, and the badge
        // saying so is exactly what sends a reader to close the tab. Only a
        // turn still in flight — running, or stopped on a question — is work
        // that closing would cut short.
        if let Some(agent) = self.agent()
            && self
                .agent_session()
                .is_some_and(|s| matches!(s.status, AgentStatus::Working | AgentStatus::Waiting))
        {
            return Some(PaneBusy::Agent(agent.display_name()));
        }
        // Without shell integration `at_prompt` is permanently false, so
        // `running_since` is permanently Some. Only trust it when the shell is
        // actually reporting.
        if !self.terminal.shell_active() {
            return None;
        }
        self.running_since?;
        // Prefer what the shell said it was running. `running_title` is only
        // the window title as it stood when the command began, and a prompt
        // that titles by directory — a very common setup — made this ask
        // "lyrel is still running. Closing ends it." about a folder. The
        // OSC 133;C mark carries the submitted line itself.
        let named = Some(clamp_command(&unescape_mark_text(
            &self.terminal.running_command(),
        )))
        .filter(|t| !t.is_empty());
        Some(PaneBusy::Command(match named {
            Some(cmd) => cmd,
            None => match self.running_title.trim().is_empty() {
                true => self.title.clone(),
                false => self.running_title.clone(),
            },
        }))
    }

    /// Whether this pane is a verified idle Shell that history restoration
    /// may reuse: the shell integration reports a live prompt, nothing runs
    /// in the pane, no agent owns it, and no unsubmitted input sits on the
    /// line. Anything less certain — a program in flight, a TUI on the
    /// alternate screen, no integration reporting, keys the typeahead still
    /// owes, text the local prompt editor is still holding — reads as "not
    /// idle", and the caller opens a new pane instead of typing into this
    /// one.
    pub fn idle_shell_ready_for_reuse(&self) -> bool {
        if self.terminal.exited
            || self.agent().is_some()
            || self.busy().is_some()
            || self.on_alt_screen()
        {
            return false;
        }
        self.terminal.at_prompt() && !self.has_pending_prompt_input()
    }

    /// Whether `Go to Directory…` may `cd` in place in this pane (#574).
    ///
    /// True ONLY when:
    /// - this pane belongs to `target_host` (and, for local targets, is not a
    ///   nested SSH/WSL session);
    /// - the pane accepts input and the shell is confirmed idle at a live
    ///   prompt (no foreground program/agent, not on alternate screen);
    /// - the input line is confirmed empty (inline prompt editor owns the
    ///   prompt with no draft text, no pending typeahead, no IME preedit, and
    ///   no open agent composer).
    pub fn can_cd_in_place(&self, target_host: lyrel_ui_base::host_ops::HostId, cx: &App) -> bool {
        if self.host_id != target_host {
            return false;
        }
        if target_host.is_local() && (self.remote_context().is_some() || self.ssh_spec().is_some())
        {
            return false;
        }
        if !self.accepts_input(cx) {
            return false;
        }
        if !self.idle_shell_ready_for_reuse() {
            return false;
        }
        if self.input.shell_owns_prompt(&self.terminal) {
            return false;
        }
        if !self.input.marked().is_empty() || self.composer_takes_files() {
            return false;
        }
        true
    }

    pub fn agent_result_unread(&self) -> bool {
        self.agent_activity.unread()
    }

    /// Whether the shell's line holds anything unsubmitted — typed text or a
    /// taint the typeahead still owes a wipe for, or text the local prompt
    /// editor is still holding (its bytes may not have reached the shell
    /// yet, but they belong to the user's line, not to a restorer). Read by
    /// history restoration before a pane is reused; held input belongs to
    /// the user and is preserved by leaving the pane alone.
    pub fn has_pending_prompt_input(&self) -> bool {
        self.input.has_pending_typeahead()
            || (self.input.enabled() && !self.input.editor().text().is_empty())
    }

    pub fn mark_agent_result_unread(&mut self, refocus_incoming: bool, cx: &mut App) {
        self.agent_activity
            .mark_unread((self.host_id, self.pane_id), refocus_incoming, cx);
    }

    pub fn git_status(&self, cx: &App) -> Option<lyrel_core::core::git::GitStatus> {
        let cwd = self.git_status_cwd.as_ref()?;
        lyrel_ui_base::scm_snapshot::badge_status(cx, self.host_id, cwd)
    }

    pub fn git_status_cwd(&self) -> Option<&std::path::Path> {
        self.git_status_cwd.as_deref()
    }

    /// Whether the pane is on screen. The SCM root-recheck landing asks this
    /// before it follows a changed answer with a badge probe, matching the
    /// pane-side gate that only emits the recheck while displayed.
    pub fn scm_displayed(&self) -> bool {
        self.lifecycle.is_displayed()
    }

    /// Retry unknown and negative repo answers. A transient discovery failure
    /// must not leave an idle pane in Ungrouped until it moves or restarts.
    ///
    /// Read-only on purpose: this runs on every poll tick, and the cache is a
    /// global whose every mutable touch redraws the window — while a probe is
    /// in flight or throttled, the answer has to be "no" at no cost.
    fn git_retry_due(&self, cx: &App) -> bool {
        let Some(cwd) = self.git_status_cwd.as_deref() else {
            return false;
        };
        lyrel_ui_base::scm_snapshot::retry_due(cx, self.host_id, cwd)
    }

    /// Ask the shell to revalidate which repository owns this cwd — see
    /// [`ScmRootRecheckRequested`]. Emission is gated exactly the way the
    /// in-place claim used to gate: displayed panes only, a host that
    /// answers, and the cache's own due check first, so a quiet pane pays
    /// nothing and the controller claims at most one check per gap.
    fn recheck_git_root(&self, cx: &mut Context<Self>) {
        if !self.lifecycle.is_displayed() {
            return;
        }
        let Some(cwd) = self.git_status_cwd.as_deref() else {
            return;
        };
        if self.host(cx).is_none_or(|host| !host.is_connected()) {
            return;
        }
        let id = self.host_id;
        if !lyrel_ui_base::scm_snapshot::root_recheck_due(cx, id, cwd) {
            return;
        }
        cx.emit(ScmRootRecheckRequested {
            host_id: id,
            cwd: cwd.to_path_buf(),
        });
    }

    /// Plant the cwd the git-status poll would have found. For tests that
    /// need a pane to look like it is sitting somewhere known — a real poll
    /// needs a live shell reporting a directory, which a quiet test pane has
    /// no way to do.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_git_status_cwd_for_test(&mut self, cwd: Option<std::path::PathBuf>) {
        if self.git_status_cwd != cwd {
            self.links.invalidate_geometry();
        }
        self.git_status_cwd = cwd;
    }

    /// The directory this pane's *work* is happening in — what every panel
    /// that answers "where am I?" should show.
    ///
    /// [`Self::cwd`] is the kernel's idea: the cwd of the foreground process.
    /// That is right for a shell, and wrong for a coding agent, because an
    /// agent moving into a git worktree does not `chdir` — the `claude`
    /// process stays where it was launched while the session works somewhere
    /// else entirely. The hook stream carries the agent's own cwd for exactly
    /// this reason (`AgentSessionState::cwd`), and the git-status poll already
    /// folds the two together into `git_status_cwd`; this reads that result
    /// back out under a name that doesn't imply it's only about git.
    ///
    /// `git_status_cwd` is only ever set for a pane whose paths belong to its
    /// host, so the fallback here is what decides that: this one takes any
    /// cwd, [`Self::effective_host_cwd`] takes only one the host can resolve.
    pub fn effective_cwd(&self) -> Option<std::path::PathBuf> {
        self.git_status_cwd.clone().or_else(|| self.cwd())
    }

    /// [`Self::effective_cwd`], restricted to paths the pane's host can act
    /// on — for callers that will hand the result to a `Host` call.
    pub fn effective_host_cwd(&self) -> Option<std::path::PathBuf> {
        self.git_status_cwd.clone().or_else(|| self.host_cwd())
    }

    /// The directory the Files panel roots its tree at — see [`files_cwd`].
    ///
    /// Follows a coding agent the way [`Self::effective_cwd`] does. A WSL
    /// pane gets no `git_status_cwd` (its paths are not its host's), so the
    /// agent's own cwd is read here directly before the shell's.
    pub fn files_cwd(&self) -> Option<std::path::PathBuf> {
        let distro = wsl_share_distro(
            self.terminal.remote_context().as_ref(),
            self.workspace.as_ref(),
            self.host_id.is_local(),
        );
        let cwd = self
            .terminal
            .agent_session()
            .and_then(|s| s.cwd)
            .or_else(|| self.cwd());
        files_cwd(self.effective_host_cwd(), distro.as_deref(), cwd)
    }

    pub fn refresh_git_status_now(&mut self, cx: &mut Context<Self>) {
        let cwd = self.git_status_cwd.clone();
        if cwd.is_some() {
            self.refresh_git_status(cwd, GitRefresh::Opportunistic, cx);
        }
    }

    pub fn selection_text(&self) -> Option<String> {
        self.visible_selection_text()
            .filter(|text| !text.trim().is_empty())
    }

    fn holds_presented_grid(&self) -> bool {
        if self.selection_scroll.reading.is_some() {
            return true;
        }
        self.terminal.term.lock().synchronized_output()
            || self.grid_snap.as_ref().is_some_and(|snap| snap.held)
    }

    fn presented_grid(&self) -> Option<super::presentation::PresentedGrid<'_>> {
        if let Some(reading) = self.selection_scroll.reading.as_ref() {
            return Some(super::presentation::PresentedGrid::reading(reading));
        }
        let geom = self.cell_geom?;
        let offset = self
            .grid_snap
            .as_ref()
            .map_or(0, |snap| snap.display_offset);
        Some(super::presentation::PresentedGrid::new(
            &self.grid_buf,
            geom.cols,
            offset,
        ))
    }

    fn visible_selection_text(&self) -> Option<String> {
        if self.selection_scroll.reading.is_some() {
            return self.selection_scroll.reading_selection_text();
        }
        let term = self.terminal.term.lock();
        if term.synchronized_output()
            || self.grid_snap.as_ref().is_some_and(|snap| snap.held)
            || self.selection_scroll.has_presented()
        {
            let lines = self
                .grid_snap
                .as_ref()
                .is_some_and(|snap| snap.selection_is_lines);
            return self.presented_grid()?.selected_text(lines);
        }
        term.selection_to_string()
    }

    fn set_presented_selection(&mut self, selected: bool) {
        self.frame.has_selection = selected;
        if let Some(snap) = self.grid_snap.as_mut() {
            snap.any_selected = selected;
            snap.selection_is_lines &= selected;
        }
    }

    fn clear_visible_selection(&mut self) {
        self.terminal.term.lock().selection = None;
        self.selection_scroll.clear_presented();
        for cell in &mut self.grid_buf {
            cell.selected = false;
        }
        self.set_presented_selection(false);
    }

    pub fn send_agent_prompt(&self, prompt: &str) {
        self.terminal
            .write(lyrel_core::core::agent_prompt::submit_bytes(prompt));
    }

    /// Why this pane cannot receive an agent prompt right now, or `None`.
    ///
    /// A preview's explicit share is addressed to a remembered pane id; the
    /// id alone is not enough. The pane may have exited, its Host link may be
    /// down, or another client may be driving the workspace (#393). Checking
    /// here keeps the caller from reporting a share the pane never saw.
    pub fn agent_prompt_error(&self, cx: &App) -> Option<AgentPromptError> {
        if self.terminal.exited || self.terminal.child_exited() {
            return Some(AgentPromptError::Exited);
        }
        if self.host(cx).is_none_or(|host| !host.is_connected()) {
            return Some(AgentPromptError::HostDisconnected);
        }
        if !self.accepts_input(cx) {
            return Some(AgentPromptError::Locked);
        }
        None
    }

    /// Delivers one prompt only after [`Self::agent_prompt_error`] agrees
    /// the pane can take it. Ordinary input paths keep using
    /// [`Self::send_agent_prompt`] directly.
    pub fn deliver_agent_prompt(&self, prompt: &str, cx: &App) -> Result<(), AgentPromptError> {
        match self.agent_prompt_error(cx) {
            Some(error) => Err(error),
            None => {
                self.send_agent_prompt(prompt);
                Ok(())
            }
        }
    }

    pub fn run_command_line(&self, cmd: &str) {
        let bracketed = self
            .terminal
            .term
            .lock()
            .mode()
            .contains(Mode::BRACKETED_PASTE);
        self.terminal
            .write(super::prompt_input::bytes::submit_bytes(
                cmd, bracketed, false,
            ));
    }
}

/// Build a `cd` command line for `dir` using the target shell's quoting rules.
///
/// When `shell_program` is unknown (`None`), falls back to the target Host's
/// path convention (`windows_paths`) rather than the local desktop OS, so a
/// Windows desktop talking to a POSIX remote host still uses POSIX quoting.
pub fn cd_command_for_directory(
    dir: &std::path::Path,
    shell_program: Option<&str>,
    windows_paths: bool,
) -> String {
    let raw = dir.to_string_lossy();
    let effective_shell = shell_program.or(Some(if windows_paths { "pwsh" } else { "sh" }));
    let quoting = lyrel_core::core::shell_quote::quoting_for(effective_shell);
    let quoted = lyrel_core::core::shell_quote::quote_for_shell(&raw, effective_shell);
    match quoting {
        lyrel_core::core::shell_quote::Quoting::Cmd => format!("cd /d {quoted}"),
        _ => format!("cd {quoted}"),
    }
}

impl TerminalView {
    pub fn shell_spec(&self) -> Option<ShellSpec> {
        self.shell_spec.clone()
    }

    /// The shell this pane is running, for deciding what a line typed into it may
    /// use. A pane spawned without an explicit shell got the configured one or,
    /// failing that, the login shell — but only a local pane got this machine's;
    /// a workspace pane's default lives on its host, so it stays unknown.
    pub fn pane_shell_program(&self, cx: &App) -> Option<String> {
        if let Some(spec) = self.shell_spec() {
            return Some(spec.program);
        }
        if self.workspace().is_some()
            || self.ssh_spec().is_some()
            || self.remote_context().is_some()
        {
            return None;
        }
        Some(match &cx.global::<Config>().shell {
            Some(shell) if !shell.program.trim().is_empty() => shell.program.clone(),
            _ => lyrel_core::core::shells::login_shell(),
        })
    }

    /// The shell binary this pane is running, for the path-quoting rules.
    ///
    /// `None` before the pane has resolved one, which [`lyrel_core::core::shell_quote::quote_for_shell`]
    /// answers from the platform — PowerShell on Windows, POSIX elsewhere.
    /// The one pane that guess is wrong for is a cmd.exe pane that has not
    /// reported in yet.
    pub fn shell_program(&self) -> Option<String> {
        self.shell_spec.as_ref().map(|s| s.program.clone())
    }

    pub fn ssh_spec(&self) -> Option<Box<lyrel_core::daemon::protocol::NativeSshSpec>> {
        self.ssh_spec.clone()
    }

    pub fn restore_unsupported(&self) -> Option<&crate::legacy_terminal::remote::handshake::RestoreUnsupported> {
        self.terminal.restore_unsupported()
    }

    pub fn set_restored_ssh_spec(
        &mut self,
        spec: Option<Box<lyrel_core::daemon::protocol::NativeSshSpec>>,
    ) {
        self.ssh_spec = spec;
    }

    pub fn ssh_phase(&self) -> Option<lyrel_core::daemon::protocol::SshPhase> {
        self.terminal.ssh_phase()
    }

    pub fn ssh_disconnected(&self) -> bool {
        self.ssh_spec.is_some() && self.terminal.exited
    }

    /// Whether this pane is a workspace pane whose link died under it — the
    /// far-end session should still be alive, so the link supervisor keeps
    /// asking for it back. A child that exited is over, not disconnected, and
    /// a pane whose machine already refused the relink is past asking.
    pub fn wants_relink(&self) -> bool {
        self.workspace.is_some()
            && self.terminal.exited
            && !self.terminal.child_exited()
            && !self.relink_abandoned
            && !self.relink_inflight
    }

    /// Claims this pane for one relink attempt. Every path that dials for a
    /// pane calls this first, so the other paths leave it alone until the
    /// attempt reports back through `relink_settled` or `adopt_relink`.
    pub fn mark_relinking(&mut self) {
        self.relink_inflight = true;
    }

    /// Releases the claim `mark_relinking` took, for the attempts that end
    /// without a stream to adopt. A pane freed this way is up for asking
    /// again on the next sweep.
    pub fn relink_settled(&mut self) {
        self.relink_inflight = false;
    }

    /// Records that this pane's machine refused to give the pane back — it is
    /// gone at the far end — so the link supervisor stops asking. The pane
    /// keeps its disconnected face; only the retrying stops.
    pub fn abandon_relink(&mut self) {
        self.relink_abandoned = true;
        self.relink_inflight = false;
    }

    fn has_selection(&self) -> bool {
        if self.selection_scroll.has_presented() {
            return true;
        }
        let term = self.terminal.term.lock();
        if term.synchronized_output() || self.grid_snap.as_ref().is_some_and(|snap| snap.held) {
            return self
                .grid_snap
                .as_ref()
                .is_some_and(|snap| snap.any_selected);
        }
        term.selection.is_some()
    }

    /// Whether *this frame* draws a selection. The grid half comes from
    /// [`Self::sync_frame_facts`] rather than the terminal, which is what keeps
    /// the draw off the lock; a selection that appears while the reader holds
    /// it is drawn one frame later.
    fn any_selection(&self) -> bool {
        self.frame.has_selection
            || (self.frame_input_active() && self.input.editor().selected_text().is_some())
    }

    fn jump_to_prompt(&mut self) {
        let mut term = self.terminal.term.lock();
        self.selection_scroll.jump_to_prompt(&mut term);
        drop(term);
        if self.selection_scroll.has_presented()
            || self
                .grid_snap
                .as_ref()
                .is_some_and(|snap| snap.held && snap.any_selected)
        {
            self.selection_scroll.clear_presented();
            for cell in &mut self.grid_buf {
                cell.selected = false;
            }
            self.set_presented_selection(false);
        }
        self.terminal.viewport_reporter().report();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let term = self
            .selection_scroll
            .reading
            .is_none()
            .then(|| self.terminal.term.lock());
        if self.selection_scroll.reading.is_some()
            || term.as_ref().is_some_and(|term| term.synchronized_output())
            || self.grid_snap.as_ref().is_some_and(|snap| snap.held)
        {
            drop(term);
            let selected = self
                .selection_scroll
                .select_all_presented(&mut self.grid_buf);
            self.set_presented_selection(selected);
            if let Some(snap) = self.grid_snap.as_mut() {
                snap.selection_is_lines = false;
            }
            cx.notify();
            return;
        }
        let mut term = term.unwrap();
        self.selection_scroll.select_all(&mut term);
        drop(term);
        cx.notify();
    }

    pub fn mouse_mode(&self) -> bool {
        self.report_mouse
            && self
                .terminal
                .term
                .lock()
                .mode()
                .intersects(Mode::MOUSE_MODE)
    }

    pub fn frame_mouse_mode(&self) -> bool {
        self.report_mouse && self.frame.mouse_mode
    }

    /// The pointer shape this pane's terminal content advertises, or `None`
    /// to leave the platform default where lyrel's policy sets nothing.
    ///
    /// Priority is lyrel's own interaction first — a text selection in
    /// flight and an armed link gesture both answer before the
    /// application — then the application's OSC 22 claim on this pane's
    /// content, then the normal terminal policy: an I-beam over selectable
    /// text, and nothing at all while the application watches the mouse
    /// itself.
    pub fn content_cursor(&self) -> Option<gpui_kit::CursorStyle> {
        if self.selection_scroll.is_selecting() {
            return Some(gpui_kit::CursorStyle::IBeam);
        }
        if self.links.hovered().is_some_and(|link| link.is_armed()) {
            return Some(gpui_kit::CursorStyle::PointingHand);
        }
        if let Some(claimed) = self.terminal.presentation_facts().pointer {
            return Some(claimed);
        }
        (!self.frame_mouse_mode()).then_some(gpui_kit::CursorStyle::IBeam)
    }

    fn write_mouse(
        &self,
        base: u8,
        mods: &Modifiers,
        col: usize,
        row: usize,
        pressed: bool,
    ) -> bool {
        let encoding = {
            let mode = self.terminal.term.lock().mode();
            if mode.contains(Mode::SGR_MOUSE) {
                MouseEncoding::Sgr
            } else if mode.contains(Mode::UTF8_MOUSE) {
                MouseEncoding::Utf8
            } else {
                MouseEncoding::Legacy
            }
        };
        if let Some(msg) = encode_mouse(encoding, base, mods, col, row, pressed) {
            self.terminal.write(msg);
            true
        } else {
            false
        }
    }

    pub fn mouse_press(&mut self, button: MouseButton, col: usize, row: usize, mods: &Modifiers) {
        let base = match button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
            _ => return,
        };
        self.last_mouse_cell = Some((col, row));
        let mask = 1 << base;
        if self.write_mouse(base, mods, col, row, true) {
            self.reported_mouse_buttons |= mask;
        } else {
            self.reported_mouse_buttons &= !mask;
        }
    }

    pub fn mouse_release(&mut self, button: MouseButton, col: usize, row: usize, mods: &Modifiers) {
        let base = match button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
            _ => return,
        };
        let mask = 1 << base;
        if self.reported_mouse_buttons & mask == 0 {
            return;
        }
        self.reported_mouse_buttons &= !mask;
        self.write_mouse(base, mods, col, row, false);
    }

    pub fn mouse_drag(&mut self, button: MouseButton, col: usize, row: usize, mods: &Modifiers) {
        let base = match button {
            MouseButton::Left => 32,
            MouseButton::Middle => 33,
            MouseButton::Right => 34,
            _ => return,
        };
        if self.reported_mouse_buttons & (1 << (base - 32)) == 0
            || self.last_mouse_cell == Some((col, row))
        {
            return;
        }
        let wants = self.report_mouse
            && self
                .terminal
                .term
                .lock()
                .mode()
                .intersects(Mode::MOUSE_DRAG | Mode::MOUSE_MOTION);
        if !wants {
            return;
        }
        self.last_mouse_cell = Some((col, row));
        self.write_mouse(base, mods, col, row, true);
    }

    /// A release may have gone to another window. A buttonless move proves
    /// that none of our reported presses still owns the pointer.
    pub fn drop_mouse_grab(&mut self) {
        self.reported_mouse_buttons = 0;
    }

    pub fn mouse_motion(&mut self, col: usize, row: usize, mods: &Modifiers) {
        if self.last_mouse_cell == Some((col, row)) {
            return;
        }
        if !self.report_mouse
            || !self
                .terminal
                .term
                .lock()
                .mode()
                .contains(Mode::MOUSE_MOTION)
        {
            return;
        }
        self.last_mouse_cell = Some((col, row));
        self.write_mouse(35, mods, col, row, true);
    }

    /// `at` is the cell under the pointer when the wheel turned. A wheel
    /// report has to say where it happened — tmux scrolls the pane under the
    /// pointer, or its window list — and the last click is no stand-in for
    /// that: a program asking for button events only (1002) is never told the
    /// pointer moved away from it (#1131).
    pub fn scroll(
        &mut self,
        lines: i32,
        at: Option<(usize, usize)>,
        mods: &Modifiers,
        cx: &mut Context<Self>,
    ) {
        if lines == 0 {
            return;
        }
        self.selection_scroll.cancel_animation();
        let mut mode = self.terminal.term.lock().mode();
        if !self.report_mouse {
            mode.remove(Mode::MOUSE_MODE);
        }
        match wheel_route(mode, mods.shift, lines > 0) {
            WheelRoute::Report { base } => {
                let (col, row) = at.or(self.last_mouse_cell).unwrap_or((0, 0));
                for _ in 0..lines.unsigned_abs() {
                    self.write_mouse(base, mods, col, row, true);
                }
            }
            WheelRoute::Arrows { seq } => {
                let mut out = Vec::with_capacity(seq.len() * lines.unsigned_abs() as usize);
                for _ in 0..lines.unsigned_abs() {
                    out.extend_from_slice(seq);
                }
                self.terminal.write(out);
            }
            WheelRoute::Scrollback => {
                self.selection_scroll.scroll_lines(
                    &mut self.terminal.term.lock(),
                    lines,
                    &self.terminal,
                );
                self.terminal.viewport_reporter().report();
                cx.notify();
            }
        }
    }

    pub fn find_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let direction = if forward {
            Direction::Right
        } else {
            Direction::Left
        };
        self.step_match(direction, cx);
    }

    /// Scrolls the viewport to the previous OSC 133 prompt mark, returning
    /// `true` if the viewport moved.
    pub fn jump_to_previous_prompt(&mut self, cx: &mut Context<Self>) -> bool {
        self.jump_to_prompt_mark(true, cx)
    }

    /// Scrolls the viewport to the next OSC 133 prompt mark, returning `true`
    /// if the viewport moved.
    pub fn jump_to_next_prompt(&mut self, cx: &mut Context<Self>) -> bool {
        self.jump_to_prompt_mark(false, cx)
    }

    fn jump_to_prompt_mark(&mut self, previous: bool, cx: &mut Context<Self>) -> bool {
        self.selection_scroll.cancel_animation();
        let moved = {
            let mut term = self.terminal.term.lock();
            if term.mode().contains(Mode::ALT_SCREEN) {
                false
            } else if let Some(target) = self.terminal.prompt_jump_target(&term, previous) {
                let live = super::reading::live_start(&term);
                let desired = (live - target).clamp(0, term.grid.history_size() as i64) as usize;
                let current = term.display_offset();
                if desired == current {
                    false
                } else {
                    term.scroll_display(rio_vt::crosswords::grid::Scroll::Delta(
                        desired as i32 - current as i32,
                    ));
                    self.selection_scroll.did_scroll(&term, &self.terminal);
                    true
                }
            } else {
                false
            }
        };
        if moved {
            self.terminal.viewport_reporter().report();
            cx.notify();
        }
        moved
    }

    /// Plain text of the retained buffer, including history and soft-wrapped
    /// Unicode graphemes. Reading it does not alter selection or scroll offset.
    pub fn scrollback_text(&self) -> String {
        let term = self.terminal.term.lock();
        term.bounds_to_string(
            Pos::new(term.topmost_line(), Column(0)),
            Pos::new(term.bottommost_line(), term.last_column()),
        )
    }

    /// Clear presentation without discarding retained history or restarting
    /// the process. Only a live pane receives Ctrl+L through its own transport.
    pub fn clear_screen(&mut self, cx: &mut Context<Self>) {
        self.jump_to_prompt();
        if self.terminal.clear_presentation(false) {
            self.terminal.write(vec![0x0c_u8]);
        }
        cx.notify();
    }

    pub fn clear_scrollback(&mut self, cx: &mut Context<Self>) {
        self.jump_to_prompt();
        if self.terminal.clear_presentation(true) {
            self.terminal.write(vec![0x0c_u8]);
        }
        cx.notify();
    }

    pub fn set_font_family(&mut self, family: String, cx: &mut Context<Self>) {
        let mut font = gpui_kit::font(family);
        if let Some(features) = &self.font_features {
            font.features = features.clone();
        }
        self.font = font;
        // Rebuild rather than carry the chain over: `fallback_chain` skips
        // pinning a last-resort face that the family already is, so the chain
        // that went with the old family can be missing a pin the new one needs.
        self.reread_fallback_chain(cx);
        cx.notify();
    }

    /// Rebuild the fallback chain from the config and put it on all three faces.
    ///
    /// The chain is built once in `with_terminal` and then only ever cloned
    /// around, so a `font_fallbacks` edit reaches new panes and no one else.
    pub fn reread_fallback_chain(&mut self, cx: &mut Context<Self>) {
        let chain = fallback_chain(&self.font.family, &cx.global::<Config>().font_fallbacks);
        apply_fallback_chain(
            chain,
            &mut self.font,
            &mut self.font_bold,
            &mut self.font_italic,
        );
    }

    pub fn set_font_family_bold(&mut self, family: Option<String>, cx: &mut Context<Self>) {
        self.font_bold = self.alt_font(family);
        cx.notify();
    }

    pub fn set_font_family_italic(&mut self, family: Option<String>, cx: &mut Context<Self>) {
        self.font_italic = self.alt_font(family);
        cx.notify();
    }

    pub fn set_font_features(
        &mut self,
        features: Option<gpui_kit::FontFeatures>,
        cx: &mut Context<Self>,
    ) {
        self.font_features = features.clone();
        let apply = |font: &mut Font| {
            font.features = features.clone().unwrap_or_default();
        };
        apply(&mut self.font);
        if let Some(font) = &mut self.font_bold {
            apply(font);
        }
        if let Some(font) = &mut self.font_italic {
            apply(font);
        }
        cx.notify();
    }

    fn alt_font(&self, family: Option<String>) -> Option<Font> {
        family.map(|f| {
            let mut af = gpui_kit::font(f);
            af.fallbacks = self.font.fallbacks.clone();
            if let Some(features) = &self.font_features {
                af.features = features.clone();
            }
            af
        })
    }

    /// Tell the source control cache that a command just ran here.
    ///
    /// The `.git` watch catches anything that writes the repository, and the
    /// file tree catches edits in the directories it is showing. What is left
    /// is the common case neither sees: a command that edits a file somewhere
    /// the tree is not looking. A command boundary is the cheapest honest
    /// signal that that may have happened.
    ///
    /// Mark only known repositories; the panel's next render sees the stale
    /// epoch when the badge probe notifies the shell.
    fn mark_repo_changed(&self, cwd: Option<&std::path::Path>, cx: &mut Context<Self>) {
        let Some(root) =
            cwd.and_then(|cwd| lyrel_ui_base::scm_snapshot::repo_root_for(cx, self.host_id, cwd))
        else {
            return;
        };
        cx.emit(ScmRepoChanged {
            host_id: self.host_id,
            root,
        });
    }

    /// Record where this pane's badge probe should look, then ask the shell
    /// to run it ([`ScmStatusRefreshRequested`]). The view keeps the cwd
    /// bookkeeping — geometry that depends on it invalidates here — and the
    /// shell keeps the claim and the dispatch, which is where the budgets
    /// (`Edge` immediate, opportunistic and retry throttled) are enforced.
    fn refresh_git_status(
        &mut self,
        cwd: Option<std::path::PathBuf>,
        trigger: GitRefresh,
        cx: &mut Context<Self>,
    ) {
        let changed = self.git_status_cwd != cwd;
        self.git_status_cwd = cwd.clone();
        if changed {
            self.links.invalidate_geometry();
        }
        let Some(cwd) = cwd else {
            if changed {
                cx.notify();
            }
            return;
        };
        let Some(host) = self.host(cx) else {
            if changed {
                cx.notify();
            }
            return;
        };
        if !host.is_connected() {
            if changed {
                cx.notify();
            }
            return;
        }
        cx.emit(ScmStatusRefreshRequested {
            host_id: self.host_id,
            cwd,
            trigger,
        });
    }

    pub fn on_select_start(
        &mut self,
        col: usize,
        row: usize,
        left: bool,
        clicks: usize,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        let term = self
            .selection_scroll
            .reading
            .is_none()
            .then(|| self.terminal.term.lock());
        if self.selection_scroll.reading.is_some()
            || term.as_ref().is_some_and(|term| term.synchronized_output())
            || self.grid_snap.as_ref().is_some_and(|snap| snap.held)
        {
            drop(term);
            if let Some(geom) = self.cell_geom {
                let selected = self.selection_scroll.start_presented(
                    &mut self.grid_buf,
                    geom.cols,
                    super::selection_scroll::PointerGesture {
                        col,
                        row,
                        left,
                        clicks,
                        shift,
                    },
                    cx.global::<Config>(),
                );
                self.set_presented_selection(selected);
                if !(shift && clicks == 1)
                    && let Some(snap) = self.grid_snap.as_mut()
                {
                    snap.selection_is_lines = clicks >= 3;
                }
                cx.notify();
            }
            return;
        }
        let mut term = term.unwrap();
        self.selection_scroll.start(
            &mut term,
            super::selection_scroll::PointerGesture {
                col,
                row,
                left,
                clicks,
                shift,
            },
            cx.global::<Config>(),
        );
        drop(term);
        cx.notify();
    }

    pub fn on_select_update(&mut self, col: usize, row: usize, left: bool, cx: &mut Context<Self>) {
        if !self.selection_scroll.is_selecting() {
            return;
        }
        if !self.selection_scroll.has_presented() {
            let mut term = self.terminal.term.lock();
            if (self.selection_scroll.reading.is_some()
                || term.synchronized_output()
                || self.grid_snap.as_ref().is_some_and(|snap| snap.held))
                && let Some(geom) = self.cell_geom
            {
                self.selection_scroll.adopt_presented(
                    &self.grid_buf,
                    geom.cols,
                    cx.global::<Config>(),
                );
            }
            if !self.selection_scroll.has_presented() {
                self.selection_scroll.update(
                    &mut term,
                    col,
                    row,
                    left,
                    &cx.global::<Config>().word_separators,
                );
                drop(term);
                cx.notify();
                return;
            }
        }
        if let Some(geom) = self.cell_geom {
            let selected = self.selection_scroll.update_presented(
                &mut self.grid_buf,
                geom.cols,
                col,
                row,
                left,
                cx.global::<Config>(),
            );
            self.set_presented_selection(selected);
            cx.notify();
        }
    }

    pub fn select_autoscroll(
        &mut self,
        overshoot: f32,
        col: usize,
        left: bool,
        cx: &mut Context<Self>,
    ) {
        if self.selection_scroll.has_presented() && self.selection_scroll.reading.is_none() {
            return;
        }
        let Some(epoch) = self.selection_scroll.autoscroll(overshoot, col, left) else {
            return;
        };
        self.drag_scroll_tick(epoch, cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
                if !matches!(
                    this.update(cx, |view, cx| view.drag_scroll_tick(epoch, cx)),
                    Ok(true)
                ) {
                    break;
                }
            }
        })
        .detach();
    }

    fn drag_scroll_tick(&mut self, epoch: u64, cx: &mut Context<Self>) -> bool {
        let moved = self.selection_scroll.drag_tick(
            epoch,
            || self.terminal.term.lock(),
            cx.global::<Config>(),
            &self.terminal,
        );
        let Some(moved) = moved else {
            return false;
        };
        self.terminal.viewport_reporter().report();
        if moved {
            cx.notify();
        }
        true
    }

    pub fn on_select_end(&mut self, cx: &mut Context<Self>) {
        use super::selection_scroll::SelectEndCopy;
        let editor_gesture = self.input.end_selection();
        let copy = self
            .selection_scroll
            .end(cx.global::<Config>().copy_on_select, editor_gesture);
        match copy {
            SelectEndCopy::None => {}
            SelectEndCopy::Grid => self.copy_selection(cx),
            SelectEndCopy::Editor => {
                if let Some(text) = self.input.editor().selected_text() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
        }
    }

    fn on_scroll(&mut self, ev: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        use super::selection_scroll::WheelMotion;
        let quantized = || {
            !ev.modifiers.shift && {
                let mode = self.terminal.term.lock().mode();
                mode.intersects(Mode::MOUSE_MODE)
                    || mode.contains(Mode::ALT_SCREEN | Mode::ALTERNATE_SCROLL)
            }
        };
        match self.selection_scroll.wheel(
            ev,
            self.line_height.as_f32(),
            cx.global::<Config>(),
            cx.platform_info().os,
            quantized,
        ) {
            WheelMotion::Zoom(steps) => {
                // Share clamping and persistence with keyboard and menu zoom.
                for _ in 0..steps.unsigned_abs() {
                    if steps > 0 {
                        window.dispatch_action(Box::new(IncreaseFontSize), cx);
                    } else {
                        window.dispatch_action(Box::new(DecreaseFontSize), cx);
                    }
                }
            }
            WheelMotion::Quantized(lines) => {
                if lines != 0 {
                    let at = self
                        .cell_geom
                        .map(|geom| geom.pos_to_cell(ev.position))
                        .map(|(col, row, _)| (col, row));
                    self.scroll(lines, at, &ev.modifiers, cx);
                }
            }
            WheelMotion::Animate(delta) => {
                if let Some(epoch) = self.selection_scroll.queue_animation(delta) {
                    schedule_scroll_anim_frame(cx.weak_entity(), epoch, window);
                    cx.notify();
                }
            }
            WheelMotion::Direct(delta) => {
                self.smooth_scroll(delta, cx);
            }
        }
    }

    /// Apply a direct viewport movement and report only an actual visual change.
    pub fn smooth_scroll(&mut self, delta: f32, cx: &mut Context<Self>) -> bool {
        let mut term = self.terminal.term.lock();
        let moved = self
            .selection_scroll
            .smooth_scroll(&mut term, delta, &self.terminal);
        drop(term);
        self.terminal.viewport_reporter().report();
        if moved {
            cx.notify();
        }
        moved
    }

    fn scroll_anim_frame(&mut self, epoch: u64, cx: &mut Context<Self>) -> bool {
        let frame = self.selection_scroll.animation_frame(
            epoch,
            || self.terminal.term.lock(),
            &self.terminal,
        );
        let Some((moved, running)) = frame else {
            return false;
        };
        self.terminal.viewport_reporter().report();
        if moved {
            cx.notify();
        }
        running
    }

    /// Apply pending scroll and sample all render facts under the same guard.
    /// Only the first frame, which has no valid fallback yet, waits for a grid.
    fn sync_frame_facts(&mut self) -> bool {
        let mut term = if self.grid_snap.is_none() {
            self.terminal.term.lock()
        } else if let Some(term) = self.terminal.term.try_lock() {
            term
        } else {
            return false;
        };
        if term.synchronized_output() {
            self.selection_scroll
                .invalidate_reading(&mut term, &self.terminal);
            // Render facts belong to the same committed picture as the cells.
            // Keyboard/mouse protocol routing still consults the live terminal.
            return true;
        }
        if let Some(target) = self.scroll_handle.take_pending() {
            self.selection_scroll
                .scroll_to(&mut term, target, &self.terminal);
        }
        let pinned = self.search.is_open()
            || self.selection_scroll.has_selection()
            || self.selection_scroll.is_selecting();
        self.selection_scroll.set_reading_pinned(pinned);
        self.selection_scroll
            .sync_reading(&mut term, &self.terminal);
        let reading_identity = self
            .selection_scroll
            .reading
            .as_ref()
            .map(|reading| reading.identity());
        if self.frame.reading_identity != reading_identity
            || (reading_identity.is_none() && self.frame.display_offset != term.display_offset())
        {
            self.links.invalidate_geometry();
        }
        let cursor = term.cursor().pos;
        let row = cursor.row.0 + term.display_offset() as i32;
        self.frame = FrameFacts {
            alt_screen: term.mode().contains(Mode::ALT_SCREEN),
            mouse_mode: term.mode().intersects(Mode::MOUSE_MODE),
            keyboard_events: super::input::KeyFlags::from_mode_with_local_conpty(
                &term.mode(),
                self.terminal.is_local_conpty(),
            )
            .reports_events(),
            reading_identity,
            has_selection: self.selection_scroll.has_presented() || term.selection.is_some(),
            cursor: (self.selection_scroll.reading.is_none() && row >= 0)
                .then_some((row as usize, cursor.col.0)),
            rows: term.screen_lines(),
            cols: term.columns(),
            display_offset: term.grid.display_offset(),
        };
        let grid = GridScroll {
            history: term.grid.history_size(),
            display_offset: self.frame.display_offset,
            screen_lines: self.frame.rows,
            line_height: self.line_height.as_f32(),
        };
        drop(term);
        self.scroll_handle.sync(grid);
        self.terminal.viewport_reporter().report();
        true
    }

    /// A quiet read-only holder need not post Wakeup when it releases the grid.
    /// One off-thread waiter coalesces all missed samples without polling frames.
    pub fn retry_grid_when_available(&mut self, cx: &mut Context<Self>) {
        if self.grid_retry.is_some() {
            return;
        }
        let term = self.terminal.term.clone();
        self.grid_retry = Some(cx.spawn(async move |this, cx| {
            cx.background_spawn(async move { drop(term.lock()) }).await;
            let _ = this.update(cx, |view, cx| {
                view.grid_retry = None;
                view.lifecycle.notify_output(cx);
            });
        }));
    }

    /// The scrollback bar, laid down the right edge of the grid.
    ///
    /// The track is inset to the rows themselves — vertical grid padding is
    /// space the grid never scrolls through, and counting it would leave the
    /// thumb short of the ends by that much.
    fn render_scrollbar(&self, pad_y: f32) -> impl IntoElement + use<> {
        div()
            .absolute()
            .top(px(pad_y))
            .left_0()
            .right_0()
            .h(self.line_height * self.terminal.size().rows as f32)
            // No `scrollbar_show` override: the bar takes `cx.theme()`'s, which
            // `apply_theme` pins to `Scrolling` for every list in the app. A
            // pane disagreeing with the sidebar about when a scrollbar is worth
            // showing would be the odd one out.
            .child(Scrollbar::vertical(&self.scroll_handle).id("terminal-scrollbar"))
    }

    /// Background color to fill pane padding (and optionally the pane header)
    /// when `fill_padding_with_program_colors` is enabled.
    ///
    /// Uses the pane's active OSC 11 background (`effective_background`) first;
    /// when no OSC 11 override is set and a full-screen TUI is active on the
    /// alternate screen, falls back to the dominant painted perimeter cell
    /// background so full-screen TUIs blend cleanly into pane edges.
    pub fn program_padding_background(&self, cx: &App) -> Option<gpui_kit::Hsla> {
        let enabled = cx
            .try_global::<Config>()
            .is_some_and(|c| c.fill_padding_with_program_colors);
        if !enabled {
            return None;
        }
        let overrides = *self
            .terminal
            .color_overrides
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if overrides
            .get(lyrel_core::core::pane_colors::DEFAULT_BG)
            .is_some()
        {
            let rgb = crate::legacy_terminal::color_scheme::effective_background(cx, &overrides);
            let base = crate::legacy_terminal::element::colors::to_hsla(rgb);
            let dim = self.dim.clamp(0., 1.);
            return Some(if dim < 1. {
                let under = crate::legacy_terminal::element::colors::dim_under(cx);
                crate::legacy_terminal::element::colors::blend_toward(base, dim, under)
            } else {
                base
            });
        }
        if self.frame.alt_screen {
            // `self.grid_buf` already has pane dimming applied during snapshot
            // construction, so returning the dominant perimeter cell background
            // directly avoids double-dimming.
            return self.dominant_alt_screen_background();
        }
        None
    }

    fn dominant_alt_screen_background(&self) -> Option<gpui_kit::Hsla> {
        let geom = self.cell_geom?;
        let rows = geom.rows;
        let cols = geom.cols;
        if rows == 0 || cols == 0 || self.grid_buf.len() < rows * cols {
            return None;
        }
        let mut counts: [(rio_vt::config::colors::ColorRgb, gpui_kit::Hsla, usize); 8] = [(
            rio_vt::config::colors::ColorRgb { r: 0, g: 0, b: 0 },
            gpui_kit::Hsla::default(),
            0,
        );
            8];
        let mut used = 0usize;
        let mut perimeter_total = 0usize;
        let mut painted_total = 0usize;

        let mut sample_cell = |idx: usize| {
            let cell = &self.grid_buf[idx];
            if cell.spacer {
                return;
            }
            perimeter_total += 1;
            if !cell.draw_bg {
                return;
            }
            painted_total += 1;
            let rgb = crate::legacy_terminal::palette::hsla_to_rgb(cell.bg);
            for entry in &mut counts[..used] {
                if entry.0 == rgb {
                    entry.2 += 1;
                    return;
                }
            }
            if used < counts.len() {
                counts[used] = (rgb, cell.bg, 1);
                used += 1;
            }
        };

        for col in 0..cols {
            sample_cell(col);
            if rows > 1 {
                sample_cell((rows - 1) * cols + col);
            }
        }
        for row in 1..rows.saturating_sub(1) {
            sample_cell(row * cols);
            if cols > 1 {
                sample_cell(row * cols + (cols - 1));
            }
        }

        if perimeter_total == 0 || painted_total * 2 < perimeter_total {
            return None;
        }
        counts[..used]
            .iter()
            .max_by_key(|entry| entry.2)
            .map(|entry| entry.1)
    }
}

/// Why closing a pane would end work that is still going on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaneBusy {
    Command(String),
    Agent(&'static str),
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Drop for TerminalView {
    fn drop(&mut self) {
        self.flush_pending_history();
    }
}

#[derive(Debug, PartialEq)]
enum WheelRoute {
    Report { base: u8 },
    Arrows { seq: &'static [u8] },
    Scrollback,
}

fn wheel_route(mode: Mode, shift: bool, up: bool) -> WheelRoute {
    if !shift && mode.intersects(Mode::MOUSE_MODE) {
        return WheelRoute::Report {
            base: if up { 64 } else { 65 },
        };
    }
    if !shift && mode.contains(Mode::ALT_SCREEN | Mode::ALTERNATE_SCROLL) {
        let seq: &'static [u8] = match (up, mode.contains(Mode::APP_CURSOR)) {
            (true, true) => b"\x1bOA",
            (true, false) => b"\x1b[A",
            (false, true) => b"\x1bOB",
            (false, false) => b"\x1b[B",
        };
        return WheelRoute::Arrows { seq };
    }
    WheelRoute::Scrollback
}

/// The coordinate encoding the application negotiated for mouse reports.
/// `?1006` selects SGR, `?1005` selects UTF-8; with neither set the report
/// uses the original X10 byte packing. The emulator keeps `?1005` and
/// `?1006` mutually exclusive, so at most one is ever on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MouseEncoding {
    Sgr,
    Utf8,
    Legacy,
}

fn encode_mouse(
    encoding: MouseEncoding,
    base: u8,
    mods: &Modifiers,
    col: usize,
    row: usize,
    pressed: bool,
) -> Option<Vec<u8>> {
    let mut mod_bits = 0u8;
    if mods.shift {
        mod_bits += 4;
    }
    if mods.alt {
        mod_bits += 8;
    }
    if mods.control {
        mod_bits += 16;
    }

    if encoding == MouseEncoding::Sgr {
        let c = if pressed { 'M' } else { 'm' };
        let msg = format!("\x1b[<{};{};{}{}", base + mod_bits, col + 1, row + 1, c);
        Some(msg.into_bytes())
    } else if encoding == MouseEncoding::Utf8 {
        // 1005 carries at most two UTF-8 bytes per coordinate: the final
        // one-based position is 2015, encoded as 32 + 2015 = U+07FF.
        // Check before adding the offset so invalid usize positions cannot
        // wrap around into an apparently valid report.
        if col >= 2015 || row >= 2015 {
            return None;
        }
        let code = if pressed {
            base + mod_bits
        } else {
            3 + mod_bits
        };
        let mut msg = Vec::with_capacity(9);
        msg.extend_from_slice(b"\x1b[M");
        let mut scalar = [0; 4];
        for value in [32 + u32::from(code), 33 + col as u32, 33 + row as u32] {
            msg.extend_from_slice(char::from_u32(value)?.encode_utf8(&mut scalar).as_bytes());
        }
        Some(msg)
    } else {
        if col >= 223 || row >= 223 {
            return None;
        }
        let code = if pressed {
            base + mod_bits
        } else {
            3 + mod_bits
        };
        Some(vec![
            0x1b,
            b'[',
            b'M',
            32 + code,
            (32 + 1 + col) as u8,
            (32 + 1 + row) as u8,
        ])
    }
}

/// Advance the in-flight scroll animation once per presented frame.
///
/// Registered by the wheel adapter: gpui runs the callback
/// immediately before the next frame is drawn, and it re-registers itself as
/// long as the animation lives. Stepping at frame time instead of on a
/// free-running timer keeps the decay steps locked to the monitor's vblank
/// cadence — a 16 ms timer drifting against a 16.67 ms vblank makes some
/// presented frames show twice the movement of their neighbours and others
/// none, which reads as stutter. Frame-aligned stepping shows every frame
/// exactly the ground it covered. The weak handle and the epoch guard make the
/// chain die quietly when the pane is closed or the animation is cancelled.
fn schedule_scroll_anim_frame(view: WeakEntity<TerminalView>, epoch: u64, window: &mut Window) {
    window.on_next_frame(move |window, cx| {
        let Some(view) = view.upgrade() else {
            return;
        };
        if view.update(cx, |view, cx| view.scroll_anim_frame(epoch, cx)) {
            schedule_scroll_anim_frame(view.downgrade(), epoch, window);
        }
    });
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_busy_command_name_undoes_the_shell_escaping() {
        use super::unescape_mark_text;
        // The integration escapes % and the four bytes that would break OSC
        // framing; everything else is the line as typed.
        assert_eq!(unescape_mark_text("printf '100%25'"), "printf '100%'");
        assert_eq!(unescape_mark_text("a%1Bb%07c%0Dd"), "abcd");
        assert_eq!(unescape_mark_text("one%0Atwo"), "one two");
        // A bare % the shell somehow left alone must survive rather than eat
        // the next two characters.
        assert_eq!(unescape_mark_text("50% off"), "50% off");
        assert_eq!(unescape_mark_text("cargo build"), "cargo build");
    }

    #[test]
    fn a_busy_command_name_stays_short_enough_to_read() {
        use super::{BUSY_COMMAND_MAX, clamp_command};
        assert_eq!(clamp_command("  sleep 300  "), "sleep 300");
        let long = "cargo ".repeat(40);
        let out = clamp_command(&long);
        assert!(out.ends_with('…'), "{out:?}");
        assert!(out.chars().count() <= BUSY_COMMAND_MAX + 1, "{out:?}");
        // No dangling space before the ellipsis.
        assert!(!out.contains(" …"), "{out:?}");
    }
    use super::{LoopbackPlan, PortRoute, WheelRoute, cwd_is_on_host, loopback_plan};
    use super::{MouseEncoding, encode_mouse, fallback_chain, wheel_route};
    use super::{files_cwd, wsl_share_distro, wsl_share_path};
    use gpui_kit::Modifiers;
    use rio_vt::crosswords::Mode;
    use std::path::PathBuf;

    use lyrel_core::daemon::protocol::RemoteKind;
    use crate::legacy_terminal::route::PaneWorkspace;
    use lyrel_ui_base::session::{RemoteTarget, WorkspaceId};

    fn ws(target: RemoteTarget, with_spec: bool) -> PaneWorkspace {
        PaneWorkspace {
            workspace: WorkspaceId::new(),
            target,
            spec: with_spec.then(|| {
                Box::new(
                    serde_json::from_str(
                        r#"{"host":"dev.box","port":22,"user":"me","auth_mode":"auto"}"#,
                    )
                    .unwrap(),
                )
            }),
            label: None,
            resize_echo: false,
        }
    }

    #[test]
    fn local_pane_opens_localhost_directly() {
        assert_eq!(loopback_plan(true, None, None, 1), LoopbackPlan::Direct);
    }

    #[test]
    fn ssh_pane_forwards_on_the_pane() {
        assert_eq!(
            loopback_plan(true, None, Some(RemoteKind::NativeSsh), 7),
            LoopbackPlan::ForwardOnPane(7)
        );
        assert_eq!(
            loopback_plan(true, None, Some(RemoteKind::Wsl), 7),
            LoopbackPlan::Direct
        );
    }

    #[test]
    fn remote_workspace_pane_forwards_on_the_workspace() {
        let w = ws(RemoteTarget::direct("me", "dev.box", 22), true);
        assert_eq!(
            loopback_plan(true, Some(&w), None, 7),
            LoopbackPlan::ForwardOnWorkspace(Box::new(w.clone())),
            "no RemoteContext, but still forwarded"
        );
        assert_eq!(
            loopback_plan(true, Some(&w), Some(RemoteKind::NativeSsh), 7),
            LoopbackPlan::ForwardOnWorkspace(Box::new(w))
        );
    }

    /// What the Ports list asks about every listener it found. The middle
    /// case is the one that matters: a remote pane's port is not unreachable,
    /// it is one forward away.
    #[test]
    fn a_remote_port_is_a_forward_away_rather_than_out_of_reach() {
        use super::port_route_of;
        assert_eq!(
            port_route_of(&LoopbackPlan::ForwardOnPane(7), false),
            PortRoute::Forward
        );
        assert_eq!(
            port_route_of(&LoopbackPlan::NoForwardNeeded, false),
            PortRoute::Direct,
            "WSL serves onto this machine's own loopback"
        );
        assert_eq!(
            port_route_of(&LoopbackPlan::Direct, true),
            PortRoute::Direct,
            "this machine's ports open with no help"
        );
        assert_eq!(
            port_route_of(&LoopbackPlan::Direct, false),
            PortRoute::Blocked,
            "another machine's port with forwarding turned off is not ours to \
             open — opening it here would reach some unrelated local service"
        );
    }

    #[test]
    fn wsl_workspace_needs_no_forward() {
        let w = ws(
            RemoteTarget::Wsl {
                distro: "Ubuntu".into(),
            },
            false,
        );
        assert_eq!(
            loopback_plan(true, Some(&w), None, 7),
            LoopbackPlan::NoForwardNeeded
        );
    }

    #[test]
    fn workspace_without_a_spec_does_not_forward() {
        let w = ws(RemoteTarget::direct("me", "dev.box", 22), false);
        assert_eq!(loopback_plan(true, Some(&w), None, 7), LoopbackPlan::Direct);
    }

    fn wsl_context(distro: &str) -> lyrel_core::daemon::protocol::RemoteContext {
        lyrel_core::daemon::protocol::RemoteContext {
            kind: RemoteKind::Wsl,
            argv: Vec::new(),
            target: distro.to_string(),
        }
    }

    #[test]
    fn a_wsl_exe_pane_on_this_machine_completes_over_its_own_share() {
        assert_eq!(
            wsl_share_distro(Some(&wsl_context("Ubuntu-24.04")), None, true),
            Some("Ubuntu-24.04".to_string())
        );
    }

    /// The same pane on a remote machine reaches that machine's distro, which
    /// no share here can list.
    #[test]
    fn a_remote_hosts_wsl_exe_pane_leaves_tab_to_the_shell() {
        assert_eq!(
            wsl_share_distro(Some(&wsl_context("Ubuntu-24.04")), None, false),
            None
        );
    }

    /// A WSL workspace's panes are served by the daemon inside the distro, so
    /// their host is never `LOCAL` — and the distro is still on this machine.
    #[test]
    fn a_wsl_workspace_pane_completes_over_the_share_its_target_names() {
        let w = ws(
            RemoteTarget::Wsl {
                distro: "Ubuntu-24.04".into(),
            },
            false,
        );
        assert_eq!(
            wsl_share_distro(None, Some(&w), false),
            Some("Ubuntu-24.04".to_string())
        );
    }

    #[test]
    fn panes_with_no_distro_of_their_own_have_no_share() {
        let ssh = ws(RemoteTarget::direct("me", "dev.box", 22), true);
        assert_eq!(wsl_share_distro(None, Some(&ssh), false), None);
        assert_eq!(wsl_share_distro(None, None, true), None);
    }

    #[test]
    fn a_wsl_cwd_gets_a_windows_spelling_the_completion_engine_can_list() {
        let share = |posix: &str| wsl_share_path("Ubuntu-24.04", posix);

        // A distro-native path goes through the share.
        assert_eq!(
            share("/home/me/repo"),
            Some(PathBuf::from(r"\\wsl$\Ubuntu-24.04\home\me\repo"))
        );
        assert_eq!(share("/"), Some(PathBuf::from(r"\\wsl$\Ubuntu-24.04\")));

        // The automount stays on the share too: a drive-spelled cwd would
        // send an absolute word (`ls /etc<Tab>`) to `C:\etc` instead of the
        // distro's /etc, because a rooted word completes against its cwd's
        // path prefix.
        assert_eq!(
            share("/mnt/c/Users/me"),
            Some(PathBuf::from(r"\\wsl$\Ubuntu-24.04\mnt\c\Users\me"))
        );

        // No absolute POSIX path, no translation — and a distro name that
        // could break out of the share is refused outright.
        assert_eq!(share("relative/path"), None);
        assert_eq!(wsl_share_path("", "/home/me"), None);
        assert_eq!(wsl_share_path(r"evil\distro", "/home/me"), None);
        assert_eq!(wsl_share_path("evil/distro", "/home/me"), None);
    }

    /// #896: the Files panel handed a WSL pane's `/home/me` to the local
    /// `read_dir`, which on Windows is `C:\home\me`. The share is the only
    /// spelling this machine can list — and drops into the tree land there too.
    #[test]
    fn a_wsl_panes_files_root_goes_through_its_distros_share() {
        assert_eq!(
            files_cwd(None, Some("Ubuntu"), Some(PathBuf::from("/home/me/repo"))),
            Some(PathBuf::from(r"\\wsl$\Ubuntu\home\me\repo"))
        );
        assert_eq!(
            files_cwd(None, Some("Ubuntu"), Some(PathBuf::from("/mnt/c/Users/me"))),
            Some(PathBuf::from(r"\\wsl$\Ubuntu\mnt\c\Users\me"))
        );
    }

    /// A cwd the host resolves itself — a local shell, a workspace pane on its
    /// own server, a WSL workspace's distro daemon — is never rewritten.
    #[test]
    fn a_cwd_on_the_panes_own_host_roots_the_tree_as_is() {
        let native = Some(PathBuf::from("/home/me/repo"));
        assert_eq!(files_cwd(native.clone(), None, None), native);
        assert_eq!(
            files_cwd(
                native.clone(),
                Some("Ubuntu"),
                Some(PathBuf::from("/elsewhere"))
            ),
            native
        );
    }

    /// wsl.exe's own cwd on the Windows side is already a local path.
    #[test]
    fn a_wsl_pane_with_a_windows_cwd_keeps_it() {
        assert_eq!(
            files_cwd(None, Some("Ubuntu"), Some(PathBuf::from(r"C:\Users\me"))),
            Some(PathBuf::from(r"C:\Users\me"))
        );
    }

    /// No host spelling and no local distro — a shell ssh'd onward, or a WSL
    /// pane whose distro could not be named — roots nothing rather than a
    /// path the tree could only fail to read.
    #[test]
    fn a_cwd_no_host_can_read_roots_nothing() {
        assert_eq!(files_cwd(None, None, Some(PathBuf::from("/home/me"))), None);
        assert_eq!(
            files_cwd(None, Some(""), Some(PathBuf::from("/home/me"))),
            None
        );
        assert_eq!(files_cwd(None, Some("Ubuntu"), None), None);
    }

    #[test]
    fn the_off_switch_disables_every_route() {
        let w = ws(RemoteTarget::direct("me", "dev.box", 22), true);
        assert_eq!(
            loopback_plan(false, Some(&w), None, 7),
            LoopbackPlan::Direct
        );
        assert_eq!(
            loopback_plan(false, None, Some(RemoteKind::NativeSsh), 7),
            LoopbackPlan::Direct
        );
    }

    #[test]
    fn fallback_chain_pins_bundled_hack_last() {
        let configured = vec!["Menlo".to_string(), "Apple Color Emoji".to_string()];

        let chain = fallback_chain("JetBrains Mono", &configured);
        assert_eq!(chain[..2], ["Menlo", "Apple Color Emoji"]);
        assert_eq!(chain.last().unwrap(), "Hack");

        let chain = fallback_chain("Hack", &configured);
        assert_eq!(chain[..2], ["Menlo", "Apple Color Emoji"]);
        assert!(!chain.iter().any(|f| f == "Hack"));

        let with_hack = vec!["Hack".to_string(), "Menlo".to_string()];
        let chain = fallback_chain("SF Mono", &with_hack);
        assert_eq!(chain[..2], ["Hack", "Menlo"]);

        assert_eq!(
            fallback_chain("Hack Nerd Font", &[]).last().unwrap(),
            "Hack",
            "a Hack-prefixed family name must not suppress the bundled anchor"
        );
    }

    #[test]
    fn apply_fallback_chain_reaches_every_face_a_view_has() {
        // Bold and italic are the ones at risk: they hold a copy taken off the
        // regular face when `alt_font` built them, so a rebuild that wrote only
        // the regular face would strand them on the chain it replaced.
        let mut font = gpui_kit::font("Hack");
        let mut bold = Some(gpui_kit::font("Hack Bold"));
        let mut italic = Some(gpui_kit::font("Hack Italic"));

        super::apply_fallback_chain(vec!["Menlo".to_string()], &mut font, &mut bold, &mut italic);

        for face in [&font, bold.as_ref().unwrap(), italic.as_ref().unwrap()] {
            assert_eq!(face.fallbacks.as_ref().unwrap().fallback_list(), ["Menlo"]);
        }

        // Neither is configured by default, and a view carries `None` for one
        // it was never given.
        let (mut none_bold, mut none_italic) = (None, None);
        super::apply_fallback_chain(
            vec!["Menlo".to_string()],
            &mut font,
            &mut none_bold,
            &mut none_italic,
        );
        assert_eq!(font.fallbacks.unwrap().fallback_list(), ["Menlo"]);
    }

    #[test]
    fn fallback_chain_appends_platform_stock_faces() {
        let stock = lyrel_core::core::config::platform_last_resort_fallbacks();
        assert!(!stock.is_empty(), "every platform needs a CJK last resort");

        let legacy = vec![
            "Menlo".to_string(),
            "Hasklug Nerd Font Mono".to_string(),
            "Maple Mono NF CN".to_string(),
            "Apple Color Emoji".to_string(),
        ];
        let chain = fallback_chain("Hack", &legacy);
        for name in stock {
            assert!(
                chain.iter().any(|f| f == name),
                "{name} missing from repaired chain {chain:?}"
            );
        }

        assert_eq!(chain[..legacy.len()], legacy[..]);

        let explicit = vec![stock[0].to_string()];
        let chain = fallback_chain("Hack", &explicit);
        assert_eq!(
            chain.iter().filter(|f| *f == stock[0]).count(),
            1,
            "stock face duplicated in {chain:?}"
        );

        assert!(!fallback_chain(stock[0], &[]).iter().any(|f| f == stock[0]));
    }

    #[test]
    fn wheel_routes_by_negotiated_mode_with_reporting_first() {
        let mouse = Mode::MOUSE_REPORT_CLICK;
        assert_eq!(
            wheel_route(mouse, false, true),
            WheelRoute::Report { base: 64 }
        );
        assert_eq!(
            wheel_route(mouse, false, false),
            WheelRoute::Report { base: 65 }
        );

        let alt = Mode::ALT_SCREEN | Mode::ALTERNATE_SCROLL;
        assert_eq!(
            wheel_route(alt, false, true),
            WheelRoute::Arrows { seq: b"\x1b[A" }
        );
        assert_eq!(
            wheel_route(alt, false, false),
            WheelRoute::Arrows { seq: b"\x1b[B" }
        );
        assert_eq!(
            wheel_route(alt | Mode::APP_CURSOR, false, true),
            WheelRoute::Arrows { seq: b"\x1bOA" }
        );
        assert_eq!(
            wheel_route(alt | Mode::APP_CURSOR, false, false),
            WheelRoute::Arrows { seq: b"\x1bOB" }
        );

        assert_eq!(
            wheel_route(mouse | alt, false, true),
            WheelRoute::Report { base: 64 }
        );

        assert_eq!(
            wheel_route(Mode::empty(), false, true),
            WheelRoute::Scrollback
        );
    }

    #[test]
    fn wheel_ignores_alternate_scroll_outside_the_alt_screen() {
        assert_eq!(
            wheel_route(Mode::ALTERNATE_SCROLL, false, true),
            WheelRoute::Scrollback
        );
    }

    #[test]
    fn shift_wheel_always_scrolls_the_local_scrollback() {
        let everything =
            Mode::MOUSE_MOTION | Mode::ALT_SCREEN | Mode::ALTERNATE_SCROLL | Mode::APP_CURSOR;
        assert_eq!(wheel_route(everything, true, true), WheelRoute::Scrollback);
        assert_eq!(wheel_route(everything, true, false), WheelRoute::Scrollback);
    }

    #[test]
    fn sgr_mouse_reports_one_based_decimal_with_modifier_bits() {
        let plain = Modifiers::default();
        assert_eq!(
            encode_mouse(MouseEncoding::Sgr, 0, &plain, 4, 8, true).unwrap(),
            b"\x1b[<0;5;9M".to_vec()
        );
        assert_eq!(
            encode_mouse(MouseEncoding::Sgr, 2, &plain, 4, 8, false).unwrap(),
            b"\x1b[<2;5;9m".to_vec()
        );
        let all = Modifiers {
            shift: true,
            alt: true,
            control: true,
            ..Modifiers::default()
        };
        assert_eq!(
            encode_mouse(MouseEncoding::Sgr, 0, &all, 0, 0, true).unwrap(),
            b"\x1b[<28;1;1M".to_vec()
        );
        assert_eq!(
            encode_mouse(MouseEncoding::Sgr, 64, &plain, 10, 3, true).unwrap(),
            b"\x1b[<64;11;4M".to_vec()
        );
        assert_eq!(
            encode_mouse(MouseEncoding::Sgr, 35, &plain, 1, 1, true).unwrap(),
            b"\x1b[<35;2;2M".to_vec()
        );
    }

    #[test]
    fn sgr_mouse_has_no_coordinate_cap() {
        let plain = Modifiers::default();
        assert_eq!(
            encode_mouse(MouseEncoding::Sgr, 0, &plain, 500, 300, true).unwrap(),
            b"\x1b[<0;501;301M".to_vec()
        );
    }

    #[test]
    fn x10_mouse_packs_bytes_and_drops_button_on_release() {
        let plain = Modifiers::default();
        assert_eq!(
            encode_mouse(MouseEncoding::Legacy, 0, &plain, 4, 8, true).unwrap(),
            vec![0x1b, b'[', b'M', 32, 32 + 1 + 4, 32 + 1 + 8]
        );
        assert_eq!(
            encode_mouse(MouseEncoding::Legacy, 2, &plain, 4, 8, false).unwrap(),
            vec![0x1b, b'[', b'M', 32 + 3, 32 + 1 + 4, 32 + 1 + 8]
        );
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        assert_eq!(
            encode_mouse(MouseEncoding::Legacy, 1, &ctrl, 0, 0, true).unwrap(),
            vec![0x1b, b'[', b'M', 32 + 1 + 16, 33, 33]
        );
    }

    #[test]
    fn x10_mouse_drops_out_of_range_coordinates_whole() {
        let plain = Modifiers::default();
        assert!(encode_mouse(MouseEncoding::Legacy, 0, &plain, 223, 0, true).is_none());
        assert!(encode_mouse(MouseEncoding::Legacy, 0, &plain, 0, 223, true).is_none());
        let last = encode_mouse(MouseEncoding::Legacy, 0, &plain, 222, 222, true).unwrap();
        assert_eq!(&last[4..], &[255, 255]);
    }

    #[test]
    fn utf8_mouse_reports_coordinates_past_the_legacy_cap() {
        let plain = Modifiers::default();
        // Below 95 the UTF-8 scheme is byte-identical to the X10 one.
        assert_eq!(
            encode_mouse(MouseEncoding::Utf8, 0, &plain, 4, 8, true).unwrap(),
            vec![0x1b, b'[', b'M', 32, 32 + 1 + 4, 32 + 1 + 8]
        );
        // Cell 95 is the first that gains a second byte under 1005: xterm
        // encodes `32 + position` as a UTF-8 scalar, so a two-byte sequence
        // starts where the value passes 127.
        assert_eq!(
            encode_mouse(MouseEncoding::Utf8, 0, &plain, 95, 0, true).unwrap(),
            vec![0x1b, b'[', b'M', 32, 0xC2, 0x80, 33]
        );
        // Past the X10 cap of 223 the negotiated 1005 mode still reports.
        assert_eq!(
            encode_mouse(MouseEncoding::Utf8, 0, &plain, 240, 10, true).unwrap(),
            vec![0x1b, b'[', b'M', 32, 0xC4, 0x91, 43]
        );
        // Releases keep the shared button-3 code; modifiers ride on it, and
        // the released coordinate is encoded the same way.
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        assert_eq!(
            encode_mouse(MouseEncoding::Utf8, 0, &ctrl, 240, 10, false).unwrap(),
            vec![0x1b, b'[', b'M', 32 + 3 + 16, 0xC4, 0x91, 43]
        );
        let all = Modifiers {
            shift: true,
            alt: true,
            control: true,
            ..Modifiers::default()
        };
        assert_eq!(
            encode_mouse(MouseEncoding::Utf8, 34, &all, 240, 95, true).unwrap(),
            b"\x1b[M^\xc4\x91\xc2\x80"
        );
        assert_eq!(
            encode_mouse(MouseEncoding::Utf8, 2, &all, 240, 95, false).unwrap(),
            b"\x1b[M?\xc4\x91\xc2\x80"
        );
    }

    #[test]
    fn utf8_mouse_drops_only_what_utf8_cannot_carry() {
        let plain = Modifiers::default();
        // xterm raises the encodable position from 223 to 2015: the offset
        // value must stay a two-byte UTF-8 scalar (32 + position <= 0x7FF).
        let last = encode_mouse(MouseEncoding::Utf8, 0, &plain, 2014, 2014, true).unwrap();
        assert_eq!(&last[3..], &[32, 0xDF, 0xBF, 0xDF, 0xBF]);
        assert!(encode_mouse(MouseEncoding::Utf8, 0, &plain, 2015, 0, true).is_none());
        assert!(encode_mouse(MouseEncoding::Utf8, 0, &plain, 0, 2015, true).is_none());
        assert!(encode_mouse(MouseEncoding::Utf8, 0, &plain, usize::MAX, 0, true).is_none());
        assert!(encode_mouse(MouseEncoding::Utf8, 0, &plain, 0, usize::MAX, false).is_none());
    }

    #[test]
    fn only_a_matching_host_may_answer_for_a_panes_paths() {
        use lyrel_core::daemon::protocol::{RemoteContext, RemoteKind};

        assert!(cwd_is_on_host(None));
        assert!(!cwd_is_on_host(Some(&wsl_context("Ubuntu-24.04"))));
        assert!(!cwd_is_on_host(Some(&RemoteContext {
            kind: RemoteKind::Ssh,
            argv: vec!["ssh".into(), "box".into()],
            target: "box".into(),
        })));
        assert!(!cwd_is_on_host(Some(&RemoteContext {
            kind: RemoteKind::NativeSsh,
            argv: vec!["ssh".into(), "box".into()],
            target: "box".into(),
        })));
    }

    #[test]
    fn a_panes_host_is_its_workspaces_machine() {
        use lyrel_ui_base::host_ops::HostId;
        use lyrel_ui_base::session::{RemoteTarget, WorkspaceId};

        let target = RemoteTarget::Alias {
            alias: "build-box".into(),
        };
        let ws = PaneWorkspace {
            workspace: WorkspaceId::new(),
            target: target.clone(),
            spec: None,
            label: None,
            resize_echo: false,
        };

        let remote = ws.target.host_id();
        assert_eq!(remote, target.host_id(), "the workspace's own machine");
        assert!(!remote.is_local(), "a remote workspace is not this machine");
        assert_eq!(
            HostId::from_connection_key("ssh-alias:build-box"),
            remote,
            "the id the connection was opened under, or the registry lookup misses"
        );

        let sibling = PaneWorkspace {
            workspace: WorkspaceId::new(),
            target,
            spec: None,
            label: None,
            resize_echo: false,
        };
        assert_eq!(sibling.target.host_id(), remote);
    }
}

/// A connected pair of [`lyrel_core::daemon::transport::Stream`]s, one for each end
/// of a pane's link to its daemon.
///
/// The client half is what a pane really reads and writes; the daemon half is
/// the test's, to speak protocol into.
///
/// This is the one thing a pane harness needs that Unix and Windows spell
/// differently — `socketpair` there, a loopback connect here — and every gpui
/// test in this crate is portable once it goes through this instead of naming
/// `UnixStream` itself.
#[cfg(any(test, feature = "test-support", feature = "native-markdown-tests"))]
pub fn test_stream_pair() -> (
    lyrel_core::daemon::transport::Stream,
    lyrel_core::daemon::transport::Stream,
) {
    #[cfg(unix)]
    {
        std::os::unix::net::UnixStream::pair().unwrap()
    }
    #[cfg(windows)]
    {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client_side = std::net::TcpStream::connect(addr).unwrap();
        let (daemon_side, _) = listener.accept().unwrap();
        (client_side, daemon_side)
    }
}

#[cfg(any(test, feature = "test-support", feature = "native-markdown-tests"))]
pub fn quiet_test_pane(
    pane_id: u64,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> (
    gpui_kit::Entity<TerminalView>,
    lyrel_core::daemon::transport::Stream,
) {
    let (client_side, daemon_side) = test_stream_pair();
    let terminal = RemoteTerminal::from_stream(client_side, TermSize::new(80, 24))
        .expect("quiet test terminal");
    let view = cx.new(|cx| TerminalView::with_terminal(terminal, pane_id, window, cx));
    (view, daemon_side)
}

#[cfg(any(test, feature = "test-support", feature = "native-markdown-tests"))]
pub fn quiet_test_shell_parts(
    pane_id: u64,
    owner: Option<lyrel_ui_base::session::WorkspaceId>,
) -> (ShellParts, lyrel_core::daemon::transport::Stream) {
    let (client_side, daemon_side) = test_stream_pair();
    let terminal = RemoteTerminal::from_stream(client_side, TermSize::new(80, 24))
        .expect("quiet test shell parts");
    (
        ShellParts {
            terminal,
            pane_id,
            shell_spec: None,
            workspace: None,
            restored: false,
            owner,
        },
        daemon_side,
    )
}

/// The same pane, but reattached rather than spawned — what restoring last
/// session's tabs builds, and the only shape in which the daemon replays state
/// the pane already had.
#[cfg(test)]
pub fn quiet_reattached_test_pane(
    pane_id: u64,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> (
    gpui_kit::Entity<TerminalView>,
    lyrel_core::daemon::transport::Stream,
) {
    let (client_side, daemon_side) = test_stream_pair();
    let terminal = RemoteTerminal::from_stream_reattached(client_side, TermSize::new(80, 24))
        .expect("quiet reattached test terminal");
    let view = cx.new(|cx| TerminalView::with_terminal(terminal, pane_id, window, cx));
    (view, daemon_side)
}

/// A quiet pane that was dialled by hand, with no saved host behind it.
///
/// Ungated on purpose: the transport this hands back is already
/// platform-neutral, and gating it left every test that wanted an SSH pane
/// silently skipped on Windows.
#[cfg(any(test, feature = "test-support", feature = "native-markdown-tests"))]
pub fn quiet_test_ssh_pane(
    pane_id: u64,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> (
    gpui_kit::Entity<TerminalView>,
    lyrel_core::daemon::transport::Stream,
) {
    quiet_test_ssh_pane_of(pane_id, None, window, cx)
}

/// The same, for a pane opened from a saved host — `profile_id` is what tells
/// the two apart everywhere the connection is offered back to the user.
#[cfg(any(test, feature = "test-support", feature = "native-markdown-tests"))]
pub fn quiet_test_ssh_pane_of(
    pane_id: u64,
    profile_id: Option<uuid::Uuid>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> (
    gpui_kit::Entity<TerminalView>,
    lyrel_core::daemon::transport::Stream,
) {
    let mut spec: lyrel_core::daemon::protocol::NativeSshSpec =
        serde_json::from_str(r#"{"host":"build-box","port":22,"user":"me","auth_mode":"auto"}"#)
            .expect("a minimal NativeSshSpec decodes");
    spec.profile_id = profile_id.map(|id| id.to_string());
    quiet_test_ssh_pane_with(pane_id, spec, window, cx)
}

/// The same again, over a spec the caller shaped — for everything a live
/// connection carries beyond its address.
#[cfg(any(test, feature = "test-support", feature = "native-markdown-tests"))]
pub fn quiet_test_ssh_pane_with(
    pane_id: u64,
    spec: lyrel_core::daemon::protocol::NativeSshSpec,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> (
    gpui_kit::Entity<TerminalView>,
    lyrel_core::daemon::transport::Stream,
) {
    let (view, stream) = quiet_test_pane(pane_id, window, cx);
    view.update(cx, |view, _| {
        view.ssh_spec = Some(Box::new(spec));
    });
    (view, stream)
}

#[cfg(test)]
#[path = "agent_activity_tests.rs"]
mod agent_activity_tests;

#[cfg(test)]
mod gpui_tests {
    use super::test_support::*;
    use super::*;
    use crate::legacy_terminal::test_support::*;
    use lyrel_core::core::config::MouseZoomModifier;
    use rio_vt::selection::{Selection, SelectionType};

    mod selection_scroll_consumer_tests {
        include!("selection_scroll_consumer_tests.rs");
    }
    use crate::legacy_terminal::lifecycle::declare_displayed;
    use crate::legacy_terminal::remote::PtySource;
    use gpui_kit::{Bounds, Entity, TestAppContext, point};
    use lyrel_core::daemon::protocol::{ClientMsg, DaemonMsg};
    use lyrel_core::daemon::transport::Stream;

    #[gpui_kit::test]
    fn an_agent_that_has_finished_its_turn_is_not_busy(cx: &mut TestAppContext) {
        use lyrel_core::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};

        lyrel_ui_base::config::pin_test_config_dir();
        let (window, mut daemon) = harness(cx);
        DaemonMsg::Agent(Some(CLIAgent::OhMyPi))
            .encode(&mut daemon)
            .unwrap();

        let report = |status: AgentStatus, daemon: &mut Stream| {
            DaemonMsg::AgentStatus(Some(Box::new(AgentSessionState {
                status,
                message: None,
                session_id: Some("sid-abc".into()),
                launch_argv: Some(vec!["omp".into()]),
                rich: true,
                cwd: None,
                activity: 0,
                turns: 0,
                pending_requests: Vec::new(),
                request_resume_status: Default::default(),
                pending_stop: false,
                readout: Default::default(),
                since_ms: None,
            })))
            .encode(daemon)
            .unwrap();
        };
        let settled = |want: Option<PaneBusy>, cx: &mut TestAppContext| {
            for _ in 0..200 {
                if window.update(cx, |view, _, _| view.busy()).unwrap() == want {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            false
        };

        report(AgentStatus::Working, &mut daemon);
        assert!(
            settled(Some(PaneBusy::Agent("OMP")), cx),
            "a turn in flight is work closing would cut short"
        );

        // The green Done badge is what sends a reader to close the tab. Asking
        // "OMP is still working" there is both false and in the way.
        report(AgentStatus::Done, &mut daemon);
        assert!(
            settled(None, cx),
            "a finished turn must not hold the tab open"
        );
    }

    /// An agent that moves into a git worktree does not `chdir` — the process
    /// stays put and only its hook stream says where the work went. Every
    /// panel that answers "where am I?" reads `effective_cwd`, so this is the
    /// one place that has to prefer the agent's answer over the kernel's.
    #[gpui_kit::test]
    fn a_pane_follows_its_agent_into_a_worktree(cx: &mut TestAppContext) {
        use lyrel_core::core::cli_agent::{AgentSessionState, AgentStatus};
        use std::io::Write as _;
        use std::path::PathBuf;

        let launched_in = PathBuf::from("/repo");
        let working_in = PathBuf::from("/repo/.omp/worktrees/wt");

        let (window, mut daemon) = harness(cx);
        DaemonMsg::Cwd(launched_in.clone())
            .encode(&mut daemon)
            .unwrap();
        DaemonMsg::AgentStatus(Some(Box::new(AgentSessionState {
            status: AgentStatus::Working,
            message: None,
            session_id: Some("sid-wt".into()),
            launch_argv: Some(vec!["omp".into()]),
            rich: true,
            cwd: Some(working_in.clone()),
            activity: 0,
            turns: 0,
            pending_requests: Vec::new(),
            request_resume_status: Default::default(),
            pending_stop: false,
            readout: Default::default(),
            since_ms: None,
        })))
        .encode(&mut daemon)
        .unwrap();
        daemon.flush().unwrap();
        for _ in 0..200 {
            let seen = window
                .update(cx, |view, _, _| {
                    view.cwd().is_some() && view.agent_session().is_some()
                })
                .unwrap();
            if seen {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        window
            .update(cx, |view, window, cx| {
                assert_eq!(
                    view.cwd(),
                    Some(launched_in.clone()),
                    "the process really is still in the launch directory"
                );
                view.poll_foreground(window, cx);
                assert_eq!(
                    view.effective_cwd(),
                    Some(working_in.clone()),
                    "the file tree, the cwd row and the SCM panel all root here"
                );
                assert_eq!(view.effective_host_cwd(), Some(working_in.clone()));
            })
            .unwrap();

        // Turn over: the agent is gone, and with it any claim about where the
        // work is. Falling back to a stale worktree would be worse than the
        // bug this fixes.
        DaemonMsg::AgentStatus(None).encode(&mut daemon).unwrap();
        daemon.flush().unwrap();
        for _ in 0..200 {
            let gone = window
                .update(cx, |view, _, _| view.agent_session().is_none())
                .unwrap();
            if gone {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window
            .update(cx, |view, window, cx| {
                view.poll_foreground(window, cx);
                assert_eq!(view.effective_cwd(), Some(launched_in.clone()));
            })
            .unwrap();
    }

    fn graphics_placement(
        key: u64,
        resource: u64,
        row: i64,
        col: u32,
    ) -> lyrel_core::core::kitty_graphics::Placement {
        let mut placement = lyrel_core::core::kitty_graphics::Placement::default();
        placement.key = key;
        placement.resource = resource;
        placement.image_id = 7;
        placement.placement_id = key as u32;
        placement.cols = 4;
        placement.rows = 2;
        placement.x = 1;
        placement.w = 1;
        placement.h = 1;
        placement.anchor_row = row;
        placement.anchor_col = i64::from(col);
        placement.span_cols = 4;
        placement.span_rows = 2;
        placement.clip_bottom = 2;
        placement
    }

    fn send_graphics(
        stream: &mut Stream,
        update: lyrel_core::core::kitty_graphics::GraphicsUpdate,
    ) {
        assert!(
            !matches!(
                &update,
                lyrel_core::core::kitty_graphics::GraphicsUpdate::Resource { .. }
                    | lyrel_core::core::kitty_graphics::GraphicsUpdate::Place(_)
                    | lyrel_core::core::kitty_graphics::GraphicsUpdate::Evicted { .. }
            ),
            "owner fixture must explicitly reserve before transmitting"
        );
        DaemonMsg::Graphics(update.encode_frame().into())
            .encode(stream)
            .unwrap();
    }

    fn send_admitted_graphics(
        images: &crate::legacy_terminal::images::ImageStore,
        stream: &mut Stream,
        update: lyrel_core::core::kitty_graphics::GraphicsUpdate,
    ) {
        let frame = update.encode_frame();
        assert!(
            images.admit_test_resource(&update, frame.len()),
            "fixture resource must fit the production offer budget"
        );
        DaemonMsg::Graphics(frame.into()).encode(stream).unwrap();
    }

    include!("graphics_consumer_tests.rs");
    include!("glyph_consumer_tests.rs");
    include!("glyph_retained_consumer_tests.rs");
    include!("glyph_support_consumer_tests.rs");
    include!("glyph_omp_consumer_tests.rs");
    include!("color_override_consumer_tests.rs");
    include!("xtgettcap_consumer_tests.rs");
    include!("graphics_resize_consumer_tests.rs");
    include!("graphics_layout_consumer_tests.rs");
    include!("graphics_recovery_consumer_tests.rs");
    include!("graphics_sixel_consumer_tests.rs");
    include!("graphics_iterm2_consumer_tests.rs");
    include!("graphics_playback_consumer_tests.rs");
    include!("graphics_capacity_consumer_tests.rs");
    include!("native_picture_support.rs");
    include!("pi_replay_consumer_tests.rs");
    include!("native_static_consumer_tests.rs");
    include!("graphics_relative_consumer_tests.rs");
    include!("native_ssh_consumer_tests.rs");
    include!("lifecycle_consumer_tests.rs");
    include!("reading_consumer_tests.rs");
    include!("reading_lifecycle_consumer_tests.rs");
    include!("pointer_consumer_tests.rs");

    #[gpui_kit::test]
    fn graphics_consumer_streamed_png_and_compression_render_after_rejected_transfer(
        cx: &mut TestAppContext,
    ) {
        use lyrel_core::core::kitty_graphics::{
            GraphicsEffect, GraphicsSniffer, GraphicsState, Segment, Sniffed,
        };
        let (window, view, mut daemon) = rooted_harness(cx);
        let images = view.read_with(cx, |view, _| view.terminal.images());
        let mut state = GraphicsState::new(lyrel_core::daemon::protocol::WinSize {
            cols: 80,
            rows: 24,
            cell_w: 10,
            cell_h: 20,
        });
        let mut sniffer = GraphicsSniffer::new();
        // Use the production parser and admission path for source bytes. The
        // existing GPUI seam receives real resource frames, never fake pixels.
        let mut deliver = |bytes: &[u8]| {
            for byte in bytes.chunks(1) {
                let segments = match sniffer.sniff(byte) {
                    Sniffed::Plain(output) => vec![Segment::Output(output.to_vec())],
                    Sniffed::Segments(segments) => segments,
                };
                for segment in segments {
                    let effects = match segment {
                        Segment::Output(output) => {
                            let effects = state.output(&output);
                            DaemonMsg::Output(output).encode(&mut daemon).unwrap();
                            effects
                        }
                        Segment::Command { control, image } => state.apply(control, image),
                        Segment::Reply(_) | Segment::IndirectRefused { .. } => {
                            panic!("q=2 must suppress malformed replies")
                        }
                    };
                    for effect in effects {
                        match effect {
                            GraphicsEffect::Update(update) => {
                                send_admitted_graphics(&images, &mut daemon, update)
                            }
                            GraphicsEffect::Frame(frame) => send_admitted_graphics(
                                &images,
                                &mut daemon,
                                lyrel_core::core::kitty_graphics::GraphicsUpdate::decode_frame_owned(
                                    frame.into_vec(),
                                )
                                .expect("daemon encoded a valid graphics update"),
                            ),
                            GraphicsEffect::Output(output) => {
                                DaemonMsg::Output(output).encode(&mut daemon).unwrap();
                            }
                            GraphicsEffect::Reply(_) => panic!("q=2 must suppress replies"),
                        }
                    }
                }
            }
        };
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DQAAAEgQGALFXOsAAAAABJRU5ErkJggg==";
        let compressed_png = "eJzrDPBz5+WS4mJgYOD19HAJYmBgYARhDjYGBgZ50SOdYAkXx5CKOck/zh+4wMDA0sjYoBN6bgMDAwODp6ufyzqnhCYAzeMQYw==";
        for (id, format, compression, payload) in [
            (810, 100, "", png),
            (811, 100, ",o=z", compressed_png),
            (812, 32, ",o=z", "eJz7z8DQAAAEgAGA"),
        ] {
            deliver(format!("\x1b[3;4H\x1b_Ga=T,i={id},f={format},s=1,v=1,C=1,q=2{compression},m=1;{}\x1b\\\x1b_Gm=0;{}\x1b\\", &payload[..4], &payload[4..]).as_bytes());
        }
        // Invalid retransmissions cannot remove any accepted placement or move
        // the cursor. The final marker observes the real reader's text order.
        deliver(b"\x1b[7;9H\x1b_Ga=T,i=810,f=100,q=2;iVBORw0KGgoAAAANSUhEUgAAAAEAAAAB\x1b\\\x1b_Ga=T,i=811,s=4294967295,v=4294967295,q=2;AAAA\x1b\\safe");
        for _ in 0..200 {
            if view.read_with(cx, |view, _| {
                view.terminal.images().snapshot().len() == 3
                    && view.terminal.term.lock().grid.cursor.pos.col.0 == 12
            }) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window.update(cx, |_, window, _| window.refresh()).unwrap();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(400));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let images = view.terminal.images().snapshot();
            assert_eq!(images.len(), 3);
            for image in images {
                assert_eq!(
                    image.data.as_ref().unwrap().as_bytes(0).unwrap(),
                    &[0, 0, 255, 128]
                );
                assert_eq!((image.anchor_row, image.anchor_col), (2, 3));
                assert!(
                    image.painted.load(std::sync::atomic::Ordering::Acquire),
                    "validated PNG/raw pixels reach the terminal paint path"
                );
            }
            let term = view.terminal.term.lock();
            assert_eq!(
                (term.grid.cursor.pos.row.0, term.grid.cursor.pos.col.0),
                (6, 12)
            );
        });
    }

    #[gpui_kit::test]
    fn graphics_consumer_region_slice_preserves_texture_and_scales_with_device_cell_geometry(
        cx: &mut TestAppContext,
    ) {
        use lyrel_core::core::kitty_graphics::{GraphicsUpdate, Image, WireFormat};
        use std::sync::Arc;
        let (window, mut daemon) = harness_on(cx, PtySource::Raw);
        let images = window
            .update(cx, |view, _, _| view.terminal.images())
            .unwrap();
        send_admitted_graphics(
            &images,
            &mut daemon,
            GraphicsUpdate::Resource {
                key: 801,
                image: Arc::new(Image {
                    width: 1,
                    height: 2,
                    format: WireFormat::Rgba,
                    compressed: false,
                    data: vec![255, 0, 0, 255, 0, 0, 255, 80],
                }),
            },
        );
        let mut placement = graphics_placement(802, 801, 2, 3);
        placement.x = 0;
        placement.w = 1;
        placement.h = 2;
        placement.cols = 2;
        placement.rows = 4;
        placement.span_rows = 4;
        placement.clip_top = 1;
        placement.clip_bottom = 3;
        send_admitted_graphics(&images, &mut daemon, GraphicsUpdate::Place(placement));
        for _ in 0..200 {
            if window
                .update(cx, |view, _, _| {
                    view.terminal.images().snapshot().len() == 1
                })
                .unwrap()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window
            .update(cx, |view, _, _| {
                let images = view.terminal.images().snapshot();
                let image = &images[0];
                assert_eq!(
                    image.data.as_ref().unwrap().as_bytes(0).unwrap(),
                    &[0, 0, 255, 255, 255, 0, 0, 80]
                );
                let (crop, full) =
                    image.paint_bounds(point(px(0.), px(0.)), px(10.), px(20.), 0, 0, 1.);
                assert_eq!(
                    crop,
                    Bounds::new(point(px(30.), px(60.)), gpui_kit::size(px(20.), px(20.)))
                );
                assert_eq!(
                    full,
                    Bounds::new(point(px(30.), px(40.)), gpui_kit::size(px(20.), px(40.)))
                );
                let (crop, full) =
                    image.paint_bounds(point(px(0.), px(0.)), px(15.), px(30.), 0, 0, 1.5);
                assert_eq!(
                    crop,
                    Bounds::new(point(px(45.), px(90.)), gpui_kit::size(px(30.), px(30.)))
                );
                assert_eq!(
                    full,
                    Bounds::new(point(px(45.), px(60.)), gpui_kit::size(px(30.), px(60.)))
                );
            })
            .unwrap();
        send_graphics(
            &mut daemon,
            GraphicsUpdate::Remove {
                placements: vec![802],
                resources: vec![],
            },
        );
        for _ in 0..200 {
            if window
                .update(cx, |view, _, _| {
                    view.terminal.images().snapshot().is_empty()
                })
                .unwrap()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window
            .update(cx, |view, window, _| {
                window.refresh();
                assert!(
                    view.terminal.images().snapshot().is_empty(),
                    "permanently clipped/deleted slices cannot return on paint"
                );
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn graphics_consumer_uses_session_history_origin_and_screen_not_local_cursor(
        cx: &mut TestAppContext,
    ) {
        use lyrel_core::core::kitty_graphics::{GraphicsUpdate, Image, WireFormat};
        use std::sync::Arc;

        let (window, mut daemon) = harness_on(cx, PtySource::Raw);
        let images = window
            .update(cx, |view, _, _| view.terminal.images())
            .unwrap();
        send_admitted_graphics(
            &images,
            &mut daemon,
            GraphicsUpdate::Resource {
                key: 901,
                image: Arc::new(Image {
                    width: 1,
                    height: 1,
                    format: WireFormat::Rgba,
                    compressed: false,
                    data: vec![200, 40, 10, 80],
                }),
            },
        );
        let mut placement = graphics_placement(902, 901, 0, 0);
        placement.anchor_row = 10_005;
        placement.anchor_col = 3;
        placement.x = 0;
        send_admitted_graphics(&images, &mut daemon, GraphicsUpdate::Place(placement));
        send_graphics(
            &mut daemon,
            GraphicsUpdate::Screen {
                screen: 0,
                history_origin: 10_003,
                epoch: 0,
            },
        );
        // A decoded resource can exist before its following Screen frame.
        // The later text marker fences the production reader's ordered stream.
        DaemonMsg::Output(b"\x1b[20;60HMAIN-READY\x1b[20;60H".to_vec())
            .encode(&mut daemon)
            .unwrap();
        for _ in 0..200 {
            if window
                .update(cx, |view, _, _| {
                    view.scrollback_text().contains("MAIN-READY")
                        && view.terminal.images().snapshot().len() == 1
                })
                .unwrap()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window
            .update(cx, |view, _, _| {
                assert!(view.scrollback_text().contains("MAIN-READY"));
                let images = view.terminal.images().snapshot();
                assert_eq!(images.len(), 1);
                let (bounds, _) =
                    images[0].paint_bounds(point(px(0.), px(0.)), px(10.), px(20.), 0, 0, 1.);
                assert_eq!(bounds.origin, point(px(30.), px(40.)));
                let (history, _) =
                    images[0].paint_bounds(point(px(0.), px(0.)), px(10.), px(20.), 0, 3, 1.);
                assert_eq!(history.origin.y, px(100.));
            })
            .unwrap();
        send_graphics(
            &mut daemon,
            GraphicsUpdate::Screen {
                screen: 1,
                history_origin: 0,
                epoch: 1,
            },
        );
        DaemonMsg::Output(b"ALT-READY".to_vec())
            .encode(&mut daemon)
            .unwrap();
        for _ in 0..200 {
            if window
                .update(cx, |view, _, _| {
                    view.scrollback_text().contains("ALT-READY")
                        && view.terminal.images().snapshot().is_empty()
                })
                .unwrap()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window
            .update(cx, |view, _, _| {
                assert!(view.scrollback_text().contains("ALT-READY"));
                assert!(view.terminal.images().snapshot().is_empty())
            })
            .unwrap();
        send_graphics(
            &mut daemon,
            GraphicsUpdate::Screen {
                screen: 0,
                history_origin: 10_003,
                epoch: 2,
            },
        );
        DaemonMsg::Output(b"\x1b[20;60HMAIN-RESTORED\x1b[20;60H".to_vec())
            .encode(&mut daemon)
            .unwrap();
        for _ in 0..200 {
            if window
                .update(cx, |view, _, _| {
                    view.scrollback_text().contains("MAIN-RESTORED")
                        && view.terminal.images().snapshot().len() == 1
                })
                .unwrap()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window
            .update(cx, |view, _, _| {
                assert!(view.scrollback_text().contains("MAIN-RESTORED"));
                assert_eq!(view.terminal.images().snapshot().len(), 1)
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn graphics_consumer_upload_places_shared_cropped_bgra_at_session_coordinates(
        cx: &mut TestAppContext,
    ) {
        use lyrel_core::core::kitty_graphics::{GraphicsUpdate, Image, WireFormat};
        use std::sync::Arc;

        let (window, mut daemon) = harness_on(cx, PtySource::Raw);
        let (other, mut other_daemon) = harness_on(cx, PtySource::Raw);
        let images = window
            .update(cx, |view, _, _| view.terminal.images())
            .unwrap();
        let other_images = other
            .update(cx, |view, _, _| view.terminal.images())
            .unwrap();
        send_admitted_graphics(
            &images,
            &mut daemon,
            GraphicsUpdate::Resource {
                key: 11,
                image: Arc::new(Image {
                    width: 2,
                    height: 1,
                    format: WireFormat::Rgba,
                    compressed: false,
                    data: vec![255, 0, 0, 255, 10, 20, 30, 128],
                }),
            },
        );
        DaemonMsg::Output(b"\x1b[3;6Huploaded".to_vec())
            .encode(&mut daemon)
            .unwrap();
        for _ in 0..200 {
            if window
                .update(cx, |view, _, _| {
                    view.terminal.term.lock().grid.cursor.pos.col.0 == 13
                })
                .unwrap()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window
            .update(cx, |view, _, _| {
                assert!(
                    view.terminal.images().snapshot().is_empty(),
                    "upload is not a display command"
                );
            })
            .unwrap();

        send_admitted_graphics(
            &images,
            &mut daemon,
            GraphicsUpdate::Place(graphics_placement(21, 11, 2, 13)),
        );
        DaemonMsg::Output(b"\x1b[5;9H".to_vec())
            .encode(&mut daemon)
            .unwrap();
        send_admitted_graphics(
            &images,
            &mut daemon,
            GraphicsUpdate::Place(graphics_placement(22, 11, 4, 8)),
        );
        DaemonMsg::Output(b"\x1b[9;2H".to_vec())
            .encode(&mut daemon)
            .unwrap();
        for _ in 0..200 {
            let ready = window
                .update(cx, |view, _, _| {
                    view.terminal.images().snapshot().len() == 2
                })
                .unwrap();
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window
            .update(cx, |view, _, _| {
                let images = view.terminal.images().snapshot();
                assert_eq!(images.len(), 2);
                let first = images
                    .iter()
                    .find(|image| image.placement.key == 21)
                    .unwrap();
                let second = images
                    .iter()
                    .find(|image| image.placement.key == 22)
                    .unwrap();
                assert_eq!((first.anchor_row, first.anchor_col), (2, 13));
                assert_eq!((second.anchor_row, second.anchor_col), (4, 8));
                assert_eq!(
                    first.data.as_ref().unwrap().as_bytes(0).unwrap(),
                    &[0, 0, 255, 255, 30, 20, 10, 128]
                );
                assert!(Arc::ptr_eq(
                    first.data.as_ref().unwrap(),
                    second.data.as_ref().unwrap()
                ));
                assert!(Arc::ptr_eq(&first.painted, &second.painted));
                let (crop, full) =
                    first.paint_bounds(point(px(0.), px(0.)), px(10.), px(20.), 0, 0, 1.);
                assert_eq!(
                    crop,
                    Bounds::new(point(px(130.), px(40.)), gpui_kit::size(px(40.), px(40.)))
                );
                assert_eq!(
                    full,
                    Bounds::new(point(px(90.), px(40.)), gpui_kit::size(px(80.), px(40.)))
                );
                let mut natural = first.clone();
                natural.placement.x = 0;
                natural.placement.w = 2;
                natural.placement.cols = 0;
                natural.placement.rows = 0;
                let (natural_bounds, _) =
                    natural.paint_bounds(point(px(0.), px(0.)), px(10.), px(20.), 0, 0, 2.);
                assert_eq!(natural_bounds.size, gpui_kit::size(px(1.), px(0.5)));
                natural.placement.cols = 3;
                natural.placement.offset_x = 4;
                let (width_only, _) =
                    natural.paint_bounds(point(px(0.), px(0.)), px(10.), px(20.), 0, 0, 2.);
                assert_eq!(width_only.size, gpui_kit::size(px(28.), px(14.)));
                assert_eq!(width_only.origin.x, px(132.));
                natural.placement.cols = 0;
                natural.placement.rows = 3;
                natural.placement.clip_bottom = 3;
                natural.placement.offset_x = 0;
                natural.placement.offset_y = 4;
                let (height_only, _) =
                    natural.paint_bounds(point(px(0.), px(0.)), px(10.), px(20.), 0, 0, 2.);
                assert_eq!(height_only.size, gpui_kit::size(px(116.), px(58.)));
                natural.placement.cols = 2;
                let (contained, _) =
                    natural.paint_bounds(point(px(0.), px(0.)), px(10.), px(20.), 0, 0, 2.);
                assert_eq!(
                    contained.size,
                    gpui_kit::size(px(20.), px(10.)),
                    "both spans contain rather than stretch the crop"
                );
            })
            .unwrap();
        other
            .update(cx, |view, _, _| {
                assert!(view.terminal.images().snapshot().is_empty())
            })
            .unwrap();
        send_admitted_graphics(
            &other_images,
            &mut other_daemon,
            GraphicsUpdate::Resource {
                key: 11,
                image: Arc::new(Image {
                    width: 2,
                    height: 1,
                    format: WireFormat::Rgb,
                    compressed: false,
                    data: vec![40, 50, 60, 70, 80, 90],
                }),
            },
        );
        send_admitted_graphics(
            &other_images,
            &mut other_daemon,
            GraphicsUpdate::Place(graphics_placement(21, 11, 0, 0)),
        );
        for _ in 0..200 {
            if other
                .update(cx, |view, _, _| {
                    !view.terminal.images().snapshot().is_empty()
                })
                .unwrap()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let mut replacement = graphics_placement(21, 11, 8, 1);
        replacement.x = 0;
        replacement.cols = 2;
        send_admitted_graphics(&images, &mut daemon, GraphicsUpdate::Place(replacement));
        send_graphics(
            &mut daemon,
            GraphicsUpdate::Remove {
                placements: vec![22],
                resources: vec![],
            },
        );
        DaemonMsg::Output(b"done".to_vec())
            .encode(&mut daemon)
            .unwrap();
        for _ in 0..200 {
            let ready = window
                .update(cx, |view, _, _| {
                    let images = view.terminal.images().snapshot();
                    images.len() == 1 && images[0].placement.cols == 2
                })
                .unwrap();
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window
            .update(cx, |view, _, _| {
                let images = view.terminal.images().snapshot();
                assert_eq!(images.len(), 1);
                assert_eq!(
                    (
                        images[0].placement.key,
                        images[0].placement.x,
                        images[0].placement.cols
                    ),
                    (21, 0, 2)
                );
                assert_eq!((images[0].anchor_row, images[0].anchor_col), (8, 1));
                assert_eq!(
                    images[0].data.as_ref().unwrap().as_bytes(0).unwrap(),
                    &[0, 0, 255, 255, 30, 20, 10, 128]
                );
            })
            .unwrap();
        other
            .update(cx, |view, _, _| {
                let images = view.terminal.images().snapshot();
                assert_eq!(images.len(), 1);
                assert_eq!(
                    images[0].data.as_ref().unwrap().as_bytes(0).unwrap(),
                    &[60, 50, 40, 255, 90, 80, 70, 255]
                );
                assert_eq!(
                    images[0].placement.cols, 4,
                    "the other pane's same-key update must not leak here"
                );
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn graphics_consumer_paint_uses_visible_crop_and_skips_resources_outside_pane(
        cx: &mut TestAppContext,
    ) {
        use lyrel_core::core::kitty_graphics::{GraphicsUpdate, Image, WireFormat};
        use std::sync::{Arc, atomic::Ordering};

        let (window, view, mut daemon) = rooted_harness(cx);
        let images = view.read_with(cx, |view, _| view.terminal.images());
        window.update(cx, |_, window, _| window.refresh()).unwrap();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(400));
        cx.run_until_parked();
        for key in [61, 62] {
            send_admitted_graphics(
                &images,
                &mut daemon,
                GraphicsUpdate::Resource {
                    key,
                    image: Arc::new(Image {
                        width: 2,
                        height: 1,
                        format: WireFormat::Rgba,
                        compressed: false,
                        data: vec![255, 0, 0, 255, 0, 200, 0, 80],
                    }),
                },
            );
        }
        send_admitted_graphics(
            &images,
            &mut daemon,
            GraphicsUpdate::Place(graphics_placement(71, 61, 0, 0)),
        );
        let mut output = b"\r\n".repeat(200);
        output.extend_from_slice(b"\x1b[H");
        DaemonMsg::Output(output).encode(&mut daemon).unwrap();
        send_graphics(
            &mut daemon,
            GraphicsUpdate::Screen {
                screen: 0,
                history_origin: 200,
                epoch: 0,
            },
        );
        send_admitted_graphics(
            &images,
            &mut daemon,
            GraphicsUpdate::Place(graphics_placement(72, 62, 200, 0)),
        );
        // Hold the UI pump until both decodes finish, so the first resource
        // cannot have been submitted to the atlas before scrolling offscreen.
        for _ in 0..200 {
            if view.read_with(cx, |view, _| view.terminal.images().snapshot().len() == 2) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window.update(cx, |_, window, _| window.refresh()).unwrap();
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(400));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let images = view.terminal.images().snapshot();
            let outside = images
                .iter()
                .find(|image| image.placement.key == 71)
                .unwrap();
            let visible = images
                .iter()
                .find(|image| image.placement.key == 72)
                .unwrap();
            assert!(
                !outside.painted.load(Ordering::Acquire),
                "fully clipped resources must not allocate atlas tiles"
            );
            assert!(
                visible.painted.load(Ordering::Acquire),
                "real TerminalElement paint must claim the visible resource"
            );
            assert_eq!(
                visible.data.as_ref().unwrap().as_bytes(0).unwrap(),
                &[0, 0, 255, 255, 0, 200, 0, 80]
            );
            assert_eq!(
                (
                    visible.placement.x,
                    visible.placement.w,
                    visible.placement.h
                ),
                (1, 1, 1)
            );
        });
    }

    #[gpui_kit::test]
    fn clearing_the_scrollback_drops_the_selection_anchored_in_it(cx: &mut TestAppContext) {
        let (window, mut daemon) = harness(cx);

        // Overflow the 24-row viewport so there is a scrollback to purge.
        let mut out = Vec::new();
        for i in 0..60 {
            out.extend_from_slice(format!("line {i}\r\n").as_bytes());
        }
        DaemonMsg::Output(out).encode(&mut daemon).unwrap();
        for _ in 0..200 {
            let filled = window
                .update(cx, |view, _, _| {
                    view.terminal.term.lock().grid.history_size() > 0
                })
                .unwrap();
            if filled {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        window
            .update(cx, |view, _, cx| {
                let history = view.terminal.term.lock().grid.history_size();
                assert!(history > 0, "the test needs a scrollback to clear");

                // A selection reaching into history must not survive its purge.
                view.terminal.term.lock().selection = Some(Selection::new(
                    SelectionType::Simple,
                    Pos::new(Line(-1), Column(0)),
                    Side::Left,
                ));

                view.clear_scrollback(cx);
            })
            .unwrap();
        daemon
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        loop {
            if let lyrel_core::daemon::protocol::ClientMsg::ClearPresentation { history } =
                lyrel_core::daemon::protocol::ClientMsg::read(&mut daemon).unwrap()
            {
                assert!(history);
                break;
            }
        }
        // The real daemon applies this in its output lock and emits this same
        // text sequence before graphics removals. The consumer must wait for it.
        DaemonMsg::Output(b"\x1b[2J\x1b[3J".to_vec())
            .encode(&mut daemon)
            .unwrap();
        for _ in 0..200 {
            if window
                .update(cx, |view, _, _| {
                    let term = view.terminal.term.lock();
                    term.selection.is_none() && term.grid.history_size() == 0
                })
                .unwrap()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window
            .update(cx, |view, _, _| {
                assert!(
                    view.terminal.term.lock().selection.is_none(),
                    "purged history cannot retain its selection"
                );
                assert_eq!(view.terminal.term.lock().grid.history_size(), 0);
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn a_theme_change_reaches_only_the_panes_that_asked(cx: &mut TestAppContext) {
        let set_background = |cx: &mut TestAppContext, bg: gpui_kit::Hsla| {
            cx.update(|cx| gpui_kit::component::Theme::global_mut(cx).background = bg)
        };
        let (_asked_window, mut asked) = harness(cx);
        let (_plain_window, mut plain) = harness(cx);
        set_background(cx, gpui_kit::white());

        DaemonMsg::Output(b"\x1b[?2031h\x1b[?996n".to_vec())
            .encode(&mut asked)
            .unwrap();
        assert_eq!(
            pumped_input(cx, &mut asked, 20).as_deref(),
            Some("\x1b[?997;2n"),
            "996 answers the current scheme"
        );

        set_background(cx, gpui_kit::black());
        assert_eq!(
            pumped_input(cx, &mut asked, 20).as_deref(),
            Some("\x1b[?997;1n")
        );
        DaemonMsg::Output(b"\x1b]11;?\x07".to_vec())
            .encode(&mut asked)
            .unwrap();
        assert!(
            pumped_input(cx, &mut asked, 20)
                .is_some_and(|reply| reply.contains("11;rgb:0000/0000/0000")),
            "OSC 11 answers with the background the flip left"
        );

        set_background(cx, gpui_kit::white());
        assert_eq!(
            pumped_input(cx, &mut asked, 20).as_deref(),
            Some("\x1b[?997;2n")
        );
        assert_eq!(
            pumped_input(cx, &mut plain, 2),
            None,
            "a pane that never set 2031 is not written to"
        );

        DaemonMsg::Output(b"\x1b[?2031l".to_vec())
            .encode(&mut asked)
            .unwrap();
        assert_eq!(pumped_input(cx, &mut asked, 1), None);
        set_background(cx, gpui_kit::black());
        assert_eq!(pumped_input(cx, &mut asked, 2), None, "2031 switched off");
    }

    #[gpui_kit::test]
    fn a_reattach_that_replays_2031_reports_the_scheme_once(cx: &mut TestAppContext) {
        let (_window, mut daemon) = harness(cx);
        cx.update(|cx| gpui_kit::component::Theme::global_mut(cx).background = gpui_kit::black());
        // What a replay sends: the modes ahead of the ring, then each ring
        // segment behind its size, then the shell's state. Nothing live
        // follows: an idle pane still hears once.
        let size = lyrel_core::daemon::protocol::WinSize {
            cols: 80,
            rows: 24,
            cell_w: 8,
            cell_h: 16,
        };
        let mut replay = Vec::new();
        for frame in [
            DaemonMsg::Snapshot(b"\x1b[?2031h".to_vec()),
            DaemonMsg::Size(size),
            DaemonMsg::Snapshot(b"\x1b[?996n".to_vec()),
            DaemonMsg::Snapshot(b"$ ".to_vec()),
            DaemonMsg::Prompt {
                active: true,
                at_prompt: false,
                last_exit: None,
            },
        ] {
            frame.encode(&mut replay).unwrap();
        }
        std::io::Write::write_all(&mut daemon, &replay).unwrap();
        assert_eq!(
            pumped_input(cx, &mut daemon, 20).as_deref(),
            Some("\x1b[?997;1n"),
            "the theme may have flipped while detached"
        );
        assert_eq!(
            pumped_input(cx, &mut daemon, 2),
            None,
            "one report for the whole replay, and the replayed 996 is not answered"
        );
    }

    /// A program that switched 2031 on and died without `?2031l` leaves a
    /// replay whose last word is still `?2031h`. The shell that owns the pane
    /// now never asked, so neither a reattach nor a theme flip may type a
    /// report into its command line.
    #[gpui_kit::test]
    fn a_dead_programs_2031_never_reaches_the_shell(cx: &mut TestAppContext) {
        let set_background = |cx: &mut TestAppContext, bg: gpui_kit::Hsla| {
            cx.update(|cx| gpui_kit::component::Theme::global_mut(cx).background = bg)
        };
        let dead = b"\x1b]133;C;claude\x07\x1b[?2031hclaude output\r\n";
        let prompt = b"\x1b]133;D;137\x07\x1b]133;A\x07$ \x1b]133;B\x07";
        let restored = lyrel_core::daemon::pane::restore_preamble(Some("this shell is new"));

        for tail in [&prompt[..], &restored[..]] {
            let (_window, mut daemon) = harness(cx);
            set_background(cx, gpui_kit::white());
            let mut replay = Vec::new();
            for frame in [
                DaemonMsg::Snapshot(dead.to_vec()),
                DaemonMsg::Snapshot(tail.to_vec()),
            ] {
                frame.encode(&mut replay).unwrap();
            }
            std::io::Write::write_all(&mut daemon, &replay).unwrap();
            assert_eq!(
                pumped_input(cx, &mut daemon, 2),
                None,
                "a reattach reports nothing"
            );
            set_background(cx, gpui_kit::black());
            assert_eq!(pumped_input(cx, &mut daemon, 2), None, "nor does a flip");
        }

        // A ring takes many reads. One that ends after the segment holding
        // `?2031h` and before the one holding the prompt is not the end of
        // the replay.
        let (_window, mut daemon) = harness(cx);
        set_background(cx, gpui_kit::white());
        let size = lyrel_core::daemon::protocol::WinSize {
            cols: 80,
            rows: 24,
            cell_w: 8,
            cell_h: 16,
        };
        let mut head = Vec::new();
        DaemonMsg::Size(size).encode(&mut head).unwrap();
        DaemonMsg::Snapshot(dead.to_vec())
            .encode(&mut head)
            .unwrap();
        std::io::Write::write_all(&mut daemon, &head).unwrap();
        assert_eq!(
            pumped_input(cx, &mut daemon, 2),
            None,
            "half a replay reports nothing"
        );
        let mut rest = Vec::new();
        DaemonMsg::Size(size).encode(&mut rest).unwrap();
        DaemonMsg::Snapshot(prompt.to_vec())
            .encode(&mut rest)
            .unwrap();
        DaemonMsg::Prompt {
            active: true,
            at_prompt: true,
            last_exit: Some(137),
        }
        .encode(&mut rest)
        .unwrap();
        std::io::Write::write_all(&mut daemon, &rest).unwrap();
        assert_eq!(pumped_input(cx, &mut daemon, 2), None, "nor does the rest");

        // Live, the same: the program's exit and the next prompt end it.
        let (_window, mut live) = harness(cx);
        set_background(cx, gpui_kit::white());
        DaemonMsg::Output(dead.to_vec()).encode(&mut live).unwrap();
        assert_eq!(pumped_input(cx, &mut live, 1), None);
        set_background(cx, gpui_kit::black());
        assert_eq!(
            pumped_input(cx, &mut live, 20).as_deref(),
            Some("\x1b[?997;1n")
        );
        DaemonMsg::Output(prompt.to_vec())
            .encode(&mut live)
            .unwrap();
        assert_eq!(pumped_input(cx, &mut live, 1), None);
        set_background(cx, gpui_kit::white());
        assert_eq!(
            pumped_input(cx, &mut live, 2),
            None,
            "a shell at its prompt hears nothing"
        );
        DaemonMsg::Output(b"\x1b[?996n".to_vec())
            .encode(&mut live)
            .unwrap();
        assert_eq!(
            pumped_input(cx, &mut live, 20).as_deref(),
            Some("\x1b[?997;2n"),
            "a live 996 is still answered"
        );
    }

    /// Shaped after what macOS actually delivers, measured on a wheel mouse and
    /// a trackpad: both arrive as pixels, and only the trackpad ever reports a
    /// phase. One wheel detent is ~103px, roughly five lines at a 21px line
    /// height; a trackpad event is a fraction of that but can reach ~3 lines
    /// when flicked, which is why phase and not size decides.
    fn wheel(view: &TerminalView, lines: f32, phase: gpui_kit::TouchPhase) -> ScrollEvent {
        ScrollEvent {
            delta: gpui_kit::ScrollDelta::Pixels(point(
                px(0.),
                px(lines * view.line_height.as_f32()),
            )),
            touch_phase: phase,
            ..Default::default()
        }
    }

    fn notch(view: &TerminalView, lines: f32) -> ScrollEvent {
        wheel(view, lines, gpui_kit::TouchPhase::Moved)
    }

    #[gpui_kit::test]
    fn a_tab_on_a_detached_remote_pane_never_asks_for_a_listing(cx: &mut TestAppContext) {
        use std::io::Write as _;
        lyrel_ui_base::config::pin_test_config_dir();
        let (window, mut daemon) = harness(cx);
        DaemonMsg::Prompt {
            active: true,
            at_prompt: true,
            last_exit: None,
        }
        .encode(&mut daemon)
        .unwrap();
        DaemonMsg::Cwd(std::path::PathBuf::from("/home/me/proj"))
            .encode(&mut daemon)
            .unwrap();
        daemon.flush().unwrap();
        wait_for_input_active(&window, cx);
        for _ in 0..200 {
            if window
                .update(cx, |view, _, _| view.cwd().is_some())
                .unwrap()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        window
            .update(cx, |view, _, cx| {
                view.input.editor_mut().set("ls /home/me/");
                bind_to_a_disconnected_remote_workspace(view, cx);
                assert!(
                    view.remote_ssh_cwd().is_some(),
                    "the pane has to look remote enough to want a listing at all"
                );

                view.tab_pressed(true, cx);
                assert!(
                    view.completion.notice_text().is_none(),
                    "a Tab must not send an SFTP listing down a link that is not attached"
                );
                assert_eq!(
                    view.input.editor().text(),
                    "ls /home/me/",
                    "and the line stays where it was"
                );
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn a_disconnected_remote_pane_swallows_every_kind_of_typing(cx: &mut TestAppContext) {
        let (window, mut daemon) = harness(cx);
        window
            .update(cx, |view, window, cx| {
                bind_to_a_disconnected_remote_workspace(view, cx);

                type_char(view, "x", window, cx);
                view.commit_text("y", cx);
                view.paste("pasted".into(), cx);
                view.send_to_pty(b"raw", cx);
                view.dump_hold(0, cx);
            })
            .unwrap();
        assert_eq!(
            next_input_until_timeout(&mut daemon),
            None,
            "a read-only window must not put one byte of typing on the wire"
        );
    }

    #[gpui_kit::test]
    fn a_disconnected_remote_pane_still_selects_and_copies(cx: &mut TestAppContext) {
        let (window, mut daemon) = harness(cx);
        DaemonMsg::Output(b"secrets".to_vec())
            .encode(&mut daemon)
            .unwrap();
        for _ in 0..400 {
            cx.run_until_parked();
            let ready = window
                .update(cx, |view, _, _| {
                    let term = view.terminal.term.clone();
                    let term = term.lock();
                    term.grid[Line(0)][Column(0)].c() == 's'
                })
                .unwrap();
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let chord = |key: &str| KeyDownEvent {
            keystroke: gpui_kit::Keystroke {
                modifiers: Modifiers {
                    platform: true,
                    ..Modifiers::default()
                },
                key: key.into(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        };
        window
            .update(cx, |view, window, cx| {
                bind_to_a_disconnected_remote_workspace(view, cx);
                view.terminal.exited = true;
                view.on_key_down(&chord("a"), window, cx);
                assert!(
                    view.terminal.term.lock().selection.is_some(),
                    "⌘A must still select on a read-only window"
                );
                view.on_key_down(&chord("c"), window, cx);
            })
            .unwrap();
        let copied = cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert!(
            copied.is_some_and(|t| t.contains("secrets")),
            "⌘C must still copy on a read-only window"
        );
    }

    #[gpui_kit::test]
    fn a_disconnected_remote_pane_still_answers_terminal_queries(cx: &mut TestAppContext) {
        let (window, mut daemon) = harness(cx);
        window
            .update(cx, |view, _, cx| {
                bind_to_a_disconnected_remote_workspace(view, cx);
                view.handle_event(PaneEvent::PtyWrite("\x1b[?62;c".into()), cx);
            })
            .unwrap();
        assert_eq!(
            next_input(&mut daemon),
            b"\x1b[?62;c".to_vec(),
            "a query reply is the emulator's answer, not the user's typing"
        );
    }

    /// What the link supervisor's relink sweep keys off: a workspace pane
    /// whose link died asks to come back, until its machine refuses.
    #[gpui_kit::test]
    fn only_a_dead_workspace_pane_wants_a_relink(cx: &mut TestAppContext) {
        let (window, _daemon) = harness(cx);
        window
            .update(cx, |view, _, cx| {
                bind_to_a_disconnected_remote_workspace(view, cx);
                assert!(!view.wants_relink(), "a live pane asks for nothing");
                view.handle_event(PaneEvent::Exit, cx);
                assert!(view.wants_relink());
                view.abandon_relink();
                assert!(!view.wants_relink(), "a refusal is final");
            })
            .unwrap();
    }

    /// The daemon keeps one subscriber per pane, so a second `Attach` for a
    /// pane already being dialled for kicks the first off. A pane claimed for
    /// an attempt therefore asks for nothing until that attempt reports back —
    /// otherwise the pump, which sweeps every 250 ms, would join a dial that
    /// can sit fifteen seconds waiting for the far end's verdict.
    #[gpui_kit::test]
    fn a_pane_already_being_dialled_for_asks_for_nothing(cx: &mut TestAppContext) {
        let (window, _daemon) = harness(cx);
        window
            .update(cx, |view, _, cx| {
                bind_to_a_disconnected_remote_workspace(view, cx);
                view.handle_event(PaneEvent::Exit, cx);
                assert!(view.wants_relink());
                view.mark_relinking();
                assert!(!view.wants_relink(), "the attempt on the wire owns it");
                view.relink_settled();
                assert!(
                    view.wants_relink(),
                    "an attempt that came back wrong frees it"
                );
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn an_exited_local_pane_still_swallows_every_key(cx: &mut TestAppContext) {
        let (window, _daemon) = harness(cx);
        window
            .update(cx, |view, window, cx| {
                view.terminal.exited = true;
                let cmd_a = KeyDownEvent {
                    keystroke: gpui_kit::Keystroke {
                        modifiers: Modifiers {
                            platform: true,
                            ..Modifiers::default()
                        },
                        key: "a".into(),
                        key_char: None,
                    },
                    is_held: false,
                    prefer_character_input: false,
                };
                view.on_key_down(&cmd_a, window, cx);
                assert!(
                    view.terminal.term.lock().selection.is_none(),
                    "an exited local pane is finished; its keyboard is unchanged"
                );
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn a_local_pane_types_exactly_as_it_always_did(cx: &mut TestAppContext) {
        let (window, mut daemon) = harness(cx);
        window
            .update(cx, |view, window, cx| {
                bind_to_a_disconnected_remote_workspace(view, cx);
                view.set_workspace(None);
                assert!(view.accepts_input(cx));
                type_char(view, "z", window, cx);
            })
            .unwrap();
        assert_eq!(next_input(&mut daemon), b"z".to_vec());
    }

    #[gpui_kit::test]
    fn a_relink_moves_the_pane_onto_the_new_socket_and_resets_the_mirror(cx: &mut TestAppContext) {
        let (window, mut old_daemon) = harness(cx);
        let read_row = |cx: &mut TestAppContext, len: usize| -> String {
            window
                .update(cx, |view, _, _| {
                    let term = view.terminal.term.clone();
                    let term = term.lock();
                    let grid = &term.grid;
                    (0..len).map(|c| grid[Line(0)][Column(c)].c()).collect()
                })
                .unwrap()
        };

        DaemonMsg::Output(b"before".to_vec())
            .encode(&mut old_daemon)
            .unwrap();
        let mut seen = String::new();
        for _ in 0..400 {
            cx.run_until_parked();
            seen = read_row(cx, 6);
            if seen == "before" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(seen, "before", "the pre-drop screen is what we relink over");

        let (new_client, mut new_daemon) = super::test_stream_pair();
        window
            .update(cx, |view, _, cx| {
                view.adopt_relink(
                    new_client,
                    Vec::new(),
                    &crate::legacy_terminal::route::PaneRoute::Local,
                    RelinkLayout {
                        size: TermSize::new(100, 30),
                        cell_w: 8,
                        cell_h: 17,
                    },
                    cx,
                )
                .expect("the swap itself cannot fail");
                assert_eq!(
                    view.title, "lyrel",
                    "a relinked pane is not \"process exited\""
                );
            })
            .unwrap();
        assert_ne!(
            read_row(cx, 6),
            "before",
            "the mirror must be reset before the daemon replays onto it"
        );

        let resize = loop {
            match ClientMsg::read(&mut new_daemon).expect("the new socket is live") {
                ClientMsg::Resize(win) => break win,
                _ => continue,
            }
        };
        assert_eq!((resize.cols, resize.rows), (100, 30));

        window
            .update(cx, |view, _, cx| view.send_to_pty(b"after", cx))
            .unwrap();
        assert_eq!(next_input(&mut new_daemon), b"after".to_vec());

        let mut leftovers: Vec<Vec<u8>> = Vec::new();
        loop {
            match ClientMsg::read(&mut old_daemon) {
                Ok(ClientMsg::Input(bytes)) => leftovers.push(bytes),
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        assert!(
            leftovers.is_empty(),
            "the retired socket must never see another byte: {leftovers:?}"
        );
    }

    #[gpui_kit::test]
    fn buffer_search_honors_case_and_regex_toggles(cx: &mut TestAppContext) {
        let (window, mut daemon) = harness(cx);

        DaemonMsg::Output(b"Hello World\r\nhello world\r\nWORLD wide\r\n".to_vec())
            .encode(&mut daemon)
            .unwrap();

        for _ in 0..200 {
            let ready = window
                .update(cx, |v, _, _| {
                    let term = v.terminal.term.lock();
                    let grid = &term.grid;
                    (0..grid.screen_lines() as i32)
                        .any(|l| (0..grid.columns()).any(|c| grid[Line(l)][Column(c)].c() == 'W'))
                })
                .unwrap();
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        window
            .update(cx, |view, window, cx| {
                fn set_query(
                    view: &mut TerminalView,
                    q: &str,
                    window: &mut Window,
                    cx: &mut Context<TerminalView>,
                ) {
                    let input = view.search_input().unwrap().clone();
                    input.update(cx, |s, cx| s.set_value(q, window, cx));
                    view.recompute_matches(cx);
                }

                view.open_search(window, cx);
                assert!(view.is_search_open(), "Cmd+F opens the bar");

                set_query(view, "world", window, cx);
                assert_eq!(view.search_match_count(), 3);
                assert!(!view.search_has_regex_error());

                view.toggle_search_case(cx);
                assert_eq!(
                    view.search_match_count(),
                    1,
                    "case-sensitive leaves only the lowercase line"
                );
                view.toggle_search_case(cx);

                set_query(view, "wor.d", window, cx);
                assert_eq!(
                    view.search_match_count(),
                    0,
                    "plain text does not match through the dot"
                );
                view.toggle_search_regex(cx);
                assert_eq!(
                    view.search_match_count(),
                    3,
                    "regex matches through the dot"
                );

                set_query(view, "(", window, cx);
                assert!(view.search_has_regex_error());
                assert_eq!(view.search_match_count(), 0);
                view.toggle_search_regex(cx);
                view.recompute_matches(cx);
                assert!(!view.search_has_regex_error());

                view.close_search(window, cx);
                assert_eq!(view.search.last_query(), "(");
                assert!(!view.is_search_open());
            })
            .unwrap();
    }

    /// A match point is an absolute (line, column) against the width it was
    /// scanned at, so a column change reflows the text out from under every
    /// highlight. Output rescans them, but a quiet pane has none coming —
    /// the resize itself has to rescan (#586).
    #[gpui_kit::test]
    fn a_column_resize_rescans_the_open_searchs_highlights(cx: &mut TestAppContext) {
        // Rooted: the open bar's input reaches for `Root` when a frame draws
        // (see `rooted_harness`).
        let (window, view, mut daemon) = rooted_harness(cx);

        // 76 columns of text: one row at 80 wide, wrapped onto two at 40.
        let mut line = vec![b'a'; 70];
        line.extend_from_slice(b"needle\r\n");
        DaemonMsg::Output(line).encode(&mut daemon).unwrap();

        for _ in 0..200 {
            let ready = cx.update(|cx| {
                let v = view.read(cx);
                let term = v.terminal.term.lock();
                let grid = &term.grid;
                (0..grid.screen_lines() as i32)
                    .any(|l| (0..grid.columns()).any(|c| grid[Line(l)][Column(c)].c() == 'n'))
            });
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    v.open_search(window, cx);
                    let input = v.search_input().unwrap().clone();
                    input.update(cx, |s, cx| s.set_value("needle", window, cx));
                    v.recompute_matches(cx);
                    let before = *v.search_session().unwrap().matches[0].start();
                    assert_eq!(
                        (before.row.0, before.col.0),
                        (0, 70),
                        "one unwrapped row at 80 columns"
                    );

                    // No output, no debounce: the resize alone has to move the
                    // highlight to where the reflow put the text. Where exactly
                    // the wrapped half lands (next row, or the first half pushed
                    // into scrollback) is the grid's business — what matters is
                    // that the highlight sits on the needle, not its old row.
                    v.set_grid_size(40, 24, px(8.), px(17.), 1., cx);
                    let after = *v.search_session().unwrap().matches[0].start();
                    assert_ne!(
                        (after.row.0, after.col.0),
                        (0, 70),
                        "column 70 does not even exist at 40 wide — a stale point"
                    );
                    let term = v.terminal.term.lock();
                    let cell = term.grid[after.row][after.col].c();
                    drop(term);
                    assert_eq!(cell, 'n', "the highlight follows the reflowed text");

                    // A rows-only change reflows nothing; the scan must not move.
                    v.set_grid_size(40, 12, px(8.), px(17.), 1., cx);
                    let still = *v.search_session().unwrap().matches[0].start();
                    assert_eq!((still.row.0, still.col.0), (after.row.0, after.col.0));
                });
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn run_command_line_submits_multiline_scoped_launch_as_one_bracketed_paste(
        cx: &mut TestAppContext,
    ) {
        let (_window, view, mut daemon) = rooted_harness(cx);
        DaemonMsg::Output(b"\x1b[?2004h".to_vec())
            .encode(&mut daemon)
            .unwrap();
        for _ in 0..200 {
            let bracketed = cx.update(|cx| {
                view.read(cx)
                    .terminal
                    .term
                    .lock()
                    .mode()
                    .contains(Mode::BRACKETED_PASTE)
            });
            if bracketed {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(cx.update(|cx| {
            view.read(cx)
                .terminal
                .term
                .lock()
                .mode()
                .contains(Mode::BRACKETED_PASTE)
        }));

        cx.update(|cx| {
            view.read(cx)
                .run_command_line("& {\n    Write-Output 'scoped-launch-ok'\n}")
        });
        assert_eq!(
            next_input(&mut daemon),
            b"\x1b[200~& {\n    Write-Output 'scoped-launch-ok'\n}\x1b[201~\r"
        );
    }

    /// The composer end to end on a live pane: laid over the agent's input
    /// once the input is on screen, a message leaves as one paste and then its
    /// own Enter, the box steps aside — keyboard and all — while the agent
    /// shows something else where its input goes, comes back when the input
    /// does, and is gone when the agent quits.
    #[gpui_kit::test]
    fn the_composer_stands_in_for_the_agents_input_and_steps_aside_for_its_prompts(
        cx: &mut TestAppContext,
    ) {
        use lyrel_core::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};

        let (window, view, mut daemon) = rooted_harness(cx);
        let draw = |cx: &mut TestAppContext| {
            window.update(cx, |_, window, _| window.refresh()).unwrap();
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(400));
            cx.run_until_parked();
        };
        let wait_for = |cx: &mut TestAppContext, want: &dyn Fn(&TerminalView) -> bool| {
            for _ in 0..200 {
                if cx.update(|cx| want(view.read(cx))) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("the pane never got there");
        };
        let screen_has = |v: &TerminalView, needle: char| {
            let term = v.terminal.term.lock();
            let grid = &term.grid;
            (0..grid.screen_lines() as i32)
                .any(|l| (0..grid.columns()).any(|c| grid[Line(l)][Column(c)].c() == needle))
        };
        // Let the window lay the grid out first: the agent draws for the size
        // it is given, as Pi does after every resize.
        draw(cx);
        let (cols, lines) = cx.update(|cx| {
            let term = view.read(cx).terminal.term.lock();
            (term.columns(), term.screen_lines())
        });
        let rule = "─".repeat(cols);
        // Pi's input, as it draws it: the prompt between two rules
        // at the bottom of the screen, its status row under them.
        let input = format!(
            "\x1b[2J\x1b[H⏺ Ready.\x1b[{};1H{rule}\x1b[{};1H> \x1b[{};1H{rule}\x1b[{};1H  ? for shortcuts",
            lines - 3,
            lines - 2,
            lines - 1,
            lines,
        );

        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.toggle_composer(window, cx));
            })
            .unwrap();
        assert!(
            cx.update(|cx| view.read(cx).composer.is_none()),
            "a shell has nobody to compose for"
        );

        DaemonMsg::Agent(Some(CLIAgent::Pi))
            .encode(&mut daemon)
            .unwrap();
        DaemonMsg::Output(format!("\x1b[?2004h{input}").into_bytes())
            .encode(&mut daemon)
            .unwrap();
        wait_for(cx, &|v| {
            v.agent() == Some(CLIAgent::Pi)
                && screen_has(v, '>')
                && v.terminal
                    .term
                    .lock()
                    .mode()
                    .contains(Mode::BRACKETED_PASTE)
        });
        let rows = cx.update(|cx| view.read(cx).terminal.size().rows);

        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.toggle_composer(window, cx));
            })
            .unwrap();
        draw(cx);
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    assert!(
                        v.composer_shown(),
                        "the input is on screen, so the box is over it"
                    );
                    let input = v.composer.as_ref().unwrap().input.clone();
                    assert!(
                        input.read(cx).focus_handle(cx).is_focused(window),
                        "opening the box puts the caret in it"
                    );
                    input.update(cx, |s, cx| s.set_value("one\ntwo", window, cx));
                });
            })
            .unwrap();
        assert_eq!(
            cx.update(|cx| view.read(cx).terminal.size().rows),
            rows,
            "laid over the input, the box leaves the grid its rows"
        );

        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.submit_composer(window, cx));
            })
            .unwrap();
        draw(cx);
        assert_eq!(next_input(&mut daemon), b"\x1b[200~one\ntwo\x1b[201~");
        assert_eq!(
            next_input(&mut daemon),
            b"\r",
            "Enter goes as its own write"
        );
        assert_eq!(
            cx.update(|cx| view
                .read(cx)
                .composer
                .as_ref()
                .unwrap()
                .input
                .read(cx)
                .value()),
            "",
            "a sent message leaves the box"
        );

        // A click on the grid takes the keyboard out of the box, and it
        // stays out: the box does not pull it back on the next frame.
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| window.focus(&v.focus_handle, cx));
            })
            .unwrap();
        draw(cx);
        draw(cx);
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, _| {
                    assert!(
                        v.focus_handle.is_focused(window),
                        "the keyboard stays where the click put it"
                    );
                    assert!(!v.composer_focused);
                });
            })
            .unwrap();

        // A paste at the grid is for the input under the box: it goes into
        // the box, and the keyboard with it — never unseen into the agent.
        view.update(cx, |v, cx| v.paste("pasted\nhere".into(), cx));
        draw(cx);
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    let input = v.composer.as_ref().unwrap().input.clone();
                    assert_eq!(input.read(cx).value(), "pasted\nhere");
                    assert!(input.read(cx).focus_handle(cx).is_focused(window));
                    input.update(cx, |s, cx| s.set_value("", window, cx));
                });
            })
            .unwrap();

        // A picker takes the input's place. Past the grace period the box
        // steps aside and the keyboard goes to the TUI.
        DaemonMsg::Output(
            b"\x1b[2J\x1b[H Select model\r\n \xe2\x9d\xaf 1. Opus\r\n   2. Sonnet".to_vec(),
        )
        .encode(&mut daemon)
        .unwrap();
        wait_for(cx, &|v| !screen_has(v, '─'));
        draw(cx);
        std::thread::sleep(super::super::composer::STEP_ASIDE_AFTER);
        draw(cx);
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, _| {
                    assert!(!v.composer_shown(), "the picker is not covered");
                    assert!(
                        v.focus_handle.is_focused(window),
                        "the picker has the keyboard"
                    );
                });
            })
            .unwrap();

        // The input comes back, and so do the box and its caret.
        DaemonMsg::Output(input.clone().into_bytes())
            .encode(&mut daemon)
            .unwrap();
        wait_for(cx, &|v| screen_has(v, '─'));
        draw(cx);
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    assert!(v.composer_shown());
                    let input = v.composer.as_ref().unwrap().input.clone();
                    assert!(input.read(cx).focus_handle(cx).is_focused(window));
                });
            })
            .unwrap();

        // A question the hooks report steps it aside at once, and nothing in
        // the box is sent as the answer.
        DaemonMsg::AgentStatus(Some(Box::new(AgentSessionState {
            status: AgentStatus::Waiting,
            rich: true,
            ..Default::default()
        })))
        .encode(&mut daemon)
        .unwrap();
        wait_for(cx, &|v| {
            v.agent_session()
                .is_some_and(|s| s.status == AgentStatus::Waiting)
        });
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    let input = v.composer.as_ref().unwrap().input.clone();
                    input.update(cx, |s, cx| s.set_value("yes", window, cx));
                    v.submit_composer(window, cx);
                });
            })
            .unwrap();
        draw(cx);
        assert_eq!(
            next_input_until_timeout(&mut daemon),
            None,
            "a question in the TUI is not answered from the box"
        );
        assert!(cx.update(|cx| !view.read(cx).composer_shown()));
        assert_eq!(
            cx.update(|cx| view
                .read(cx)
                .composer
                .as_ref()
                .unwrap()
                .input
                .read(cx)
                .value()),
            "yes",
            "the held message stays in the box"
        );

        DaemonMsg::Agent(None).encode(&mut daemon).unwrap();
        wait_for(cx, &|v| v.agent().is_none());
        draw(cx);
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, _| {
                    assert!(!v.composer_shown(), "no agent, no box");
                    assert!(
                        v.focus_handle.is_focused(window),
                        "the keyboard goes back to the terminal"
                    );
                });
            })
            .unwrap();
    }

    /// The agent composer is the product's framework-backed Textarea. The
    /// 0.10 input engine covers grapheme deletion, long-paste caret reveal,
    /// composition commit and secondary Enter. The draft and the bytes the
    /// pane receives are what the user sees; a component-internal flag is not
    /// enough.
    #[gpui_kit::test]
    fn composer_textarea_handles_grapheme_paste_composition_and_secondary_enter(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::EntityInputHandler as _;
        use gpui_kit::component::input;
        use lyrel_core::core::cli_agent::CLIAgent;

        let (window, view, mut daemon) = rooted_harness(cx);
        let draw = |cx: &mut TestAppContext| {
            window.update(cx, |_, window, _| window.refresh()).unwrap();
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(400));
            cx.run_until_parked();
        };

        // Hermes is a real agent, but it does not paint an input for the box
        // to cover: the composer docks under the grid. That exercises the same
        // Textarea without depending on another program's screen geometry.
        DaemonMsg::Agent(Some(CLIAgent::Hermes))
            .encode(&mut daemon)
            .unwrap();
        let mut reported = false;
        for _ in 0..200 {
            draw(cx);
            if cx.update(|cx| view.read(cx).agent() == Some(CLIAgent::Hermes)) {
                reported = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(reported, "the pane never reported its agent");

        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.toggle_composer(window, cx));
            })
            .unwrap();
        draw(cx);
        let composer_input = cx.update(|cx| {
            let v = view.read(cx);
            assert!(v.composer_shown(), "an agent gets a composer");
            assert!(v.composer_focused);
            v.composer.as_ref().unwrap().input.clone()
        });

        // Backspace must remove the whole grapheme cluster, not split the
        // family sequence into a dangling joiner.
        window
            .update(cx, |_, window, cx| {
                assert!(
                    composer_input.read(cx).focus_handle(cx).is_focused(window),
                    "the composer owns the keyboard"
                );
                composer_input.update(cx, |state, cx| {
                    state.set_value("a👨‍👩‍👧", window, cx);
                    let end = state.value().len();
                    state.set_selected_range(end..end, cx);
                });
                window.dispatch_action(Box::new(input::Backspace), cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(
            cx.update(|cx| composer_input.read(cx).value()),
            "a",
            "Backspace deletes the family grapheme as one unit"
        );

        // A composition is committed as the same draft the user will send.
        window
            .update(cx, |_, window, cx| {
                composer_input.update(cx, |state, cx| {
                    state.set_value("", window, cx);
                    state.replace_and_mark_text_in_range(None, "zhong", None, window, cx);
                    state.replace_text_in_range(None, "中文", window, cx);
                });
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(
            cx.update(|cx| composer_input.read(cx).value()),
            "中文",
            "committing a composition replaces its preedit in the draft"
        );

        // A long single-line paste must leave the caret inside the visible
        // input box, not off its trailing edge.
        let long = "paste ".repeat(400);
        cx.update(|cx| {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(long.clone()));
        });
        window
            .update(cx, |_, window, cx| {
                composer_input.update(cx, |state, cx| state.set_value("", window, cx));
                window.dispatch_action(Box::new(input::Paste), cx);
            })
            .unwrap();
        for _ in 0..2 {
            window
                .update(cx, |_, window, cx| {
                    window.simulate_next_frame(cx);
                })
                .unwrap();
            cx.run_until_parked();
        }
        let (value, cursor, caret, bounds, scroll_y) = cx.update(|cx| {
            let state = composer_input.read(cx);
            (
                state.value().to_string(),
                state.cursor(),
                state.cursor_layout().map(|(bounds, _)| bounds),
                state.input_bounds(),
                state.scroll_offset().y,
            )
        });
        assert_eq!(value, long);
        assert_eq!(cursor, long.len(), "the caret follows the pasted text");
        let caret = caret.expect("the paste leaves a laid-out caret");
        let top = caret.top() - bounds.top() + scroll_y;
        assert!(
            top >= px(0.)
                && top + caret.size.height <= bounds.size.height
                && caret.left() >= bounds.left()
                && caret.right() <= bounds.right(),
            "the pasted caret at {caret:?} (scroll {scroll_y:?}) must stay inside {bounds:?}"
        );

        // Secondary Enter submits the draft; it must not insert a newline
        // first, or the agent would receive the line break as part of the
        // message.
        window
            .update(cx, |_, window, cx| {
                composer_input.update(cx, |state, cx| state.set_value("hello", window, cx));
                window.dispatch_action(
                    Box::new(input::Enter {
                        secondary: true,
                        shift: false,
                    }),
                    cx,
                );
            })
            .unwrap();
        draw(cx);
        assert_eq!(
            cx.update(|cx| composer_input.read(cx).value()),
            "",
            "secondary Enter submits the draft rather than typing into it"
        );
        assert_eq!(
            next_input_until_timeout(&mut daemon).as_deref(),
            Some(&b"hello"[..])
        );
        assert_eq!(
            next_input_until_timeout(&mut daemon).as_deref(),
            Some(&b"\r"[..]),
            "the agent receives the submitted line, not a trailing newline"
        );
    }

    /// The selection that seeds the search query is the thing being searched
    /// for — opening the bar must not erase it, and closing the bar must not
    /// either (#584). Only *changing* the query retires it.
    #[gpui_kit::test]
    fn the_search_bar_opens_and_closes_around_a_grid_selection(cx: &mut TestAppContext) {
        let (window, view, mut daemon) = rooted_harness(cx);

        DaemonMsg::Output(b"some needle in the haystack\r\n".to_vec())
            .encode(&mut daemon)
            .unwrap();
        for _ in 0..200 {
            let ready = cx.update(|cx| {
                let v = view.read(cx);
                let term = v.terminal.term.lock();
                let grid = &term.grid;
                (0..grid.screen_lines() as i32)
                    .any(|l| (0..grid.columns()).any(|c| grid[Line(l)][Column(c)].c() == 'n'))
            });
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    // Select "needle" (row 0, columns 5..=10 — the end side
                    // includes its cell) — the seed the bar picks up.
                    let mut sel = Selection::new(
                        SelectionType::Simple,
                        Pos::new(Line(0), Column(5)),
                        Side::Left,
                    );
                    sel.update(Pos::new(Line(0), Column(10)), Side::Right);
                    v.terminal.term.lock().selection = Some(sel);

                    v.open_search(window, cx);
                    assert_eq!(
                        v.search_input().unwrap().read(cx).value(),
                        "needle",
                        "the bar opens on the selection as its query"
                    );
                    assert!(
                        v.terminal.term.lock().selection.is_some(),
                        "opening the bar must not eat the selection that seeded it"
                    );

                    v.close_search(window, cx);
                    assert!(
                        v.terminal.term.lock().selection.is_some(),
                        "closing the bar must not eat it either"
                    );

                    // But a query the user *changed* retires the old selection:
                    // it no longer names what the search is about.
                    v.open_search(window, cx);
                    let input = v.search_input().unwrap().clone();
                    input.update(cx, |s, cx| s.set_value("haystack", window, cx));
                    v.recompute_matches(cx);
                    assert!(
                        v.terminal.term.lock().selection.is_none(),
                        "a changed query retires the stale selection"
                    );
                });
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn output_under_an_open_search_bar_is_searched_too(cx: &mut TestAppContext) {
        let (window, view, mut daemon) = rooted_harness(cx);

        fn wait_for(cx: &mut TestAppContext, view: &Entity<TerminalView>, needle: char) {
            for _ in 0..200 {
                let seen = cx.update(|cx| {
                    let v = view.read(cx);
                    let term = v.terminal.term.lock();
                    let grid = &term.grid;
                    (0..grid.screen_lines() as i32).any(|l| {
                        (0..grid.columns()).any(|c| grid[Line(l)][Column(c)].c() == needle)
                    })
                });
                if seen {
                    return;
                }
                cx.run_until_parked();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("the pane never printed {needle:?}");
        }

        DaemonMsg::Output(b"world 1\r\n".to_vec())
            .encode(&mut daemon)
            .unwrap();
        wait_for(cx, &view, '1');

        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    v.open_search(window, cx);
                    let input = v.search_input().unwrap().clone();
                    input.update(cx, |s, cx| s.set_value("world", window, cx));
                    v.recompute_matches(cx);
                    assert_eq!(v.search_match_count(), 1);
                });
            })
            .unwrap();

        // A second line arrives while the bar is up. Until it is rescanned the
        // count still says 1, and the one highlight it does draw has slid onto
        // whatever line took the old one's place.
        DaemonMsg::Output(b"world 2\r\n".to_vec())
            .encode(&mut daemon)
            .unwrap();
        wait_for(cx, &view, '2');
        for _ in 0..8 {
            cx.executor()
                .advance_clock(super::super::search::SCAN_DEBOUNCE * 2);
            cx.run_until_parked();
        }

        cx.update(|cx| {
            let v = view.read(cx);
            assert_eq!(
                v.search_match_count(),
                2,
                "the line printed under the open bar has to be counted too"
            );
            assert_eq!(
                v.search_current_index(),
                Some(0),
                "and the match the user was standing on is still the one they are on"
            );
            assert!(
                !v.search.scan_pending(),
                "the debounce has to settle, not rescan forever"
            );
        });
    }

    /// A frozen reading is the search's semantic source. Output that leaves
    /// its rows unchanged must not schedule a rescan; only a query or
    /// semantic-set change may.
    #[gpui_kit::test]
    fn output_under_a_reading_search_does_not_rescan_unchanged_rows(cx: &mut TestAppContext) {
        let (window, view, _daemon) = rooted_harness(cx);
        print(cx, &view, filler(80));
        view.update(cx, |view, cx| view.smooth_scroll(10., cx));
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    v.open_search(window, cx);
                    let input = v.search_input().unwrap().clone();
                    input.update(cx, |s, cx| s.set_value("filler", window, cx));
                    v.recompute_matches(cx);
                    assert!(v.selection_scroll.reading.is_some());
                    assert!(v.search_match_count() > 0);
                });
            })
            .unwrap();
        print(cx, &view, vec!["filler new".to_string()]);
        assert!(
            !view.read_with(cx, |v, _| v.search.scan_pending()),
            "unchanged frozen rows must not schedule a search rescan"
        );
    }

    /// Closing the bar has to take the pending debounced rescan down with it,
    /// and reopening must not inherit the old task's completion: the timer
    /// armed under the closed bar holds a stale session generation, so when
    /// its wait finally ends it discards silently instead of refreshing —
    /// and re-deriving — the reopened bar's matches.
    #[gpui_kit::test]
    fn closing_and_reopening_the_bar_discards_a_pending_output_rescan(cx: &mut TestAppContext) {
        let (window, view, _daemon) = rooted_harness(cx);
        print(
            cx,
            &view,
            vec!["world one".to_string(), "world two".to_string()],
        );

        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    v.open_search(window, cx);
                    let input = v.search_input().unwrap().clone();
                    input.update(cx, |s, cx| s.set_value("world", window, cx));
                    v.recompute_matches(cx);
                    assert_eq!(v.search_match_count(), 2);
                });
            })
            .unwrap();

        // Output under the open bar arms the debounced rescan.
        print(cx, &view, vec!["unrelated".to_string()]);
        assert!(
            cx.read(|cx| view.read(cx).search.scan_pending()),
            "output under the open bar arms the debounced rescan"
        );

        // Close before the debounce lands: the latch must drop with the
        // session, and the error feedback and focus state must drop too.
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    v.close_search(window, cx);
                    assert!(!v.is_search_open());
                    assert!(
                        !v.search.scan_pending(),
                        "closing the bar disarms the in-flight debounced rescan"
                    );
                });
            })
            .unwrap();

        // Reopen on the persisted query and step to the first match, so a
        // stale refresh that re-derived the position from the viewport would
        // land somewhere else.
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    v.open_search(window, cx);
                    assert_eq!(
                        v.search_input().unwrap().read(cx).value(),
                        "world",
                        "reopening seeds the last query"
                    );
                    v.recompute_matches(cx);
                    assert_eq!(
                        v.search_current_index(),
                        Some(1),
                        "a fresh query lands on the last match at or above the viewport"
                    );
                    v.step_match(rio_vt::crosswords::pos::Direction::Right, cx);
                    assert_eq!(v.search_current_index(), Some(0));
                });
            })
            .unwrap();

        // The stale timer now lands — again and again, past the lag limit.
        // Its completion is discarded, not applied: the reopened session's
        // matches and the stepped-to match are exactly where it put them, and
        // the discarded task must not leave the latch armed for the next
        // output.
        for _ in 0..(super::super::search::SCAN_LAG_LIMIT * 2 + 2) {
            cx.executor()
                .advance_clock(super::super::search::SCAN_DEBOUNCE);
            cx.run_until_parked();
        }
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.search_match_count(),
                2,
                "the stale rescan must not refresh the reopened session's matches"
            );
            assert_eq!(
                v.search_current_index(),
                Some(0),
                "the stale rescan must not re-derive the current match from the viewport"
            );
            assert!(
                !v.search.scan_pending(),
                "the discarded task must not leave the debounce latch armed"
            );
        });
    }

    /// The toggles and the last query belong to the user, not to the bar's
    /// lifetime: closing keeps them, reopening seeds the query from them, and
    /// only the error feedback is torn down with the session.
    #[gpui_kit::test]
    fn the_bar_remembers_its_toggles_and_last_query_across_a_close(cx: &mut TestAppContext) {
        let (window, view, _daemon) = rooted_harness(cx);
        print(
            cx,
            &view,
            vec!["Hello World".to_string(), "hello world".to_string()],
        );

        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    v.open_search(window, cx);
                    let input = v.search_input().unwrap().clone();
                    input.update(cx, |s, cx| s.set_value("hello", window, cx));
                    v.recompute_matches(cx);
                    assert_eq!(v.search_match_count(), 2);

                    v.toggle_search_case(cx);
                    assert_eq!(
                        v.search_match_count(),
                        1,
                        "case-sensitive leaves only the lowercase line"
                    );

                    v.toggle_search_regex(cx);
                    let input = v.search_input().unwrap().clone();
                    input.update(cx, |s, cx| s.set_value("(", window, cx));
                    v.recompute_matches(cx);
                    assert!(v.search_has_regex_error());
                    assert_eq!(v.search_match_count(), 0);

                    v.close_search(window, cx);
                    assert!(!v.is_search_open());
                    assert!(
                        !v.search_has_regex_error(),
                        "closing clears the error feedback"
                    );
                });
            })
            .unwrap();

        // The toggles and the persisted query survive the close.
        view.read_with(cx, |v, _| {
            assert!(v.search.is_case_sensitive(), "the Aa toggle survives");
            assert!(v.search.uses_regex(), "the .* toggle survives");
            assert_eq!(v.search.last_query(), "(");
        });

        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    v.open_search(window, cx);
                    assert_eq!(
                        v.search_input().unwrap().read(cx).value(),
                        "(",
                        "reopening seeds the last query"
                    );
                    assert!(
                        v.search_has_regex_error(),
                        "regex is still on, so the same bad query errors again"
                    );
                    let input = v.search_input().unwrap().clone();
                    input.update(cx, |s, cx| s.set_value("hello", window, cx));
                    v.recompute_matches(cx);
                    assert_eq!(
                        v.search_match_count(),
                        1,
                        "case sensitivity survived the close"
                    );
                });
            })
            .unwrap();
    }

    /// Retyping the query recomputes the matches synchronously; a debounced
    /// rescan armed by earlier output is answering the old query, so the
    /// retype must outdate it — its timer discards instead of refreshing over
    /// what the recompute just measured.
    #[gpui_kit::test]
    fn retyping_the_query_discards_a_pending_output_rescan(cx: &mut TestAppContext) {
        let (window, view, _daemon) = rooted_harness(cx);
        print(
            cx,
            &view,
            vec!["world one".to_string(), "world two".to_string()],
        );

        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    v.open_search(window, cx);
                    let input = v.search_input().unwrap().clone();
                    input.update(cx, |s, cx| s.set_value("world", window, cx));
                    v.recompute_matches(cx);
                    assert_eq!(v.search_match_count(), 2);
                });
            })
            .unwrap();

        // Output arms the debounce; the user narrows the query before the
        // timer lands.
        print(cx, &view, vec!["unrelated".to_string()]);
        assert!(
            cx.read(|cx| view.read(cx).search.scan_pending()),
            "output under the open bar arms the debounced rescan"
        );
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    let input = v.search_input().unwrap().clone();
                    input.update(cx, |s, cx| s.set_value("one", window, cx));
                    v.recompute_matches(cx);
                    assert_eq!(v.search_match_count(), 1);
                    assert!(
                        !v.search.scan_pending(),
                        "retyping disarms the output rescan the old query armed"
                    );
                });
            })
            .unwrap();

        for _ in 0..(super::super::search::SCAN_LAG_LIMIT * 2 + 2) {
            cx.executor()
                .advance_clock(super::super::search::SCAN_DEBOUNCE);
            cx.run_until_parked();
        }
        view.read_with(cx, |v, _| {
            assert_eq!(
                v.search_match_count(),
                1,
                "the output rescan predating the retype must not land on the new query"
            );
            assert!(
                !v.search.scan_pending(),
                "the discarded task must not leave the debounce latch armed"
            );
        });
    }

    /// Print lines into the grid and post the wakeup the reader thread would
    /// have posted behind them.
    ///
    /// Going through the parser directly rather than the socket keeps the two
    /// tests below off both real time and the clock: the pane has printed by
    /// the time this returns, and no timer has had a chance to fire.
    fn print(cx: &mut TestAppContext, view: &Entity<TerminalView>, lines: Vec<String>) {
        cx.update(|cx| {
            view.update(cx, |v, cx| {
                {
                    use rio_vt::performer::handler::Handler as _;
                    let mut term = v.terminal.term.lock();
                    for line in lines {
                        for c in line.chars() {
                            term.input(c);
                        }
                        term.carriage_return();
                        term.newline();
                    }
                }
                v.handle_event(PaneEvent::Wakeup, cx);
            })
        });
    }

    /// Filler that scrolls the grid without ever matching the query.
    fn filler(lines: usize) -> Vec<String> {
        (0..lines).map(|i| format!("filler {i}")).collect()
    }

    /// What the grid holds where the current match says its word starts, so a
    /// test can ask the question the eye asks: is the highlight still on it?
    fn word_at_the_match(
        cx: &mut TestAppContext,
        view: &Entity<TerminalView>,
        len: usize,
    ) -> String {
        cx.update(|cx| {
            let v = view.read(cx);
            let start = *v
                .search_session()
                .and_then(|s| s.current())
                .expect("a match to stand on")
                .start();
            let term = v.terminal.term.lock();
            let grid = &term.grid;
            (0..len)
                .map(|i| grid[start.row][Column(start.col.0 + i)].c())
                .collect()
        })
    }

    /// Print the searched-for word and bury it in the scrollback, then open the
    /// bar on it. Returns with exactly one match, sitting in history.
    fn search_a_buried_word(
        window: &gpui_kit::WindowHandle<gpui_kit::component::Root>,
        cx: &mut TestAppContext,
        view: &Entity<TerminalView>,
    ) {
        let rows = cx.update(|cx| view.read(cx).terminal.term.lock().grid.screen_lines());
        print(cx, view, vec!["world 1".to_string()]);
        print(cx, view, filler(rows + 8));
        cx.update(|cx| {
            assert!(
                view.read(cx).terminal.term.lock().grid.history_size() > 0,
                "the word has to be in the scrollback for the grid to scroll under it"
            );
        });

        window
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| {
                    v.open_search(window, cx);
                    let input = v.search_input().unwrap().clone();
                    input.update(cx, |s, cx| s.set_value("world", window, cx));
                    v.recompute_matches(cx);
                    assert_eq!(v.search_match_count(), 1);
                });
            })
            .unwrap();
    }

    /// Drawing must never queue for the grid lock.
    ///
    /// One UI thread paints every pane in every window, and the thread holding
    /// this lock is the pane's own reader part-way through feeding a batch of
    /// output into the emulator. A draw that waited for it would wire one
    /// pane's write speed to the frame rate of the whole window — the read-side
    /// twin of #709, which was this same thread parked in `write(2)`.
    ///
    /// No second thread and no timing: `try_lock` fails against a lock this
    /// thread already holds, so "the reader has it" is reproduced exactly, with
    /// nothing to race. The cost of that trade is what a regression looks like
    /// — put `lock()` back and this test hangs on the re-entry rather than
    /// failing, which reads as a CI timeout on exactly this name.
    #[gpui_kit::test]
    fn a_frame_that_cannot_have_the_grid_leaves_the_previous_one_alone(cx: &mut TestAppContext) {
        use super::super::element::{GridPaint, PaintColors};

        let (_window, view, _daemon) = rooted_harness(cx);
        let element = TerminalElement::new(view.clone());
        let mut buf = Vec::new();
        let build = |cx: &mut TestAppContext, buf: &mut Vec<RenderCell>, must_block: bool| {
            cx.update(|cx| {
                let colors = PaintColors::resolve(cx.theme(), cx);
                element.build_grid(
                    cx,
                    GridPaint {
                        colors: &colors,
                        buf,
                        rows: 24,
                        cols: 80,
                        want_sliver: false,
                        dim: 1.,
                        under: gpui_kit::Rgba::default(),
                        must_block,
                        has_previous: false,
                    },
                )
            })
        };

        assert!(
            build(cx, &mut buf, true).is_ok(),
            "the first frame has no previous grid to stand in for it, so it waits and builds"
        );
        assert_eq!(buf.len(), 24 * 80);

        // Shortened so the next call cannot touch the buffer without saying so:
        // building would resize it back to a full grid.
        buf.truncate(3);
        let term = cx.update(|cx| view.read(cx).terminal.term.clone());
        let held = term.lock();
        let refused = build(cx, &mut buf, false);
        drop(held);

        assert!(
            refused.is_err(),
            "a frame that cannot have the lock says so instead of waiting for it"
        );
        assert_eq!(
            buf.len(),
            3,
            "the previous frame's cells have to survive for that frame to be painted again"
        );

        assert!(
            build(cx, &mut buf, false).is_ok(),
            "with the lock free, a frame builds without being told to wait"
        );
        assert_eq!(buf.len(), 24 * 80);
    }

    #[gpui_kit::test]
    fn first_prompt_keeps_its_real_caret_after_a_quiet_grid_holder_releases(
        cx: &mut TestAppContext,
    ) {
        let (window, _placeholder, _placeholder_daemon) = rooted_harness(cx);
        cx.update(|cx| {
            let config = cx.global_mut::<Config>();
            config.prompt_cursor_style = lyrel_core::core::config::PromptCursorStyle::Block;
            config.cursor_blink = false;
        });
        // Prepare a real pane off-screen so no earlier frame can supply fallback facts.
        let (view, mut daemon) = window
            .update(cx, |_, window, cx| quiet_test_pane(2, window, cx))
            .unwrap();
        DaemonMsg::Prompt {
            active: true,
            at_prompt: true,
            last_exit: None,
        }
        .encode(&mut daemon)
        .unwrap();
        DaemonMsg::Output(b"\x1b[4;11H".to_vec())
            .encode(&mut daemon)
            .unwrap();
        for _ in 0..200 {
            if view.read_with(cx, |view, _| {
                view.terminal.at_prompt() && view.cursor_cell() == Some((3, 10))
            }) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window
            .update(cx, |_, window, cx| {
                let focus = view.read(cx).focus_handle.clone();
                focus.focus(window, cx);
            })
            .unwrap();
        let composed_metrics = view.read_with(cx, |view, _| (view.cell_width, view.line_height));
        assert!(view.read_with(cx, |view, _| view.grid_snap.is_none()));
        let term = view.read_with(cx, |view, _| view.terminal.term.clone());
        let (acquired, ready) = std::sync::mpsc::sync_channel(0);
        let holder = std::thread::spawn(move || {
            let _held = term.lock();
            acquired.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(500));
        });
        ready.recv().unwrap();
        window
            .update(cx, |root, window, cx| {
                *root = gpui_kit::component::Root::new(view.clone(), window, cx);
            })
            .unwrap();
        let mut vcx = gpui_kit::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            if view.read(cx).grid_snap.is_none() {
                window.refresh();
                window.draw(cx).clear(cx);
            }
            let view = view.read(cx);
            assert_eq!(view.cursor_cell(), Some((3, 10)));
            let scale = window.scale_factor();
            let expected = gpui_kit::point(
                gpui_kit::ScaledPixels((GRID_PAD_X + composed_metrics.0.as_f32() * 10.5) * scale),
                gpui_kit::ScaledPixels((GRID_PAD_Y + composed_metrics.1.as_f32() * 3.5) * scale),
            );
            let caret = cx.theme().caret;
            assert!(
                window.painted_quads().iter().any(|quad| {
                    quad.bounds.contains(&expected) && quad.background.as_solid() == Some(caret)
                }),
                "the first prompt caret must paint at row 4, column 11, not the default origin; composed={composed_metrics:?}, painted={:?}, expected={expected:?}, focused={}, caret_quads={:?}",
                (view.cell_width, view.line_height),
                view.focus_handle.is_focused(window),
                window.painted_quads().iter()
                    .filter(|quad| quad.background.as_solid() == Some(caret))
                    .map(|quad| quad.bounds)
                    .collect::<Vec<_>>()
            );
        });
        holder.join().unwrap();
    }

    #[gpui_kit::test]
    fn pending_scroll_recovers_after_a_quiet_grid_holder_releases(cx: &mut TestAppContext) {
        use gpui_kit::component::scroll::ScrollbarHandle as _;

        let (window, view, _daemon) = rooted_harness(cx);
        cx.update(|cx| cx.global_mut::<Config>().cursor_blink = false);
        let mut vcx = gpui_kit::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        print(cx, &view, filler(160));
        view.update(cx, |view, _| {
            view.selection_scroll
                .scroll_to(&mut view.terminal.term.lock(), 1, &view.terminal);
        });
        vcx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        vcx.run_until_parked();
        view.read_with(cx, |view, _| {
            let history = view.terminal.term.lock().grid.history_size();
            assert!(history > 10);
            view.scroll_handle.set_offset(gpui_kit::point(
                px(0.),
                -(view.line_height * (history - 10) as f32),
            ));
        });
        let term = view.read_with(cx, |view, _| view.terminal.term.clone());
        let (acquired, ready) = std::sync::mpsc::sync_channel(0);
        let (release, released) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _held = term.lock();
            acquired.send(()).unwrap();
            released
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap();
        });
        ready.recv().unwrap();
        vcx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        release.send(()).unwrap();
        holder.join().unwrap();
        // No output/Wakeup or additional scroll follows the quiet holder's release.
        for _ in 0..10 {
            vcx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            vcx.run_until_parked();
        }
        assert_eq!(
            view.read_with(cx, |view, _| view
                .terminal
                .term
                .lock()
                .grid
                .display_offset()),
            10,
            "the pending user scroll must recover without waiting for unrelated output or input"
        );
    }

    #[gpui_kit::test]
    fn a_contended_same_size_resize_recovers_without_quiet_holder_wakeup(cx: &mut TestAppContext) {
        let (window, view, _daemon) = rooted_harness(cx);
        cx.update(|cx| cx.global_mut::<Config>().cursor_blink = false);
        assert!(
            !lyrel_core::daemon::spawn::local_daemon_supports(
                lyrel_core::daemon::protocol::FEATURE_RESIZE_ECHO
            ),
            "the isolated socket fixture must use the non-echo resize contract"
        );
        let mut vcx = gpui_kit::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        vcx.run_until_parked();
        let (desired, cell, line, scale) = vcx.update(|window, cx| {
            let view = view.read(cx);
            (
                view.terminal.size(),
                view.cell_width,
                view.line_height,
                window.scale_factor(),
            )
        });
        assert!(desired.cols > 2 && desired.rows > 2);
        let term = view.read_with(cx, |view, _| view.terminal.term.clone());
        // A replay segment can leave a different grid behind the cached request.
        term.lock()
            .resize(TermSize::new(desired.cols - 1, desired.rows - 1));
        let (acquired, ready) = std::sync::mpsc::sync_channel(0);
        let (release, released) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _held = term.lock();
            acquired.send(()).unwrap();
            released
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap();
        });
        ready.recv().unwrap();
        // This is the production prepaint request, after render's facts read.
        view.update(cx, |view, cx| {
            view.set_grid_size(desired.cols, desired.rows, cell, line, scale, cx);
        });
        release.send(()).unwrap();
        holder.join().unwrap();
        for _ in 0..10 {
            vcx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            vcx.run_until_parked();
        }
        let actual = view.read_with(cx, |view, _| {
            let grid = view.terminal.term.lock();
            (grid.columns(), grid.screen_lines())
        });
        assert_eq!(
            actual,
            (desired.cols, desired.rows),
            "a quiet holder must not strand a same-size grid reconciliation until unrelated input"
        );
    }

    #[gpui_kit::test]
    fn a_busy_pane_paints_before_its_reader_releases_the_grid(cx: &mut TestAppContext) {
        assert_paints_while_grid_is_held(cx, false);
    }

    #[gpui_kit::test]
    fn a_busy_prompt_paints_before_its_reader_releases_the_grid(cx: &mut TestAppContext) {
        assert_paints_while_grid_is_held(cx, true);
    }

    fn assert_paints_while_grid_is_held(cx: &mut TestAppContext, at_prompt: bool) {
        let (window, view, mut daemon) = rooted_harness(cx);
        if at_prompt {
            DaemonMsg::Prompt {
                active: true,
                at_prompt: true,
                last_exit: None,
            }
            .encode(&mut daemon)
            .unwrap();
            for _ in 0..200 {
                if view.read_with(cx, |view, _| view.terminal.at_prompt()) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(view.read_with(cx, |view, _| view.input_active()));
        }
        let mut vcx = gpui_kit::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        assert!(view.read_with(cx, |view, _| view.grid_snap.is_some()));

        let term = view.read_with(cx, |view, _| view.terminal.term.clone());
        let (acquired, ready) = std::sync::mpsc::sync_channel(0);
        let (painted, release) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let held = term.lock();
            acquired.send(()).unwrap();
            let painted_while_held = release
                .recv_timeout(std::time::Duration::from_secs(3))
                .is_ok();
            drop(held);
            painted_while_held
        });
        ready.recv().unwrap();
        vcx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let _ = painted.send(());
        assert!(
            reader.join().unwrap(),
            "a complete steady-state frame must finish while the reader still owns the grid"
        );
    }

    #[gpui_kit::test]
    fn prompt_upkeep_does_not_replay_typeahead_into_a_new_alt_screen(cx: &mut TestAppContext) {
        let (window, mut daemon) = harness(cx);
        DaemonMsg::Prompt {
            active: true,
            at_prompt: true,
            last_exit: None,
        }
        .encode(&mut daemon)
        .unwrap();
        DaemonMsg::Output(b"\x1b]133;B\x07".to_vec())
            .encode(&mut daemon)
            .unwrap();
        for _ in 0..200 {
            if window
                .update(cx, |view, _, _| {
                    view.terminal.at_prompt() && view.terminal.zle_reading()
                })
                .unwrap()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window
            .update(cx, |view, _, _| {
                assert!(view.input_active() && view.terminal.zle_reading());
                assert!(view.sync_frame_facts());
                view.input
                    .record_for_test(RawInput::Text("shell-only"), false);
            })
            .unwrap();

        // The reader advances after frame composition but before prompt upkeep.
        DaemonMsg::Output(b"\x1b[?1049h".to_vec())
            .encode(&mut daemon)
            .unwrap();
        for _ in 0..200 {
            if window
                .update(cx, |view, _, _| view.on_alt_screen())
                .unwrap()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        window
            .update(cx, |view, _, _| {
                assert!(view.on_alt_screen());
                view.sync_prompt_input();
            })
            .unwrap();
        assert_eq!(
            next_input_until_timeout(&mut daemon),
            None,
            "a new fullscreen owner must not receive a synthesized Ctrl-U or a shell draft"
        );
    }

    #[gpui_kit::test]
    fn a_highlight_follows_its_text_as_output_scrolls_under_it(cx: &mut TestAppContext) {
        let (window, view, _daemon) = rooted_harness(cx);
        search_a_buried_word(&window, cx, &view);
        assert_eq!(
            word_at_the_match(cx, &view, 5),
            "world",
            "the scan has to name its own word"
        );

        // Output arrives and the clock never moves, so nothing rescans: the
        // stored point is all the highlight has to go on. Every line printed
        // here slid the grid up under it, and it has to have come along.
        print(cx, &view, filler(7));
        cx.update(|cx| {
            assert!(
                view.read(cx).search.scan_pending(),
                "the rescan is still waiting for the pane to go quiet"
            );
        });
        assert_eq!(
            word_at_the_match(cx, &view, 5),
            "world",
            "a match point has to name the row its text scrolled to, \
             not the row it was read from"
        );
    }

    #[gpui_kit::test]
    fn a_pane_that_never_pauses_is_rescanned_anyway(cx: &mut TestAppContext) {
        let (window, view, _daemon) = rooted_harness(cx);
        search_a_buried_word(&window, cx, &view);

        // A pane mid-flood: something new lands every half debounce window, so
        // the pause the rescan is waiting for never comes.
        for i in 0..(super::super::search::SCAN_LAG_LIMIT * 2 + 2) {
            print(cx, &view, vec![format!("world {}", i + 2)]);
            cx.executor()
                .advance_clock(super::super::search::SCAN_DEBOUNCE / 2);
            cx.run_until_parked();
        }

        cx.update(|cx| {
            let count = view.read(cx).search_match_count();
            assert!(
                count > 1,
                "printing without a pause must not hold the scan off forever, \
                 got {count} matches"
            );
        });
    }

    #[gpui_kit::test]
    fn hidden_cursor_at_prompt_anchors_the_editor_at_the_real_cell_not_top_left(
        cx: &mut TestAppContext,
    ) {
        use rio_vt::ansi::CursorShape;

        let (window, mut daemon) = harness(cx);

        DaemonMsg::Prompt {
            active: true,
            at_prompt: true,
            last_exit: Some(0),
        }
        .encode(&mut daemon)
        .unwrap();
        DaemonMsg::Output(b"\x1b[4;11H\x1b[?25l".to_vec())
            .encode(&mut daemon)
            .unwrap();

        let mut state = (false, false, None);
        for _ in 0..400 {
            cx.run_until_parked();
            state = window
                .update(cx, |view, _, _| {
                    let hidden = matches!(
                        view.terminal.term.lock().cursor().content,
                        CursorShape::Hidden
                    );
                    (view.input_active(), hidden, view.cursor_cell())
                })
                .unwrap();
            if state == (true, true, Some((3, 10))) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let (active, hidden, cell) = state;
        assert!(
            active,
            "shell at its prompt must make the inline editor active"
        );
        assert!(
            hidden,
            "the TUI's `?25l` must leave the cursor shape Hidden"
        );
        assert_eq!(
            cell,
            Some((3, 10)),
            "a Hidden shape must not collapse the editor anchor to the top-left corner"
        );
    }

    /// #844: a TUI that resets DECTCEM and draws its own reverse-video caret
    /// gets no terminal caret painted over it — focused, unfocused, and after
    /// a re-attach replays its screen — and `?25h` brings the caret back.
    ///
    /// The stream is the reporter's shape: an alternate screen and 69 `?25l`
    /// interleaved with 75 `?25h`, the last one a hide. What is checked is the
    /// snapshot a real paint left behind, through the same `painted_cursor`
    /// the element paints from.
    #[gpui_kit::test]
    fn dectcem_reset_paints_no_terminal_caret_over_the_tuis_own(cx: &mut TestAppContext) {
        use lyrel_core::core::config::CursorStyle;

        // An Ink-style frame: our own caret as one reverse-video cell at
        // row 5 column 13, and the real cursor parked on it.
        const FRAME: &[u8] = b"\x1b[5;1H\x1b[2K> type here \x1b[7m \x1b[27m\x1b[5;13H";
        let mut stream = b"\x1b[?1049h".to_vec();
        stream.extend(std::iter::repeat_n(&b"\x1b[?25h"[..], 7).flatten());
        for _ in 0..68 {
            stream.extend_from_slice(b"\x1b[?25l");
            stream.extend_from_slice(FRAME);
            stream.extend_from_slice(b"\x1b[?25h");
        }
        stream.extend_from_slice(b"\x1b[?25l");
        stream.extend_from_slice(FRAME);
        assert_eq!(stream.windows(6).filter(|w| w == b"\x1b[?25l").count(), 69);
        assert_eq!(stream.windows(6).filter(|w| w == b"\x1b[?25h").count(), 75);

        type Painted = Option<(usize, usize, CursorStyle)>;
        // Paints frames until the one the pane settles on matches `want`, and
        // returns the last painted caret either way.
        let paint_until = |window: &gpui_kit::WindowHandle<TerminalView>,
                           cx: &mut TestAppContext,
                           focused: bool,
                           want: &dyn Fn(Painted) -> bool| {
            let mut painted = None;
            for _ in 0..400 {
                window
                    .update(cx, |view, window, cx| {
                        if focused {
                            window.activate_window();
                            view.focus_handle.focus(window, cx);
                        } else {
                            window.blur(cx);
                        }
                        cx.notify();
                    })
                    .unwrap();
                let mut vcx = gpui_kit::VisualTestContext::from_window((*window).into(), cx);
                vcx.update(|window, _| window.refresh());
                vcx.run_until_parked();
                let (text, snap) = window
                    .update(cx, |view, window, _| {
                        assert_eq!(view.focus_handle.is_focused(window), focused);
                        use rio_vt::crosswords::grid::Dimensions as _;
                        use rio_vt::crosswords::pos::{Column, Line};
                        let term = view.terminal.term.lock();
                        let row = &term.grid[Line(4)];
                        let text = (0..term.grid.columns())
                            .map(|col| row[Column(col)].c())
                            .collect::<String>();
                        (text, view.grid_snap.as_ref().map(|s| s.painted_cursor()))
                    })
                    .unwrap();
                if text.starts_with("> type here")
                    && let Some(p) = snap
                {
                    painted = p;
                    if want(p) {
                        break;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            painted
        };

        let (window, mut daemon) = harness(cx);
        DaemonMsg::Output(stream.clone())
            .encode(&mut daemon)
            .unwrap();
        let focused = paint_until(&window, cx, true, &|p| p.is_none());
        assert_eq!(
            focused, None,
            "a focused pane painted its caret over a TUI that reset DECTCEM"
        );
        let unfocused = paint_until(&window, cx, false, &|p| p.is_none());
        assert_eq!(
            unfocused, None,
            "an unfocused pane painted its hollow caret over a TUI that reset DECTCEM"
        );

        DaemonMsg::Output(b"\x1b[?25h".to_vec())
            .encode(&mut daemon)
            .unwrap();
        let shown = paint_until(&window, cx, true, &|p| p.is_some());
        assert_eq!(
            shown.map(|(row, col, _)| (row, col)),
            Some((4, 12)),
            "`?25h` must bring the caret back where the program parked it"
        );

        // Switching back to the tab: a brand new view replays the screen the
        // daemon kept, then the prompt state, which says a program is running.
        let (window, mut daemon) = harness(cx);
        DaemonMsg::Snapshot(stream).encode(&mut daemon).unwrap();
        DaemonMsg::Prompt {
            active: true,
            at_prompt: false,
            last_exit: None,
        }
        .encode(&mut daemon)
        .unwrap();
        let replayed = paint_until(&window, cx, true, &|p| p.is_none());
        assert_eq!(
            replayed, None,
            "a re-attached pane painted its caret over a TUI that reset DECTCEM"
        );
    }

    #[gpui_kit::test]
    fn ssh_drop_mid_tui_recovers_at_the_next_prompt(cx: &mut TestAppContext) {
        use rio_vt::ansi::CursorShape;

        let (window, mut daemon) = harness(cx);

        DaemonMsg::Output(b"\x1b[?1049h\x1b[?25l".to_vec())
            .encode(&mut daemon)
            .unwrap();
        DaemonMsg::Prompt {
            active: true,
            at_prompt: true,
            last_exit: Some(255),
        }
        .encode(&mut daemon)
        .unwrap();

        let mut state = (false, true, true);
        for _ in 0..400 {
            cx.run_until_parked();
            state = window
                .update(cx, |view, _, _| {
                    let hidden = matches!(
                        view.terminal.term.lock().cursor().content,
                        CursorShape::Hidden
                    );
                    (view.at_shell_prompt(), view.on_alt_screen(), hidden)
                })
                .unwrap();
            if state == (true, false, false) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let (at_prompt, on_alt, hidden) = state;
        assert!(at_prompt, "the host shell is back at its prompt");
        assert!(
            !on_alt,
            "the prompt report must pull the grid off the stranded alt screen"
        );
        assert!(
            !hidden,
            "the prompt report must re-show the DECTCEM-hidden cursor"
        );

        window
            .update(cx, |view, _, _| {
                assert!(
                    view.input_active(),
                    "off the alt screen and at the prompt, the editor is live"
                );
            })
            .unwrap();
    }

    #[gpui_kit::test]
    fn a_remote_workspace_pane_reports_its_cwd_as_remote(cx: &mut TestAppContext) {
        use std::io::Write as _;
        let (window, mut daemon) = harness(cx);
        DaemonMsg::Cwd(std::path::PathBuf::from("/home/me/proj"))
            .encode(&mut daemon)
            .unwrap();
        daemon.flush().unwrap();
        for _ in 0..200 {
            let seen = window
                .update(cx, |view, _, _| view.cwd().is_some())
                .unwrap();
            if seen {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        window
            .update(cx, |view, _, cx| {
                assert_eq!(
                    view.local_cwd(),
                    Some(std::path::PathBuf::from("/home/me/proj"))
                );
                assert_eq!(view.remote_ssh_cwd(), None);

                bind_to_a_disconnected_remote_workspace(view, cx);

                assert!(
                    view.remote_context().is_none(),
                    "the far daemon reports a plain local pane — if this ever \
                     stops holding, the binding below is no longer the only signal"
                );
                assert_eq!(
                    view.local_cwd(),
                    None,
                    "a routed pane's cwd is not a path on this machine"
                );
                assert_eq!(
                    view.remote_ssh_cwd(),
                    Some("/home/me/proj".to_string()),
                    "Tab must ask the workspace's connection about it"
                );
            })
            .unwrap();
    }

    /// #958: `prompt_cursor_style` shapes the shell's own caret at a prompt,
    /// leaves the running program's cursor alone, and steps aside for a vi-mode
    /// prompt, whose insert/normal shapes are the shell's to set.
    #[gpui_kit::test]
    fn prompt_cursor_style_shapes_only_the_prompt(cx: &mut TestAppContext) {
        use lyrel_core::core::config::{CursorStyle, PromptCursorStyle};

        let (window, mut daemon) = harness(cx);
        let shape = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                let view = window.entity(cx).unwrap();
                TerminalElement::new(view).prompt_cursor_shape(cx)
            })
        };
        let wait_for = |cx: &mut TestAppContext, want: &dyn Fn(&TerminalView) -> bool| {
            for _ in 0..200 {
                cx.run_until_parked();
                if window.update(cx, |view, _, _| want(view)).unwrap() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("the pane never reached the expected prompt state");
        };
        cx.update(|cx| cx.global_mut::<Config>().prompt_cursor_style = PromptCursorStyle::Bar);

        assert_eq!(
            shape(cx),
            None,
            "no prompt reported yet: a program owns the cursor"
        );

        DaemonMsg::Prompt {
            active: true,
            at_prompt: true,
            last_exit: None,
        }
        .encode(&mut daemon)
        .unwrap();
        wait_for(cx, &|view| view.terminal.at_prompt());
        assert_eq!(shape(cx), Some(CursorStyle::Bar));

        cx.update(|cx| cx.global_mut::<Config>().prompt_cursor_style = PromptCursorStyle::Follow);
        assert_eq!(shape(cx), None, "follow leaves the prompt on cursor_style");
        cx.update(|cx| cx.global_mut::<Config>().prompt_cursor_style = PromptCursorStyle::Bar);

        DaemonMsg::Output(b"\x1b]133;V;1\x07\x1b]133;B\x07".to_vec())
            .encode(&mut daemon)
            .unwrap();
        wait_for(cx, &|view| view.terminal.shell_vi_mode());
        assert_eq!(
            shape(cx),
            None,
            "a vi-mode prompt keeps the shell's own shapes"
        );

        DaemonMsg::Prompt {
            active: true,
            at_prompt: false,
            last_exit: None,
        }
        .encode(&mut daemon)
        .unwrap();
        wait_for(cx, &|view| !view.terminal.at_prompt());
        assert_eq!(shape(cx), None, "a running command gets cursor_style back");
    }

    /// #553: Whole-window GPUI test verifying that `TerminalView::set_grid_size`
    /// on an echoing remote route reflows wrapped text locally right away
    /// before `DaemonMsg::Size` returns, ignores superseded intermediate echoes
    /// during continuous drags, and settles cleanly when confirmed.
    #[gpui_kit::test]
    fn local_resize_reflow_updates_view_before_remote_size_echo(cx: &mut TestAppContext) {
        use lyrel_core::daemon::protocol::{ClientMsg, WinSize};
        use crate::legacy_terminal::route::PaneRoute;
        use rio_vt::crosswords::pos::{Column, Line, Pos};
        use std::io::Write as _;

        let (window, view, mut daemon) = rooted_harness(cx);
        cx.update(|cx| cx.global_mut::<Config>().cursor_blink = false);

        // Configure an echoing remote route (simulating a high-latency remote
        // host advertising FEATURE_RESIZE_ECHO).
        view.update(cx, |view, _| {
            view.terminal.set_test_route(PaneRoute::Remote {
                header: Box::new(lyrel_core::daemon::router::RouteHeader::wsl("Ubuntu-22.04")),
                resize_echo: true,
            });
        });

        let mut vcx = gpui_kit::VisualTestContext::from_window(window.into(), cx);
        let (cell, line, scale) = vcx.update(|window, cx| {
            let view = view.read(cx);
            (view.cell_width, view.line_height, window.scale_factor())
        });

        // Establish initial confirmed 80x24 geometry with a 100-char wrapped line.
        daemon
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let wait_resize =
            |daemon: &mut lyrel_core::daemon::transport::Stream, cols: u16, rows: u16| {
                loop {
                    match ClientMsg::read(daemon).expect("client resize frame") {
                        ClientMsg::Resize(ws) if ws.cols == cols && ws.rows == rows => break,
                        _ => continue,
                    }
                }
            };
        view.update(cx, |view, cx| {
            view.set_grid_size(80, 24, cell, line, scale, cx);
        });
        wait_resize(&mut daemon, 80, 24);
        let make_ws = |cols: u16, rows: u16| WinSize {
            cols,
            rows,
            cell_w: (cell.as_f32() * scale).round().max(1.) as u16,
            cell_h: (line.as_f32() * scale).round().max(1.) as u16,
        };
        DaemonMsg::Size(make_ws(80, 24))
            .encode(&mut daemon)
            .unwrap();
        let long_line = "q".repeat(100);
        DaemonMsg::Output(format!("{long_line}\r\n").into_bytes())
            .encode(&mut daemon)
            .unwrap();
        daemon.flush().unwrap();

        for _ in 0..400 {
            let ready = view.read_with(cx, |view, _| {
                !view.terminal.is_resize_pending()
                    && view.terminal.term.lock().bounds_to_string(
                        Pos::new(Line(1), Column(0)),
                        Pos::new(Line(1), Column(19)),
                    ) == "q".repeat(20)
            });
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        // Continuous drag: 80x24 -> 95x26 -> 120x30 without any daemon echo yet.
        view.update(cx, |view, cx| {
            view.set_grid_size(95, 26, cell, line, scale, cx);
            view.set_grid_size(120, 30, cell, line, scale, cx);
        });
        wait_resize(&mut daemon, 95, 26);
        wait_resize(&mut daemon, 120, 30);

        // Immediately visible before any DaemonMsg::Size returns!
        view.read_with(cx, |view, _| {
            let t = view.terminal.term.lock();
            assert_eq!((t.columns(), t.screen_lines()), (120, 30));
            assert_eq!(
                t.bounds_to_string(Pos::new(Line(0), Column(0)), Pos::new(Line(0), Column(99))),
                long_line
            );
            assert!(view.terminal.is_resize_pending());
            assert_eq!(view.terminal.confirmed_size(), TermSize::new(80, 24));
        });

        // Superseded echo (95x26) then final confirmed echo (120x30).
        DaemonMsg::Size(make_ws(95, 26))
            .encode(&mut daemon)
            .unwrap();
        DaemonMsg::Size(make_ws(120, 30))
            .encode(&mut daemon)
            .unwrap();
        daemon.flush().unwrap();

        for _ in 0..400 {
            let settled = view.read_with(cx, |view, _| {
                !view.terminal.is_resize_pending()
                    && view.terminal.confirmed_size() == TermSize::new(120, 30)
            });
            if settled {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        view.read_with(cx, |view, _| {
            assert!(!view.terminal.is_resize_pending());
            assert_eq!(view.terminal.confirmed_size(), TermSize::new(120, 30));
            let t = view.terminal.term.lock();
            assert_eq!((t.columns(), t.screen_lines()), (120, 30));
            assert_eq!(
                t.bounds_to_string(Pos::new(Line(0), Column(0)), Pos::new(Line(0), Column(99))),
                long_line
            );
        });
    }
}

/// The window between the shell reporting a prompt and its line editor
/// actually reading, which is where a fast typist's line goes missing (#433).
///
/// These drive a real `TerminalView` over a pane link on every platform, so
/// they are not gated to unix the way `gpui_tests` is.
#[cfg(test)]
#[path = "prompt_input/handover_tests.rs"]
mod prompt_handover_tests;

#[cfg(test)]
mod cd_command_tests {
    use super::cd_command_for_directory;
    use std::path::Path;

    #[test]
    fn cd_command_quotes_spaces_quotes_and_chinese_for_posix_remote_even_on_windows() {
        let dir = Path::new("/home/dev/my projects/O'Brien/项目 \"资料\"");
        assert_eq!(
            cd_command_for_directory(dir, None, false),
            r#"cd '/home/dev/my projects/O'\''Brien/项目 "资料"'"#
        );
        assert_eq!(
            cd_command_for_directory(dir, Some("/bin/zsh"), false),
            r#"cd '/home/dev/my projects/O'\''Brien/项目 "资料"'"#
        );
    }

    #[test]
    fn cd_command_quotes_spaces_quotes_and_chinese_for_powershell_and_cmd() {
        let dir = Path::new(r"C:\Users\dev\my projects\O'Brien\项目 资料");
        assert_eq!(
            cd_command_for_directory(dir, None, true),
            r"cd 'C:\Users\dev\my projects\O''Brien\项目 资料'"
        );
        assert_eq!(
            cd_command_for_directory(dir, Some("pwsh.exe"), true),
            r"cd 'C:\Users\dev\my projects\O''Brien\项目 资料'"
        );
        let cmd_dir = Path::new(r"D:\work\项目 资料");
        assert_eq!(
            cd_command_for_directory(cmd_dir, Some("cmd.exe"), true),
            r#"cd /d "D:\work\项目 资料""#
        );
    }
}

#[cfg(test)]
mod pane_presentation_tests {
    use super::test_support::rooted_harness;
    use super::{
        COMPACT_GRID_PAD_X, COMPACT_GRID_PAD_Y, GRID_PAD_X, GRID_PAD_Y, TerminalView,
        active_grid_padding, grid_padding,
    };
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{TestAppContext, point, px};
    use lyrel_core::core::config::PaneDensity;
    use lyrel_core::daemon::protocol::DaemonMsg;
    use lyrel_ui_base::config::Config;

    fn painted_quad_rgb_at(
        _window: gpui_kit::AnyWindowHandle,
        sample: gpui_kit::Point<gpui_kit::Pixels>,
        vcx: &mut gpui_kit::VisualTestContext,
    ) -> Option<(u8, u8, u8)> {
        vcx.update(|window, _| {
            let scale = window.scale_factor();
            window
                .painted_quads()
                .iter()
                .filter_map(|quad| {
                    let bounds = quad.bounds.map(|pixel| px(pixel.0 / scale));
                    (bounds.origin.x <= sample.x
                        && sample.x < bounds.origin.x + bounds.size.width
                        && bounds.origin.y <= sample.y
                        && sample.y < bounds.origin.y + bounds.size.height)
                        .then(|| quad.background.as_solid())
                        .flatten()
                })
                .next_back()
                .map(|color| {
                    let color = crate::legacy_terminal::palette::hsla_to_rgb(color);
                    (color.r, color.g, color.b)
                })
        })
    }

    #[gpui_kit::test]
    fn pane_density_switches_terminal_grid_padding_cleanly(cx: &mut TestAppContext) {
        assert_eq!(
            grid_padding(PaneDensity::Comfortable),
            (GRID_PAD_X, GRID_PAD_Y)
        );
        assert_eq!(
            grid_padding(PaneDensity::Compact),
            (COMPACT_GRID_PAD_X, COMPACT_GRID_PAD_Y)
        );

        let (window, view, _daemon) = rooted_harness(cx);
        let mut vcx = gpui_kit::VisualTestContext::from_window(window.into(), cx);
        let comfortable_origin = vcx.update(|window, cx| {
            assert_eq!(active_grid_padding(cx), (GRID_PAD_X, GRID_PAD_Y));
            window.render_frame(cx);
            view.read(cx).cell_geom.expect("comfortable frame").origin
        });

        vcx.update(|_, cx| {
            cx.global_mut::<Config>().pane_density = PaneDensity::Compact;
        });
        let compact_origin = vcx.update(|window, cx| {
            assert_eq!(
                active_grid_padding(cx),
                (COMPACT_GRID_PAD_X, COMPACT_GRID_PAD_Y)
            );
            window.render_frame(cx);
            view.read(cx).cell_geom.expect("compact frame").origin
        });

        assert_eq!(
            (comfortable_origin.x - compact_origin.x).as_f32(),
            GRID_PAD_X - COMPACT_GRID_PAD_X
        );
        assert_eq!(
            (comfortable_origin.y - compact_origin.y).as_f32(),
            GRID_PAD_Y - COMPACT_GRID_PAD_Y
        );

        // Switching back returns to the exact same origin with no jitter.
        vcx.update(|_, cx| {
            cx.global_mut::<Config>().pane_density = PaneDensity::Comfortable;
        });
        let restored_origin = vcx.update(|window, cx| {
            window.render_frame(cx);
            view.read(cx).cell_geom.expect("restored frame").origin
        });
        assert_eq!(restored_origin, comfortable_origin);
    }

    #[gpui_kit::test]
    fn fill_padding_with_program_colors_uses_osc11_and_alt_screen_bg(cx: &mut TestAppContext) {
        let (window, view, mut daemon) = rooted_harness(cx);
        let any_window: gpui_kit::AnyWindowHandle = window.into();
        let mut vcx = gpui_kit::VisualTestContext::from_window(any_window, cx);

        // Set OSC 11 default background override on the pane.
        vcx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.terminal
                    .color_overrides
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .set(
                        lyrel_core::core::pane_colors::DEFAULT_BG,
                        [0x12, 0x34, 0x56],
                    );
            });
        });

        // Off by default: padding is not filled with the program background.
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(view.read(cx).program_padding_background(cx), None);
        });
        assert_ne!(
            painted_quad_rgb_at(any_window, point(px(1.), px(1.)), &mut vcx),
            Some((0x12, 0x34, 0x56))
        );

        // Enabled: padding is filled with the active OSC 11 background color.
        vcx.update(|window, cx| {
            cx.global_mut::<Config>().fill_padding_with_program_colors = true;
            window.render_frame(cx);
            let bg = view
                .read(cx)
                .program_padding_background(cx)
                .expect("OSC 11 background fills padding");
            let rgb = crate::legacy_terminal::palette::hsla_to_rgb(bg);
            assert_eq!((rgb.r, rgb.g, rgb.b), (0x12, 0x34, 0x56));
        });
        assert_eq!(
            painted_quad_rgb_at(any_window, point(px(1.), px(1.)), &mut vcx),
            Some((0x12, 0x34, 0x56))
        );

        // Clear OSC 11 override, enter alt screen, and fill cells with SGR 48;2;#224466.
        vcx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.terminal
                    .color_overrides
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .reset(lyrel_core::core::pane_colors::DEFAULT_BG);
            });
        });
        DaemonMsg::Output(b"\x1b[?1049h\x1b[48;2;34;68;102m\x1b[2J\x1b[H".to_vec())
            .encode(&mut daemon)
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !vcx.update(|_, cx| view.read(cx).on_alt_screen()) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for alt screen"
            );
            vcx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // Two frames: first populates grid_buf from alt-screen cells, second paints surface with it.
        vcx.update(|window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let bg = view
                .read(cx)
                .program_padding_background(cx)
                .expect("alt-screen TUI cell background fills padding");
            let rgb = crate::legacy_terminal::palette::hsla_to_rgb(bg);
            assert_eq!((rgb.r, rgb.g, rgb.b), (0x22, 0x44, 0x66));
        });
        assert_eq!(
            painted_quad_rgb_at(any_window, point(px(1.), px(1.)), &mut vcx),
            Some((0x22, 0x44, 0x66))
        );

        let _ = TerminalView::program_padding_background;
    }

    #[gpui_kit::test]
    fn read_only_observer_state_and_explicit_take_control(cx: &mut TestAppContext) {
        use lyrel_core::daemon::protocol::ClientMsg;

        let (window, view, mut daemon) = rooted_harness(cx);
        let any_window: gpui_kit::AnyWindowHandle = window.into();
        let mut vcx = gpui_kit::VisualTestContext::from_window(any_window, cx);

        assert!(vcx.update(|_, cx| view.read(cx).is_controlling()));

        // Daemon demotes this client to a read-only observer.
        DaemonMsg::ControlRole {
            controlling: false,
            epoch: 1,
        }
        .encode(&mut daemon)
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while vcx.update(|_, cx| view.read(cx).is_controlling()) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for read-only observer state"
            );
            vcx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!vcx.update(|_, cx| view.read(cx).is_controlling()));

        // Explicit takeover sends ClientMsg::TakeControl to the daemon.
        vcx.update(|_, cx| {
            view.update(cx, |v, cx| v.take_control(cx));
        });
        let mut saw_take_control = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            match ClientMsg::read(&mut daemon) {
                Ok(ClientMsg::TakeControl { .. }) => {
                    saw_take_control = true;
                    break;
                }
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        assert!(
            saw_take_control,
            "TerminalView::take_control must send ClientMsg::TakeControl"
        );

        // Daemon grants control back.
        DaemonMsg::ControlRole {
            controlling: true,
            epoch: 2,
        }
        .encode(&mut daemon)
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !vcx.update(|_, cx| view.read(cx).is_controlling()) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for controller role restoration"
            );
            vcx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(vcx.update(|_, cx| view.read(cx).is_controlling()));
    }
}
