//! The Browser tool's pages (#391): local web pages opened from the `+` menu,
//! Search Everywhere, or a terminal link, and agent-requested previews (#393).
//! The right panel's Browser tool lists the open pages; the selected page
//! paints as a document in the document column, beside the terminal docked or
//! over the workspace filling, under the same header contract the GitHub
//! detail keeps. This module owns the tab model, the live page runtime
//! (native surface lifecycle, exactly the diagram surface's paint-driven
//! visibility pattern), the page chrome (back, forward, reload, address,
//! Open in System Browser), the document shell that hosts the chrome, and
//! the entry points that open a page.
//!
//! Remote loopback forwarding and its reconnect flow live in [`route`] (#392);
//! agent-requested previews and the explicit screenshot-and-feedback share
//! live here as tab state and an opt-in composer (#393).
//!
//! The current detail — `LyrelApp::active_browser_detail` — is the single
//! authority for the native paint anchor, the visibility watchdog and the
//! address submission: switching tools or collapsing the panel never hides
//! a raised page, and only the front page's surface exists on screen.
//!
//! The native surface contract lives in [`surface`]; the navigation policy
//! in [`policy`]. There is no page → workbench bridge — the only things a
//! page can ask for are the events the surface defines, and the only ways in
//! are the commands.

pub(crate) mod html_preview;
pub(crate) mod policy;
pub(crate) mod route;
pub(crate) mod surface;

#[cfg(test)]
#[path = "browser/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "browser/html_preview_tests.rs"]
mod html_preview_tests;

#[cfg(test)]
#[path = "browser/agent_html_preview_tests.rs"]
mod agent_html_preview_tests;

#[cfg(test)]
#[path = "browser/overlay_tests.rs"]
mod overlay_tests;

#[cfg(test)]
#[path = "browser/terminal_html_tests.rs"]
mod terminal_html_tests;

#[cfg(test)]
#[path = "browser/editor_scm_html_tests.rs"]
mod editor_scm_html_tests;

pub(crate) use surface::{BrowserCommand, BrowserEvent, BrowserParentWindow, BrowserSurfaceHost};

use gpui_kit::TestSupportExt as _;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Bounds, Context, Entity, Focusable as _, Pixels, Subscription, Window, div,
    prelude::*, px, rems,
};
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};

use crate::ui::app::LyrelApp;
use crate::ui::diff_overlay::{HAIRLINE_W, hairline};
use crate::ui::document_column::DocumentChrome;
use crate::ui::right_panel::{TEXT, WebTab};
use crate::ui::window_chrome::{CONTENT_INSET, TitleStripRow as _};
use lyrel_core::core::session::{PreviewSourceState, WorkspaceId};
use crate::legacy_terminal::view::{AgentPromptError, TerminalView};
use lyrel_ui_base::host_ops::{HostId, SharedHost};

/// The document header's close tile, the same notch the diff and GitHub
/// headers' close buttons use.
const CLOSE_TILE: f32 = crate::ui::tab_strip::RAIL_TILE;

/// Standard zoom stops (percent) for `Ctrl/Cmd + = / - / 0`.
const ZOOM_STEPS: &[u16] = &[50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200];

/// Maximum number of readonly console/network diagnostic entries retained per page.
const MAX_DIAGNOSTICS: usize = 50;

/// Maximum number of picked DOM elements retained simultaneously per page.
const MAX_PICKED_ELEMENTS: usize = 6;

/// One page's live runtime, keyed by its durable tab id in
/// [`crate::ui::right_panel::RightPanelState::web_pages`]. Everything here is
/// panel state: nothing persists but the tab identity in the tool layout.
pub(crate) struct WebPage {
    surface: Option<BrowserSurfaceHost>,
    events: Option<gpui_kit::Task<()>>,
    pub(crate) status: PageStatus,
    /// The URL the surface is actually on (the forwarded endpoint for a
    /// Host-bound loopback page). The tab's original address outlives it in
    /// the layout.
    pub(crate) current_url: String,
    /// What the address bar shows: the Host's own spelling for a forwarded
    /// page, the surface URL otherwise.
    pub(crate) display_url: String,
    /// The Host-bound route state (#392).
    pub(crate) route: RouteState,
    /// Bumped for every verification so a slow answer from a replaced route
    /// cannot land on the new one.
    route_epoch: u64,
    route_pending: bool,
    pub(crate) live_title: String,
    pub(crate) can_back: bool,
    pub(crate) can_forward: bool,
    bounds: Option<Bounds<Pixels>>,
    /// The window the page painted in. Cover signals are per window, so the
    /// watchdog can evaluate them without borrowing a `Window`.
    window_id: Option<gpui_kit::WindowId>,
    /// The native page held keyboard focus when it was concealed; the surface
    /// takes it back when the last cover lifts.
    restore_focus: bool,
    last_paint: std::time::Instant,
    surface_visible: bool,
    surface_pending: bool,
    surface_attempted: bool,
    /// The cover state the surface was last synced against, so a repaint
    /// only talks to the native child when something changed.
    cover_synced: Option<bool>,
    pending_still_frame: Option<u64>,
    still_frame: Option<std::sync::Arc<gpui_kit::Image>>,
    pub(crate) load_error: Option<String>,
    /// The explicit share of this page back to its agent (#393). Created on
    /// the user's first share action, so a page nobody asked about carries no
    /// input state.
    pub(crate) feedback: Option<PreviewFeedback>,
    /// The live authority for that explicit share (#393): the exact pane
    /// view and Host connection a fresh agent request was bound to. Nothing
    /// here is persisted, so a restored page — or a pane view or Host link
    /// that has since been replaced — has no sendable target.
    preview: Option<PreviewBinding>,
    /// The next capture id this page mints. A stale native answer must not
    /// be mistaken for the share the user just asked for.
    next_capture: u64,
    /// Active Host-backed loopback mount for HTML preview tabs (#420).
    /// Dropping the page releases its mount token and shuts down the
    /// loopback listener when no mounts remain.
    pub(crate) html_mount: Option<html_preview::HtmlPreviewMount>,
    /// Live owning Host for HTML preview tabs opened from non-workspace hosts
    /// such as `SftpHost`, which are registered in `HostRegistry` without a
    /// persisted `RemoteRef` in `WorkspaceStore` (#526).
    pub(crate) html_host_id: Option<HostId>,
    /// Current zoom level in percent (50..=200; 100 = 1.0x).
    pub(crate) zoom_pct: u16,
    /// In-page find bar state, allocated on first open.
    pub(crate) find: Option<PageFindState>,
    /// Whether native element picker mode is currently active on this page.
    pub(crate) picker_active: bool,
    /// Picked DOM element snapshots for this page (supports multi-pick).
    pub(crate) picked_elements: Vec<PickedElementEntry>,
    /// User-chosen target (running agent pane or new agent session) for sending browser context.
    pub(crate) selected_target: Option<BrowserTargetChoice>,
    /// Bounded readonly console/exception/network diagnostics for this page.
    pub(crate) diagnostics: PageDiagnostics,
}

/// User-selected destination for browser element/diagnostic feedback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BrowserTargetChoice {
    RunningPane(u64),
    NewAgent(lyrel_core::core::cli_agent::CLIAgent),
}

/// One picked DOM element plus whether it is currently included in feedback.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PickedElementEntry {
    pub(crate) element: surface::PickedElement,
    pub(crate) included: bool,
}

/// One live running agent pane in the current workspace.
#[derive(Clone)]
pub(crate) struct BrowserTargetCandidate {
    pub(crate) pane_id: u64,
    pub(crate) view: Entity<TerminalView>,
    pub(crate) label: String,
    pub(crate) subtitle: Option<String>,
    pub(crate) is_active_context: bool,
}

/// Resolved destination for sending browser feedback.
#[derive(Clone)]
pub(crate) enum ResolvedBrowserTarget {
    Running(BrowserTargetCandidate),
    NewAgent {
        agent: lyrel_core::core::cli_agent::CLIAgent,
        label: String,
    },
}

impl ResolvedBrowserTarget {
    pub(crate) fn choice(&self) -> BrowserTargetChoice {
        match self {
            Self::Running(c) => BrowserTargetChoice::RunningPane(c.pane_id),
            Self::NewAgent { agent, .. } => BrowserTargetChoice::NewAgent(*agent),
        }
    }

    pub(crate) fn label(&self) -> &str {
        match self {
            Self::Running(c) => &c.label,
            Self::NewAgent { label, .. } => label,
        }
    }
}

/// In-page find bar state for one browser page.
pub(crate) struct PageFindState {
    pub(crate) input: Entity<InputState>,
    pub(crate) open: bool,
    pub(crate) active: usize,
    pub(crate) total: usize,
    pub(crate) match_case: bool,
    _subscription: Subscription,
}

/// Filter tabs for the bottom diagnostics drawer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DiagnosticFilter {
    #[default]
    All,
    Console,
    Network,
}

/// Bounded readonly diagnostics collected for one page.
#[derive(Default)]
pub(crate) struct PageDiagnostics {
    pub(crate) entries: std::collections::VecDeque<surface::PageDiagnosticEvent>,
    pub(crate) error_count: usize,
    pub(crate) warn_count: usize,
    pub(crate) drawer_open: bool,
    pub(crate) filter: DiagnosticFilter,
}

impl PageDiagnostics {
    pub(crate) fn push(&mut self, entry: surface::PageDiagnosticEvent) {
        if self.entries.len() >= MAX_DIAGNOSTICS
            && let Some(evicted) = self.entries.pop_front()
        {
            match evicted.kind {
                surface::DiagnosticKind::ConsoleWarn => {
                    self.warn_count = self.warn_count.saturating_sub(1);
                }
                surface::DiagnosticKind::ConsoleError
                | surface::DiagnosticKind::Exception
                | surface::DiagnosticKind::NetworkError => {
                    self.error_count = self.error_count.saturating_sub(1);
                }
            }
        }
        match entry.kind {
            surface::DiagnosticKind::ConsoleWarn => self.warn_count += 1,
            surface::DiagnosticKind::ConsoleError
            | surface::DiagnosticKind::Exception
            | surface::DiagnosticKind::NetworkError => self.error_count += 1,
        }
        self.entries.push_back(entry);
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.error_count = 0;
        self.warn_count = 0;
    }

    pub(crate) fn total_count(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn matches_filter(filter: DiagnosticFilter, kind: surface::DiagnosticKind) -> bool {
        match filter {
            DiagnosticFilter::All => true,
            DiagnosticFilter::Console => matches!(
                kind,
                surface::DiagnosticKind::ConsoleError
                    | surface::DiagnosticKind::ConsoleWarn
                    | surface::DiagnosticKind::Exception
            ),
            DiagnosticFilter::Network => matches!(kind, surface::DiagnosticKind::NetworkError),
        }
    }
}

/// Which optional context item the user toggled in the agent feedback composer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FeedbackAttachment {
    Screenshot,
    Diagnostics,
}

/// The live pane incarnation one preview may send to (#393).
///
/// The pane number alone is not an identity: a restarted daemon assigns
/// numbers from the beginning again. This binding is recorded only from a
/// fresh agent request and compared against the live view's `EntityId` and
/// the exact [`SharedHost`] connection object on every capture and delivery.
#[derive(Clone)]
struct PreviewBinding {
    view: gpui_kit::EntityId,
    host: SharedHost,
    source: PreviewSourceState,
}

impl PreviewBinding {
    fn same_target(&self, other: &PreviewBinding) -> bool {
        self.view == other.view
            && self.source == other.source
            && std::sync::Arc::ptr_eq(&self.host, &other.host)
    }

    fn holds(&self, view: gpui_kit::EntityId, host: &SharedHost) -> bool {
        self.view == view && std::sync::Arc::ptr_eq(&self.host, host)
    }
}

/// The explicit share composer for one agent preview (#393).
pub(crate) struct PreviewFeedback {
    pub(crate) input: Entity<InputState>,
    pub(crate) open: bool,
    pub(crate) pending: bool,
    pub(crate) error: Option<String>,
    pub(crate) notice: Option<String>,
    /// Set after a successful send; the next render clears the field with
    /// the `Window` this state was created with.
    clear_draft: bool,
    pub(crate) include_screenshot: bool,
    pub(crate) include_diagnostics: bool,
    pending_capture: Option<CaptureJob>,
    _subscription: Subscription,
}

struct CaptureJob {
    request: u64,
    feedback: String,
    /// The pane view and Host connection verified when the user asked for
    /// this screenshot. The answer may arrive after a cancel, a newer share,
    /// or a replaced source; delivery compares against this snapshot.
    binding: PreviewBinding,
}

/// Why an explicit share cannot be handed to the remembered pane. Every arm
/// is shown in the composer: silence would read as a delivered share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreviewTargetError {
    WorkspaceChanged,
    PaneGone,
    PaneElsewhere,
    HostMismatch,
    HostDisconnected,
    Exited,
    Locked,
    /// No fresh request bound this tab to the live view and Host connection
    /// it claims, or that incarnation has been replaced.
    Unverified,
}

impl PreviewTargetError {
    fn message(self, pane: u64) -> String {
        let pane = format!("%{pane}");
        match self {
            Self::WorkspaceChanged => t(L10nKey::BrowserPreviewWorkspaceChanged).to_string(),
            Self::PaneGone => t_fmt(L10nKey::BrowserPreviewPaneGone, &[("pane", &pane)]),
            Self::PaneElsewhere => t_fmt(L10nKey::BrowserPreviewPaneElsewhere, &[("pane", &pane)]),
            Self::HostMismatch => t(L10nKey::BrowserPreviewHostMismatch).to_string(),
            Self::HostDisconnected => t(L10nKey::BrowserPreviewHostDisconnected).to_string(),
            Self::Exited => t_fmt(L10nKey::BrowserPreviewPaneExited, &[("pane", &pane)]),
            Self::Locked => t_fmt(L10nKey::BrowserPreviewPaneLocked, &[("pane", &pane)]),
            Self::Unverified => t(L10nKey::BrowserPreviewSourceUnverified).to_string(),
        }
    }

    fn from_agent_prompt(error: AgentPromptError) -> Self {
        match error {
            AgentPromptError::Exited => Self::Exited,
            AgentPromptError::HostDisconnected => Self::HostDisconnected,
            AgentPromptError::Locked => Self::Locked,
        }
    }
}

/// The Host-bound route a page has at this moment (#392).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RouteState {
    /// This machine's page, or a remote page that has not navigated to
    /// loopback: addresses load as written.
    Local,
    /// A Host-bound loopback page with no verified forward yet.
    Unverified,
    /// The verified route the surface may load.
    Verified(route::VerifiedRoute),
    /// The forward is gone or could not be built. The last verified route is
    /// kept so a stale forwarded history entry can be translated back to the
    /// Host's spelling before it is verified again.
    Lost {
        message: String,
        last: Option<route::VerifiedForward>,
    },
}

impl RouteState {
    fn last_forward(&self) -> Option<&route::VerifiedForward> {
        match self {
            Self::Verified(route::VerifiedRoute::Forwarded(forward)) => Some(forward),
            Self::Lost { last, .. } => last.as_ref(),
            _ => None,
        }
    }

    fn verified(&self) -> Option<&route::VerifiedRoute> {
        match self {
            Self::Verified(route) => Some(route),
            _ => None,
        }
    }
}

/// What a load is for, so a verified route can be applied to the right
/// consumer without keeping a `Window` alive across the verification.
enum PageLoad {
    /// Create the native surface on its first paint. `parent` is `None` only
    /// in the automated workbench fixture, which starts the recording
    /// surface instead of a real WebView.
    Start {
        parent: Option<BrowserParentWindow>,
        bounds: Bounds<Pixels>,
        scale: f32,
        site: route::BrowserSiteData,
    },
    /// Navigate an existing surface.
    Navigate { url: String },
    /// Hand the URL to the system browser.
    External { url: String },
}

/// What the chrome renders over the page area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PageStatus {
    /// Never painted yet — the page area has no bounds to start a surface in.
    Idle,
    Starting,
    Ready,
    /// A Host-bound page whose forward could not be verified or was lost.
    /// The overlay explains and offers an explicit reconnect; no loopback
    /// load is attempted until it succeeds (#392).
    RouteUnverified(String),
    Failed(String),
    /// No native host (a platform without one, or an automated test that did
    /// not attach the recording surface).
    Unsupported(String),
}

impl WebPage {
    fn new() -> Self {
        Self {
            surface: None,
            events: None,
            status: PageStatus::Idle,
            current_url: String::new(),
            display_url: String::new(),
            route: RouteState::Local,
            route_epoch: 0,
            route_pending: false,
            live_title: String::new(),
            can_back: false,
            can_forward: false,
            bounds: None,
            window_id: None,
            restore_focus: false,
            last_paint: std::time::Instant::now(),
            surface_visible: false,
            surface_pending: false,
            surface_attempted: false,
            cover_synced: None,
            pending_still_frame: None,
            still_frame: None,
            load_error: None,
            feedback: None,
            preview: None,
            next_capture: 0,
            html_mount: None,
            html_host_id: None,
            zoom_pct: 100,
            find: None,
            picker_active: false,
            picked_elements: Vec::new(),
            selected_target: None,
            diagnostics: PageDiagnostics::default(),
        }
    }

    pub(crate) fn push_picked_element(&mut self, element: surface::PickedElement) {
        if let Some(existing) = self
            .picked_elements
            .iter_mut()
            .find(|entry| entry.element.selector == element.selector)
        {
            existing.element = element;
            existing.included = true;
            return;
        }
        if self.picked_elements.len() >= MAX_PICKED_ELEMENTS {
            self.picked_elements.remove(0);
        }
        self.picked_elements.push(PickedElementEntry {
            element,
            included: true,
        });
    }

    fn address<'a>(&'a self, tab: &'a WebTab) -> &'a str {
        if self.display_url.is_empty() {
            tab.html_path.as_deref().unwrap_or(&tab.address)
        } else {
            &self.display_url
        }
    }

    /// A saved HTML start survives live navigation. While a preview loads or
    /// awaits reconnect, its clean Host path still identifies the live target.
    fn html_preview_path<'a>(page: Option<&'a Self>, tab: &'a WebTab) -> Option<&'a str> {
        let start = tab.html_path.as_deref()?;
        match page {
            Some(page) if !page.display_url.is_empty() => (policy::classify(&page.display_url)
                == policy::Route::Deny)
                .then_some(page.display_url.as_str()),
            _ => Some(start),
        }
    }

    fn set_route_guard(&mut self, guard: surface::RouteGuard) {
        if let Some(surface) = self.surface.as_mut() {
            let _ = surface.command(BrowserCommand::SetRouteGuard { guard });
        }
    }

    fn record_surface_address(&mut self, tab: &WebTab, url: String, committed: bool) -> bool {
        if let Some(mount) = self.html_mount.as_ref() {
            if mount.has_origin(&url) {
                if self.route_pending {
                    return false;
                }
                self.display_url = mount
                    .display_path_for_url(&url)
                    .unwrap_or_else(|| mount.canonical_file().to_string_lossy().into_owned());
                self.current_url = url;
                return true;
            }
            // Initial blank and failed provisional loads do not leave the
            // preview. Keep its path and guard for reload and reconnect.
            if !committed || policy::classify(&url) != policy::Route::Load {
                return false;
            }
            self.route_epoch = self.route_epoch.wrapping_add(1);
            self.route_pending = false;
            self.route = RouteState::Local;
            self.set_route_guard(unverified_route_guard(tab));
            self.html_mount = None;
        } else if Self::html_preview_path(Some(self), tab).is_some()
            || (tab.html_path.is_some() && !committed && url.is_empty())
        {
            // A missing mount during retry or reconnect cannot own a native
            // event. An addressless failure on a website has no new target.
            return false;
        }
        self.display_url = self
            .route
            .verified()
            .and_then(|verified| verified.original_url(&url))
            .unwrap_or_else(|| url.clone());
        self.current_url = url;
        true
    }

    /// The label the strip shows: the live title once the page reports one,
    /// the current URL on the way there, the original address as the last
    /// resort. Never empty — the tab must read as something.
    pub(crate) fn display_title(&self, tab: &WebTab) -> String {
        if !self.live_title.is_empty() {
            return self.live_title.clone();
        }
        if Self::html_preview_path(Some(self), tab).is_some() {
            if !tab.title.is_empty() {
                return tab.title.clone();
            }
            if !self.display_url.is_empty() {
                return self.display_url.clone();
            }
            return tab.address.clone();
        }
        if !self.current_url.is_empty() && self.current_url != "about:blank" {
            return self.current_url.clone();
        }
        tab.address.clone()
    }

    /// Applies the visibility the render path computed, covering overlay
    /// included: a covered page keeps its live surface hidden, and the panel
    /// paints the bounded still frame in its place. Returns whether anything
    /// changed. Hiding never touches the page, and focus the page held is
    /// handed back when the last cover lifts.
    fn sync_visibility(&mut self, visible: bool, covered: bool) -> bool {
        let Some(surface) = self.surface.as_mut() else {
            return false;
        };
        let effective = visible && !covered;
        if self.surface_visible == effective && self.cover_synced == Some(covered) {
            return false;
        }
        if self.surface_visible && !effective {
            self.restore_focus = surface.has_focus();
            self.still_frame = None;
            let request = surface::still_frame_request_id();
            self.pending_still_frame = surface
                .command(BrowserCommand::Capture { request })
                .ok()
                .map(|()| request);
        }
        self.surface_visible = effective;
        self.cover_synced = Some(covered);
        surface.set_visible(effective);
        if effective && self.restore_focus {
            self.restore_focus = false;
            surface.focus();
        }
        true
    }

    fn invalidate_still_frame(&mut self) {
        self.pending_still_frame = None;
        self.still_frame = None;
    }

    fn finish_still_frame(&mut self, request: u64, png: Option<Vec<u8>>) {
        if self.pending_still_frame != Some(request) {
            return;
        }
        self.pending_still_frame = None;
        self.still_frame = png.and_then(|bytes| {
            const MAX_BYTES: usize = 8 << 20;
            const MAX_PIXELS: u64 = 8 << 20;
            if bytes.len() > MAX_BYTES {
                return None;
            }
            let (width, height) = image::ImageReader::with_format(
                std::io::Cursor::new(&bytes),
                image::ImageFormat::Png,
            )
            .into_dimensions()
            .ok()?;
            if u64::from(width) * u64::from(height) > MAX_PIXELS {
                return None;
            }
            Some(std::sync::Arc::new(gpui_kit::Image::from_bytes(
                gpui_kit::ImageFormat::Png,
                bytes,
            )))
        });
    }
}

/// The one address field the browser chrome renders from. Only one page is
/// visible at a time, so one input serves every tab; selecting a tab resets
/// it to that page's current URL.
pub(crate) struct BrowserChrome {
    pub(crate) input: Entity<InputState>,
    displayed: Option<(String, String)>,
    /// Cached `offered_agents` list so `render_browser_document` never scans
    /// `%PATH%` synchronously on every frame.
    offered_agents: Option<Vec<lyrel_core::core::cli_agent::CLIAgent>>,
    _subscription: Subscription,
}

impl BrowserChrome {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<LyrelApp>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(&input, window, |app, _input, event, _window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                app.browser_address_submitted(cx);
            }
        });
        Self {
            input,
            displayed: None,
            offered_agents: None,
            _subscription: subscription,
        }
    }
}

impl LyrelApp {
    pub(crate) fn focus_browser_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chrome = self
            .browser_chrome
            .get_or_insert_with(|| BrowserChrome::new(window, cx));
        crate::ui::surface_coordinator::reclaim_native_window_focus(window);
        let focus = chrome.input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        chrome.input.update(cx, |input, cx| {
            input.select_all(window, cx);
        });
    }

    /// Cancels an in-progress address bar edit: restores the page's current URL
    /// and hands keyboard focus back to the live page when one exists.
    pub(crate) fn browser_address_cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab_id) = self.active_browser_detail().map(str::to_string) else {
            return;
        };
        let address = self
            .web_tab(&tab_id)
            .map(|tab| {
                self.right_panel
                    .web_pages
                    .get(&tab_id)
                    .map(|page| page.address(&tab).to_string())
                    .unwrap_or_else(|| tab.address.clone())
            })
            .unwrap_or_default();
        if let Some(chrome) = self.browser_chrome.as_mut() {
            chrome.displayed = Some((tab_id.clone(), address.clone()));
            chrome.input.update(cx, |input, cx| {
                input.set_value(&address, window, cx);
            });
        }
        if let Some(surface) = self
            .right_panel
            .web_pages
            .get_mut(&tab_id)
            .and_then(|page| page.surface.as_mut())
        {
            surface.focus();
        }
        cx.notify();
    }

    pub(crate) fn browser_open_devtools(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        if let Some(surface) = self
            .right_panel
            .web_pages
            .get_mut(tab_id)
            .and_then(|page| page.surface.as_mut())
        {
            let _ = surface.command(BrowserCommand::OpenDevTools);
        }
        cx.notify();
    }

    pub(crate) fn browser_zoom_in(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let current = self
            .right_panel
            .web_pages
            .get(tab_id)
            .map(|page| page.zoom_pct)
            .unwrap_or(100);
        let next = ZOOM_STEPS
            .iter()
            .copied()
            .find(|&step| step > current)
            .unwrap_or(*ZOOM_STEPS.last().unwrap());
        self.browser_set_zoom(tab_id, next, cx);
    }

    pub(crate) fn browser_zoom_out(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let current = self
            .right_panel
            .web_pages
            .get(tab_id)
            .map(|page| page.zoom_pct)
            .unwrap_or(100);
        let next = ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|&step| step < current)
            .unwrap_or(*ZOOM_STEPS.first().unwrap());
        self.browser_set_zoom(tab_id, next, cx);
    }

    pub(crate) fn browser_zoom_reset(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.browser_set_zoom(tab_id, 100, cx);
    }

    pub(crate) fn browser_set_zoom(
        &mut self,
        tab_id: &str,
        factor_pct: u16,
        cx: &mut Context<Self>,
    ) {
        let clamped = factor_pct.clamp(50, 200);
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            page.zoom_pct = clamped;
            if let Some(surface) = page.surface.as_mut() {
                let _ = surface.command(BrowserCommand::SetZoom {
                    factor_pct: clamped,
                });
            }
        }
        cx.notify();
    }

    pub(crate) fn browser_find_open(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = t(L10nKey::BrowserFindPlaceholder).to_string();
        let tab = tab_id.to_string();
        let page = self
            .right_panel
            .web_pages
            .entry(tab_id.to_string())
            .or_insert_with(WebPage::new);
        if page.find.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let subscription = cx.subscribe_in(
                &input,
                window,
                move |app, _input, event, _window, cx| match event {
                    InputEvent::Change => {
                        app.browser_find_step(&tab, true, cx);
                    }
                    InputEvent::PressEnter { shift, .. } => {
                        app.browser_find_step(&tab, !shift, cx);
                    }
                    _ => {}
                },
            );
            page.find = Some(PageFindState {
                input,
                open: true,
                active: 0,
                total: 0,
                match_case: false,
                _subscription: subscription,
            });
        }
        let input = {
            let find = page.find.as_mut().expect("find was just ensured");
            find.open = true;
            find.input.clone()
        };
        crate::ui::surface_coordinator::reclaim_native_window_focus(window);
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        input.update(cx, |state, cx| {
            state.select_all(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn browser_find_step(
        &mut self,
        tab_id: &str,
        forward: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((query, match_case)) = self
            .right_panel
            .web_pages
            .get(tab_id)
            .and_then(|page| page.find.as_ref())
            .map(|find| (find.input.read(cx).value().to_string(), find.match_case))
        else {
            return;
        };
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            if query.is_empty() {
                if let Some(find) = page.find.as_mut() {
                    find.active = 0;
                    find.total = 0;
                }
                if let Some(surface) = page.surface.as_mut() {
                    let _ = surface.command(BrowserCommand::StopFind);
                }
            } else if let Some(surface) = page.surface.as_mut() {
                let _ = surface.command(BrowserCommand::Find {
                    query,
                    forward,
                    match_case,
                });
            }
        }
        cx.notify();
    }

    pub(crate) fn browser_find_close(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            if let Some(find) = page.find.as_mut() {
                find.open = false;
                find.active = 0;
                find.total = 0;
            }
            if let Some(surface) = page.surface.as_mut() {
                let _ = surface.command(BrowserCommand::StopFind);
            }
        }
        cx.notify();
    }

    pub(crate) fn browser_toggle_element_picker(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            let next = !page.picker_active;
            page.picker_active = next;
            if let Some(surface) = page.surface.as_mut() {
                let _ = surface.command(BrowserCommand::SetElementPicker { active: next });
            }
        }
        cx.notify();
    }

    pub(crate) fn browser_cancel_element_picker(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            page.picker_active = false;
            if let Some(surface) = page.surface.as_mut() {
                let _ = surface.command(BrowserCommand::SetElementPicker { active: false });
            }
        }
        cx.notify();
    }

    pub(crate) fn browser_clear_picked_element(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            page.picked_elements.clear();
        }
        cx.notify();
    }

    pub(crate) fn browser_remove_picked_element(
        &mut self,
        tab_id: &str,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id)
            && index < page.picked_elements.len()
        {
            page.picked_elements.remove(index);
        }
        cx.notify();
    }

    pub(crate) fn browser_toggle_picked_element(
        &mut self,
        tab_id: &str,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        if let Some(entry) = self
            .right_panel
            .web_pages
            .get_mut(tab_id)
            .and_then(|page| page.picked_elements.get_mut(index))
        {
            entry.included = !entry.included;
        }
        cx.notify();
    }

    pub(crate) fn browser_select_target(
        &mut self,
        tab_id: &str,
        choice: BrowserTargetChoice,
        cx: &mut Context<Self>,
    ) {
        let page = self
            .right_panel
            .web_pages
            .entry(tab_id.to_string())
            .or_insert_with(WebPage::new);
        page.selected_target = Some(choice);
        if let Some(feedback) = page.feedback.as_mut() {
            feedback.error = None;
        }
        cx.notify();
    }

    /// Lists all panes in the current workspace that are currently running a
    /// detected coding agent, with human-readable labels.
    pub(crate) fn browser_running_agent_candidates(
        &self,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> Vec<BrowserTargetCandidate> {
        let context_pane_id = self
            .context_pane(window, cx)
            .map(|view| view.read(cx).pane_id);
        let mut seen = std::collections::HashSet::new();
        let mut raw = Vec::new();
        for tab in self.tabs.iter() {
            let tab_title =
                crate::ui::tab_strip::short_title(&tab.leaf_title(Some(window), cx), None);
            for slot in tab.pane.leaves() {
                let Some(view) = slot.terminal().cloned() else {
                    continue;
                };
                let pane_id = view.read(cx).pane_id;
                if !seen.insert(pane_id) {
                    continue;
                }
                let terminal = view.read(cx);
                let Some(agent) = terminal.agent() else {
                    continue;
                };
                let base_label = agent.display_name().to_string();
                let pane_title = terminal
                    .stated_title()
                    .map(|title| crate::ui::tab_strip::short_title(title, None))
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| tab_title.clone());
                let subtitle =
                    (!pane_title.is_empty() && pane_title != base_label).then_some(pane_title);
                raw.push(BrowserTargetCandidate {
                    pane_id,
                    view,
                    label: base_label,
                    subtitle,
                    is_active_context: context_pane_id == Some(pane_id),
                });
            }
        }
        let mut counts = std::collections::HashMap::<String, usize>::new();
        for item in &raw {
            *counts.entry(item.label.clone()).or_insert(0) += 1;
        }
        for item in &mut raw {
            if counts.get(&item.label).copied().unwrap_or(0) > 1 {
                if let Some(sub) = item.subtitle.as_deref() {
                    item.label = format!("{} · {sub}", item.label);
                } else {
                    item.label = format!("{} · #{}", item.label, item.pane_id);
                }
            }
        }
        raw
    }

    /// Returns cached launchable agents for the browser target picker without
    /// scanning `%PATH%` on every render frame.
    pub(crate) fn browser_cached_offered_agents(
        &self,
    ) -> Vec<lyrel_core::core::cli_agent::CLIAgent> {
        self.browser_chrome
            .as_ref()
            .and_then(|chrome| chrome.offered_agents.clone())
            .unwrap_or_default()
    }

    pub(crate) fn refresh_browser_offered_agents(&mut self, cx: &gpui_kit::App) {
        let agents = self.offered_agents(cx);
        if let Some(chrome) = self.browser_chrome.as_mut() {
            chrome.offered_agents = Some(agents);
        }
    }

    /// Resolves the default target for `tab`:
    /// 1. User's explicit dropdown selection (`RunningPane` if live, or `NewAgent`)
    /// 2. Active running agent in context pane
    /// 3. First running agent in workspace
    /// 4. First available agent to launch (`NewAgent`)
    pub(crate) fn resolve_browser_target(
        &self,
        tab: &WebTab,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> Option<ResolvedBrowserTarget> {
        let running = self.browser_running_agent_candidates(window, cx);
        let offered = self.browser_cached_offered_agents();

        if let Some(choice) = self
            .right_panel
            .web_pages
            .get(&tab.id)
            .and_then(|page| page.selected_target)
        {
            match choice {
                BrowserTargetChoice::RunningPane(pane_id) => {
                    if let Some(found) = running.iter().find(|c| c.pane_id == pane_id) {
                        return Some(ResolvedBrowserTarget::Running(found.clone()));
                    }
                }
                BrowserTargetChoice::NewAgent(agent) => {
                    return Some(ResolvedBrowserTarget::NewAgent {
                        agent,
                        label: t_fmt(
                            L10nKey::BrowserTargetNewAgentLabel,
                            &[("agent", agent.display_name())],
                        ),
                    });
                }
            }
        }
        if let Some(source) = tab.source.as_ref()
            && let Some(found) = running.iter().find(|c| c.pane_id == source.pane)
        {
            return Some(ResolvedBrowserTarget::Running(found.clone()));
        }
        if let Some(found) = running.iter().find(|c| c.is_active_context) {
            return Some(ResolvedBrowserTarget::Running(found.clone()));
        }
        if let Some(found) = running.into_iter().next() {
            return Some(ResolvedBrowserTarget::Running(found));
        }
        offered
            .into_iter()
            .next()
            .map(|agent| ResolvedBrowserTarget::NewAgent {
                agent,
                label: t_fmt(
                    L10nKey::BrowserTargetNewAgentLabel,
                    &[("agent", agent.display_name())],
                ),
            })
    }

    pub(crate) fn browser_copy_picked_element(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(elements) = self.right_panel.web_pages.get(tab_id).map(|page| {
            page.picked_elements
                .iter()
                .map(|entry| &entry.element)
                .collect::<Vec<_>>()
        }) else {
            return;
        };
        if elements.is_empty() {
            return;
        }
        let text = format_picked_elements_markdown(&elements);
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
        cx.notify();
    }

    pub(crate) fn browser_toggle_diagnostics_drawer(
        &mut self,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            page.diagnostics.drawer_open = !page.diagnostics.drawer_open;
        }
        cx.notify();
    }

    pub(crate) fn browser_set_diagnostics_filter(
        &mut self,
        tab_id: &str,
        filter: DiagnosticFilter,
        cx: &mut Context<Self>,
    ) {
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            page.diagnostics.filter = filter;
        }
        cx.notify();
    }

    pub(crate) fn browser_clear_diagnostics(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            page.diagnostics.clear();
        }
        cx.notify();
    }

    pub(crate) fn browser_copy_diagnostics(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(page) = self.right_panel.web_pages.get(tab_id) else {
            return;
        };
        let entries: Vec<_> = page
            .diagnostics
            .entries
            .iter()
            .filter(|entry| PageDiagnostics::matches_filter(page.diagnostics.filter, entry.kind))
            .collect();
        if entries.is_empty() {
            return;
        }
        let text = format_diagnostics_markdown(&entries);
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
        cx.notify();
    }

    pub(crate) fn browser_preview_toggle_attachment(
        &mut self,
        tab_id: &str,
        attachment: FeedbackAttachment,
        cx: &mut Context<Self>,
    ) {
        if let Some(feedback) = self
            .right_panel
            .web_pages
            .get_mut(tab_id)
            .and_then(|page| page.feedback.as_mut())
        {
            match attachment {
                FeedbackAttachment::Screenshot => {
                    feedback.include_screenshot = !feedback.include_screenshot;
                }
                FeedbackAttachment::Diagnostics => {
                    feedback.include_diagnostics = !feedback.include_diagnostics;
                }
            }
        }
        cx.notify();
    }

    /// Opens `address` as a web tab on this workspace and reveals its
    /// document, reusing an existing tab when `(host, normalized_url)` already
    /// exists. The entry points — the `+` menu, Search Everywhere, a terminal
    /// link, Info panel ports — all land here; the layout API is what keeps the
    /// Browser tool's list, the mirror and the persisted record in one write.
    /// The surface itself starts lazily on the document's first paint.
    pub(crate) fn open_web_page(
        &mut self,
        address: &str,
        host: Option<lyrel_core::core::session::RemoteRef>,
        cx: &mut Context<Self>,
    ) {
        let mut layout = self.tool_layout();
        if !policy::is_blank(address) {
            let normalized = normalized_web_address(address);
            if let Some(existing) = layout.web_tabs.iter().find(|tab| {
                tab.html_path.is_none()
                    && !policy::is_blank(&tab.address)
                    && tab.host == host
                    && normalized_web_address(&tab.address) == normalized
            }) {
                let existing_id = existing.id.clone();
                layout.show(lyrel_core::core::config::RightPanelTab::Browser);
                self.reveal_browser_detail(existing_id, cx);
                self.store_tool_layout(&layout, cx);
                cx.notify();
                return;
            }
        }
        let bound = host.is_some();
        let tab = WebTab {
            id: self.new_web_tab_id(),
            address: address.to_string(),
            title: String::new(),
            host,
            source: None,
            html_path: None,
        };
        let tab_id = tab.id.clone();
        layout.show_web(tab);
        // Raise the page's document before the layout is stored, so the very
        // first paint already finds the detail front and can start the
        // surface. No focus moves here: the keyboard stays wherever the
        // entry point left it.
        self.reveal_browser_detail(tab_id.clone(), cx);
        let page = self
            .right_panel
            .web_pages
            .entry(tab_id)
            .or_insert_with(WebPage::new);
        page.display_url = address.to_string();
        page.route = if bound {
            RouteState::Unverified
        } else {
            RouteState::Local
        };
        self.store_tool_layout(&layout, cx);
        cx.notify();
    }

    fn html_preview_host_id(&self, tab: &WebTab) -> HostId {
        self.right_panel
            .web_pages
            .get(tab.id.as_str())
            .and_then(|page| page.html_host_id)
            .or_else(|| tab.host.as_ref().map(|host| host.host_id()))
            .unwrap_or(HostId::LOCAL)
    }

    /// Opens a local or remote HTML file in the Side Panel Browser (#420).
    ///
    /// Deduplicates by `(host, html_path)`: if an existing tab is already open
    /// for that file on that Host, focuses and reloads it; otherwise opens a
    /// new Browser tab whose address bar shows the clean Host path while the
    /// native surface loads from the Host-backed loopback mount.
    pub(crate) fn open_html_preview(
        &mut self,
        host_id: HostId,
        path: &std::path::Path,
        cx: &mut Context<Self>,
    ) {
        if !lyrel_core::core::web::is_html_preview_path(path) {
            return;
        }
        let Some(host) = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, host_id) else {
            self.notify_html_preview_error(t(L10nKey::BrowserHtmlHostDisconnected), cx);
            return;
        };
        if !host.is_connected() {
            self.notify_html_preview_error(t(L10nKey::BrowserHtmlHostDisconnected), cx);
            return;
        }
        let host_ref = if host_id.is_local() {
            None
        } else {
            lyrel_ui_base::session::WorkspaceStore::remote_ref(cx, self.workspace)
                .filter(|remote| remote.host_id() == host_id)
                .or_else(|| {
                    lyrel_ui_base::session::WorkspaceStore::all(cx)
                        .views
                        .iter()
                        .filter(|view| view.open)
                        .filter_map(|view| view.host.as_ref())
                        .find(|remote| remote.host_id() == host_id)
                        .cloned()
                })
        };
        let clean_path = lyrel_core::core::path_spelling::spelling_on(host_id, path)
            .to_string_lossy()
            .into_owned();
        let file_name = clean_path
            .rsplit(['/', '\\'])
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or(&clean_path)
            .to_string();

        let mut layout = self.tool_layout();
        if let Some(existing_id) = layout
            .web_tabs
            .iter()
            .find(|tab| {
                self.html_preview_host_id(tab) == host_id
                    && tab
                        .html_path
                        .as_deref()
                        .is_some_and(|existing| html_paths_match(host_id, existing, &clean_path))
            })
            .map(|tab| tab.id.clone())
        {
            layout.show(lyrel_core::core::config::RightPanelTab::Browser);
            self.reveal_browser_detail(existing_id.clone(), cx);
            self.store_tool_layout(&layout, cx);
            self.load_html_preview(&existing_id, clean_path, cx);
            return;
        }

        let tab = WebTab {
            id: self.new_web_tab_id(),
            address: clean_path.clone(),
            title: file_name,
            host: host_ref,
            source: None,
            html_path: Some(clean_path.clone()),
        };
        let tab_id = tab.id.clone();
        layout.show_web(tab);
        self.reveal_browser_detail(tab_id.clone(), cx);
        let page = self
            .right_panel
            .web_pages
            .entry(tab_id)
            .or_insert_with(WebPage::new);
        page.display_url = clean_path;
        page.html_host_id = (!host_id.is_local()).then_some(host_id);
        page.route = RouteState::Local;
        self.store_tool_layout(&layout, cx);
        cx.notify();
    }

    /// Mounts a local or remote HTML file on the Host-backed loopback server
    /// and opens its URL in the OS default system browser (#420).
    pub(crate) fn open_html_in_system_browser(
        &self,
        host_id: HostId,
        path: &std::path::Path,
        cx: &mut Context<Self>,
    ) {
        if !lyrel_core::core::web::is_html_preview_path(path) {
            return;
        }
        let Some(host) = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, host_id) else {
            self.notify_html_preview_error(t(L10nKey::BrowserHtmlHostDisconnected), cx);
            return;
        };
        if !host.is_connected() {
            self.notify_html_preview_error(t(L10nKey::BrowserHtmlHostDisconnected), cx);
            return;
        }
        let service = cx
            .default_global::<html_preview::HtmlPreviewService>()
            .clone();
        let path = path.to_path_buf();
        let mount_host = std::sync::Arc::clone(&host);
        lyrel_ui_base::host_ops::HostOps::run(
            host,
            cx,
            move |_| service.mount_external(mount_host, &path),
            move |app, result, cx| match result {
                Ok(url) => cx.open_url(&url),
                Err(err) => app.notify_html_preview_error(&err.to_string(), cx),
            },
        );
    }

    fn notify_html_preview_error(&self, message: &str, cx: &mut gpui_kit::App) {
        log::warn!("html preview failed: {message}");
        if let Some(handle) = crate::ui::windows::WindowRegistry::window_for(cx, self.workspace) {
            let text = message.to_string();
            let _ = handle.update(cx, |_, window, cx| {
                crate::ui::notification_history::NotificationWindowExt::notify_app(
                    window,
                    crate::ui::notification_history::Notification::error(text),
                    cx,
                );
            });
        }
    }

    /// Opens `address` in the OS system browser. Remote loopback addresses are
    /// verified and forwarded first through `BrowserForwardVerifier`; if
    /// verification fails or the Host connection changes, nothing opens.
    pub(crate) fn open_url_in_system_browser(
        &mut self,
        address: &str,
        host: Option<lyrel_core::core::session::RemoteRef>,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            policy::classify(address),
            policy::Route::Blank | policy::Route::Deny
        ) {
            return;
        }
        let Some(host) = host.filter(|_| route::is_loopback(address)) else {
            cx.open_url(address);
            return;
        };
        let plan = match route::route_plan_for_host(&host, address, cx) {
            Ok(plan) => plan,
            Err(failure) => {
                log::warn!(
                    "failed to resolve system browser route for {address}: {}",
                    failure.message
                );
                return;
            }
        };
        match plan {
            route::RoutePlan::Shared { .. } => {
                cx.open_url(address);
            }
            route::RoutePlan::Forward { route, loopback } => {
                let verifier = cx
                    .default_global::<route::BrowserForwardVerifier>()
                    .0
                    .clone();
                let host_id = host.host_id();
                let connection = crate::ui::desktop_lookups::HostLinks::get(cx, host_id);
                let verify_host = loopback.forward_host().to_string();
                let verify_port = loopback.port;
                let address = address.to_string();
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { verifier.verify(&route, &verify_host, verify_port) })
                        .await;
                    let _ = this.update(cx, |_app, cx| {
                        let live = crate::ui::desktop_lookups::HostLinks::get(cx, host_id);
                        let same_connection = match (&connection, &live) {
                            (Some(before), Some(now)) => {
                                std::sync::Arc::ptr_eq(before, now) && now.client().is_connected()
                            }
                            (None, None) => true,
                            _ => false,
                        };
                        if !same_connection || route::owning_workspace_for_host(&host, cx).is_err()
                        {
                            log::warn!(
                                "aborted system browser open for {address}: Host connection changed"
                            );
                            return;
                        }
                        match result {
                            Ok(local_port) => {
                                let forward =
                                    route::VerifiedForward::from_loopback(&loopback, local_port);
                                if let Some(target) = forward.forwarded_url(&address)
                                    && !matches!(
                                        policy::classify(&target),
                                        policy::Route::Blank | policy::Route::Deny
                                    )
                                {
                                    cx.open_url(&target);
                                }
                            }
                            Err(message) => {
                                log::warn!(
                                    "failed to forward loopback URL {address} for system browser: {message}"
                                );
                            }
                        }
                    });
                })
                .detach();
            }
        }
    }

    /// Handles one remote browser hand-off (`ControlEvent::BrowserOpen`, #573).
    ///
    /// Opens `address` in the desktop's OS system browser. When this window is
    /// bound to a remote Host:
    /// - A direct `localhost` / loopback URL establishes a temporary loopback
    ///   forward via the source pane's Host before opening.
    /// - A third-party authorization URL carrying a `localhost` callback query
    ///   parameter (such as OAuth `redirect_uri`) pre-establishes the temporary
    ///   loopback forward for that callback port before opening the outer URL
    ///   so the browser redirect lands on the remote listener.
    pub(crate) fn open_remote_browser_url(
        &mut self,
        _source_workspace: WorkspaceId,
        _pane: u64,
        address: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let address = address.trim();
        if !lyrel_core::core::web::is_preview_address(address) {
            return Err("remote browser hand-off requires an absolute http(s) URL".to_string());
        }
        let host = lyrel_ui_base::session::WorkspaceStore::remote_ref(cx, self.workspace);
        let Some(host) = host else {
            cx.open_url(address);
            return Ok(());
        };
        if route::is_loopback(address) {
            self.open_url_in_system_browser(address, Some(host), cx);
            return Ok(());
        }
        let callbacks = lyrel_core::core::web::extract_loopback_callbacks(address);
        if callbacks.is_empty() {
            cx.open_url(address);
            return Ok(());
        }
        let callback = &callbacks[0];
        let callback_url = callback.loopback.normalized();
        let plan = route::route_plan_for_host(&host, &callback_url, cx)
            .map_err(|failure| failure.message)?;
        match plan {
            route::RoutePlan::Shared { .. } => {
                cx.open_url(address);
                Ok(())
            }
            route::RoutePlan::Forward { route, loopback } => {
                let verifier = cx
                    .default_global::<route::BrowserForwardVerifier>()
                    .0
                    .clone();
                let host_id = host.host_id();
                let connection = crate::ui::desktop_lookups::HostLinks::get(cx, host_id);
                let verify_host = loopback.forward_host().to_string();
                let verify_port = loopback.port;
                let outer_url = address.to_string();
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { verifier.verify(&route, &verify_host, verify_port) })
                        .await;
                    let _ = this.update(cx, |_app, cx| {
                        let live = crate::ui::desktop_lookups::HostLinks::get(cx, host_id);
                        let same_connection = match (&connection, &live) {
                            (Some(before), Some(now)) => {
                                std::sync::Arc::ptr_eq(before, now) && now.client().is_connected()
                            }
                            (None, None) => true,
                            _ => false,
                        };
                        if !same_connection || route::owning_workspace_for_host(&host, cx).is_err()
                        {
                            log::warn!(
                                "aborted remote browser hand-off for {outer_url}: Host connection changed"
                            );
                            return;
                        }
                        match result {
                            Ok(local_port) => {
                                let final_url =
                                    lyrel_core::core::web::rewrite_loopback_callback_port(
                                        &outer_url,
                                        verify_port,
                                        local_port,
                                    );
                                if lyrel_core::core::web::is_preview_address(&final_url) {
                                    cx.open_url(&final_url);
                                }
                            }
                            Err(message) => {
                                log::warn!(
                                    "failed to forward OAuth callback :{verify_port} for {outer_url}: {message}"
                                );
                            }
                        }
                    });
                })
                .detach();
                Ok(())
            }
        }
    }

    /// Reveals one agent-requested preview in its own workspace (#393, #424).
    ///
    /// Called only for the window that holds `source_workspace`. The Host
    /// binding is read from this window's own `WorkspaceStore` record, never
    /// from the event, so a remote preview inherits the verified route the
    /// window already uses. The page is selected and the panel expands; no
    /// focus call happens here, so the terminal keeps the keyboard and the
    /// window is not activated. A second request from the same pane reuses
    /// that pane's preview tab instead of growing the strip.
    pub(crate) fn reveal_agent_preview(
        &mut self,
        source_workspace: WorkspaceId,
        pane: u64,
        address: &str,
        file: Option<&str>,
        scratch: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        enum Target {
            Url(String),
            Html(String),
        }

        let target = if let Some(raw_html) = file {
            let trimmed = raw_html.trim();
            if trimmed.is_empty() || !lyrel_core::core::web::is_html_preview_str(trimmed) {
                return Err(
                    "an agent HTML preview requires a .html, .htm, or .xhtml file path".to_string(),
                );
            }
            Target::Html(trimmed.to_string())
        } else {
            let address = address.trim();
            if !lyrel_core::core::web::is_preview_address(address) {
                return Err("an agent preview needs an absolute http(s) URL".to_string());
            }
            Target::Url(address.to_string())
        };

        let host = lyrel_ui_base::session::WorkspaceStore::remote_ref(cx, self.workspace);
        let expected = match &host {
            Some(host) if host.workspace == source_workspace => Some(host.clone()),
            Some(_) => {
                return Err("the requested preview belongs to another workspace".to_string());
            }
            None if source_workspace == self.workspace => None,
            None => {
                return Err("the requested preview belongs to another workspace".to_string());
            }
        };
        let host_id = expected
            .as_ref()
            .map(|remote| remote.host_id())
            .unwrap_or(HostId::LOCAL);
        let (tab_address, tab_title, tab_html_path) = match target {
            Target::Url(url) => (url, String::new(), None),
            Target::Html(raw_html) => {
                let clean_path = lyrel_core::core::path_spelling::spelling_on(
                    host_id,
                    std::path::Path::new(&raw_html),
                )
                .to_string_lossy()
                .into_owned();
                let file_name = clean_path
                    .rsplit(['/', '\\'])
                    .next()
                    .filter(|name| !name.is_empty())
                    .unwrap_or(&clean_path)
                    .to_string();
                (clean_path.clone(), file_name, Some(clean_path))
            }
        };
        let source = PreviewSourceState {
            workspace: source_workspace,
            pane,
            scratch: scratch.to_string(),
        };
        let mut layout = self.tool_layout();
        let existing_ix = layout.web_tabs.iter().position(|tab| {
            tab.source
                .as_ref()
                .is_some_and(|source| source.pane == pane && source.workspace == source_workspace)
        });
        if let Some(at) = existing_ix {
            let existing = layout.web_tabs[at].clone();
            let host_changed = existing.host != expected;
            let was_html = existing.html_path.is_some();
            let is_html = tab_html_path.is_some();
            let address_changed =
                existing.address != tab_address || existing.html_path != tab_html_path;
            let tab = WebTab {
                id: existing.id.clone(),
                address: tab_address.clone(),
                title: tab_title,
                host: expected,
                source: Some(source),
                html_path: tab_html_path,
            };
            let binding = self.preview_binding_for(&tab, cx);
            layout.web_tabs[at] = tab.clone();
            // A fresh request always reveals its page's document, even when
            // the user had moved to Info or another tool in the meantime
            // (#393). The row is replaced in place; `show` opens or reuses
            // the Browser tool's single list entry.
            layout.show(lyrel_core::core::config::RightPanelTab::Browser);
            let bound = tab.host.is_some();
            if host_changed {
                // The page runtime was created for the old Host (its site-data
                // partition and route guard). A host rebinding starts a fresh
                // page rather than reusing another Host's surface.
                self.right_panel.web_pages.remove(&tab.id);
            }
            let page = self
                .right_panel
                .web_pages
                .entry(tab.id.clone())
                .or_insert_with(WebPage::new);
            page.preview = binding;
            page.display_url = tab_address.clone();
            let had_html_mount = page.html_mount.is_some();
            if is_html {
                page.html_mount = None;
            } else if address_changed || host_changed || was_html || had_html_mount {
                page.html_mount = None;
                page.load_error = None;
                page.live_title.clear();
                page.status = PageStatus::Starting;
                page.surface_attempted = false;
                page.surface_pending = false;
                page.route = if bound {
                    RouteState::Unverified
                } else {
                    RouteState::Local
                };
            }
            // Raise before the store, like a fresh open: the first paint
            // after the reveal finds the document front.
            self.reveal_browser_detail(tab.id.clone(), cx);
            self.store_tool_layout(&layout, cx);
            if is_html {
                self.load_html_preview(&tab.id, tab_address, cx);
            } else if address_changed || host_changed || was_html || had_html_mount {
                self.navigate_web_tab(&tab.id, &tab_address, cx);
            }
            cx.notify();
            return Ok(());
        }
        let bound = expected.is_some();
        let is_html = tab_html_path.is_some();
        let tab = WebTab {
            id: self.new_web_tab_id(),
            address: tab_address.clone(),
            title: tab_title,
            host: expected,
            source: Some(source),
            html_path: tab_html_path,
        };
        let binding = self.preview_binding_for(&tab, cx);
        let tab_id = tab.id.clone();
        layout.show_web(tab);
        // Raise before the store, like `open_web_page`: the first paint
        // after the reveal finds the document front. The page's own reveal
        // never moves the keyboard — the terminal keeps it.
        self.reveal_browser_detail(tab_id.clone(), cx);
        let page = self
            .right_panel
            .web_pages
            .entry(tab_id)
            .or_insert_with(WebPage::new);
        page.preview = binding;
        page.display_url = tab_address;
        page.route = if is_html || !bound {
            RouteState::Local
        } else {
            RouteState::Unverified
        };
        self.store_tool_layout(&layout, cx);
        cx.notify();
        Ok(())
    }

    /// The source chip on the preview's chrome: which pane asked, and whether
    /// that pane can still receive a share. The closed form is visible even
    /// before the user tries to send.
    pub(crate) fn agent_preview_source_label(
        &self,
        tab: &WebTab,
        cx: &gpui_kit::App,
    ) -> Option<gpui_kit::SharedString> {
        let source = tab.source.as_ref()?;
        let pane = format!("%{}", source.pane);
        let key = match self.preview_target(tab, source, cx) {
            Ok(_) => L10nKey::BrowserPreviewSource,
            Err(PreviewTargetError::Unverified) => L10nKey::BrowserPreviewSourceStale,
            Err(_) => L10nKey::BrowserPreviewSourceMissing,
        };
        Some(t_fmt(key, &[("pane", &pane)]).into())
    }

    /// Resolves the remembered source pane to a live view on the preview's
    /// verified Host. Every route check the share depends on is here: window
    /// workspace, pane ownership, Host route and connection. The pane number
    /// alone is not an identity — the same number can be live on another
    /// Host or workspace — so the lookup resolves the original pane's route
    /// as well as its number. It does not yet claim that this is the same
    /// pane incarnation that asked for the page — [`Self::preview_target`]
    /// compares the live binding for that.
    fn preview_identity(
        &self,
        tab: &WebTab,
        source: &PreviewSourceState,
        cx: &gpui_kit::App,
    ) -> Result<(Entity<TerminalView>, SharedHost), PreviewTargetError> {
        let window_host = lyrel_ui_base::session::WorkspaceStore::remote_ref(cx, self.workspace);
        if window_host != tab.host {
            return Err(PreviewTargetError::WorkspaceChanged);
        }
        let source_workspace_matches = match &tab.host {
            Some(host) => source.workspace == host.workspace,
            None => source.workspace == self.workspace,
        };
        if !source_workspace_matches {
            return Err(PreviewTargetError::WorkspaceChanged);
        }
        let expected = tab
            .host
            .as_ref()
            .map(|host| host.host_id())
            .unwrap_or(HostId::LOCAL);
        // A pane number is only unique inside one Host route: the same
        // number can be live on another Host or workspace, so the original
        // pane is resolved by route as well as number. A same-numbered pane
        // elsewhere is kept as a fallback so the checks below still name the
        // precise mismatch instead of reporting the pane as gone.
        let mut same_number = self
            .tabs
            .iter()
            .flat_map(|tab| tab.pane.terminals())
            .filter(|view| view.read(cx).pane_id == source.pane);
        let mut elsewhere = None;
        let mut original = None;
        for candidate in &mut same_number {
            let terminal = candidate.read(cx);
            let on_the_preview_route = match &tab.host {
                Some(host) => {
                    terminal.host_id() == host.host_id()
                        && terminal.workspace().is_some_and(|workspace| {
                            workspace.workspace == self.workspace && workspace.target == host.target
                        })
                }
                None => terminal.host_id().is_local(),
            };
            if on_the_preview_route {
                original = Some(candidate);
                break;
            }
            elsewhere.get_or_insert(candidate);
        }
        let view = original.or(elsewhere).ok_or(PreviewTargetError::PaneGone)?;
        let terminal = view.read(cx);
        if terminal
            .owner_workspace()
            .is_some_and(|workspace| workspace != self.workspace)
        {
            return Err(PreviewTargetError::PaneElsewhere);
        }
        let on_the_preview_host = match &tab.host {
            Some(host) => {
                terminal.host_id() == host.host_id()
                    && terminal.workspace().is_some_and(|workspace| {
                        workspace.workspace == self.workspace && workspace.target == host.target
                    })
            }
            None => terminal.host_id().is_local(),
        };
        if !on_the_preview_host {
            return Err(if terminal.host_id() != expected {
                PreviewTargetError::HostMismatch
            } else {
                PreviewTargetError::PaneElsewhere
            });
        }
        let host = terminal
            .host(cx)
            .ok_or(PreviewTargetError::HostDisconnected)?;
        if host.id() != expected {
            return Err(PreviewTargetError::HostMismatch);
        }
        if !host.is_connected() {
            return Err(PreviewTargetError::HostDisconnected);
        }
        Ok((view, host))
    }

    /// Records the live authority a fresh agent request just established.
    /// `None` means the pane is not live right now; the tab still shows the
    /// request, but no share is sendable until a later request succeeds.
    fn preview_binding_for(&self, tab: &WebTab, cx: &gpui_kit::App) -> Option<PreviewBinding> {
        let source = tab.source.as_ref()?;
        self.preview_identity(tab, source, cx)
            .ok()
            .map(|(view, host)| PreviewBinding {
                view: view.entity_id(),
                host,
                source: source.clone(),
            })
    }

    /// The authoritative share target: the pane number must resolve to the
    /// same live view and Host connection a fresh agent request bound, and
    /// the pane's stream must be able to take input now.
    fn preview_target(
        &self,
        tab: &WebTab,
        source: &PreviewSourceState,
        cx: &gpui_kit::App,
    ) -> Result<(Entity<TerminalView>, SharedHost), PreviewTargetError> {
        let (view, host) = self.preview_identity(tab, source, cx)?;
        let binding = self
            .right_panel
            .web_pages
            .get(&tab.id)
            .and_then(|page| page.preview.as_ref())
            .ok_or(PreviewTargetError::Unverified)?;
        if &binding.source != source || !binding.holds(view.entity_id(), &host) {
            return Err(PreviewTargetError::Unverified);
        }
        if let Some(error) = view.read(cx).agent_prompt_error(cx) {
            return Err(PreviewTargetError::from_agent_prompt(error));
        }
        Ok((view, host))
    }

    /// Revalidates a capture or a delivery against the exact incarnation
    /// verified when the user asked for the share. A cancelled share, a
    /// newer request, a replaced pane view, or a reconnected Host all fail
    /// here rather than reaching whatever pane now owns the number.
    fn preview_binding_holds(
        &self,
        tab_id: &str,
        expected: &PreviewBinding,
        cx: &gpui_kit::App,
    ) -> Result<(Entity<TerminalView>, SharedHost), PreviewTargetError> {
        let tab = self.web_tab(tab_id).ok_or(PreviewTargetError::Unverified)?;
        let source = tab.source.as_ref().ok_or(PreviewTargetError::Unverified)?;
        if source != &expected.source {
            return Err(PreviewTargetError::Unverified);
        }
        let (view, host) = self.preview_identity(&tab, source, cx)?;
        if !expected.holds(view.entity_id(), &host) {
            return Err(PreviewTargetError::Unverified);
        }
        let page_binding = self
            .right_panel
            .web_pages
            .get(tab_id)
            .and_then(|page| page.preview.as_ref())
            .ok_or(PreviewTargetError::Unverified)?;
        if !expected.same_target(page_binding) {
            return Err(PreviewTargetError::Unverified);
        }
        if let Some(error) = view.read(cx).agent_prompt_error(cx) {
            return Err(PreviewTargetError::from_agent_prompt(error));
        }
        Ok((view, host))
    }

    /// Opens the explicit share composer on `tab_id`, creating its field on
    /// first use. This is a user action, so it may take the keyboard.
    pub(crate) fn browser_preview_feedback_open(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.web_tab(tab_id) else {
            return;
        };
        let has_source = tab.source.is_some();
        let has_debug_context = self.right_panel.web_pages.get(tab_id).is_some_and(|page| {
            !page.picked_elements.is_empty() || page.diagnostics.total_count() > 0
        });
        if !has_source && !has_debug_context {
            return;
        }
        // Populate offered agents once on user action rather than per render frame.
        if self
            .browser_chrome
            .as_ref()
            .is_some_and(|chrome| chrome.offered_agents.is_none())
        {
            self.refresh_browser_offered_agents(cx);
        }
        let placeholder = t(L10nKey::BrowserPreviewFeedbackPlaceholder).to_string();
        let submit_tab = tab_id.to_string();
        let page = self
            .right_panel
            .web_pages
            .entry(tab_id.to_string())
            .or_insert_with(WebPage::new);
        if page.feedback.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let subscription =
                cx.subscribe_in(&input, window, move |app, _input, event, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        app.browser_preview_feedback_send(&submit_tab, window, cx);
                    }
                });
            page.feedback = Some(PreviewFeedback {
                input,
                open: true,
                pending: false,
                error: None,
                notice: None,
                clear_draft: false,
                include_screenshot: has_source,
                include_diagnostics: true,
                pending_capture: None,
                _subscription: subscription,
            });
        }
        let input = {
            let feedback = page.feedback.as_mut().expect("feedback was just ensured");
            feedback.open = true;
            if !feedback.pending {
                feedback.error = None;
            }
            feedback.input.clone()
        };
        crate::ui::surface_coordinator::reclaim_native_window_focus(window);
        window.focus(&input.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    pub(crate) fn browser_preview_feedback_cancel(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        if let Some(feedback) = self
            .right_panel
            .web_pages
            .get_mut(tab_id)
            .and_then(|page| page.feedback.as_mut())
        {
            feedback.open = false;
            feedback.pending = false;
            feedback.pending_capture = None;
            feedback.error = None;
            feedback.notice = None;
        }
        cx.notify();
    }

    fn set_preview_feedback_error(
        &mut self,
        tab_id: &str,
        message: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(feedback) = self
            .right_panel
            .web_pages
            .get_mut(tab_id)
            .and_then(|page| page.feedback.as_mut())
        {
            feedback.pending = false;
            feedback.pending_capture = None;
            feedback.error = Some(message);
        }
        cx.notify();
    }

    /// The explicit send: verify the source, then ask the surface for one
    /// screenshot. Nothing is written or delivered until that answer arrives,
    /// and both steps are owned by this one click.
    pub(crate) fn browser_preview_feedback_send(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.web_tab(tab_id) else {
            return;
        };
        if let Some(feedback) = self
            .right_panel
            .web_pages
            .get(tab_id)
            .and_then(|page| page.feedback.as_ref())
            && feedback.pending
        {
            return;
        }
        let (feedback_text, include_screenshot, selected_target) = self
            .right_panel
            .web_pages
            .get(tab_id)
            .map(|page| {
                let (notes, screenshot, diagnostics) = page
                    .feedback
                    .as_ref()
                    .map(|feedback| {
                        (
                            feedback.input.read(cx).value().to_string(),
                            feedback.include_screenshot,
                            feedback.include_diagnostics,
                        )
                    })
                    .unwrap_or((String::new(), tab.source.is_some(), true));
                let picked: Vec<&surface::PickedElement> = page
                    .picked_elements
                    .iter()
                    .filter(|entry| entry.included)
                    .map(|entry| &entry.element)
                    .collect();
                let diag_entries: Vec<&surface::PageDiagnosticEvent> = if diagnostics {
                    page.diagnostics.entries.iter().collect()
                } else {
                    Vec::new()
                };
                let composed = compose_preview_feedback_text(&notes, &picked, &diag_entries);
                (composed, screenshot, page.selected_target)
            })
            .unwrap_or((String::new(), tab.source.is_some(), None));

        let using_original_source = tab.source.as_ref().is_some_and(|source| {
            selected_target.is_none()
                || selected_target == Some(BrowserTargetChoice::RunningPane(source.pane))
        });
        if !using_original_source {
            let Some(target) = self.resolve_browser_target(&tab, window, cx) else {
                self.set_preview_feedback_error(
                    tab_id,
                    t(L10nKey::BrowserTargetUnavailable).to_string(),
                    cx,
                );
                return;
            };
            let address = self
                .right_panel
                .web_pages
                .get(tab_id)
                .map(|page| page.address(&tab).to_string())
                .unwrap_or_else(|| tab.address.clone());
            let Some(prompt) = crate::core::agent_prompt::build_preview_feedback_prompt(
                &feedback_text,
                None,
                &address,
            ) else {
                self.set_preview_feedback_error(
                    tab_id,
                    t(L10nKey::BrowserPreviewFeedbackPlaceholder).to_string(),
                    cx,
                );
                return;
            };
            match target {
                ResolvedBrowserTarget::Running(candidate) => {
                    if let Some(error) = candidate.view.read(cx).agent_prompt_error(cx) {
                        self.set_preview_feedback_error(
                            tab_id,
                            PreviewTargetError::from_agent_prompt(error).message(candidate.pane_id),
                            cx,
                        );
                        return;
                    }
                    let outcome = candidate
                        .view
                        .read(cx)
                        .deliver_agent_prompt(&prompt, cx)
                        .map_err(|error| {
                            PreviewTargetError::from_agent_prompt(error).message(candidate.pane_id)
                        });
                    if let Some(share) = self
                        .right_panel
                        .web_pages
                        .get_mut(tab_id)
                        .and_then(|page| page.feedback.as_mut())
                    {
                        match outcome {
                            Ok(()) => {
                                share.notice = Some(t_fmt(
                                    L10nKey::BrowserPreviewSent,
                                    &[("pane", &candidate.label)],
                                ));
                                share.error = None;
                                share.clear_draft = true;
                            }
                            Err(reason) => {
                                share.error = Some(reason);
                            }
                        }
                    }
                }
                ResolvedBrowserTarget::NewAgent { agent, .. } => {
                    let launched = self.launch_agent_with_prompt(agent, prompt, window, cx);
                    if let Some(share) = self
                        .right_panel
                        .web_pages
                        .get_mut(tab_id)
                        .and_then(|page| page.feedback.as_mut())
                    {
                        if launched {
                            share.notice = Some(t_fmt(
                                L10nKey::BrowserTargetLaunchedAndSent,
                                &[("agent", agent.display_name())],
                            ));
                            share.error = None;
                            share.clear_draft = true;
                        } else {
                            share.error = Some(t(L10nKey::BrowserTargetUnavailable).to_string());
                        }
                    }
                }
            }
            cx.notify();
            return;
        }
        let source = tab.source.clone().expect("using_original_source checked");
        let (view, host) = match self.preview_target(&tab, &source, cx) {
            Ok(target) => target,
            Err(error) => {
                self.set_preview_feedback_error(tab_id, error.message(source.pane), cx);
                return;
            }
        };
        let binding = PreviewBinding {
            view: view.entity_id(),
            host,
            source: source.clone(),
        };

        if !include_screenshot {
            let address = self
                .right_panel
                .web_pages
                .get(tab_id)
                .map(|page| page.address(&tab).to_string())
                .unwrap_or_else(|| tab.address.clone());
            let prompt = crate::core::agent_prompt::build_preview_feedback_prompt(
                &feedback_text,
                None,
                &address,
            );
            let outcome = match prompt {
                Some(prompt) => view
                    .read(cx)
                    .deliver_agent_prompt(&prompt, cx)
                    .map_err(|error| {
                        PreviewTargetError::from_agent_prompt(error).message(source.pane)
                    }),
                None => Err(t(L10nKey::BrowserPreviewNoSource).to_string()),
            };
            if let Some(share) = self
                .right_panel
                .web_pages
                .get_mut(tab_id)
                .and_then(|page| page.feedback.as_mut())
            {
                match outcome {
                    Ok(()) => {
                        share.notice = Some(t_fmt(
                            L10nKey::BrowserPreviewSent,
                            &[("pane", &format!("%{}", source.pane))],
                        ));
                        share.error = None;
                        share.clear_draft = true;
                    }
                    Err(reason) => {
                        share.error = Some(reason);
                    }
                }
            }
            cx.notify();
            return;
        }

        let request = {
            let Some(page) = self.right_panel.web_pages.get_mut(tab_id) else {
                return;
            };
            page.next_capture = page.next_capture.wrapping_add(1);
            let request = page.next_capture;
            let Some(feedback) = page.feedback.as_mut() else {
                return;
            };
            feedback.pending = true;
            feedback.error = None;
            feedback.notice = None;
            feedback.pending_capture = Some(CaptureJob {
                request,
                feedback: feedback_text,
                binding,
            });
            request
        };
        let command = self
            .right_panel
            .web_pages
            .get_mut(tab_id)
            .and_then(|page| page.surface.as_mut())
            .map(|surface| surface.command(BrowserCommand::Capture { request }))
            .unwrap_or_else(|| {
                Err(surface::BrowserSurfaceError::Platform(
                    "the browser surface is not running".to_string(),
                ))
            });
        if let Err(error) = command {
            self.set_preview_feedback_error(
                tab_id,
                t_fmt(
                    L10nKey::BrowserPreviewCaptureUnavailable,
                    &[("error", &error.to_string())],
                ),
                cx,
            );
            return;
        }
        cx.notify();
    }

    fn preview_capture_failed(
        &mut self,
        tab_id: &str,
        request: u64,
        message: String,
        cx: &mut Context<Self>,
    ) {
        let matches = self
            .right_panel
            .web_pages
            .get_mut(tab_id)
            .and_then(|page| page.feedback.as_mut())
            .filter(|feedback| {
                feedback
                    .pending_capture
                    .as_ref()
                    .is_some_and(|job| job.request == request)
            });
        let Some(feedback) = matches else {
            return;
        };
        feedback.pending = false;
        feedback.pending_capture = None;
        feedback.error = Some(t_fmt(
            L10nKey::BrowserPreviewCaptureFailed,
            &[("error", &message)],
        ));
        cx.notify();
    }

    /// A screenshot arrived for the share the user asked for. The request
    /// stays pending — and keeps its identity — through the Host write; the
    /// bytes are written through the pane's own Host (which may be remote),
    /// then the prompt is delivered only if the same live incarnation still
    /// owns the capture the user asked for.
    fn preview_capture_ready(
        &mut self,
        tab_id: &str,
        request: u64,
        png: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        let Some((feedback_text, binding)) = self
            .right_panel
            .web_pages
            .get(tab_id)
            .and_then(|page| page.feedback.as_ref())
            .and_then(|feedback| feedback.pending_capture.as_ref())
            .filter(|job| job.request == request)
            .map(|job| (job.feedback.clone(), job.binding.clone()))
        else {
            // A cancelled or superseded share: never consume the newer
            // request that may be pending now.
            return;
        };
        let (_, host) = match self.preview_binding_holds(tab_id, &binding, cx) {
            Ok(target) => target,
            Err(error) => {
                self.set_preview_feedback_error(tab_id, error.message(binding.source.pane), cx);
                return;
            }
        };
        let Some(tab) = self.web_tab(tab_id) else {
            self.set_preview_feedback_error(
                tab_id,
                PreviewTargetError::Unverified.message(binding.source.pane),
                cx,
            );
            return;
        };
        let address = self
            .right_panel
            .web_pages
            .get(tab_id)
            .map(|page| {
                if page.display_url.is_empty() {
                    tab.address.clone()
                } else {
                    page.display_url.clone()
                }
            })
            .unwrap_or_else(|| tab.address.clone());
        let scratch = std::path::PathBuf::from(&binding.source.scratch);
        if !host.is_absolute(&scratch) {
            self.set_preview_feedback_error(
                tab_id,
                t(L10nKey::BrowserPreviewScratchInvalid).to_string(),
                cx,
            );
            return;
        }
        let file_name = format!(
            "preview-{}-{}.png",
            binding.source.pane,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_millis())
                .unwrap_or_default()
        );
        let tab = tab_id.to_string();
        let landing_binding = binding.clone();
        lyrel_ui_base::host_ops::HostOps::run(
            host,
            cx,
            move |host| {
                let file = host.join(&scratch, &file_name);
                host.create_dir(&scratch, true)?;
                host.write_file(&file, &png)?;
                Ok(file)
            },
            move |app, result, cx| {
                app.preview_share_landed(
                    &tab,
                    request,
                    landing_binding,
                    feedback_text,
                    address,
                    result,
                    cx,
                );
            },
        );
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn preview_share_landed(
        &mut self,
        tab_id: &str,
        request: u64,
        binding: PreviewBinding,
        feedback: String,
        address: String,
        result: std::io::Result<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        // Only the share the user is still waiting on may finish. A cancel,
        // a newer share, or a replaced page leaves the newer state alone.
        let still_pending = self
            .right_panel
            .web_pages
            .get(tab_id)
            .and_then(|page| page.feedback.as_ref())
            .and_then(|feedback| feedback.pending_capture.as_ref())
            .is_some_and(|job| job.request == request);
        if !still_pending {
            return;
        }
        let path = match result {
            Ok(path) => path,
            Err(error) => {
                self.set_preview_feedback_error(
                    tab_id,
                    t_fmt(
                        L10nKey::BrowserPreviewWriteFailed,
                        &[("error", &error.to_string())],
                    ),
                    cx,
                );
                return;
            }
        };
        let path_text = path.to_string_lossy().into_owned();
        let prompt = crate::core::agent_prompt::build_preview_feedback_prompt(
            &feedback,
            Some(&path_text),
            &address,
        );
        let target = self.preview_binding_holds(tab_id, &binding, cx);
        let outcome = match (target, prompt) {
            (Ok((view, _)), Some(prompt)) => view
                .read(cx)
                .deliver_agent_prompt(&prompt, cx)
                .map_err(|error| {
                    PreviewTargetError::from_agent_prompt(error).message(binding.source.pane)
                }),
            (Err(error), _) => Err(error.message(binding.source.pane)),
            (Ok(_), None) => Err(t(L10nKey::BrowserPreviewNoSource).to_string()),
        };
        let Some(share) = self
            .right_panel
            .web_pages
            .get_mut(tab_id)
            .and_then(|page| page.feedback.as_mut())
        else {
            return;
        };
        // Re-checked after delivery so a share replaced in between keeps its
        // own pending request and result.
        if !share
            .pending_capture
            .as_ref()
            .is_some_and(|job| job.request == request)
        {
            return;
        }
        share.pending_capture = None;
        share.pending = false;
        match outcome {
            Ok(()) => {
                let sent = t_fmt(
                    L10nKey::BrowserPreviewSent,
                    &[("pane", &format!("%{}", binding.source.pane))],
                );
                share.notice = Some(sent);
                share.error = None;
                share.clear_draft = true;
            }
            Err(reason) => {
                let saved = t_fmt(
                    L10nKey::BrowserPreviewSavedUnsent,
                    &[("path", &path_text), ("reason", &reason)],
                );
                share.error = Some(saved);
                share.notice = None;
            }
        }
        cx.notify();
    }

    /// The explicit system-browser action on the page chrome (#382): hands
    /// the page the surface is actually on to the OS. A Host-bound loopback
    /// page is verified first and opened at its forwarded endpoint; when the
    /// forward cannot be verified nothing opens — never the original address,
    /// which could now be a coincident desktop service (#392).
    pub(crate) fn browser_open_external(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.web_tab(tab_id) else {
            return;
        };
        let page = self.right_panel.web_pages.get(tab_id);
        if let Some(path) = WebPage::html_preview_path(page, &tab) {
            let host_id = self.html_preview_host_id(&tab);
            self.open_html_in_system_browser(host_id, std::path::Path::new(path), cx);
            return;
        }
        let url = page.map_or(tab.address.as_str(), |page| page.address(&tab));
        if matches!(
            policy::classify(url),
            policy::Route::Blank | policy::Route::Deny
        ) {
            return;
        }
        if tab.host.is_some() && route::is_loopback(url) {
            self.begin_web_load(
                tab_id,
                PageLoad::External {
                    url: url.to_string(),
                },
                cx,
            );
            return;
        }
        cx.open_url(url);
    }

    /// Enter submits the address field: complete what was typed, and either
    /// navigate the front page or refuse the route before the surface ever
    /// sees it. The front detail is the authority — the field only ever
    /// serves the document it is painted over.
    pub(crate) fn browser_address_submitted(&mut self, cx: &mut Context<Self>) {
        let Some(tab_id) = self.active_browser_detail().map(str::to_string) else {
            return;
        };
        let typed = self
            .browser_chrome
            .as_ref()
            .map(|chrome| chrome.input.read(cx).value().to_string())
            .unwrap_or_default();
        let Some(url) = policy::complete_typed(&typed) else {
            // Not a route the preview takes: put the field back to what the
            // page is on and leave the page where it was.
            if let Some(chrome) = self.browser_chrome.as_mut() {
                chrome.displayed = None;
            }
            cx.notify();
            return;
        };
        if policy::classify(&url) == policy::Route::Load
            && self
                .web_tab(&tab_id)
                .is_some_and(|tab| policy::is_blank(&tab.address) || tab.html_path.is_some())
        {
            let mut layout = self.tool_layout();
            if let Some(tab) = layout.web_tabs.iter_mut().find(|tab| tab.id == tab_id) {
                let bound = tab.host.is_some();
                let was_html = tab.html_path.take().is_some();
                tab.address.clone_from(&url);
                if was_html && let Some(page) = self.right_panel.web_pages.get_mut(&tab_id) {
                    page.html_mount = None;
                    page.html_host_id = None;
                    page.live_title.clear();
                    page.route = if bound {
                        RouteState::Unverified
                    } else {
                        RouteState::Local
                    };
                }
                self.store_tool_layout(&layout, cx);
            }
        }
        self.navigate_web_tab(&tab_id, &url, cx);
    }

    /// Navigates the live surface without changing its saved starting address.
    /// A loopback address on a Host-bound page is verified through the Host
    /// first and loaded at the forwarded endpoint (#392).
    pub(crate) fn navigate_web_tab(&mut self, tab_id: &str, url: &str, cx: &mut Context<Self>) {
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            page.load_error = None;
            page.display_url = url.to_string();
        }
        self.begin_web_load(
            tab_id,
            PageLoad::Navigate {
                url: url.to_string(),
            },
            cx,
        );
    }

    pub(crate) fn browser_back(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.browser_command(tab_id, BrowserCommand::Back, cx);
    }

    pub(crate) fn browser_forward(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.browser_command(tab_id, BrowserCommand::Forward, cx);
    }

    /// Reload re-verifies a Host-bound loopback page before it loads. The
    /// surface's own reload would hit the remembered local port, which may
    /// now be a different service (#392).
    pub(crate) fn browser_reload(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.web_tab(tab_id) else {
            return;
        };
        let page = self.right_panel.web_pages.get(tab_id);
        if let Some(path) = WebPage::html_preview_path(page, &tab) {
            if page.is_some_and(|page| {
                page.surface.is_some()
                    && page.html_mount.is_some()
                    && !page.route_pending
                    && page.status == PageStatus::Ready
                    && page.load_error.is_none()
            }) {
                self.browser_command(tab_id, BrowserCommand::Reload, cx);
            } else {
                self.load_html_preview(tab_id, path.to_string(), cx);
            }
            return;
        }
        let url = page.map_or(tab.address.as_str(), |page| page.address(&tab));
        if tab.host.is_some() && route::is_loopback(url) {
            self.begin_web_load(
                tab_id,
                PageLoad::Navigate {
                    url: url.to_string(),
                },
                cx,
            );
            return;
        }
        if let Some(page) = self.right_panel.web_pages.get(tab_id)
            && page.surface.is_none()
        {
            // The first load failed before a surface existed: let the next
            // paint try again.
            if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                page.surface_attempted = false;
                page.surface_pending = false;
                page.status = PageStatus::Starting;
            }
            cx.notify();
            return;
        }
        self.browser_command(tab_id, BrowserCommand::Reload, cx);
    }

    /// An explicit file open targets that file, even if the reused tab is
    /// currently on a different document or website.
    fn load_html_preview(&mut self, tab_id: &str, path: String, cx: &mut Context<Self>) {
        let page = self
            .right_panel
            .web_pages
            .entry(tab_id.to_string())
            .or_insert_with(WebPage::new);
        page.display_url.clone_from(&path);
        page.load_error = None;
        page.live_title.clear();
        if page.surface.is_some() {
            self.begin_web_load(tab_id, PageLoad::Navigate { url: path }, cx);
        } else {
            page.route_epoch = page.route_epoch.wrapping_add(1);
            page.surface_attempted = false;
            page.surface_pending = false;
            page.route_pending = false;
            page.route = RouteState::Local;
            page.status = PageStatus::Starting;
            cx.notify();
        }
    }

    /// The explicit recovery action on a lost forward (#392): verify again
    /// and load the original address through the new endpoint. The address
    /// itself never changes, so the tab keeps its identity.
    pub(crate) fn browser_reconnect(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.web_tab(tab_id) else {
            return;
        };
        let page = self.right_panel.web_pages.get(tab_id);
        if WebPage::html_preview_path(page, &tab).is_some() {
            self.browser_reload(tab_id, cx);
            return;
        }
        let url = page
            .map_or(tab.address.as_str(), |page| page.address(&tab))
            .to_string();
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            page.load_error = None;
        }
        if tab.host.is_some() && route::is_loopback(&url) {
            if self
                .right_panel
                .web_pages
                .get(tab_id)
                .is_some_and(|page| page.surface.is_none())
            {
                // No surface yet: reset the start attempt and let the next
                // paint run verification from scratch.
                if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                    page.surface_attempted = false;
                    page.surface_pending = false;
                    page.status = PageStatus::Starting;
                    page.route = RouteState::Unverified;
                }
                cx.notify();
                return;
            }
            self.begin_web_load(tab_id, PageLoad::Navigate { url }, cx);
            return;
        }
        self.browser_reload(tab_id, cx);
    }

    /// Purges live HTML preview mounts and marks in-app HTML preview tabs as
    /// disconnected when a remote Host link is removed (#421).
    pub(crate) fn on_html_host_disconnected(&mut self, host_id: HostId, cx: &mut Context<Self>) {
        if host_id.is_local() {
            return;
        }
        let message = t(L10nKey::BrowserHtmlHostDisconnected).to_string();
        let mut changed = false;
        for tab in self.tool_layout().web_tabs {
            if tab.html_path.is_none()
                || tab
                    .host
                    .as_ref()
                    .is_none_or(|host| host.host_id() != host_id)
            {
                continue;
            }
            let Some(page) = self.right_panel.web_pages.get_mut(&tab.id) else {
                continue;
            };
            let html_path = WebPage::html_preview_path(Some(page), &tab);
            if html_path.is_none() && !page.route_pending && page.route.verified().is_none() {
                continue;
            }
            if let Some(path) = html_path {
                if page.display_url.is_empty() {
                    page.display_url = path.to_string();
                }
                page.html_mount = None;
                page.invalidate_still_frame();
                page.route = RouteState::Lost {
                    message: message.clone(),
                    last: None,
                };
                page.status = PageStatus::RouteUnverified(message.clone());
                page.surface_attempted = true;
            } else if route::is_loopback(page.address(&tab)) {
                page.route = RouteState::Lost {
                    message: message.clone(),
                    last: page.route.last_forward().cloned(),
                };
                page.status = PageStatus::RouteUnverified(message.clone());
                page.surface_attempted = true;
            }
            page.route_epoch = page.route_epoch.wrapping_add(1);
            page.route_pending = false;
            page.surface_pending = false;
            page.set_route_guard(surface::RouteGuard::DenyLoopback);
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// Reloads open HTML preview tabs on `host_id` whose target file matches any
    /// path in `paths` (#421).
    pub(crate) fn reload_html_previews_for_paths(
        &mut self,
        host_id: HostId,
        paths: &[std::path::PathBuf],
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let candidates: Vec<(String, bool, bool, bool)> = self
            .tool_layout()
            .web_tabs
            .into_iter()
            .filter_map(|tab| {
                let tab_host_id = self.html_preview_host_id(&tab);
                if tab_host_id != host_id {
                    return None;
                }
                let page = self.right_panel.web_pages.get(&tab.id)?;
                let current_html = WebPage::html_preview_path(Some(page), &tab)?;
                let canonical_file = page.html_mount.as_ref().map(|mount| mount.canonical_file());
                let matched = paths.iter().any(|changed| {
                    let changed_str = changed.to_string_lossy();
                    html_paths_match(host_id, current_html, &changed_str)
                        || tab
                            .html_path
                            .as_deref()
                            .is_some_and(|start| html_paths_match(host_id, start, &changed_str))
                        || canonical_file.is_some_and(|path| {
                            html_paths_match(host_id, &path.to_string_lossy(), &changed_str)
                        })
                });
                if !matched || page.route_pending {
                    return None;
                }
                Some((
                    tab.id,
                    page.surface.is_some(),
                    page.html_mount.is_some(),
                    matches!(page.status, PageStatus::Failed(_)),
                ))
            })
            .collect();
        for (tab_id, has_surface, has_mount, is_failed) in candidates {
            if has_surface && has_mount {
                self.browser_command(&tab_id, BrowserCommand::Reload, cx);
            } else if is_failed {
                self.browser_reload(&tab_id, cx);
            }
        }
    }

    /// The tab entry a web page id names in the Browser tool's list.
    fn web_tab(&self, tab_id: &str) -> Option<WebTab> {
        self.right_panel
            .tool_layouts
            .get(&self.workspace)?
            .web_tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .cloned()
    }

    /// Verifies the Host route for `load` when it needs one, then delivers
    /// it. A non-loopback load and a page with no Host binding go straight
    /// through.
    fn begin_web_load(&mut self, tab_id: &str, load: PageLoad, cx: &mut Context<Self>) {
        let Some(tab) = self.web_tab(tab_id) else {
            return;
        };
        let Some(page) = self.right_panel.web_pages.get_mut(tab_id) else {
            return;
        };
        page.route_epoch = page.route_epoch.wrapping_add(1);
        page.route_pending = false;
        page.surface_pending = false;
        let epoch = page.route_epoch;
        let html_preview = WebPage::html_preview_path(Some(page), &tab);
        let (url, html_path) = match &load {
            PageLoad::Start { .. } => (page.address(&tab), html_preview),
            PageLoad::Navigate { url } => (
                url.as_str(),
                html_preview.filter(|path| *path == url.as_str()),
            ),
            PageLoad::External { url } => (url.as_str(), None),
        };
        if let Some(html_path) = html_path {
            let html_path = html_path.to_owned();
            self.begin_html_preview_load(tab_id, &tab, html_path, load, epoch, cx);
            return;
        }
        if tab.host.is_none() || !route::is_loopback(url) {
            self.deliver_web_load(tab_id, load, None, cx);
            return;
        }
        let plan = match route::route_plan(&tab, url, cx) {
            Ok(plan) => plan,
            Err(failure) => {
                self.fail_web_route(tab_id, failure.message, cx);
                return;
            }
        };
        match plan {
            route::RoutePlan::Shared { origin } => {
                let verified = route::VerifiedRoute::Shared { origin };
                self.apply_route_and_load(tab_id, verified, load, cx);
            }
            route::RoutePlan::Forward { route, loopback } => {
                // While the route is being verified, no loopback load is
                // safe: the previous endpoint may already be a coincident
                // local service (#392).
                self.set_page_guard(tab_id, surface::RouteGuard::DenyLoopback);
                if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                    page.route_pending = true;
                    page.status = PageStatus::Starting;
                }
                let verifier = cx
                    .default_global::<route::BrowserForwardVerifier>()
                    .0
                    .clone();
                let host_id = tab
                    .host
                    .as_ref()
                    .expect("a forwarded page has a Host")
                    .host_id();
                let connection = crate::ui::desktop_lookups::HostLinks::get(cx, host_id);
                let async_tab_id = tab_id.to_string();
                let verify_host = loopback.forward_host().to_string();
                let verify_port = loopback.port;
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { verifier.verify(&route, &verify_host, verify_port) })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        let current = app
                            .right_panel
                            .web_pages
                            .get(async_tab_id.as_str())
                            .is_some_and(|page| {
                                page.route_epoch == epoch
                                    && app.web_tab(&async_tab_id).and_then(|tab| tab.host)
                                        == tab.host
                            });
                        if !current {
                            return; // A newer route or tab owns the answer now.
                        }
                        let live = crate::ui::desktop_lookups::HostLinks::get(cx, host_id);
                        let same_connection = match (&connection, &live) {
                            (Some(before), Some(now)) => {
                                std::sync::Arc::ptr_eq(before, now) && now.client().is_connected()
                            }
                            (None, None) => true,
                            _ => false,
                        };
                        if !same_connection || route::owning_workspace(&tab, cx).is_err() {
                            app.fail_web_route(
                                &async_tab_id,
                                "the browser Host connection changed".into(),
                                cx,
                            );
                            return;
                        }
                        match result {
                            Ok(local_port) => {
                                let forward =
                                    route::VerifiedForward::from_loopback(&loopback, local_port);
                                let verified = route::VerifiedRoute::Forwarded(forward);
                                app.apply_route_and_load(&async_tab_id, verified, load, cx);
                            }
                            Err(message) => {
                                app.fail_web_route(&async_tab_id, message, cx);
                            }
                        }
                    });
                })
                .detach();
            }
        }
    }

    /// Mounts `html_path` on `tab`'s Host via [`html_preview::HtmlPreviewService`]
    /// on the background executor, preserving `route_epoch` against concurrent
    /// reloads or navigations, and starts or navigates the surface to the
    /// loopback mount URL without leaking it into `display_url`.
    fn begin_html_preview_load(
        &mut self,
        tab_id: &str,
        tab: &WebTab,
        html_path: String,
        load: PageLoad,
        epoch: u64,
        cx: &mut Context<Self>,
    ) {
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            page.display_url = html_path.clone();
        }
        let host_id = self.html_preview_host_id(tab);
        let Some(host) = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, host_id) else {
            if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                page.html_mount = None;
            }
            self.fail_web_route(
                tab_id,
                t(L10nKey::BrowserHtmlHostDisconnected).to_string(),
                cx,
            );
            return;
        };
        if !host.is_connected() {
            if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                page.html_mount = None;
            }
            self.fail_web_route(
                tab_id,
                t(L10nKey::BrowserHtmlHostDisconnected).to_string(),
                cx,
            );
            return;
        }
        self.set_page_guard(tab_id, surface::RouteGuard::DenyLoopback);
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            page.route_pending = true;
            page.status = PageStatus::Starting;
        }
        let service = cx
            .default_global::<html_preview::HtmlPreviewService>()
            .clone();
        let async_tab_id = tab_id.to_string();
        let expected_host = tab.host.clone();
        let expected_html_start = tab.html_path.clone();
        let mount_path = std::path::PathBuf::from(&html_path);
        let before_host = std::sync::Arc::clone(&host);
        let mount_host = std::sync::Arc::clone(&host);
        lyrel_ui_base::host_ops::HostOps::run(
            host,
            cx,
            move |_| service.mount_in_app(mount_host, &mount_path),
            move |app, result, cx| {
                let current = app
                    .right_panel
                    .web_pages
                    .get(async_tab_id.as_str())
                    .is_some_and(|page| page.route_epoch == epoch)
                    && app.web_tab(&async_tab_id).is_some_and(|current_tab| {
                        current_tab.host == expected_host
                            && app.html_preview_host_id(&current_tab) == host_id
                            && current_tab.html_path == expected_html_start
                    });
                if !current {
                    return;
                }
                let live_ok = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, host_id)
                    .is_some_and(|now| {
                        std::sync::Arc::ptr_eq(&before_host, &now) && now.is_connected()
                    });
                if !live_ok {
                    if let Some(page) = app.right_panel.web_pages.get_mut(&async_tab_id) {
                        page.html_mount = None;
                    }
                    app.fail_web_route(
                        &async_tab_id,
                        t(L10nKey::BrowserHtmlHostDisconnected).to_string(),
                        cx,
                    );
                    return;
                }
                match result {
                    Ok(mount) => {
                        let mount_url = mount.url().to_string();
                        let mount_origin = mount.origin().to_string();
                        if let Some(page) = app.right_panel.web_pages.get_mut(&async_tab_id) {
                            page.route_pending = false;
                            page.route = RouteState::Local;
                            page.load_error = None;
                            page.html_mount = Some(mount);
                            page.display_url = html_path;
                        }
                        match load {
                            PageLoad::Start {
                                parent,
                                bounds,
                                scale,
                                site,
                            } => {
                                app.start_web_surface(
                                    &async_tab_id,
                                    parent,
                                    bounds,
                                    scale,
                                    site,
                                    mount_url,
                                    surface::RouteGuard::Origin(mount_origin),
                                    cx,
                                );
                            }
                            PageLoad::Navigate { .. } => {
                                if let Some(page) = app.right_panel.web_pages.get_mut(&async_tab_id)
                                {
                                    page.invalidate_still_frame();
                                    if let Some(surface) = page.surface.as_mut() {
                                        let guard = surface::RouteGuard::Origin(mount_origin);
                                        if surface
                                            .command(BrowserCommand::SetRouteGuard { guard })
                                            .is_ok()
                                            && surface
                                                .command(BrowserCommand::Navigate {
                                                    url: mount_url.clone(),
                                                })
                                                .is_ok()
                                        {
                                            page.current_url = mount_url;
                                            page.status = PageStatus::Starting;
                                        } else {
                                            page.status = PageStatus::Failed(
                                                "the browser surface could not navigate"
                                                    .to_string(),
                                            );
                                        }
                                    } else {
                                        page.current_url = mount_url;
                                        page.status = PageStatus::Starting;
                                    }
                                }
                                cx.notify();
                            }
                            PageLoad::External { .. } => {}
                        }
                    }
                    Err(err) => {
                        app.set_page_guard(&async_tab_id, surface::RouteGuard::DenyLoopback);
                        if let Some(page) = app.right_panel.web_pages.get_mut(&async_tab_id) {
                            page.route_pending = false;
                            page.html_mount = None;
                            page.surface_attempted = true;
                            page.display_url = html_path;
                            let message = if err.kind() == std::io::ErrorKind::NotFound {
                                t(L10nKey::BrowserHtmlMissing).to_string()
                            } else {
                                err.to_string()
                            };
                            page.status = PageStatus::Failed(message);
                        }
                        cx.notify();
                    }
                }
            },
        );
    }

    /// Stores a verified route, sends it to the surface as the approved
    /// origin, then performs the load it was verified for.
    fn apply_route_and_load(
        &mut self,
        tab_id: &str,
        verified: route::VerifiedRoute,
        load: PageLoad,
        cx: &mut Context<Self>,
    ) {
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            page.route = RouteState::Verified(verified.clone());
            page.route_pending = false;
        }
        self.deliver_web_load(tab_id, load, Some(verified), cx);
    }

    /// Sends the surface the current loopback rule. A Host-bound page with
    /// no verified route gets [`surface::RouteGuard::DenyLoopback`], so even a
    /// page-initiated reload cannot reach the old endpoint (#392).
    fn set_page_guard(&mut self, tab_id: &str, guard: surface::RouteGuard) {
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            page.set_route_guard(guard);
        }
    }

    fn fail_web_route(&mut self, tab_id: &str, message: String, cx: &mut Context<Self>) {
        self.set_page_guard(tab_id, surface::RouteGuard::DenyLoopback);
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            page.route = RouteState::Lost {
                message: message.clone(),
                last: page.route.last_forward().cloned(),
            };
            page.status = PageStatus::RouteUnverified(message);
            page.route_pending = false;
            page.surface_attempted = true;
        }
        cx.notify();
    }

    /// Performs one load with the route (if any) it was verified against.
    fn deliver_web_load(
        &mut self,
        tab_id: &str,
        load: PageLoad,
        verified: Option<route::VerifiedRoute>,
        cx: &mut Context<Self>,
    ) {
        let guard = match &verified {
            Some(verified) => surface::RouteGuard::Origin(verified.approved_origin().to_string()),
            None => self
                .web_tab(tab_id)
                .as_ref()
                .map_or(surface::RouteGuard::Open, unverified_route_guard),
        };
        match load {
            PageLoad::External { url } => {
                let target = if let Some(route) = &verified {
                    let Some(target) = route.forwarded_url(&url) else {
                        return;
                    };
                    target
                } else {
                    url
                };
                if matches!(
                    policy::classify(&target),
                    policy::Route::Blank | policy::Route::Deny
                ) {
                    return;
                }
                cx.open_url(&target);
            }
            PageLoad::Navigate { url } => {
                let target = if let Some(route) = &verified {
                    let Some(target) = route.forwarded_url(&url) else {
                        self.fail_web_route(
                            tab_id,
                            "the address changed during forwarding".into(),
                            cx,
                        );
                        return;
                    };
                    target
                } else {
                    url.clone()
                };
                if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                    page.invalidate_still_frame();
                    page.load_error = None;
                    page.display_url = url;
                    if let Some(surface) = page.surface.as_mut() {
                        if surface
                            .command(BrowserCommand::SetRouteGuard { guard })
                            .is_ok()
                            && surface
                                .command(BrowserCommand::Navigate {
                                    url: target.clone(),
                                })
                                .is_ok()
                        {
                            page.current_url = target;
                            page.status = PageStatus::Starting;
                        } else {
                            page.status = PageStatus::Failed(
                                "the browser surface could not navigate".to_string(),
                            );
                        }
                    } else {
                        page.current_url = target;
                        page.status = PageStatus::Starting;
                    }
                }
                cx.notify();
            }
            PageLoad::Start {
                parent,
                bounds,
                scale,
                site,
            } => {
                let original = self
                    .right_panel
                    .web_pages
                    .get(tab_id)
                    .map(|page| page.display_url.clone())
                    .filter(|url| !url.is_empty())
                    .or_else(|| self.web_tab(tab_id).map(|tab| tab.address.clone()))
                    .unwrap_or_default();
                let target = if let Some(route) = &verified {
                    let Some(target) = route.forwarded_url(&original) else {
                        self.fail_web_route(
                            tab_id,
                            "the address changed during forwarding".into(),
                            cx,
                        );
                        return;
                    };
                    target
                } else {
                    initial_navigate_url(&original)
                };
                self.start_web_surface(tab_id, parent, bounds, scale, site, target, guard, cx);
            }
        }
    }

    /// Creates the surface at a verified start URL (or, in automated workbench
    /// tests, the recording surface that observes the same commands).
    #[allow(clippy::too_many_arguments)]
    fn start_web_surface(
        &mut self,
        tab_id: &str,
        parent: Option<BrowserParentWindow>,
        bounds: Bounds<Pixels>,
        scale: f32,
        site: route::BrowserSiteData,
        start_url: String,
        guard: surface::RouteGuard,
        cx: &mut Context<Self>,
    ) {
        let tab_id = tab_id.to_string();
        let Some(page) = self.right_panel.web_pages.get_mut(&tab_id) else {
            return;
        };
        let epoch = page.route_epoch;
        page.surface_pending = true;
        page.status = PageStatus::Starting;
        page.current_url = start_url.clone();
        #[cfg(any(test, feature = "test-support"))]
        if test_support::is_automated(cx) {
            if let Some(page) = self.right_panel.web_pages.get_mut(&tab_id) {
                let (sender, receiver) = smol::channel::unbounded();
                page.surface = Some(BrowserSurfaceHost::test(sender));
                page.surface_attempted = true;
                page.surface_pending = false;
                page.events = Some(browser_event_pump(tab_id.clone(), receiver, cx));
                if let Some(surface) = page.surface.as_mut() {
                    let _ = surface.command(BrowserCommand::SetRouteGuard { guard });
                    let _ = surface.command(BrowserCommand::Navigate { url: start_url });
                }
            }
            cx.notify();
            return;
        }
        let Some(parent) = parent else {
            if let Some(page) = self.right_panel.web_pages.get_mut(&tab_id) {
                page.surface_attempted = true;
                page.surface_pending = false;
                page.status =
                    PageStatus::Unsupported(t(L10nKey::BrowserSurfaceAutomated).to_string());
            }
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |view, cx| {
                let Some(page) = view.right_panel.web_pages.get_mut(&tab_id) else {
                    return;
                };
                if !page.surface_pending || page.route_epoch != epoch {
                    return;
                }
                page.surface_pending = false;
                let (sender, receiver) = smol::channel::unbounded();
                // The WebView2 host creates its profile directory on start,
                // and the WKWebView host names its data store instead of a
                // path: the panel never touches the install-local profile.
                match BrowserSurfaceHost::start(
                    parent, bounds, scale, &start_url, site, guard, sender,
                ) {
                    Ok(surface) => {
                        page.surface = Some(surface);
                        page.surface_attempted = true;
                        page.events = Some(browser_event_pump(tab_id.clone(), receiver, cx));
                    }
                    Err(error) => {
                        page.surface_attempted = true;
                        page.status = PageStatus::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn browser_command(&mut self, tab_id: &str, command: BrowserCommand, cx: &mut Context<Self>) {
        if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
            if page.route_pending {
                page.route_epoch = page.route_epoch.wrapping_add(1);
                page.route_pending = false;
            }
            page.invalidate_still_frame();
            if let Some(surface) = page.surface.as_mut()
                && let Err(error) = surface.command(command)
            {
                page.status = PageStatus::Failed(error.to_string());
            }
        }
        cx.notify();
    }

    /// The recording-surface seam for automated window tests: attaches the
    /// test host to the page so command and visibility paths run for real
    /// without starting a WebView.
    #[cfg(test)]
    pub(crate) fn attach_test_browser_surface(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let tab_id = tab_id.to_string();
        let page = self
            .right_panel
            .web_pages
            .entry(tab_id.clone())
            .or_insert_with(WebPage::new);
        let (sender, receiver) = smol::channel::unbounded();
        page.surface = Some(BrowserSurfaceHost::test(sender));
        page.surface_attempted = true;
        page.events = Some(browser_event_pump(tab_id.clone(), receiver, cx));
        page.status = PageStatus::Starting;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn browser_surface_commands(&self, tab_id: &str) -> Vec<BrowserCommand> {
        self.right_panel
            .web_pages
            .get(tab_id)
            .and_then(|page| page.surface.as_ref())
            .map(|surface| surface.test_commands())
            .unwrap_or_default()
    }

    /// Feeds one native event into the page it belongs to. Arrives on the
    /// event pump task, so there is no `Window`: actions that need one
    /// (opening a sibling tab is window-free; only keyboard-exit needs one)
    /// must not require it.
    pub(crate) fn on_browser_event(
        &mut self,
        tab_id: &str,
        event: BrowserEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            BrowserEvent::Ready => {
                if let Some(page) = self.right_panel.web_pages.get_mut(tab_id)
                    && matches!(page.status, PageStatus::Starting)
                    && !page.route_pending
                {
                    page.status = PageStatus::Ready;
                }
            }
            BrowserEvent::Navigated {
                url,
                can_back,
                can_forward,
            } => {
                let Some(tab) = self.web_tab(tab_id) else {
                    return;
                };
                if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                    if !page.record_surface_address(&tab, url, true) {
                        return;
                    }
                    page.invalidate_still_frame();
                    page.can_back = can_back;
                    page.can_forward = can_forward;
                    page.load_error = None;
                    page.picker_active = false;
                    page.diagnostics.clear();
                    if let Some(find) = page.find.as_mut() {
                        find.active = 0;
                        find.total = 0;
                    }
                    if !page.route_pending
                        && !matches!(
                            page.status,
                            PageStatus::Failed(_)
                                | PageStatus::Unsupported(_)
                                | PageStatus::RouteUnverified(_)
                        )
                    {
                        page.status = PageStatus::Ready;
                    }
                }
            }
            BrowserEvent::ZoomChanged { factor_pct } => {
                if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                    page.zoom_pct = factor_pct.clamp(50, 200);
                }
            }
            BrowserEvent::FindResult { active, total } => {
                if let Some(find) = self
                    .right_panel
                    .web_pages
                    .get_mut(tab_id)
                    .and_then(|page| page.find.as_mut())
                {
                    find.active = active;
                    find.total = total;
                }
            }
            BrowserEvent::Diagnostic(entry) => {
                if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                    page.diagnostics.push(entry);
                }
            }
            BrowserEvent::ElementPicked(element) => {
                if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                    page.picker_active = false;
                    page.push_picked_element(element);
                }
            }
            BrowserEvent::ElementPickerCancelled => {
                if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                    page.picker_active = false;
                }
            }
            BrowserEvent::Captured { request, png } => {
                if surface::is_still_frame_request(request) {
                    if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                        page.finish_still_frame(request, Some(png));
                    }
                } else {
                    self.preview_capture_ready(tab_id, request, png, cx);
                }
            }
            BrowserEvent::CaptureFailed { request, message } => {
                if surface::is_still_frame_request(request) {
                    if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                        page.finish_still_frame(request, None);
                    }
                } else {
                    self.preview_capture_failed(tab_id, request, message, cx);
                }
            }
            BrowserEvent::TitleChanged { title } => {
                if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                    page.live_title = title.clone();
                }
                // The strip label reads the live title; the in-memory layout
                // follows it (persisted record picks it up on the next real
                // layout write, as a restore-time hint only).
                self.retitle_web_tab(tab_id, title);
            }
            BrowserEvent::NewWindow { url } => {
                // A user-initiated new window becomes a sibling tab on the
                // same Host; the surface itself never opens a window. The
                // sibling keeps the Host's spelling of the address, so its
                // own first load verifies the route (#392).
                let page = self.right_panel.web_pages.get(tab_id);
                if let Some(mount) = page.and_then(|page| page.html_mount.as_ref())
                    && mount.has_origin(&url)
                {
                    if let Some(sibling_path) = mount.display_path_for_url(&url) {
                        let host_id = mount.host_id();
                        self.open_html_preview(host_id, std::path::Path::new(&sibling_path), cx);
                    }
                    return;
                }
                let url = page
                    .and_then(|page| {
                        page.route
                            .last_forward()
                            .and_then(|forward| forward.original_url(&url))
                    })
                    .unwrap_or(url);
                if let Some(tab) = self.web_tab(tab_id)
                    && policy::classify(&url) == policy::Route::Load
                {
                    self.open_web_page(&url, tab.host.clone(), cx);
                }
            }
            BrowserEvent::RouteBlocked { url } => {
                // The surface refused a loopback load the guard did not
                // approve. Translate a stale forwarded history entry back to
                // the Host's spelling, then verify it and load the new
                // endpoint. No load happens if verification fails.
                let Some(tab) = self.web_tab(tab_id) else {
                    return;
                };
                let page = self.right_panel.web_pages.get(tab_id);
                if WebPage::html_preview_path(page, &tab).is_some() {
                    return;
                }
                let original = page
                    .map(|page| route::original_loopback_url(&url, page.route.last_forward()))
                    .unwrap_or(url);
                if tab.host.is_some() && route::is_loopback(&original) {
                    if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                        page.display_url = original.clone();
                    }
                    self.begin_web_load(tab_id, PageLoad::Navigate { url: original }, cx);
                }
            }
            BrowserEvent::LoadFailed { url, message } => {
                let Some(tab) = self.web_tab(tab_id) else {
                    return;
                };
                if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                    page.record_surface_address(&tab, url, false);
                    page.load_error = Some(message.clone());
                    if tab.host.is_some() && page.route.verified().is_some() {
                        // The forward may be gone. The page is covered by the
                        // reconnect overlay; nothing reloads the old local
                        // port.
                        page.route = RouteState::Lost {
                            message: message.clone(),
                            last: page.route.last_forward().cloned(),
                        };
                        page.status = PageStatus::RouteUnverified(message);
                        page.set_route_guard(surface::RouteGuard::DenyLoopback);
                    } else if !page.route_pending
                        && matches!(page.status, PageStatus::Starting | PageStatus::Ready)
                    {
                        page.status = PageStatus::Ready;
                    }
                }
            }
            BrowserEvent::Blocked { reason } => {
                log::info!("browser page blocked {reason}");
            }
            BrowserEvent::Failed { message } => {
                if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                    page.status = PageStatus::Failed(message);
                }
            }
            BrowserEvent::Closed => {
                self.right_panel.web_pages.remove(tab_id);
            }
        }
        cx.notify();
    }

    /// Every cover that gives a native child surface way to workbench UI:
    /// the coordinator's explicit sources, the Park deck's own fan/drop
    /// state, the inbox popover, a deferred popup (dropdown, select,
    /// combobox), a focused `PopupMenu` (context menus), and a dialog or
    /// sheet registered through `lyrel_ui_base::native_surface`.
    fn native_surface_cover_registered(
        &self,
        window: gpui_kit::WindowId,
        cx: &gpui_kit::App,
    ) -> bool {
        self.surface_coordinator.is_covered()
            || self
                .panel_slide(crate::ui::panel_slide::PanelBoundary::Right)
                .is_some()
            || self.parked_deck.read(cx).covers_native_surface(cx)
            || self.notification_bell.read(cx).is_open()
            || gpui_kit::base::GlobalState::is_in_deferred_context(cx)
            || lyrel_ui_base::native_surface::is_covered(window, cx)
    }

    fn native_surface_covered(&self, window: &Window, cx: &gpui_kit::App) -> bool {
        self.native_surface_cover_registered(window.window_handle().window_id(), cx)
            || crate::ui::surface_coordinator::popup_menu_open(window, cx)
    }

    /// The paint hook's target: records bounds, starts the surface on first
    /// paint, and syncs visibility (covering overlays included) while painted.
    /// Only the front detail paints its anchor — the document column renders
    /// no other browser shell, so a buried page never reaches this hook.
    pub(crate) fn browser_page_prepared(
        &mut self,
        tab_id: &str,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_browser_detail() != Some(tab_id) {
            return;
        }
        let scale = window.scale_factor();
        let window_id = window.window_handle().window_id();
        let covered = self.native_surface_covered(window, cx);
        let tab_id_owned = tab_id.to_string();
        let fallback_url = self
            .web_tab(&tab_id_owned)
            .map(|tab| tab.html_path.unwrap_or(tab.address))
            .unwrap_or_default();
        let page = self
            .right_panel
            .web_pages
            .entry(tab_id_owned.clone())
            .or_insert_with(WebPage::new);
        if page.display_url.is_empty() && !fallback_url.is_empty() {
            page.display_url = fallback_url;
        }
        page.last_paint = std::time::Instant::now();
        page.window_id = Some(window_id);
        let changed = page.bounds.is_none_or(|old| {
            f32::from(old.origin.x - bounds.origin.x).abs() > 0.5
                || f32::from(old.origin.y - bounds.origin.y).abs() > 0.5
                || f32::from(old.size.width - bounds.size.width).abs() > 0.5
                || f32::from(old.size.height - bounds.size.height).abs() > 0.5
        });
        page.bounds = Some(bounds);
        // A transition can briefly leave no viewport to mount into. Let the
        // next layout pass start the surface once it has usable bounds.
        if bounds.size.width <= px(1.) || bounds.size.height <= px(1.) {
            page.sync_visibility(false, covered);
            return;
        }
        if let Some(surface) = page.surface.as_mut() {
            if changed {
                surface.set_bounds(bounds, scale);
            }
            page.sync_visibility(true, covered);
            return;
        }
        if page.surface_pending || page.surface_attempted || page.route_pending {
            return;
        }
        let Some(tab) = self.web_tab(tab_id) else {
            return;
        };
        let Some(site) = route::browser_site_data(&tab) else {
            if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                page.surface_attempted = true;
                page.status =
                    PageStatus::Unsupported(t(L10nKey::BrowserSurfaceNoDataDir).to_string());
            }
            cx.notify();
            return;
        };
        #[cfg(any(test, feature = "test-support"))]
        let automated = test_support::is_automated(cx);
        #[cfg(not(any(test, feature = "test-support")))]
        let automated = false;
        let parent = if automated {
            None
        } else {
            match BrowserParentWindow::from_window(window) {
                Ok(parent) => Some(parent),
                Err(error) => {
                    if let Some(page) = self.right_panel.web_pages.get_mut(tab_id) {
                        page.surface_attempted = true;
                        page.status = PageStatus::Unsupported(error.to_string());
                    }
                    return;
                }
            }
        };
        let tab_id = tab_id_owned;
        self.begin_web_load(
            &tab_id,
            PageLoad::Start {
                parent,
                bounds,
                scale,
                site,
            },
            cx,
        );
    }

    /// Syncs retained native pages after selection, document or cover
    /// changes. A recently painted page can come back after a cover lifts,
    /// retaining its scroll position, form draft, and focus. The front
    /// detail is the only page that may stay visible — a page whose document
    /// is dismissed, and every surface when no detail is front, hides here
    /// no matter what the panel does; switching tools or collapsing the
    /// panel never reaches this path as a reason to hide.
    pub(crate) fn sync_browser_surfaces(&mut self, cx: &mut Context<Self>) {
        const VISIBLE_GRACE: std::time::Duration = std::time::Duration::from_millis(1500);
        if self.right_panel.web_pages.is_empty() {
            return;
        }
        // The front detail is the only page that may stay visible. Borrowed
        // straight from the tab: this runs on selection, document and cover
        // changes, and the answer is a compare, not a copy.
        let active_web = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|tab| tab.browser_detail());
        let now = std::time::Instant::now();
        // Covers are window-scoped (a dialog in another window must not hide
        // this page); resolve each painted window once per pass.
        let mut covered_by_window: std::collections::HashMap<gpui_kit::WindowId, bool> =
            std::collections::HashMap::new();
        for page in self.right_panel.web_pages.values() {
            if let Some(window) = page.window_id {
                covered_by_window.entry(window).or_insert_with(|| {
                    self.native_surface_cover_registered(window, cx)
                        || crate::ui::surface_coordinator::popup_menu_open_for_window(window, cx)
                });
            }
        }
        let mut notify = false;
        for (tab_id, page) in self.right_panel.web_pages.iter_mut() {
            let selected = active_web == Some(tab_id.as_str());
            let painted = selected
                && now.duration_since(page.last_paint) < VISIBLE_GRACE
                && page.bounds.is_some_and(|bounds| {
                    f32::from(bounds.size.width) > 1. && f32::from(bounds.size.height) > 1.
                });
            let covered = page
                .window_id
                .and_then(|window| covered_by_window.get(&window).copied())
                .unwrap_or(false);
            if page.sync_visibility(painted, covered) {
                notify = true;
            }
            // Refresh the anchor while the page is visible.
            if painted && !covered {
                cx.notify();
            }
        }
        if notify {
            cx.notify();
        }
    }

    /// Hides every native page the front detail does not name — including
    /// when no page is front at all, so a dismissed document or a tab
    /// teardown leaves no orphan HWND behind. The window composition runs
    /// this at its top each frame; the steady state costs one id comparison
    /// per page and never notifies.
    pub(crate) fn hide_inactive_browser_surfaces(&mut self, cx: &mut Context<Self>) {
        if self.right_panel.web_pages.is_empty() {
            return;
        }
        // Borrowed from the tab, not copied: this runs at the top of every
        // window composition, and the steady state must stay one compare
        // per page.
        let active = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|tab| tab.browser_detail());
        let mut changed = false;
        for (tab_id, page) in self.right_panel.web_pages.iter_mut() {
            if active == Some(tab_id.as_str()) || !page.surface_visible {
                continue;
            }
            let covered = page.cover_synced.unwrap_or(false);
            changed |= page.sync_visibility(false, covered);
        }
        if changed {
            cx.notify();
        }
    }

    /// Docked pages leave the lower-right toast stack on the terminal side.
    /// Filled pages reserve space at the edge of their viewport while toasts exist.
    pub(crate) fn browser_toast_clearance(&self, window: &Window, cx: &gpui_kit::App) -> Pixels {
        if self.active_browser_detail().is_none() {
            return px(8.);
        }
        match self.document_dock_px(window, cx) {
            Some(width) => px(width + self.right_panel_final_px(window, cx) + 8.),
            None => px(8.),
        }
    }

    /// Applies [`Self::browser_toast_clearance`] to the shared notification
    /// settings. Called from the window's render before the notification
    /// layer paints, so this window's toasts use this window's panel width.
    pub(crate) fn apply_toast_clearance(&self, window: &Window, cx: &mut gpui_kit::App) {
        let right = self.browser_toast_clearance(window, cx);
        let theme = gpui_kit::component::Theme::global_mut(cx);
        theme.notification.margins.right = right;
    }

    /// Projects the selected page address without overwriting an in-progress edit.
    fn sync_browser_address_input(
        &mut self,
        tab_id: &str,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(chrome) = self.browser_chrome.as_mut() else {
            return;
        };
        if chrome
            .displayed
            .as_ref()
            .is_some_and(|(id, address)| id == tab_id && address == url)
        {
            return;
        }
        chrome.displayed = Some((tab_id.to_owned(), url.to_owned()));
        chrome.input.update(cx, |input, cx| {
            if input.value() != url {
                input.set_value(url, window, cx);
            }
        });
    }

    fn new_web_tab_id(&mut self) -> String {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // A time component keeps ids unique across restarts of this process;
        // the counter separates ids minted in the same tick.
        format!(
            "web-{:x}-{:x}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            NEXT.fetch_add(1, Ordering::Relaxed),
        )
    }
}

/// The event pump every surface (native or test) feeds: one task per page,
/// draining the channel until the page (or the app) goes away.
fn browser_event_pump(
    tab_id: String,
    receiver: smol::channel::Receiver<BrowserEvent>,
    cx: &mut Context<LyrelApp>,
) -> gpui_kit::Task<()> {
    cx.spawn(async move |this, cx| {
        while let Ok(event) = receiver.recv().await {
            let tab_id = tab_id.clone();
            let Ok(alive) = this.update(cx, |view, cx| {
                view.on_browser_event(&tab_id, event, cx);
                true
            }) else {
                break;
            };
            if !alive {
                break;
            }
        }
    })
}

/// The URL a tab's surface starts on: the original address for loadable
/// routes, the blank page for everything else (a denied scheme must not
/// reach the surface at all — the host would refuse it anyway).
pub(crate) fn initial_navigate_url(address: &str) -> String {
    match policy::classify(address) {
        policy::Route::Load => address.to_string(),
        policy::Route::Blank | policy::Route::Deny => "about:blank".to_string(),
    }
}

fn unverified_route_guard(tab: &WebTab) -> surface::RouteGuard {
    if tab.host.is_some() {
        surface::RouteGuard::DenyLoopback
    } else {
        surface::RouteGuard::Open
    }
}

/// Compares two HTML preview paths for tab deduplication on `host_id`.
fn html_paths_match(host_id: HostId, a: &str, b: &str) -> bool {
    if host_id.is_local() && cfg!(windows) {
        let norm = |s: &str| {
            let spelled =
                lyrel_core::core::path_spelling::spelling_on(host_id, std::path::Path::new(s));
            let replaced = spelled.to_string_lossy().replace('/', "\\");
            let trimmed = replaced.trim_end_matches('\\');
            trimmed.to_lowercase()
        };
        norm(a) == norm(b)
    } else {
        a == b
    }
}

/// The Host label the chrome shows: the bound Host's route label, or the
/// local-machine wording for a page that lives here.
pub(crate) fn browser_host_label(tab: &WebTab) -> gpui_kit::SharedString {
    match &tab.host {
        Some(host) => {
            let name = host
                .via
                .as_ref()
                .map(|via| via.label())
                .unwrap_or_else(|| host.target.to_string());
            t_fmt(L10nKey::BrowserHostRemote, &[("host", name.as_str())]).into()
        }
        None => t(L10nKey::BrowserHostLocal).into(),
    }
}

fn normalized_web_address(address: &str) -> String {
    url::Url::parse(address)
        .map(|url| url.as_str().to_string())
        .unwrap_or_else(|_| address.to_string())
}

impl LyrelApp {
    /// The front browser page as a document: the shared document header —
    /// the Host name, a dot and the page title on the left, the Dock / Fill
    /// switch and the standard close tile on the right — over the page
    /// chrome (toolbar, the agent source row, the explicit-share composer)
    /// and the native paint anchor. Renders only while the Browser detail
    /// is the front document, in both chromes: the native surface shows
    /// exactly one page, and a buried browser shell would paint a stale
    /// frame over the document that actually leads.
    pub(crate) fn render_browser_document(
        &mut self,
        chrome: DocumentChrome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tab_id = self.active_browser_detail()?.to_string();
        let tab = self.web_tab(&tab_id)?;
        let toast_lane = if matches!(chrome, DocumentChrome::Fill)
            && !gpui_kit::component::WindowExt::notifications(window, cx).is_empty()
        {
            cx.theme().notification.width + px(16.)
        } else {
            px(0.)
        };
        let theme = cx.theme();
        let (muted, border, foreground) = (theme.muted_foreground, theme.border, theme.foreground);
        let (can_back, can_forward, status, display_url, load_error, title) = self
            .right_panel
            .web_pages
            .get(&tab.id)
            .map(|page| {
                (
                    page.can_back,
                    page.can_forward,
                    page.status.clone(),
                    page.display_url.clone(),
                    page.load_error.clone(),
                    page.display_title(&tab),
                )
            })
            .unwrap_or_else(|| {
                (
                    false,
                    false,
                    PageStatus::Idle,
                    String::new(),
                    None,
                    tab.address.clone(),
                )
            });
        // A Host-bound page keeps the Host's spelling in the address bar: the
        // forwarded endpoint is an implementation detail (#392).
        let address = if display_url.is_empty() {
            tab.html_path.clone().unwrap_or_else(|| tab.address.clone())
        } else {
            display_url
        };
        // A successful share asks the next render to clear the field; this is
        // the first moment a `Window` is available to do it.
        if let Some(feedback) = self
            .right_panel
            .web_pages
            .get_mut(&tab.id)
            .and_then(|page| page.feedback.as_mut())
            && feedback.clear_draft
        {
            feedback.clear_draft = false;
            let input = feedback.input.clone();
            input.update(cx, |state, cx| state.set_value("", window, cx));
        }
        let source_label = self.agent_preview_source_label(&tab, cx);
        let source_tip = tab.source.as_ref().map(|source| {
            t_fmt(
                L10nKey::BrowserPreviewSourceTip,
                &[("pane", &format!("%{}", source.pane))],
            )
        });
        let feedback_view = self
            .right_panel
            .web_pages
            .get(&tab.id)
            .and_then(|page| page.feedback.as_ref())
            .filter(|feedback| feedback.open)
            .map(|feedback| {
                (
                    feedback.input.clone(),
                    feedback.pending,
                    feedback.error.clone(),
                    feedback.notice.clone(),
                    feedback.include_screenshot,
                    feedback.include_diagnostics,
                )
            });
        let (
            zoom_pct,
            find_view,
            picker_active,
            picked_elements,
            diag_error_count,
            diag_warn_count,
            diag_total_count,
            diag_drawer_open,
            diag_filter,
            diag_entries,
        ) = self
            .right_panel
            .web_pages
            .get(&tab.id)
            .map(|page| {
                let find_view = page
                    .find
                    .as_ref()
                    .filter(|find| find.open)
                    .map(|find| (find.input.clone(), find.active, find.total));
                let entries = if page.diagnostics.drawer_open {
                    page.diagnostics
                        .entries
                        .iter()
                        .filter(|entry| {
                            PageDiagnostics::matches_filter(page.diagnostics.filter, entry.kind)
                        })
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
                };
                (
                    page.zoom_pct,
                    find_view,
                    page.picker_active,
                    page.picked_elements.clone(),
                    page.diagnostics.error_count,
                    page.diagnostics.warn_count,
                    page.diagnostics.total_count(),
                    page.diagnostics.drawer_open,
                    page.diagnostics.filter,
                    entries,
                )
            })
            .unwrap_or((
                100,
                None,
                false,
                Vec::new(),
                0,
                0,
                0,
                false,
                DiagnosticFilter::All,
                Vec::new(),
            ));
        let selected_target = self
            .right_panel
            .web_pages
            .get(&tab.id)
            .and_then(|page| page.selected_target);
        let running_agents = self.browser_running_agent_candidates(window, cx);
        let offered_agents = self.browser_cached_offered_agents();
        let resolved_target = self.resolve_browser_target(&tab, window, cx);
        let covered = self.native_surface_covered(window, cx);

        if self.browser_chrome.is_none() {
            self.browser_chrome = Some(BrowserChrome::new(window, cx));
        }
        self.sync_browser_address_input(&tab.id, &address, window, cx);
        let address_input = self
            .browser_chrome
            .as_ref()
            .expect("chrome just ensured")
            .input
            .clone();

        let icon_button =
            |id: &'static str,
             icon: IconName,
             tip: L10nKey,
             enabled: bool,
             action: fn(&mut LyrelApp, &str, &mut Context<LyrelApp>)| {
                let tab_id = tab.id.clone();
                Button::new(id)
                    .icon(Icon::new(icon))
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .color(cx.theme().transparent)
                            .foreground(if enabled { foreground } else { muted })
                            .hover(cx.theme().foreground.opacity(0.06)),
                    )
                    .with_size(px(13. / crate::ui::window_chrome::BUTTON_ICON_SCALE))
                    .w(px(24.))
                    .h(px(24.))
                    .disabled(!enabled)
                    .tooltip(t(tip))
                    .accessibility_label(t(tip))
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        action(this, &tab_id, cx);
                    }))
            };

        let share_button = tab.source.as_ref().map(|_| {
            let tab_id = tab.id.clone();
            Button::new("browser-preview-share")
                .label(t(L10nKey::BrowserPreviewShare))
                .small()
                .flex_shrink_0()
                .tooltip(t(L10nKey::BrowserPreviewShareTip))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.browser_preview_feedback_open(&tab_id, window, cx);
                }))
        });

        let zoom_pill = (zoom_pct != 100).then(|| {
            let tab_id = tab.id.clone();
            Button::new("browser-zoom-reset")
                .label(format!("{zoom_pct}%"))
                .custom(
                    ButtonCustomVariant::new(cx)
                        .color(cx.theme().background.opacity(0.75))
                        .foreground(muted)
                        .hover(cx.theme().foreground.opacity(0.08)),
                )
                .xsmall()
                .flex_shrink_0()
                .tooltip(t(L10nKey::BrowserZoomResetTip))
                .accessibility_label(t(L10nKey::BrowserZoomReset))
                .on_click(cx.listener(move |this, _, _window, cx| {
                    this.browser_zoom_reset(&tab_id, cx);
                }))
        });

        let pick_button = {
            let tab_id = tab.id.clone();
            let active_fg = if picker_active {
                cx.theme().primary
            } else {
                foreground
            };
            let active_bg = if picker_active {
                cx.theme().primary.opacity(0.14)
            } else {
                cx.theme().transparent
            };
            Button::new("browser-pick-element")
                .icon(Icon::empty().path("icons/crosshair.svg"))
                .custom(
                    ButtonCustomVariant::new(cx)
                        .color(active_bg)
                        .foreground(active_fg)
                        .hover(cx.theme().foreground.opacity(0.08)),
                )
                .with_size(px(13. / crate::ui::window_chrome::BUTTON_ICON_SCALE))
                .w(px(24.))
                .h(px(24.))
                .tooltip(t(L10nKey::BrowserPickElement))
                .accessibility_label(t(L10nKey::BrowserPickElement))
                .on_click(cx.listener(move |this, _, _window, cx| {
                    this.browser_toggle_element_picker(&tab_id, cx);
                }))
        };

        let diagnostics_button = {
            let tab_id = tab.id.clone();
            let has_errors = diag_error_count > 0;
            let has_warns = !has_errors && diag_warn_count > 0;
            let fg = if has_errors {
                cx.theme().danger
            } else if has_warns {
                cx.theme().warning
            } else if diag_drawer_open {
                cx.theme().primary
            } else {
                foreground
            };
            let bg = if diag_drawer_open {
                cx.theme().foreground.opacity(0.08)
            } else {
                cx.theme().transparent
            };
            let mut btn = Button::new("browser-diagnostics-toggle")
                .icon(Icon::empty().path("icons/bug.svg"))
                .custom(
                    ButtonCustomVariant::new(cx)
                        .color(bg)
                        .foreground(fg)
                        .hover(cx.theme().foreground.opacity(0.08)),
                )
                .with_size(px(13. / crate::ui::window_chrome::BUTTON_ICON_SCALE))
                .h(px(24.))
                .tooltip(t(L10nKey::BrowserDiagnostics))
                .accessibility_label(t(L10nKey::BrowserDiagnostics))
                .on_click(cx.listener(move |this, _, _window, cx| {
                    this.browser_toggle_diagnostics_drawer(&tab_id, cx);
                }));
            if diag_total_count > 0 {
                btn = btn.label(diag_total_count.to_string()).px_1();
            } else {
                btn = btn.w(px(24.));
            }
            btn
        };

        let more_button = {
            let menu_app = cx.entity().downgrade();
            let menu_tab = tab.id.clone();
            Button::new("browser-more")
                .icon(Icon::new(IconName::Ellipsis))
                .custom(
                    ButtonCustomVariant::new(cx)
                        .color(cx.theme().transparent)
                        .foreground(foreground)
                        .hover(cx.theme().foreground.opacity(0.06)),
                )
                .with_size(px(13. / crate::ui::window_chrome::BUTTON_ICON_SCALE))
                .w(px(24.))
                .h(px(24.))
                .tooltip(t(L10nKey::BrowserMore))
                .accessibility_label(t(L10nKey::BrowserMore))
                .dropdown_menu(move |menu, _window, _cx| {
                    let app_devtools = menu_app.clone();
                    let tab_devtools = menu_tab.clone();
                    let app_find = menu_app.clone();
                    let tab_find = menu_tab.clone();
                    let app_zin = menu_app.clone();
                    let tab_zin = menu_tab.clone();
                    let app_zout = menu_app.clone();
                    let tab_zout = menu_tab.clone();
                    let app_zreset = menu_app.clone();
                    let tab_zreset = menu_tab.clone();
                    menu.min_w(px(180.))
                        .item(
                            PopupMenuItem::new(t(L10nKey::BrowserOpenDevTools)).on_click(
                                move |_, _, cx| {
                                    let _ = app_devtools.update(cx, |app, cx| {
                                        app.browser_open_devtools(&tab_devtools, cx);
                                    });
                                },
                            ),
                        )
                        .item(PopupMenuItem::new(t(L10nKey::BrowserFind)).on_click(
                            move |_, window, cx| {
                                let _ = app_find.update(cx, |app, cx| {
                                    app.browser_find_open(&tab_find, window, cx);
                                });
                            },
                        ))
                        .separator()
                        .item(PopupMenuItem::new(t(L10nKey::BrowserZoomIn)).on_click(
                            move |_, _, cx| {
                                let _ = app_zin.update(cx, |app, cx| {
                                    app.browser_zoom_in(&tab_zin, cx);
                                });
                            },
                        ))
                        .item(PopupMenuItem::new(t(L10nKey::BrowserZoomOut)).on_click(
                            move |_, _, cx| {
                                let _ = app_zout.update(cx, |app, cx| {
                                    app.browser_zoom_out(&tab_zout, cx);
                                });
                            },
                        ))
                        .item(PopupMenuItem::new(t(L10nKey::BrowserZoomReset)).on_click(
                            move |_, _, cx| {
                                let _ = app_zreset.update(cx, |app, cx| {
                                    app.browser_zoom_reset(&tab_zreset, cx);
                                });
                            },
                        ))
                })
        };

        let toolbar = h_flex()
            .id("browser-chrome")
            .test_support()
            .flex_none()
            .w_full()
            .items_center()
            .gap_1()
            .px_1()
            .py_1()
            .child(icon_button(
                "browser-back",
                IconName::ArrowLeft,
                L10nKey::BrowserBack,
                can_back,
                LyrelApp::browser_back,
            ))
            .child(icon_button(
                "browser-forward",
                IconName::ArrowRight,
                L10nKey::BrowserForward,
                can_forward,
                LyrelApp::browser_forward,
            ))
            .child(icon_button(
                "browser-reload",
                IconName::RotateCw,
                L10nKey::BrowserReload,
                true,
                LyrelApp::browser_reload,
            ))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h(px(24.))
                    .px_2()
                    .gap_1()
                    .rounded(px(6.))
                    .bg(cx.theme().muted)
                    .items_center()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&address_input)
                                .appearance(false)
                                .xsmall()
                                .cleanable(true),
                        ),
                    )
                    .children(zoom_pill),
            )
            .child(icon_button(
                "browser-external",
                IconName::ExternalLink,
                L10nKey::BrowserOpenExternal,
                true,
                |this, tab_id, cx| this.browser_open_external(tab_id, cx),
            ))
            .child(pick_button)
            .child(diagnostics_button)
            .child(more_button);

        let find_row = find_view.map(|(find_input, active, total)| {
            let prev_tab = tab.id.clone();
            let next_tab = tab.id.clone();
            let close_tab = tab.id.clone();
            let has_query = !find_input.read(cx).value().is_empty();
            let counter_label: gpui_kit::SharedString = if !has_query {
                "".into()
            } else if total == 0 {
                t(L10nKey::BrowserFindNoMatches).into()
            } else {
                format!("{active}/{total}").into()
            };
            h_flex()
                .id("browser-find-bar")
                .test_support()
                .flex_none()
                .w_full()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(border)
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .h(px(24.))
                        .px_2()
                        .gap_1()
                        .rounded(px(6.))
                        .bg(cx.theme().muted)
                        .items_center()
                        .child(Icon::new(IconName::Search).size(px(12.)).text_color(muted))
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&find_input)
                                    .appearance(false)
                                    .xsmall()
                                    .cleanable(true),
                            ),
                        ),
                )
                .when(!counter_label.is_empty(), |row| {
                    row.child(
                        div()
                            .id("browser-find-count")
                            .test_support()
                            .flex_shrink_0()
                            .px_1()
                            .text_xs()
                            .text_color(if total == 0 { cx.theme().danger } else { muted })
                            .child(counter_label),
                    )
                })
                .child(
                    Button::new("browser-find-prev")
                        .icon(Icon::new(IconName::ChevronUp))
                        .custom(
                            ButtonCustomVariant::new(cx)
                                .color(cx.theme().transparent)
                                .foreground(foreground)
                                .hover(cx.theme().foreground.opacity(0.06)),
                        )
                        .with_size(px(13. / crate::ui::window_chrome::BUTTON_ICON_SCALE))
                        .w(px(24.))
                        .h(px(24.))
                        .disabled(!has_query)
                        .tooltip(t(L10nKey::BrowserFindPrev))
                        .accessibility_label(t(L10nKey::BrowserFindPrev))
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.browser_find_step(&prev_tab, false, cx);
                        })),
                )
                .child(
                    Button::new("browser-find-next")
                        .icon(Icon::new(IconName::ChevronDown))
                        .custom(
                            ButtonCustomVariant::new(cx)
                                .color(cx.theme().transparent)
                                .foreground(foreground)
                                .hover(cx.theme().foreground.opacity(0.06)),
                        )
                        .with_size(px(13. / crate::ui::window_chrome::BUTTON_ICON_SCALE))
                        .w(px(24.))
                        .h(px(24.))
                        .disabled(!has_query)
                        .tooltip(t(L10nKey::BrowserFindNext))
                        .accessibility_label(t(L10nKey::BrowserFindNext))
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.browser_find_step(&next_tab, true, cx);
                        })),
                )
                .child(
                    Button::new("browser-find-close")
                        .icon(Icon::new(IconName::Close))
                        .custom(
                            ButtonCustomVariant::new(cx)
                                .color(cx.theme().transparent)
                                .foreground(muted)
                                .hover(cx.theme().foreground.opacity(0.06)),
                        )
                        .with_size(px(13. / crate::ui::window_chrome::BUTTON_ICON_SCALE))
                        .w(px(24.))
                        .h(px(24.))
                        .tooltip(t(L10nKey::BrowserFindClose))
                        .accessibility_label(t(L10nKey::BrowserFindClose))
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.browser_find_close(&close_tab, cx);
                        })),
                )
        });

        let picker_banner = if picker_active {
            let cancel_tab = tab.id.clone();
            Some(
                h_flex()
                    .id("browser-picker-banner")
                    .test_support()
                    .flex_none()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .bg(cx.theme().primary.opacity(0.10))
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(foreground)
                            .child(t(L10nKey::BrowserPickElementHint)),
                    )
                    .child(
                        Button::new("browser-picker-cancel")
                            .label(t(L10nKey::BrowserPreviewCancel))
                            .xsmall()
                            .on_click(cx.listener(move |this, _, _window, cx| {
                                this.browser_cancel_element_picker(&cancel_tab, cx);
                            })),
                    )
                    .into_any_element(),
            )
        } else if !picked_elements.is_empty() && feedback_view.is_none() {
            let pick_more_tab = tab.id.clone();
            let send_tab = tab.id.clone();
            let copy_tab = tab.id.clone();
            let clear_tab = tab.id.clone();
            let send_label: gpui_kit::SharedString = t(L10nKey::BrowserSendToAgent).into();
            let chips = h_flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_1()
                .flex_wrap()
                .children(picked_elements.iter().enumerate().map(|(ix, entry)| {
                    let remove_tab = tab.id.clone();
                    let label = picked_element_chip_label(&entry.element);
                    h_flex()
                        .id(("browser-picked-chip", ix))
                        .items_center()
                        .gap(px(2.))
                        .pl(px(6.))
                        .pr(px(2.))
                        .h(px(20.))
                        .rounded(px(5.))
                        .bg(cx.theme().primary.opacity(0.12))
                        .child(
                            div()
                                .max_w(px(220.))
                                .truncate()
                                .text_xs()
                                .text_color(cx.theme().primary)
                                .child(label),
                        )
                        .child(
                            Button::new(("browser-picked-chip-remove", ix))
                                .icon(Icon::new(IconName::Close))
                                .custom(
                                    ButtonCustomVariant::new(cx)
                                        .color(cx.theme().transparent)
                                        .foreground(cx.theme().primary)
                                        .hover(cx.theme().primary.opacity(0.16)),
                                )
                                .with_size(px(10. / crate::ui::window_chrome::BUTTON_ICON_SCALE))
                                .w(px(16.))
                                .h(px(16.))
                                .on_click(cx.listener(move |this, _, _window, cx| {
                                    this.browser_remove_picked_element(&remove_tab, ix, cx);
                                })),
                        )
                }))
                .when(picked_elements.len() < MAX_PICKED_ELEMENTS, |row| {
                    row.child(
                        Button::new("browser-pick-more")
                            .icon(Icon::new(IconName::Plus))
                            .label(t(L10nKey::BrowserPickMore))
                            .custom(
                                ButtonCustomVariant::new(cx)
                                    .color(cx.theme().transparent)
                                    .foreground(muted)
                                    .hover(cx.theme().foreground.opacity(0.06)),
                            )
                            .xsmall()
                            .on_click(cx.listener(move |this, _, _window, cx| {
                                this.browser_toggle_element_picker(&pick_more_tab, cx);
                            })),
                    )
                });
            Some(
                h_flex()
                    .id("browser-picked-element-bar")
                    .test_support()
                    .flex_none()
                    .w_full()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(border)
                    .child(chips)
                    .child(
                        Button::new("browser-picked-element-send")
                            .label(send_label)
                            .custom(
                                ButtonCustomVariant::new(cx)
                                    .color(cx.theme().primary.opacity(0.14))
                                    .foreground(cx.theme().primary)
                                    .hover(cx.theme().primary.opacity(0.22)),
                            )
                            .xsmall()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.browser_preview_feedback_open(&send_tab, window, cx);
                            })),
                    )
                    .child(
                        Button::new("browser-picked-element-copy")
                            .icon(Icon::new(IconName::Copy))
                            .label(t(L10nKey::BrowserDiagnosticsCopy))
                            .xsmall()
                            .on_click(cx.listener(move |this, _, _window, cx| {
                                this.browser_copy_picked_element(&copy_tab, cx);
                            })),
                    )
                    .child(
                        Button::new("browser-picked-element-clear")
                            .icon(Icon::new(IconName::Close))
                            .custom(
                                ButtonCustomVariant::new(cx)
                                    .color(cx.theme().transparent)
                                    .foreground(muted)
                                    .hover(cx.theme().foreground.opacity(0.06)),
                            )
                            .with_size(px(12. / crate::ui::window_chrome::BUTTON_ICON_SCALE))
                            .w(px(22.))
                            .h(px(22.))
                            .on_click(cx.listener(move |this, _, _window, cx| {
                                this.browser_clear_picked_element(&clear_tab, cx);
                            })),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };

        // The agent source row keeps the pane chip and the share affordance,
        // and only an agent preview has one: an ordinary page shows no row at
        // all. The Host chip itself moved into the document header.
        let source_row = tab.source.as_ref().map(|_| {
            h_flex()
                .id("browser-preview-source-row")
                .test_support()
                .flex_none()
                .min_w_0()
                .w_full()
                .gap_1()
                .px_1()
                .pb_1()
                .border_b_1()
                .border_color(border)
                .children(source_label.map(|label| {
                    div()
                        .id("browser-preview-source")
                        .test_support()
                        .flex_shrink_0()
                        .px_2()
                        .h(px(20.))
                        .flex()
                        .items_center()
                        .rounded(px(5.))
                        .bg(cx.theme().muted)
                        .text_xs()
                        .text_color(muted)
                        .when_some(source_tip, |chip, tip| {
                            chip.tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(tip.clone())
                                    .build(window, cx)
                            })
                        })
                        .child(label)
                }))
                .children(share_button)
        });

        let tab_id_bounds = tab.id.clone();
        let viewport = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .relative()
            .on_children_prepainted({
                let app = cx.entity().downgrade();
                move |bounds, window, cx| {
                    if let Some(bounds) = bounds.first().copied() {
                        let app = app.clone();
                        let tab_id = tab_id_bounds.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = app.update(cx, |app, cx| {
                                app.browser_page_prepared(&tab_id, bounds, window, cx);
                            });
                        });
                    }
                }
            })
            // Inset the measured child against the resolved viewport. Percentage
            // height can resolve to zero inside the surrounding flex column.
            .child(div().absolute().inset_0())
            .id("browser-surface-anchor")
            .test_support();

        let feedback_row = feedback_view.map(
            |(feedback_input, pending, error, notice, include_screenshot, include_diagnostics)| {
                let tab_id = tab.id.clone();
                let cancel_id = tab.id.clone();
                let selected_choice = resolved_target.as_ref().map(ResolvedBrowserTarget::choice);
                let using_original_source = tab.source.as_ref().is_some_and(|source| {
                    selected_target.is_none()
                        || selected_target == Some(BrowserTargetChoice::RunningPane(source.pane))
                });
                let target_button_label: gpui_kit::SharedString = resolved_target
                    .as_ref()
                    .map(|target| target.label().to_string())
                    .unwrap_or_else(|| t(L10nKey::BrowserTargetRunningAgents).to_string())
                    .into();
                let send_label: gpui_kit::SharedString = if pending {
                    t(L10nKey::BrowserPreviewSending).to_string().into()
                } else {
                    t(L10nKey::BrowserSendAction).into()
                };
                let target_dropdown = (!running_agents.is_empty() || !offered_agents.is_empty())
                    .then(|| {
                        let menu_app = cx.entity().downgrade();
                        let menu_tab = tab.id.clone();
                        let running_for_menu = running_agents.clone();
                        let offered_for_menu = offered_agents.clone();
                        Button::new("browser-target-picker")
                            .label(target_button_label)
                            .icon(Icon::new(IconName::ChevronDown))
                            .small()
                            .flex_shrink_0()
                            .tooltip(t(L10nKey::BrowserTargetSelectTip))
                            .dropdown_menu(move |mut menu, _window, _cx| {
                                menu = menu.min_w(px(210.));
                                menu = menu.label(t(L10nKey::BrowserTargetRunningAgents));
                                if running_for_menu.is_empty() {
                                    menu = menu.item(
                                        PopupMenuItem::new(t(
                                            L10nKey::BrowserTargetNoRunningAgents,
                                        ))
                                        .disabled(true),
                                    );
                                } else {
                                    for item in &running_for_menu {
                                        let app = menu_app.clone();
                                        let tab = menu_tab.clone();
                                        let pane_id = item.pane_id;
                                        let checked = selected_choice
                                            == Some(BrowserTargetChoice::RunningPane(pane_id));
                                        let row_label = match item.subtitle.as_deref() {
                                            Some(sub) => format!("{}  ·  {sub}", item.label),
                                            None => item.label.clone(),
                                        };
                                        menu = menu.item(
                                            PopupMenuItem::new(row_label)
                                                .checked(checked)
                                                .on_click(move |_, _, cx| {
                                                    let _ = app.update(cx, |app, cx| {
                                                        app.browser_select_target(
                                                            &tab,
                                                            BrowserTargetChoice::RunningPane(
                                                                pane_id,
                                                            ),
                                                            cx,
                                                        );
                                                    });
                                                }),
                                        );
                                    }
                                }
                                if !offered_for_menu.is_empty() {
                                    menu = menu.separator();
                                    menu = menu.label(t(L10nKey::BrowserTargetNewAgentAndSend));
                                    for agent in &offered_for_menu {
                                        let app = menu_app.clone();
                                        let tab = menu_tab.clone();
                                        let agent = *agent;
                                        let checked = selected_choice
                                            == Some(BrowserTargetChoice::NewAgent(agent));
                                        menu = menu.item(
                                            PopupMenuItem::new(agent.display_name())
                                                .checked(checked)
                                                .on_click(move |_, _, cx| {
                                                    let _ = app.update(cx, |app, cx| {
                                                        app.browser_select_target(
                                                            &tab,
                                                            BrowserTargetChoice::NewAgent(agent),
                                                            cx,
                                                        );
                                                    });
                                                }),
                                        );
                                    }
                                }
                                menu
                            })
                    });
                let context_chip =
                    |id: &'static str,
                     label: String,
                     checked: bool,
                     attachment: FeedbackAttachment| {
                        let tab_id = tab.id.clone();
                        let bg = if checked {
                            cx.theme().primary.opacity(0.14)
                        } else {
                            cx.theme().muted
                        };
                        let fg = if checked { cx.theme().primary } else { muted };
                        Button::new(id)
                            .label(if checked {
                                format!("✓ {label}")
                            } else {
                                label
                            })
                            .custom(
                                ButtonCustomVariant::new(cx)
                                    .color(bg)
                                    .foreground(fg)
                                    .hover(cx.theme().foreground.opacity(0.08)),
                            )
                            .xsmall()
                            .flex_shrink_0()
                            .on_click(cx.listener(move |this, _, _window, cx| {
                                this.browser_preview_toggle_attachment(&tab_id, attachment, cx);
                            }))
                    };
                let context_row = h_flex()
                    .id("browser-preview-context-chips")
                    .test_support()
                    .w_full()
                    .items_center()
                    .gap_1()
                    .flex_wrap()
                    .children(using_original_source.then(|| {
                        context_chip(
                            "browser-preview-attach-screenshot",
                            t(L10nKey::BrowserPreviewAttachScreenshot).to_string(),
                            include_screenshot,
                            FeedbackAttachment::Screenshot,
                        )
                    }))
                    .children(picked_elements.iter().enumerate().map(|(ix, entry)| {
                        let toggle_tab = tab.id.clone();
                        let remove_tab = tab.id.clone();
                        let checked = entry.included;
                        let bg = if checked {
                            cx.theme().primary.opacity(0.14)
                        } else {
                            cx.theme().muted
                        };
                        let fg = if checked { cx.theme().primary } else { muted };
                        let chip_label = picked_element_chip_label(&entry.element);
                        h_flex()
                            .id(("browser-preview-attach-element", ix))
                            .test_support()
                            .items_center()
                            .gap(px(2.))
                            .pr(px(2.))
                            .rounded(px(5.))
                            .bg(bg)
                            .child(
                                Button::new(("browser-preview-attach-element-toggle", ix))
                                    .label(if checked {
                                        format!("✓ {chip_label}")
                                    } else {
                                        chip_label
                                    })
                                    .custom(
                                        ButtonCustomVariant::new(cx)
                                            .color(cx.theme().transparent)
                                            .foreground(fg)
                                            .hover(cx.theme().foreground.opacity(0.08)),
                                    )
                                    .xsmall()
                                    .on_click(cx.listener(move |this, _, _window, cx| {
                                        this.browser_toggle_picked_element(&toggle_tab, ix, cx);
                                    })),
                            )
                            .child(
                                Button::new(("browser-preview-attach-element-remove", ix))
                                    .icon(Icon::new(IconName::Close))
                                    .custom(
                                        ButtonCustomVariant::new(cx)
                                            .color(cx.theme().transparent)
                                            .foreground(fg)
                                            .hover(cx.theme().foreground.opacity(0.08)),
                                    )
                                    .with_size(
                                        px(10. / crate::ui::window_chrome::BUTTON_ICON_SCALE),
                                    )
                                    .w(px(16.))
                                    .h(px(16.))
                                    .on_click(cx.listener(move |this, _, _window, cx| {
                                        this.browser_remove_picked_element(&remove_tab, ix, cx);
                                    })),
                            )
                    }))
                    .children((diag_total_count > 0).then(|| {
                        context_chip(
                            "browser-preview-attach-diagnostics",
                            t_fmt(
                                L10nKey::BrowserPreviewAttachDiagnostics,
                                &[("count", &diag_total_count.to_string())],
                            ),
                            include_diagnostics,
                            FeedbackAttachment::Diagnostics,
                        )
                    }));
                v_flex()
                    .id("browser-preview-feedback")
                    .test_support()
                    .flex_none()
                    .w_full()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(border)
                    .child(context_row)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h(px(26.))
                                    .px_2()
                                    .rounded(px(6.))
                                    .bg(cx.theme().muted)
                                    .flex()
                                    .items_center()
                                    .child(
                                        div().flex_1().min_w_0().child(
                                            Input::new(&feedback_input)
                                                .appearance(false)
                                                .xsmall()
                                                .cleanable(false),
                                        ),
                                    ),
                            )
                            .children(target_dropdown)
                            .child(
                                Button::new("browser-preview-send")
                                    .label(send_label)
                                    .primary()
                                    .small()
                                    .disabled(
                                        pending
                                            || (resolved_target.is_none() && tab.source.is_none()),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.browser_preview_feedback_send(&tab_id, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("browser-preview-cancel")
                                    .label(t(L10nKey::BrowserPreviewCancel))
                                    .small()
                                    .on_click(cx.listener(move |this, _, _window, cx| {
                                        this.browser_preview_feedback_cancel(&cancel_id, cx);
                                    })),
                            ),
                    )
                    .when_some(error, |col, error| {
                        col.child(
                            div()
                                .id("browser-preview-feedback-error")
                                .test_support()
                                .max_w_full()
                                .text_xs()
                                .text_color(cx.theme().danger)
                                .child(error),
                        )
                    })
                    .when_some(notice, |col, notice| {
                        col.child(
                            div()
                                .id("browser-preview-feedback-notice")
                                .test_support()
                                .text_xs()
                                .text_color(muted)
                                .child(notice),
                        )
                    })
            },
        );

        let diagnostics_drawer = diag_drawer_open.then(|| {
            let filter_btn = |id: &'static str, key: L10nKey, target: DiagnosticFilter| {
                let tab_id = tab.id.clone();
                let selected = diag_filter == target;
                Button::new(id)
                    .label(t(key))
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .color(if selected {
                                cx.theme().muted
                            } else {
                                cx.theme().transparent
                            })
                            .foreground(if selected { foreground } else { muted })
                            .hover(cx.theme().foreground.opacity(0.06)),
                    )
                    .xsmall()
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.browser_set_diagnostics_filter(&tab_id, target, cx);
                    }))
            };
            let clear_tab = tab.id.clone();
            let copy_tab = tab.id.clone();
            let close_tab = tab.id.clone();
            let list = if diag_entries.is_empty() {
                div()
                    .id("browser-diagnostics-empty")
                    .test_support()
                    .px_2()
                    .py_2()
                    .text_xs()
                    .text_color(muted)
                    .child(t(L10nKey::BrowserDiagnosticsEmpty))
                    .into_any_element()
            } else {
                v_flex()
                    .id("browser-diagnostics-list")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .py_1()
                    .gap_1()
                    .children(diag_entries.into_iter().enumerate().map(|(ix, entry)| {
                        let dot_color = match entry.kind {
                            surface::DiagnosticKind::ConsoleWarn => cx.theme().warning,
                            surface::DiagnosticKind::ConsoleError
                            | surface::DiagnosticKind::Exception
                            | surface::DiagnosticKind::NetworkError => cx.theme().danger,
                        };
                        v_flex()
                            .id(("browser-diagnostic-row", ix))
                            .w_full()
                            .gap(px(2.))
                            .py(px(2.))
                            .border_b_1()
                            .border_color(border.opacity(0.45))
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex_none()
                                            .w(px(6.))
                                            .h(px(6.))
                                            .rounded_full()
                                            .bg(dot_color),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .text_color(foreground)
                                            .child(entry.message),
                                    )
                                    .when_some(entry.source, |row, source| {
                                        row.child(
                                            div()
                                                .flex_shrink_0()
                                                .max_w(px(180.))
                                                .truncate()
                                                .text_xs()
                                                .text_color(muted)
                                                .child(source),
                                        )
                                    }),
                            )
                            .when_some(entry.detail, |row, detail| {
                                row.child(
                                    div().pl(px(12.)).text_xs().text_color(muted).child(detail),
                                )
                            })
                    }))
                    .into_any_element()
            };
            v_flex()
                .id("browser-diagnostics-drawer")
                .test_support()
                .flex_none()
                .w_full()
                .h(px(160.))
                .border_t_1()
                .border_color(border)
                .child(
                    h_flex()
                        .flex_none()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .border_b_1()
                        .border_color(border)
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(filter_btn(
                                    "browser-diag-filter-all",
                                    L10nKey::BrowserDiagnosticsAll,
                                    DiagnosticFilter::All,
                                ))
                                .child(filter_btn(
                                    "browser-diag-filter-console",
                                    L10nKey::BrowserDiagnosticsConsole,
                                    DiagnosticFilter::Console,
                                ))
                                .child(filter_btn(
                                    "browser-diag-filter-network",
                                    L10nKey::BrowserDiagnosticsNetwork,
                                    DiagnosticFilter::Network,
                                )),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    Button::new("browser-diag-clear")
                                        .label(t(L10nKey::BrowserDiagnosticsClear))
                                        .xsmall()
                                        .disabled(diag_total_count == 0)
                                        .on_click(cx.listener(move |this, _, _window, cx| {
                                            this.browser_clear_diagnostics(&clear_tab, cx);
                                        })),
                                )
                                .child(
                                    Button::new("browser-diag-copy")
                                        .label(t(L10nKey::BrowserDiagnosticsCopy))
                                        .xsmall()
                                        .disabled(diag_total_count == 0)
                                        .on_click(cx.listener(move |this, _, _window, cx| {
                                            this.browser_copy_diagnostics(&copy_tab, cx);
                                        })),
                                )
                                .child(
                                    Button::new("browser-diag-close")
                                        .icon(Icon::new(IconName::Close))
                                        .custom(
                                            ButtonCustomVariant::new(cx)
                                                .color(cx.theme().transparent)
                                                .foreground(muted)
                                                .hover(cx.theme().foreground.opacity(0.06)),
                                        )
                                        .with_size(px(
                                            12. / crate::ui::window_chrome::BUTTON_ICON_SCALE
                                        ))
                                        .w(px(22.))
                                        .h(px(22.))
                                        .on_click(cx.listener(move |this, _, _window, cx| {
                                            this.browser_toggle_diagnostics_drawer(&close_tab, cx);
                                        })),
                                ),
                        ),
                )
                .child(list)
        });

        let overlay = if covered
            && load_error.is_none()
            && !matches!(status, PageStatus::Failed(_) | PageStatus::Unsupported(_))
        {
            let frame = self
                .right_panel
                .web_pages
                .get(&tab.id)
                .and_then(|page| page.still_frame.clone());
            Some(browser_still_frame(&tab.id, &title, &address, frame, cx))
        } else {
            browser_overlay(
                &tab.id,
                WebPage::html_preview_path(self.right_panel.web_pages.get(&tab.id), &tab).is_some(),
                &status,
                &address,
                load_error.as_deref(),
                cx,
            )
        };

        let host_label = browser_host_label(&tab);
        let header = h_flex()
            .id("browser-document-header")
            .test_support()
            .flex_shrink_0()
            .min_w_0()
            // The same strip geometry the other document headers keep, so
            // the layout switch lands on the same line in all three.
            .title_strip_row(HAIRLINE_W, hairline(cx))
            .pl(px(CONTENT_INSET))
            .pr(px(crate::ui::window_chrome::tile_trailing_inset()
                + (crate::ui::window_chrome::TILE_SIZE - CLOSE_TILE) / 2.))
            .gap_2()
            .items_center()
            .children(self.render_document_terminal_button(chrome, window, cx))
            // The title names the document the way a GitHub detail's does:
            // the Host the page lives on, a dot, then the page title. The
            // Host name is capped so a long remote alias cannot push the
            // title, the Dock / Fill switch or Close out at a narrow window.
            .child(
                h_flex()
                    .id("browser-document-title")
                    .test_support()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(6.))
                    .when(
                        self.title_bridge_hides_header(crate::ui::tab::OverlayTop::Browser, cx),
                        |d| d.opacity(0.0),
                    )
                    .child(
                        self.title_bridge
                            .header_title_probe(crate::ui::tab::OverlayTop::Browser),
                    )
                    .child(
                        div()
                            .id("browser-host")
                            .test_support()
                            .flex_none()
                            .min_w_0()
                            .max_w(px(160.))
                            .truncate()
                            .text_size(rems(TEXT))
                            .text_color(muted)
                            .tooltip({
                                let label = host_label.clone();
                                move |window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(label.clone())
                                        .build(window, cx)
                                }
                            })
                            .child(host_label),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(rems(TEXT))
                            .text_color(muted)
                            .child("·"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(rems(TEXT))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(foreground)
                            .child(title),
                    ),
            )
            .child(
                div()
                    .occlude()
                    .flex_shrink_0()
                    .child(self.document_layout_switch(chrome, window, cx)),
            )
            .child(
                div().occlude().flex_shrink_0().child(
                    crate::ui::window_chrome::chrome_tile_sized(
                        Button::new("browser-detail-close").icon(Icon::new(IconName::Close)),
                        CLOSE_TILE,
                        crate::ui::tab_strip::RAIL_TILE_GLYPH,
                        false,
                        cx,
                    )
                    .rounded(px(crate::ui::tab_strip::RAIL_TILE_RADIUS))
                    .tooltip(t(L10nKey::Close))
                    .accessibility_label(t(L10nKey::Close))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_browser_detail(window, cx);
                    })),
                ),
            );

        // Fade GPUI browser chrome and placeholder overlays across 45%–100%
        // during an open title bridge without ever applying alpha opacity to
        // the native WebView child window anchor (`viewport`).
        let body_opacity = self.title_bridge_body_opacity(crate::ui::tab::OverlayTop::Browser, cx);
        let toolbar = toolbar.when(body_opacity < 1.0, |el| el.opacity(body_opacity));
        let overlay = overlay.map(|el| {
            if body_opacity < 1.0 {
                div()
                    .absolute()
                    .inset_0()
                    .opacity(body_opacity)
                    .child(el)
                    .into_any_element()
            } else {
                el
            }
        });
        let body = v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(toolbar)
            .children(find_row)
            .children(picker_banner)
            .children(source_row)
            .children(feedback_row)
            .child(viewport.mr(toast_lane).children(overlay))
            .children(diagnostics_drawer);

        let key_tab_id = tab.id.clone();
        let shell = v_flex()
            .id("browser-detail-document")
            .test_support()
            .text_color(cx.theme().foreground)
            .on_key_down(
                cx.listener(move |this, event: &gpui_kit::KeyDownEvent, window, cx| {
                    let mods = event.keystroke.modifiers;
                    let key = event.keystroke.key.as_str();
                    let primary = mods.secondary(cx) && !mods.alt;
                    if key == "f12"
                        || (mods.secondary(cx) && mods.shift && key.eq_ignore_ascii_case("i"))
                        || (cfg!(target_os = "macos")
                            && mods.platform
                            && mods.alt
                            && key.eq_ignore_ascii_case("i"))
                    {
                        this.browser_open_devtools(&key_tab_id, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if primary && !mods.shift && key.eq_ignore_ascii_case("l") {
                        this.focus_browser_address(window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if primary && !mods.shift && key.eq_ignore_ascii_case("f") {
                        this.browser_find_open(&key_tab_id, window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if primary && mods.shift && key.eq_ignore_ascii_case("c") {
                        this.browser_toggle_element_picker(&key_tab_id, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if primary && !mods.shift && matches!(key, "=" | "+") {
                        this.browser_zoom_in(&key_tab_id, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if primary && !mods.shift && key == "-" {
                        this.browser_zoom_out(&key_tab_id, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if primary && !mods.shift && key == "0" {
                        this.browser_zoom_reset(&key_tab_id, cx);
                        cx.stop_propagation();
                        return;
                    }
                    if key == "escape" {
                        let picker = this
                            .right_panel
                            .web_pages
                            .get(&key_tab_id)
                            .is_some_and(|page| page.picker_active);
                        let address_focused = this.browser_chrome.as_ref().is_some_and(|chrome| {
                            chrome.input.read(cx).focus_handle(cx).is_focused(window)
                        });
                        let find_open = this
                            .right_panel
                            .web_pages
                            .get(&key_tab_id)
                            .and_then(|page| page.find.as_ref())
                            .is_some_and(|find| find.open);
                        if picker {
                            this.browser_cancel_element_picker(&key_tab_id, cx);
                            cx.stop_propagation();
                        } else if address_focused {
                            this.browser_address_cancel(window, cx);
                            cx.stop_propagation();
                        } else if find_open {
                            this.browser_find_close(&key_tab_id, cx);
                            cx.stop_propagation();
                        }
                    }
                }),
            )
            .child(header)
            .child(body);
        // The fill chrome covers the workspace, so it stops window
        // translucency and the theme backdrop the way the diff and GitHub
        // shells do. Docked, the document column has already painted the
        // surface.
        let shell = match chrome {
            DocumentChrome::Fill => shell
                .absolute()
                .inset_0()
                .occlude()
                .bg(
                    match cx.try_global::<lyrel_ui_base::presets::ActiveBackground>() {
                        Some(background) => crate::ui::theme::window_background_opaque(background),
                        None => cx.theme().background.alpha(1.0).into(),
                    },
                )
                .children(crate::ui::app::overlay_surface_layers(cx)),
            DocumentChrome::Dock => shell.size_full().min_w_0(),
        };
        Some(shell.into_any_element())
    }
}

fn picked_element_chip_label(element: &surface::PickedElement) -> String {
    match element.rect {
        Some(rect) => format!(
            "{} · {}×{}",
            element.selector,
            rect.width.round() as i64,
            rect.height.round() as i64
        ),
        None => element.selector.clone(),
    }
}

fn format_picked_element_markdown(element: &surface::PickedElement) -> String {
    let mut out = format!("Selected element: `{}`", element.selector);
    if let Some(rect) = element.rect {
        out.push_str(&format!(
            " ({}×{} at {},{})",
            rect.width.round() as i64,
            rect.height.round() as i64,
            rect.x.round() as i64,
            rect.y.round() as i64
        ));
    }
    if !element.text_preview.is_empty() {
        out.push_str(&format!("\nText: \"{}\"", element.text_preview));
    }
    if !element.styles.is_empty() {
        let styles: Vec<String> = element
            .styles
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect();
        out.push_str(&format!("\nStyles: {}", styles.join("; ")));
    }
    if !element.outer_html.is_empty() {
        out.push_str(&format!("\nHTML: `{}`", element.outer_html));
    }
    out
}

fn format_diagnostics_markdown(entries: &[&surface::PageDiagnosticEvent]) -> String {
    let mut out = String::from("Page diagnostics:");
    for entry in entries.iter().take(12) {
        let tag = match entry.kind {
            surface::DiagnosticKind::ConsoleError => "console.error",
            surface::DiagnosticKind::ConsoleWarn => "console.warn",
            surface::DiagnosticKind::Exception => "exception",
            surface::DiagnosticKind::NetworkError => "network",
        };
        out.push_str(&format!("\n- [{tag}] {}", entry.message));
        if let Some(source) = entry.source.as_deref() {
            out.push_str(&format!(" ({source})"));
        }
    }
    out
}

fn format_picked_elements_markdown(elements: &[&surface::PickedElement]) -> String {
    elements
        .iter()
        .map(|element| format_picked_element_markdown(element))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn compose_preview_feedback_text(
    notes: &str,
    elements: &[&surface::PickedElement],
    diagnostics: &[&surface::PageDiagnosticEvent],
) -> String {
    let mut sections = Vec::new();
    let trimmed = notes.trim();
    if !trimmed.is_empty() {
        sections.push(trimmed.to_string());
    }
    if !elements.is_empty() {
        sections.push(format_picked_elements_markdown(elements));
    }
    if !diagnostics.is_empty() {
        sections.push(format_diagnostics_markdown(diagnostics));
    }
    sections.join("\n\n")
}

/// The loading or failure state shown over the page area.
fn browser_overlay(
    tab_id: &str,
    is_html_preview: bool,
    status: &PageStatus,
    address: &str,
    load_error: Option<&str>,
    cx: &mut Context<LyrelApp>,
) -> Option<AnyElement> {
    let muted = cx.theme().muted_foreground;
    let message = match status {
        PageStatus::Ready => load_error.map(str::to_owned),
        PageStatus::Idle | PageStatus::Starting => Some(t(L10nKey::BrowserStarting).to_string()),
        PageStatus::RouteUnverified(message) => Some(message.clone()),
        PageStatus::Failed(message) | PageStatus::Unsupported(message) => Some(message.clone()),
    }?;
    let route_unverified = matches!(status, PageStatus::RouteUnverified(_));
    let tab_id = tab_id.to_string();
    Some(
        v_flex()
            .id(format!("browser-overlay-{tab_id}"))
            .test_support()
            .absolute()
            .inset_0()
            .items_center()
            .justify_center()
            .gap_1()
            .bg(cx.theme().background)
            .child(
                div()
                    .id("browser-overlay-message")
                    .test_support()
                    .max_w_80()
                    .text_sm()
                    .text_color(muted)
                    .child(message),
            )
            .when(
                load_error.is_some() || route_unverified || matches!(status, PageStatus::Failed(_)),
                |col| {
                    let col = col.child(
                        div()
                            .id("browser-overlay-address")
                            .test_support()
                            .text_xs()
                            .text_color(muted)
                            .child(address.to_string()),
                    );
                    let col = if route_unverified {
                        let reconnect_id = tab_id.clone();
                        col.child(
                            Button::new(format!("browser-overlay-reconnect-{tab_id}"))
                                .label(t(L10nKey::BrowserReconnect))
                                .small()
                                .on_click(cx.listener(move |this, _, _window, cx| {
                                    this.browser_reconnect(&reconnect_id, cx);
                                })),
                        )
                    } else if is_html_preview {
                        let retry_id = tab_id.clone();
                        col.child(
                            Button::new(format!("browser-overlay-retry-{tab_id}"))
                                .label(t(L10nKey::BrowserRetry))
                                .small()
                                .on_click(cx.listener(move |this, _, _window, cx| {
                                    this.browser_reconnect(&retry_id, cx);
                                })),
                        )
                    } else {
                        col
                    };
                    col.when(!is_html_preview, |col| {
                        let open_id = tab_id.clone();
                        col.child(
                            Button::new(format!("browser-overlay-open-{tab_id}"))
                                .label(t(L10nKey::BrowserOpenExternal))
                                .small()
                                .on_click(cx.listener(move |this, _, _window, cx| {
                                    this.browser_open_external(&open_id, cx);
                                })),
                        )
                    })
                },
            )
            .into_any_element(),
    )
}

/// The selected page's last captured frame. A page that has not produced a
/// frame yet keeps its own title and address visible while covered.
fn browser_still_frame(
    tab_id: &str,
    title: &str,
    address: &str,
    frame: Option<std::sync::Arc<gpui_kit::Image>>,
    cx: &mut Context<LyrelApp>,
) -> AnyElement {
    if let Some(frame) = frame {
        return div()
            .id(format!("browser-still-frame-{tab_id}"))
            .test_support()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .bg(cx.theme().background)
            .child(
                div()
                    .id("browser-still-frame-image")
                    .test_support()
                    .size_full()
                    .child(
                        gpui_kit::img(frame)
                            .size_full()
                            .object_fit(gpui_kit::ObjectFit::Contain),
                    ),
            )
            .into_any_element();
    }
    let muted = cx.theme().muted_foreground;
    let foreground = cx.theme().foreground;
    let border = cx.theme().border;
    v_flex()
        .id(format!("browser-still-frame-{tab_id}"))
        .test_support()
        .absolute()
        .inset_0()
        .items_center()
        .justify_center()
        .p_4()
        .bg(cx.theme().background)
        .child(
            v_flex()
                .id("browser-still-frame-card")
                .test_support()
                .w_full()
                .max_w_80()
                .min_w_0()
                .gap_1()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(border)
                .bg(cx.theme().muted.opacity(0.35))
                .child(
                    h_flex()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(IconName::Globe).size_4().text_color(muted))
                        .child(
                            div()
                                .id("browser-still-frame-title")
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .text_color(foreground)
                                .child(title.to_string()),
                        ),
                )
                .child(
                    div()
                        .id("browser-still-frame-address")
                        .test_support()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(muted)
                        .child(address.to_string()),
                )
                .child(
                    div()
                        .id("browser-still-frame-hint")
                        .test_support()
                        .text_xs()
                        .text_color(muted)
                        .child(t(L10nKey::BrowserConcealedHint)),
                ),
        )
        .into_any_element()
}

/// The automated-test seam, scoped per `App` exactly like the diagram
/// surface's: marked by the whole-workbench harness, read by
/// `browser_page_prepared` to refuse a real WebView.
#[cfg(any(test, feature = "test-support"))]
pub(crate) mod test_support {
    use gpui_kit::App;

    pub(crate) struct AutomatedBrowserSurface;

    impl gpui_kit::Global for AutomatedBrowserSurface {}

    #[allow(dead_code)] // Called by lib unit tests; also compiled under `--features test-support` for bins/integration tests.
    pub(crate) fn mark_automated(cx: &mut App) {
        cx.set_global(AutomatedBrowserSurface);
    }

    pub(crate) fn is_automated(cx: &App) -> bool {
        cx.try_global::<AutomatedBrowserSurface>().is_some()
    }
}
