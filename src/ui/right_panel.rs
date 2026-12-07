use crate::ui::notification_history::NotificationWindowExt as _;
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::{Tab as NavTab, Tabs as NavTabs};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{AnimationExt as _, AnyElement, Context, Window, div, prelude::*, px, rems};
use std::path::PathBuf;

use crate::daemon::protocol::{ManagedForward, PaneProcs, PortProbe};
use crate::ui::app::LyrelApp;
use crate::ui::window_chrome::{
    CONTENT_INSET, TILE_GLYPH_XS, TILE_SIZE_SM, TILE_SIZE_XS, tile_trailing_inset,
};
use lyrel_core::core::config::RightPanelTab;
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};
use lyrel_ui_base::scrollbar::with_vertical_scrollbar;

/// The tab a stored choice shows. Search was a tab of its own until the
/// Files tab took over searching file contents; a config that still says
/// `"search"` opens on Files.
pub(crate) fn shown_tab(tab: RightPanelTab) -> RightPanelTab {
    match tab {
        RightPanelTab::Search => RightPanelTab::Files,
        tab => tab,
    }
}

/// The tools the host offers, in `+` menu order: Info leads as the default
/// and the pane's overview; then the project's files, its version control,
/// local to remote (Changes, GitHub), then Session History — the saved
/// agent conversations scoped to the context pane's directory — and the
/// Activity Monitor watching the context pane's processes. The Browser
/// closes the list — the workspace's web pages under one strip tab, its
/// pages kept in the tool's own list rather than the strip (#382). Search
/// is not among them — it is the Files tool's input mode, commanded through
/// [`RightPanelTab::Search`] and folded to Files by [`shown_tab`].
pub(crate) const TOOL_HOST_TOOLS: [(RightPanelTab, L10nKey, &str); 7] = [
    (
        RightPanelTab::Info,
        L10nKey::PanelInfoTitle,
        "icons/info.svg",
    ),
    (
        RightPanelTab::Files,
        L10nKey::PanelFilesTitle,
        "icons/file.svg",
    ),
    (
        RightPanelTab::Scm,
        L10nKey::PanelChangesTitle,
        "icons/git-branch.svg",
    ),
    (
        RightPanelTab::GitHub,
        L10nKey::PanelGitHubTitle,
        "icons/github.svg",
    ),
    (
        RightPanelTab::Sessions,
        L10nKey::PanelSessionsTitle,
        "icons/list-flat.svg",
    ),
    (
        RightPanelTab::Monitor,
        L10nKey::PanelMonitorTitle,
        "icons/list-tree.svg",
    ),
    (
        RightPanelTab::Browser,
        L10nKey::PanelBrowserTitle,
        "icons/globe.svg",
    ),
];

// Inspector chrome stays compact and leaves the width to the tools. At the
// default 16px rem, tabs and the add control are 26px tall.
const TOOL_TILE: f32 = 26. / 16.;
const TOOL_CLOSE_SLOT: f32 = 1.;
const TOOL_TAB_MAX_WIDTH: f32 = 10.5;
const TOOL_TAB_RADIUS: f32 = 5. / 16.;
const TOOL_HOVER_OPACITY: f32 = 0.045;
const TOOL_SELECTED_OPACITY: f32 = 0.085;
const TOOL_DIVIDER_OPACITY: f32 = 0.09;

/// What the host renders for `tab`: label key and icon path. Only ever
/// called with the layout's identities — Search has already folded into
/// Files — so it spells the seven real tools.
fn tool_spec(tab: RightPanelTab) -> (RightPanelTab, L10nKey, &'static str) {
    TOOL_HOST_TOOLS
        .into_iter()
        .find(|(tool, _, _)| *tool == tab)
        .expect("a layout identity is one of the seven tools")
}

/// The stable element id of `tab`'s tool tab.
pub(crate) fn tool_tab_id(tab: RightPanelTab) -> &'static str {
    match tab {
        RightPanelTab::Info => "tool-tab-info",
        RightPanelTab::Files => "tool-tab-files",
        RightPanelTab::Search => "tool-tab-files",
        RightPanelTab::Scm => "tool-tab-changes",
        RightPanelTab::GitHub => "tool-tab-github",
        RightPanelTab::Sessions => "tool-tab-sessions",
        RightPanelTab::Monitor => "tool-tab-monitor",
        RightPanelTab::Browser => "tool-tab-browser",
    }
}

/// The stable element id of `tab`'s reserved close slot.
fn tool_tab_close_id(tab: RightPanelTab) -> &'static str {
    match tab {
        RightPanelTab::Info => "tool-tab-close-info",
        RightPanelTab::Files | RightPanelTab::Search => "tool-tab-close-files",
        RightPanelTab::Scm => "tool-tab-close-changes",
        RightPanelTab::GitHub => "tool-tab-close-github",
        RightPanelTab::Sessions => "tool-tab-close-sessions",
        RightPanelTab::Monitor => "tool-tab-close-monitor",
        RightPanelTab::Browser => "tool-tab-close-browser",
    }
}

/// The distinguishing part of a tool's element ids, for menu rows that are
/// built per open.
fn tool_name(tab: RightPanelTab) -> &'static str {
    match tab {
        RightPanelTab::Info => "info",
        RightPanelTab::Files | RightPanelTab::Search => "files",
        RightPanelTab::Scm => "changes",
        RightPanelTab::GitHub => "github",
        RightPanelTab::Sessions => "sessions",
        RightPanelTab::Monitor => "monitor",
        RightPanelTab::Browser => "browser",
    }
}

/// The narrowest the panel may be drawn. The header scrolls independently,
/// so the width floor is set by the body, not by the open tabs.
pub(crate) const MIN_WIDTH: f32 = 240.;

/// Height of the row beneath the tool header: the SFTP browser's path row
/// (breadcrumb lane plus the fixed Refresh and More tiles) and the titles of
/// the other tools share it.
pub(crate) const TAB_ROW_HEIGHT: f32 = TILE_SIZE_SM + 6.;

/// How wide a panel edge is to grab. Both edges a window can drag — the tab
/// sidebar's and this panel's — are the same target, so they are one number.
pub(crate) const RESIZE_HANDLE_WIDTH: f32 = 8.;

/// The panel's type scale, in rems, on the same ladder as the rest of the
/// window.
///
/// This panel used to carry its own run of pixel sizes — 12 for body, 11.5/11
/// under it — which put its *primary* text at the size everything else uses
/// for *secondary* text, so the panel read a step smaller than the sidebar
/// beside it, and stayed that size when `ui_font_size` moved. In rems `TEXT`
/// and `META` are exactly `text_sm()` and `text_xs()`; they are spelled out
/// only because the mono variants have to be derived from them.
///
/// Mono sits a notch under the sans it pairs with: at an equal size its
/// x-height and stems read a size larger, which turns a label and its value
/// into two sizes instead of one line. The notch is a rem fraction rather than
/// a fixed pixel, so the correction scales with the text it is correcting.
const STEP: f32 = 1. / 16.;
pub(crate) const TEXT: f32 = 14. * STEP;
pub(crate) const TEXT_MONO: f32 = TEXT - STEP;
pub(crate) const META: f32 = 12. * STEP;
pub(crate) const META_MONO: f32 = META - STEP;

/// Compact section headings: a half step under the caption size, set apart by
/// weight and ink rather than by size.
pub(crate) const HEADING: f32 = 11.5 * STEP;

/// The word tabs at the top of the panel, a half step under body text.
/// Shared through `lyrel-ui-base` so the editor's overlays use the same size.
pub(crate) use lyrel_ui_base::display::TAB_TEXT;

/// How tall a Session, section-heading or search row is.
const INFO_ROW_H: f32 = 28.;

/// How tall a process row is — a notch tighter than the Session rows, since
/// the list is read as one block rather than line by line.
pub(crate) const PROC_ROW_H: f32 = 26.;

/// How far a child process sits in from its parent — now the depth step of
/// the Activity Monitor's tree, which inherited the indent when the process
/// list left Info (#371).
pub(crate) const PROC_INDENT: f32 = 14.;

/// The space between two sections of the Info tab.
pub(crate) const SECTION_GAP: f32 = 16.;

/// Where the Session value column starts, measured from `CONTENT_INSET` —
/// the label cell, its `ROW_INSET` of leading padding and the gap after it —
/// at the default 16px rem. The values land at `12 + 76 = 88`.
const INFO_LABEL_MIN: f32 = 76.;

/// The space between a Session label and its value.
const INFO_LABEL_GAP: f32 = 9.;

/// The leading glyph on a panel row — the file tree's folder and file marks.
///
/// Keep row glyphs on the same 16px grid as the toolbar.
pub(crate) const ROW_GLYPH: f32 = crate::ui::window_chrome::TILE_GLYPH;

// The right panel's type ramp: four steps, a point apart, that the Info and
// Source Control tabs both draw from so switching between them does not change
// the apparent size of the panel. The Files tab, in `file_tree.rs`, reaches the
// same 14px through `text_sm()`, which is the same rem under another name. The
// steps are close together on purpose: the panel is a dense aside next to the
// terminal, and the differences between them are meant to be felt as hierarchy
// rather than seen as different type sizes.
//
// Every tab of the panel is on this ladder now. The px constants that used to
// live here — PANEL_TEXT and its steps — went when the interface font scale
// landed, and `scm/` followed a branch later: it had been cut from main hours
// before that commit and had copied the ladder as it stood, which left the
// Source Control tab frozen at the *old* 12/11/10.5 while its neighbours moved
// to 14/13/12/11 and started tracking `ui_font_size`. Nothing in git conflicted
// — the two touched different files — so the only thing that would have caught
// it was a reader noticing that one tab was a step smaller than the rest.
//
// Which is the reason to keep reaching for these names rather than spelling a
// number: a size written as `px(12.)` anywhere in this panel is either a
// mistake or something that is not type.

/// A row's own padding: lists sit `CONTENT_INSET` in from the panel's edges,
/// which is where a hovered row's fill starts, and each row pads its content
/// this much further in. The text column is therefore [`TEXT_INSET`] — 20px —
/// and the fill bleeds 8px past it on both sides.
///
/// It lives here rather than in one tab because every tab of this panel is the
/// same list of rows seen from a different angle, and a fill that bleeds 4px
/// under Source Control and 6px under Info is a panel whose rows visibly do
/// not belong to each other. Anything in the panel that is text but not a row
/// — a section heading, an empty-state line — sits at `TEXT_INSET` directly,
/// so it lines up with the rows under it.
pub(crate) const ROW_INSET: f32 = 8.;

/// Where the panel's text column starts, from either edge: the list inset
/// plus the row's own padding.
pub(crate) const TEXT_INSET: f32 = CONTENT_INSET + ROW_INSET;

/// The corner of a row's hover and selection fill, in every tab.
pub(crate) const ROW_FILL_RADIUS: gpui_kit::Pixels = px(6.);

/// The space between the Files tab's search well and the tree under it.
const FILES_SEARCH_GAP: f32 = 10.;

/// How far a heading's trailing tile hangs past the text column, so its glyph
/// — not its hit box — lines up with the values under it: the Ports `+` sits
/// `TEXT_INSET - 5` = 15px from the right edge.
const HEADING_TILE_OUTDENT: f32 = 5.;

/// The Ports heading's add tile, and the mark in it.
const HEADING_TILE: f32 = 22.;
const HEADING_TILE_GLYPH: f32 = 12.;

/// Whether this forward is the one that reaches `port` on the far side.
///
/// Local forwards only, and only those aimed at the far host's own loopback:
/// a forward to some third machine happens to carry the same number, and
/// pairing it with the port row would claim it leads somewhere it does not.
/// Nor does a switched-off forward: it leads nowhere until it is switched back
/// on, and its own row is where that switch is.
pub(crate) fn forwards_port(m: &ManagedForward, port: u16) -> bool {
    m.enabled
        && m.effective_state() == crate::daemon::protocol::ForwardState::Active
        && m.kind == crate::daemon::protocol::SshForwardKind::Local
        && m.target_port == port
        && crate::daemon::protocol::PortEntry::reaches_loopback(&m.target_host)
}

/// The strip the row and group action buttons live in, revealed by hovering
/// `row`.
///
/// Absolutely positioned and opaque, so it covers the tail of the row's text
/// rather than pushing it aside: hovering a row must not move a single pixel
/// of it, or the list crawls under the pointer.
///
/// It stops the mouse-down by hand instead of calling `occlude()`, which is
/// the obvious way to keep a click off the row underneath and was what made
/// the buttons vanish the moment the pointer reached them. `occlude()` is a
/// *hitbox* behaviour, and gpui inserts hitboxes in prepaint, which never
/// looks at `visibility` — so the strip blocked the mouse even while it was
/// invisible. Blocking cuts the hit test short at the blocking hitbox, and the
/// row's hitbox is behind this one because a parent prepaints before its
/// children; `group_hover` is nothing more than "is the group's hitbox
/// hovered", so the row stopped counting as hovered and the strip hid itself
/// — background, buttons and all — with the pointer sitting right on it. The
/// buttons' own hitboxes came from prepaint and outlived the paint, so they
/// went on answering tooltips for glyphs that were no longer drawn.
///
/// Stopping propagation buys the same "this click is ours, not the row's"
/// without lying to the hit test: children register their handlers after this
/// one and gpui bubbles back to front, so a button still gets its click first.
pub(crate) fn action_strip(row: &gpui_kit::SharedString, backing: u32) -> gpui_kit::Div {
    h_flex()
        .absolute()
        .right(px(ROW_INSET))
        .top_0()
        .bottom_0()
        .items_center()
        .gap(px(1.))
        .bg(gpui_kit::rgb(backing))
        .invisible()
        .group_hover(row.clone(), |s| s.visible())
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
}

/// Height of a bare inline input row — Source Control's new-branch and
/// checkout rows.
///
/// gpui-component sizes an `Input` border-box, and `.xsmall()` is
/// `input_h(Size::XSmall)` = `h_5()` = 20px: one `LINE_HEIGHT` of `Rems(1.25)`
/// = 20px with `input_py(Size::XSmall)` = 0 above and below. (`.appearance(false)`
/// only drops the background, border and radius; the padding and the height
/// stay.) Thirty leaves that field 5px of slack top and bottom.
///
/// The filled search well of [`LyrelApp::panel_search`] is not this: it is its
/// own 28px shape, and the strip around it is exactly that tall so the well
/// sits on the panel's 8px top inset rather than a pixel under it.
pub(crate) const SEARCH_H: f32 = 30.;

/// The search well's glyph, and the space between it and the field. The
/// `.xsmall()` field adds 4px of leading padding of its own, so the text lands
/// 11 + 3 + 4 = 18px past the glyph's left edge — on `TEXT_INSET + 18`.
const SEARCH_GLYPH: f32 = 11.;
const SEARCH_GLYPH_GAP: f32 = 3.;

#[derive(Default)]
pub(crate) struct RightPanelState {
    pub(crate) procs_pane: Option<u64>,
    pub(crate) procs: Option<PaneProcs>,
    pub(crate) cpu: crate::ui::proc_usage::CpuTracker,
    pub(crate) procs_loading: bool,
    pub(crate) procs_gen: u64,
    pub(crate) procs_forwards: Option<crate::legacy_terminal::route::ForwardRoute>,
    /// Who to ask about `procs_pane` — `None` means this machine's daemon.
    pub(crate) procs_host: Option<lyrel_ui_base::host_ops::SharedHost>,
    /// Identity of `procs_host`'s instance, fenced alongside the pane id: a
    /// replacement host after a reconnect may serve the same pane id, and an
    /// answer from the old instance must not publish over the new one's tree.
    pub(crate) procs_host_key: Option<usize>,
    /// Whether the host that owns this pane cannot describe its processes at
    /// all: an older `lyrel-server` on the far end, which does not know the
    /// request. Kept apart from an empty list, because "nothing is listening"
    /// and "nobody could tell us" are different sentences and the panel has to
    /// say which one it means.
    pub(crate) procs_unsupported: bool,
    /// The last round trip measured to the machine `procs_pane` lives on.
    /// `None` before the first ping comes back.
    pub(crate) link_rtt: Option<std::time::Duration>,
    /// Which host `link_rtt` was measured against, and — since only a remote
    /// pane has one — whether the latency row is drawn at all. Held per host
    /// rather than per pane so that moving between two panes of the same
    /// machine keeps the number on screen: it belongs to the link the two
    /// panes share, and blanking it per pane would empty the row for as long
    /// as the next poll takes to cross the network.
    pub(crate) link_host: Option<lyrel_ui_base::host_ops::HostId>,
    /// How `procs_pane`'s loopback ports can be reached from this machine.
    /// Read by the Ports list to decide what a click on a port does, and by
    /// the watch to decide whether it has to keep looking with the panel shut.
    pub(crate) port_route: crate::legacy_terminal::view::PortRoute,
    /// The remote ports already forwarded unasked, per set of forwards.
    ///
    /// Kept so that a forward the user then deletes is not immediately rebuilt
    /// by the next poll — the automatic offer is made once per port, and after
    /// that the port is theirs to forward or not.
    ///
    /// Keyed by owner rather than held for the pane in front, because a
    /// workspace's forwards are shared by all of its panes: switching tabs
    /// would otherwise re-announce every port the workspace had already
    /// forwarded, and switching back would re-offer what was just dismissed.
    /// A few `u16` per connection is not worth reclaiming.
    pub(crate) auto_forwarded: std::collections::HashMap<
        crate::legacy_terminal::route::ForwardOwnerKey,
        std::collections::HashSet<u16>,
    >,
    pub(crate) scroll: gpui_kit::ScrollHandle,
    /// This workspace's tool layout, keyed by the workspace it belongs to —
    /// the value #348 persists per workspace. The active workspace's layout
    /// is mirrored onto `LyrelApp::right_panel_tab` /
    /// `LyrelApp::right_panel_visible` (see
    /// [`LyrelApp::fold_mirror_into_tool_layout`]) so the rest of the panel
    /// code keeps reading the fields it always has.
    pub(crate) tool_layouts:
        std::collections::HashMap<lyrel_ui_base::session::WorkspaceId, ToolLayout>,
    /// Live browser pages by their durable tab ids (#391). Panel state only:
    /// what persists is the tab identity in each workspace's layout. A page
    /// exists from its tab's first show until the tab closes (the surface
    /// dies with it) or its workspace is left behind.
    pub(crate) web_pages: std::collections::HashMap<String, crate::ui::browser::WebPage>,
    /// The Browser tool page list's keyboard state. The list is one `List`
    /// key context — arrows move the selection, Enter raises the selected
    /// page (#382). Created lazily on the list's first paint, like the
    /// browser chrome.
    pub(crate) browser_list_focus: Option<gpui_kit::FocusHandle>,
    pub(crate) browser_list_selected: Option<usize>,
    /// The mirror pair the in-memory layout was last derived from or
    /// stored as. `fold_mirror_into_tool_layout` compares against it: a
    /// render where the mirror did not move leaves the layout alone.
    stored_mirror: Option<(RightPanelTab, bool)>,
    tool_switch: ToolSwitchMotion,
    /// Cross-repository / cross-host context-pane refresh nudge state.
    context_nudge: ContextNudgeMotion,
    /// Whether the most recent tool-tab switch was triggered by keyboard
    /// navigation, used to apply `motion::KEYBOARD_SCALE` to the selection pill.
    last_tab_switch_keyboard: bool,
}

impl RightPanelState {
    pub(crate) fn with_layout(
        workspace: lyrel_ui_base::session::WorkspaceId,
        layout: ToolLayout,
    ) -> Self {
        Self {
            stored_mirror: Some((shown_tab(layout.active), layout.open)),
            tool_layouts: std::collections::HashMap::from([(workspace, layout)]),
            ..Self::default()
        }
    }
}

/// One browser page's identity in the workspace's page list. Id, address
/// and Host are durable — the layout persists them — and `title` is only a
/// restore-time hint. A page created blank records its first submitted web
/// address. Its id stays the same. `source` is live-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WebTab {
    /// The stable instance id: unique inside the workspace's page list,
    /// durable across restarts. Sibling requests and restoration address
    /// the tab by this, never by position.
    pub(crate) id: String,
    /// Starting address used when the page is restored.
    pub(crate) address: String,
    /// The last title the page reported, if any (a display hint).
    pub(crate) title: String,
    /// The Host the page belongs to; `None` is this machine. Remote
    /// forwarding for a bound Host is #392's seam.
    pub(crate) host: Option<lyrel_core::core::session::RemoteRef>,
    /// The agent pane that asked for this preview, when one did (#393).
    /// Live-only: never written to the layout, because a daemon-assigned pane
    /// number cannot identify the same pane after a restart. A restored tab
    /// has no source until a fresh agent request binds one.
    pub(crate) source: Option<lyrel_core::core::session::PreviewSourceState>,
    /// The HTML preview file path on its Host, when this tab is an HTML
    /// preview (#420). Loopback ports and tokens are live-only and never
    /// persisted.
    pub(crate) html_path: Option<String>,
}

impl WebTab {
    pub(crate) fn state(&self) -> lyrel_core::core::session::WebTabState {
        lyrel_core::core::session::WebTabState {
            id: self.id.clone(),
            address: self.address.clone(),
            host: self.host.clone(),
            title: self.title.clone(),
            html_path: self.html_path.clone(),
        }
    }

    pub(crate) fn from_state(state: &lyrel_core::core::session::WebTabState) -> Self {
        Self {
            id: state.id.clone(),
            address: state.address.clone(),
            title: state.title.clone(),
            host: state.host.clone(),
            source: None,
            html_path: state.html_path.clone(),
        }
    }
}

/// The tool layout rendered in the Side Panel's header and saved per Workspace.
///
/// Holds the open tool tabs in strip order, the workspace's browser pages in
/// their own list, the active tool, the most recently used tool, and whether
/// the panel column is expanded. A stored `Search` choice is not a layout
/// identity: [`shown_tab`] folds it into `Files`, whose search field the
/// explicit search command focuses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToolLayout {
    /// Open tool tabs, left to right. One tab per tool at most — the strip
    /// is tool identities only (#382); browser pages are the Browser tool's
    /// content, not strip entries.
    pub(crate) order: Vec<RightPanelTab>,
    /// The tool whose page is showing.
    pub(crate) active: RightPanelTab,
    /// The workspace's browser pages, in list order — the Browser tool's
    /// content. Kept whether or not the Browser tool's tab is open: closing
    /// the tool hides the list; the pages survive (#382).
    pub(crate) web_tabs: Vec<WebTab>,
    /// The tool an emptied panel resumes when it is reopened.
    pub(crate) last_used: RightPanelTab,
    /// Whether the panel column is expanded.
    pub(crate) open: bool,
}

impl Default for ToolLayout {
    /// What a workspace starts with on first use of the new layout: Info
    /// prepared behind a collapsed panel. The old global selection is not
    /// projected onto a workspace (#345).
    fn default() -> Self {
        Self {
            order: vec![RightPanelTab::Info],
            active: RightPanelTab::Info,
            web_tabs: Vec::new(),
            last_used: RightPanelTab::Info,
            open: false,
        }
    }
}

impl ToolLayout {
    /// The Workspace Store record written for this layout (#348, pages
    /// appended #382): versioned, so a future shape can migrate or be
    /// dropped instead of misread. Only the layout goes here — tool search
    /// text, filters, expansion and drafts stay in memory, the way they
    /// always have; the page records persist, the pages' live runtimes do
    /// not.
    pub(crate) fn to_state(&self) -> lyrel_core::core::session::ToolLayoutState {
        lyrel_core::core::session::ToolLayoutState {
            version: lyrel_core::core::session::ToolLayoutState::CURRENT_VERSION,
            // Tool entries in strip position order, then the page records
            // appended: the v3 shape. Pages are the Browser tool's list, so
            // they are stored regardless of whether the tool's tab is open.
            order: self
                .order
                .iter()
                .map(|tab| lyrel_core::core::session::TabEntryState::Tool(*tab))
                .chain(
                    self.web_tabs
                        .iter()
                        .map(|tab| lyrel_core::core::session::TabEntryState::Web(tab.state())),
                )
                .collect(),
            // The selection is always a tool identity — Browser is one since
            // #382. Which page was raised inside the tool is live-only state
            // and deliberately not persisted.
            active: lyrel_core::core::session::TabSelectionState::Tool(self.active),
            last_used: self.last_used,
            open: self.open,
        }
    }

    /// The layout a stored record restores. An emptied `order` is kept as
    /// written — `last_used` is what an emptied panel resumes (#348), it is
    /// not replaced by the default tab set.
    ///
    /// Records through version 2 mixed page records into the strip order;
    /// version 3 appends them after the tool entries (see `to_state`).
    /// Either way the pages become `web_tabs` — only a pre-v3 record needs
    /// the Browser tool synthesized at the first old page position, and its
    /// web selection restored as the Browser tool's list. A web selection
    /// whose pages are all gone resolves to `last_used`: reopening an
    /// emptied panel returns to Info, never revives a closed page (#391).
    fn from_state(state: &lyrel_core::core::session::ToolLayoutState) -> Self {
        let first_page_at = state
            .order
            .iter()
            .position(|entry| matches!(entry, lyrel_core::core::session::TabEntryState::Web(_)));
        let mut order: Vec<RightPanelTab> = state
            .order
            .iter()
            .filter_map(|entry| match entry {
                lyrel_core::core::session::TabEntryState::Tool(tab) => Some(*tab),
                lyrel_core::core::session::TabEntryState::Web(_) => None,
            })
            .collect();
        let web_tabs: Vec<WebTab> = state
            .order
            .iter()
            .filter_map(|entry| match entry {
                lyrel_core::core::session::TabEntryState::Web(tab) => Some(WebTab::from_state(tab)),
                lyrel_core::core::session::TabEntryState::Tool(_) => None,
            })
            .collect();
        if state.version <= 2
            && !web_tabs.is_empty()
            && !order.contains(&RightPanelTab::Browser)
            && let Some(at) = first_page_at
        {
            // The old strip showed pages as tabs; the new one shows the
            // Browser tool instead. It lands where the first page sat, so a
            // restored selection opens the page list at the old position.
            order.insert(at.min(order.len()), RightPanelTab::Browser);
        }
        let active = match &state.active {
            lyrel_core::core::session::TabSelectionState::Tool(tab) => *tab,
            lyrel_core::core::session::TabSelectionState::Web(_) => {
                if order.contains(&RightPanelTab::Browser) {
                    RightPanelTab::Browser
                } else {
                    state.last_used
                }
            }
        };
        Self {
            order,
            active,
            web_tabs,
            last_used: state.last_used,
            open: state.open,
        }
    }

    /// Show `tab`: one instance per workspace, so an already-open tool is
    /// activated in place and a new one takes the trailing slot. Showing a
    /// tool always expands the panel — choosing it from `+`, its tab, or
    /// Search Everywhere opens the panel on it.
    pub(crate) fn show(&mut self, tab: RightPanelTab) {
        let tab = shown_tab(tab);
        if !self.order.contains(&tab) {
            self.order.push(tab);
        }
        self.active = tab;
        self.last_used = tab;
        self.open = true;
    }

    /// Record `tab` as one of the workspace's pages and show the Browser
    /// tool on the list. Pages are many per workspace, so there is no
    /// activate-in-place here; the caller reuses an existing page's id when
    /// it wants that, and a tab whose id is already listed is not
    /// duplicated — the original address is a tab's persistent identity.
    pub(crate) fn show_web(&mut self, tab: WebTab) {
        if !self.web_tabs.iter().any(|open| open.id == tab.id) {
            self.web_tabs.push(tab);
        }
        self.show(RightPanelTab::Browser);
    }

    /// Close `tab`, removing only its display position — the tool's search,
    /// filters, expansion and drafts survive in the panel state. Closing the
    /// active tab selects the right neighbour, otherwise the left; closing
    /// the last tab collapses the panel, remembering the tool for the next
    /// reopen. Closing the Browser tool never closes its pages: they are the
    /// tool's content, not its tab (#382), and a later show reopens the list
    /// exactly as it was.
    ///
    /// Returns the tool the selection moved to, when it moved.
    pub(crate) fn close(&mut self, tab: RightPanelTab) -> Option<RightPanelTab> {
        let tab = shown_tab(tab);
        let at = self.order.iter().position(|open| *open == tab)?;
        self.order.remove(at);
        if self.active != tab {
            return None;
        }
        // Right neighbour first: after the removal it sits at the removed
        // tab's own index. Only the rightmost tab falls back to the left.
        match self
            .order
            .get(at)
            .or_else(|| at.checked_sub(1).and_then(|left| self.order.get(left)))
        {
            Some(next) => {
                self.active = *next;
                self.last_used = *next;
                Some(*next)
            }
            None => {
                // The last tab went away: the panel collapses rather than
                // leaving an empty shell. `last_used` keeps the last tool so
                // the next reopen resumes it.
                self.open = false;
                self.active = self.last_used;
                None
            }
        }
    }

    /// Drop the page `id` from the workspace's list. Pages have no strip
    /// selection of their own — the Browser tool tab stays exactly where it
    /// was — so this returns only the index the page held, for the caller's
    /// right-then-left neighbour rule over what remains (`None` when the id
    /// was not listed).
    pub(crate) fn close_web(&mut self, id: &str) -> Option<usize> {
        let at = self.web_tabs.iter().position(|tab| tab.id == id)?;
        self.web_tabs.remove(at);
        Some(at)
    }

    /// Expand the panel. An emptied panel resumes `last_used` — Info when
    /// the workspace has no history.
    pub(crate) fn expand(&mut self) {
        if self.order.is_empty() {
            let resumed = shown_tab(self.last_used);
            self.order.push(resumed);
            self.active = resumed;
        }
        self.open = true;
    }

    /// Collapse the panel; the tab set is kept.
    pub(crate) fn collapse(&mut self) {
        self.open = false;
    }

    /// Move an open tab to strip slot `target`, the landing position of a
    /// drag-reorder. Only the order changes: the selection and the open
    /// state stay exactly as they were, and the entry is the identity
    /// itself, so the state keyed by it — a tool's search and drafts —
    /// travels with the tab. `target` is clamped to the open tabs; a tool
    /// that is not open has no slot to move.
    pub(crate) fn move_entry(&mut self, target_entry: RightPanelTab, target: usize) {
        let Some(from) = self.order.iter().position(|open| *open == target_entry) else {
            return;
        };
        self.order.remove(from);
        self.order
            .insert(target.min(self.order.len()), target_entry);
    }
}

/// A tool-tab drag in flight inside the panel header's tab strip.
#[derive(Clone, Debug)]
struct ToolTabDrag {
    /// The tool being dragged. The strip's order holds identities, so the
    /// instance state keyed by it — a tool's search and drafts — travels
    /// with the tab no matter where it lands.
    tab: RightPanelTab,
    /// Where the pointer went down (window coordinates).
    grab: gpui_kit::Point<gpui_kit::Pixels>,
    /// The pointer's latest position (window coordinates).
    pointer: gpui_kit::Point<gpui_kit::Pixels>,
    /// Set once the pointer has moved past [`TOOL_DRAG_THRESHOLD`]; until
    /// then the press is still an ordinary click and commits nothing.
    started: bool,
    /// Bumped on every reorder committed during the drag, so a tab's settle
    /// slide restarts cleanly from wherever the last one left it.
    generation: u64,
}

/// What the header's tab strip renders from and what its window-level drag
/// handlers mutate, kept in one keyed state: it survives repaints, and it is
/// dropped with the header's element state when the panel collapses, so a
/// reopened strip starts clean.
#[derive(Clone)]
struct ToolStripState {
    /// The tracked scroll of `side-panel-tool-scroll`: reveal, wheel
    /// forwarding, edge-following and slot geometry all read it.
    scroll: gpui_kit::ScrollHandle,
    /// The order the strip last rendered. The strip commits reorders as a
    /// drag crosses neighbours; comparing against this slides each tab from
    /// the slot it occupied last frame to the one it occupies now.
    rendered_order: Vec<RightPanelTab>,
    /// The selection the strip last rendered. Opening or selecting a tab
    /// that sits outside the scrolled viewport reveals it, exactly once per
    /// change — a re-expansion mounts fresh state and reveals again.
    prev_active: Option<RightPanelTab>,
    /// The drag in flight, armed on pointer-down on a tab.
    drag: Option<ToolTabDrag>,
    /// Last active tool tab for which the shared selection pill resolved a
    /// target rectangle. Kept separate from `prev_active` so scroll-reveal
    /// bookkeeping and pill transition snapping never interfere.
    pill_prev_active: Option<RightPanelTab>,
    /// Last resolved content-space `(x, width)` of the selection pill, held
    /// across the single layout frame before a newly opened tab has bounds.
    pill_last_rect: Option<(f32, f32)>,
}

impl Default for ToolStripState {
    fn default() -> Self {
        Self {
            scroll: gpui_kit::ScrollHandle::new(),
            rendered_order: Vec::new(),
            prev_active: None,
            drag: None,
            pill_prev_active: None,
            pill_last_rect: None,
        }
    }
}

/// How far the pointer must travel before a press on a tab counts as a drag
/// rather than a click.
const TOOL_DRAG_THRESHOLD: f32 = 3.;

/// How close to the scrolled viewport's edge the pointer must sit while
/// dragging before the strip scrolls to keep following it, and how far one
/// such step travels.
const TOOL_SCROLL_EDGE: f32 = 18.;
const TOOL_SCROLL_STEP: f32 = 14.;

/// The strip slot a dragged entry lands in when the pointer's content-x is
/// `pointer_x`: one slot past every other tab's centre the pointer has
/// crossed. `slots` are last frame's laid-out tab bounds, unscrolled, so the
/// answer is stable for the whole frame a drag commits in.
fn strip_target(
    slots: &[Option<gpui_kit::Bounds<gpui_kit::Pixels>>],
    order: &[RightPanelTab],
    tab: &RightPanelTab,
    pointer_x: gpui_kit::Pixels,
) -> usize {
    order
        .iter()
        .enumerate()
        .filter(|(_, open)| *open != tab)
        .filter(|(slot, _)| {
            slots
                .get(*slot)
                .and_then(|bounds| bounds.map(|bounds| pointer_x > bounds.center().x))
                .unwrap_or(false)
        })
        .count()
}

const TOOL_SWITCH_ENTER_MS: u64 = 190;
const TOOL_SWITCH_ENTER_OFFSET: f32 = 8.;
const TOOL_SWITCH_ENTER_OPACITY: f32 = 0.70;

#[derive(Default)]
struct ToolSwitchMotion {
    generation: u64,
    direction: f32,
}

#[derive(Default)]
struct ContextNudgeMotion {
    last_identity: Option<(lyrel_ui_base::host_ops::HostId, PathBuf)>,
    generation: u64,
    active: bool,
}

impl ContextNudgeMotion {
    fn reset(&mut self) {
        self.last_identity = None;
        self.active = false;
    }

    fn sync(&mut self, next: Option<(lyrel_ui_base::host_ops::HostId, PathBuf)>) {
        let Some(next) = next else {
            return;
        };
        match self.last_identity.as_ref() {
            None => {
                self.last_identity = Some(next);
                self.active = false;
            }
            Some(prev) if prev == &next => {}
            Some(_) => {
                self.last_identity = Some(next);
                self.generation = self.generation.wrapping_add(1);
                self.active = true;
            }
        }
    }
}

impl ToolSwitchMotion {
    fn record(&mut self, previous: Option<&ToolLayout>, next: &ToolLayout) {
        let Some(previous) = previous.filter(|previous| previous.open && next.open) else {
            self.direction = 0.;
            return;
        };
        if previous.active == next.active {
            return;
        }
        let from = previous
            .order
            .iter()
            .position(|tab| *tab == previous.active);
        // A closing tab can shift its right neighbour into the same slot.
        // Use the pre-close order, except for an entirely new tool.
        let to = previous
            .order
            .iter()
            .position(|tab| *tab == next.active)
            .or_else(|| next.order.iter().position(|tab| *tab == next.active));
        if let (Some(from), Some(to)) = (from, to) {
            self.generation += 1;
            self.direction = if to > from { 1. } else { -1. };
        }
    }
}

/// How many renders a reveal waits for its row to show up. Generous: it costs
/// one path comparison per row, and a cold directory listing over SSH can take
/// a moment.
pub(crate) const TREE_REVEAL_RENDERS: u8 = 60;

/// How often the process and port list is re-read while it is on screen —
/// close enough that a process appearing feels immediate.
const PROCS_POLL: std::time::Duration = std::time::Duration::from_millis(2000);

/// How often it is re-read with the panel shut, where nobody is watching the
/// list and the only question is whether a new port has appeared. A couple of
/// extra seconds nobody can feel, against a query that crosses the network on
/// every remote pane.
const PORT_WATCH_POLL: std::time::Duration = std::time::Duration::from_millis(5000);

/// How many newly-seen ports one poll may forward. A dev server brings up one
/// or two; a number this side of a dozen is a process opening listeners in a
/// loop, and forwarding all of them helps nobody.
const AUTO_FORWARD_BURST: usize = 4;

/// What the Ports and Forwards sections are describing.
#[derive(Clone)]
pub(crate) struct PaneForwardCtx {
    pub(crate) pane_id: u64,
    /// `Some` when the pane has somewhere to hold managed forwards.
    pub(crate) route: Option<crate::legacy_terminal::route::ForwardRoute>,
    pub(crate) port_route: crate::legacy_terminal::view::PortRoute,
    /// The host that owns this pane's processes, when that is not this
    /// machine. A remote workspace's panes live in the peer's registry, so the
    /// local daemon — which is what `query_procs` asks — has never heard of
    /// them and answers with an empty list.
    pub(crate) host: Option<lyrel_ui_base::host_ops::SharedHost>,
    /// The durable Host binding a Side Panel preview of one of this pane's
    /// ports uses (#392). `None` for a local pane and for a plain SSH pane,
    /// whose connection has no Workspace identity to restore a tab against.
    pub(crate) remote_ref: Option<lyrel_core::core::session::RemoteRef>,
}

/// What a session row draws in its value column.
///
/// Every row used to be a `(&str, String)` pair rendered identically, and the
/// column paid for it twice: `changes` came out as an inert mono `+0 −0` —
/// the same fact the sidebar draws in green and red and opens the diff overlay
/// from — and the agent's state came out as a word where the sidebar has a
/// coloured dot. A row carries its own shape now, so one pane's facts read the
/// same whichever surface is showing them.
enum InfoValue {
    /// Mono text, truncated from the tail.
    Text(String),
    /// A filesystem path, shrunk from the head so the leaf survives.
    Path(String),
    /// `+N −M` in the sidebar's two colours, and a click into the diff
    /// overlay when the setting that governs the sidebar's counts allows it.
    Diff {
        added: u32,
        removed: u32,
        open: Option<(lyrel_ui_base::host_ops::HostId, PathBuf)>,
    },
}

/// The table convention for a cell with nothing in it. Needs no translating,
/// and is shorter to read than any of the sentences it stands in for.
const EMPTY: &str = "—";

/// A round trip, at the precision the number is worth reading to.
///
/// Whole milliseconds up to a second: tenths of a millisecond on a link that
/// varies by whole ones is noise dressed as measurement. Past a second the
/// millisecond stops mattering and the second is the unit anyone would say it
/// in.
pub(crate) fn format_rtt(rtt: std::time::Duration) -> String {
    let ms = rtt.as_secs_f64() * 1000.;
    if ms < 1. {
        // Loopback and a peer on the same LAN both land here. Rounding to
        // "0 ms" would read as a failed measurement rather than a fast one.
        return "<1 ms".to_string();
    }
    // Rounded before the comparison, so 999.6 ms is not shown as "1000 ms" —
    // a millisecond reading that has run past the unit's own range.
    let rounded = ms.round() as u64;
    if rounded < 1000 {
        return format!("{rounded} ms");
    }
    format!("{:.1} s", rtt.as_secs_f64())
}

/// One label/value line of the Session section.
struct InfoRow {
    label: &'static str,
    value: InfoValue,
    /// What this row's copy tile puts on the clipboard, where copying it is
    /// plausibly what someone wants — a path, a host, a branch. `None` on the
    /// rows where it is not ("zsh"), because a hover affordance that appears
    /// on every row teaches nothing about which rows can do something.
    copy: Option<String>,
    /// Set on the working-directory row when the path is on the machine the
    /// file manager can see, which is the only case Reveal means anything in.
    reveal: Option<PathBuf>,
}

impl InfoRow {
    fn text(label: &'static str, value: String) -> Self {
        Self {
            label,
            value: InfoValue::Text(value),
            copy: None,
            reveal: None,
        }
    }

    fn copyable(mut self) -> Self {
        self.copy = match &self.value {
            InfoValue::Text(v) | InfoValue::Path(v) => Some(v.clone()),
            _ => None,
        };
        self
    }

    /// Whether the row does anything if you click or hover it. It is what
    /// decides the hover fill, so the fill never promises an action the row
    /// does not have.
    fn interactive(&self) -> bool {
        self.copy.is_some()
            || self.reveal.is_some()
            || matches!(self.value, InfoValue::Diff { open: Some(_), .. })
    }
}

/// Widest of the labels actually on screen, so the values line up without a
/// fixed width guessing at them.
///
/// A hardcoded 46px fitted "cwd" and "shell" and nothing else: English
/// "changes" wrapped mid-word to "change / s", and in Chinese and Japanese
/// almost every label wrapped — ja "作業ディレクトリ" is eight glyphs. The
/// clamp keeps the longest of those from eating the panel; anything past it
/// runs into the gap rather than folding, which `whitespace_nowrap` on the
/// label guarantees.
fn info_label_column(
    rows: &[InfoRow],
    window: &mut Window,
    cx: &gpui_kit::App,
) -> gpui_kit::Pixels {
    // Shaping needs real pixels, so this is the one place the rem has to be
    // resolved by hand. Both bounds were measured against a 12px label, so
    // they are carried as multiples of it rather than as pixels — otherwise
    // raising `ui_font_size` grows the labels into a clamp fitted to a
    // smaller face, and every one of them wraps.
    let rem = window.rem_size().as_f32();
    let label_px = TEXT * rem;
    // The label cell is 76 − 9 − 8 = 59px at the default rem — room for
    // "changes", with the row's padding and the gap after it making up the
    // rest of the 76 — and grows with the interface size.
    let min = INFO_LABEL_MIN / 16. * rem - INFO_LABEL_GAP - ROW_INSET;
    let max = 108. / 12. * label_px;
    let font = gpui_kit::Font {
        family: cx.theme().font_family.clone(),
        features: Default::default(),
        fallbacks: None,
        weight: Default::default(),
        style: Default::default(),
    };
    let widest = rows
        .iter()
        .map(|row| {
            let k = row.label;
            window
                .text_system()
                .shape_line(
                    gpui_kit::SharedString::from(k),
                    px(label_px),
                    &[gpui_kit::TextRun {
                        len: k.len(),
                        font: font.clone(),
                        color: gpui_kit::Hsla::default(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                )
                .width
                .as_f32()
        })
        .fold(min, f32::max);
    px(widest.clamp(min, max).ceil())
}

impl LyrelApp {
    pub(crate) fn right_panel_open(&self, cx: &gpui_kit::App) -> bool {
        if !self.right_panel_visible || self.tabs.is_empty() {
            return false;
        }
        let toolbar = cx.global::<Config>().toolbar;
        if !toolbar.any_right_panel_tool_visible() {
            return false;
        }
        !self.visible_tool_layout(cx).order.is_empty()
            || toolbar.right_panel_tool_visible(self.right_panel_tab)
    }

    /// The workspace's tool layout filtered by `Config::toolbar`'s right-sidebar
    /// visibility toggles. Disabled tools stay out of the rendered strip and
    /// active selection without destroying the workspace's saved tab order.
    pub(crate) fn visible_tool_layout(&self, cx: &gpui_kit::App) -> ToolLayout {
        let toolbar = cx.global::<Config>().toolbar;
        let mut layout = self.tool_layout();
        layout
            .order
            .retain(|&tab| toolbar.right_panel_tool_visible(tab));
        if (!toolbar.right_panel_tool_visible(layout.active)
            || !layout.order.contains(&shown_tab(layout.active)))
            && let Some(&first) = layout.order.first()
        {
            layout.active = first;
        }
        layout
    }

    /// What the sidebar has reserved, from this panel's point of view.
    pub(crate) fn sidebar_floor(&self, cx: &gpui_kit::App) -> f32 {
        if self.sidebar_open(cx) {
            crate::ui::tab_sidebar::MIN_SIDEBAR_WIDTH
        } else {
            0.
        }
    }

    /// The narrowest the panel may be drawn. The tool tabs no longer live
    /// here, so the floor is the constant rather than a measurement of the
    /// old word-tab row.
    pub(crate) fn right_panel_min_px(&self, _window: &Window, _cx: &gpui_kit::App) -> f32 {
        MIN_WIDTH
    }

    pub(crate) fn right_panel_max_px(&self, window: &Window, cx: &gpui_kit::App) -> f32 {
        crate::ui::app::side_panel_max(
            window.viewport_size().width.as_f32(),
            self.right_panel_min_px(window, cx),
            self.sidebar_floor(cx) + self.document_floor(cx),
        )
    }

    pub(crate) fn right_panel_px(&self, window: &Window, cx: &gpui_kit::App) -> f32 {
        self.right_panel_width.get().clamp(
            self.right_panel_min_px(window, cx),
            self.right_panel_max_px(window, cx),
        )
    }

    /// This workspace's tool layout — a copy; the map entry is created on the
    /// first write, so reads stay cheap for workspaces never touched.
    pub(crate) fn tool_layout(&self) -> ToolLayout {
        self.right_panel
            .tool_layouts
            .get(&self.workspace)
            .cloned()
            .unwrap_or_default()
    }

    /// The tool layout the Workspace Store holds for workspace `id` — the
    /// persisted choice where one was written, otherwise the
    /// fresh-workspace default: Info only, behind a collapsed panel,
    /// whatever the old global config selection says (#345). A record newer
    /// than this build reads as absent rather than misread (#348).
    pub(crate) fn persisted_tool_layout(
        id: lyrel_ui_base::session::WorkspaceId,
        cx: &gpui_kit::App,
    ) -> ToolLayout {
        lyrel_ui_base::session::WorkspaceStore::all(cx)
            .get(id)
            .and_then(|view| view.tool_layout.as_ref())
            .filter(|state| state.readable())
            .map(ToolLayout::from_state)
            .unwrap_or_default()
    }

    /// Take up workspace `id`'s tool layout — on first open and on every
    /// switch (#348). The mirror fields the panel code reads and the
    /// per-workspace map the tool host renders from are both seeded from the
    /// persisted record, so the arriving workspace neither inherits the
    /// departing one's panel nor folds it into its own layout. Live pages
    /// the arriving layout does not know about are destroyed with the
    /// departure: a closed page's surface is never revived, and neither is
    /// a departed workspace's (#391).
    pub(crate) fn adopt_tool_layout(
        &mut self,
        id: lyrel_ui_base::session::WorkspaceId,
        cx: &gpui_kit::App,
    ) {
        let layout = Self::persisted_tool_layout(id, cx);
        self.right_panel.tool_switch.direction = 0.;
        self.right_panel.tool_layouts.insert(id, layout.clone());
        self.apply_layout_mirror(&layout);
        self.right_panel
            .web_pages
            .retain(|tab_id, _| layout.web_tabs.iter().any(|tab| &tab.id == tab_id));
    }

    /// The mirror pair a layout corresponds to: the selected tool and the
    /// panel's openness. One convention everywhere keeps the fold's
    /// fingerprint comparison honest.
    fn layout_mirror(layout: &ToolLayout) -> (RightPanelTab, bool) {
        (layout.active, layout.open)
    }

    /// Points the live mirror fields at `layout` and stamps the fingerprint
    /// the fold compares against.
    fn apply_layout_mirror(&mut self, layout: &ToolLayout) {
        let (tab, open) = Self::layout_mirror(layout);
        self.right_panel_tab = tab;
        self.right_panel_visible = open;
        self.right_panel.stored_mirror = Some((shown_tab(tab), open));
    }

    /// Write the layout back: the map, the live mirror fields the panel code
    /// reads, the Workspace Store record a restart restores (#348), and the
    /// global config, which keeps carrying the tool choice for an older
    /// build (the Browser tool reads as an unknown tab there — the old
    /// build folds it to Info, the documented cost of a new tool).
    pub(super) fn store_tool_layout(&mut self, layout: &ToolLayout, cx: &mut Context<Self>) {
        self.remember_tool_layout(layout.clone());
        self.apply_layout_mirror(layout);
        lyrel_ui_base::session::WorkspaceStore::record_tool_layout(
            cx,
            self.workspace,
            &layout.to_state(),
        );
        // The tool page in the panel is GPUI-only since the browser's native
        // surface moved to the document column (#382), so the tool-switch
        // slide has no native child to mask; no ToolSwitch cover here.
        self.update_config(cx, |cfg| {
            cfg.right_panel_tab = layout.active;
            cfg.right_panel_visible = layout.open;
        });
        // A selection change can move the page out of the painted tree before
        // its next paint; hide or show its native child on this write rather
        // than waiting for the watchdog.
        self.sync_browser_surfaces(cx);
        cx.notify();
    }

    fn remember_tool_layout(&mut self, layout: ToolLayout) {
        self.right_panel
            .tool_switch
            .record(self.right_panel.tool_layouts.get(&self.workspace), &layout);
        self.right_panel.tool_layouts.insert(self.workspace, layout);
    }

    /// Reconcile the layout with the live mirror fields at the panel's render
    /// choke point. Legacy open entrypoints — the file tree's reveal, the
    /// palette, GitHub navigation — write `right_panel_tab` /
    /// `right_panel_visible` directly rather than through the layout API,
    /// and keeping the in-panel header consistent without touching those
    /// callers is what the fold is for. When the mirror did not move since
    /// the layout was last derived from it, the layout is authoritative.
    fn fold_mirror_into_tool_layout(&mut self) {
        let current = (shown_tab(self.right_panel_tab), self.right_panel_visible);
        if self.right_panel.stored_mirror.as_ref() == Some(&current) {
            return;
        }
        let mut layout = self.tool_layout();
        let tab = shown_tab(self.right_panel_tab);
        if self.right_panel_visible {
            if !layout.order.contains(&tab) {
                layout.order.push(tab);
            }
            layout.active = tab;
            layout.last_used = tab;
            layout.open = true;
        } else {
            if !layout.order.is_empty() && !layout.order.contains(&tab) {
                // A selection made while collapsed is still a choice the next
                // expansion should honour.
                layout.order.push(tab);
            }
            if layout.order.contains(&tab) {
                layout.active = tab;
            }
            layout.open = false;
        }
        self.remember_tool_layout(layout);
        self.right_panel.stored_mirror = Some(current);
    }

    pub(crate) fn toggle_right_panel(&mut self, cx: &mut Context<Self>) {
        let toolbar = cx.global::<Config>().toolbar;
        let mut layout = self.tool_layout();
        let has_visible_open = layout.open
            && layout
                .order
                .iter()
                .any(|&tab| toolbar.right_panel_tool_visible(tab));
        if has_visible_open {
            layout.collapse();
        } else {
            let Some(fallback) = toolbar.first_visible_right_panel_tool() else {
                return;
            };
            // An emptied panel resumes the last-used tool rather than
            // opening on nothing (#345).
            layout.expand();
            if !toolbar.right_panel_tool_visible(layout.active) {
                let next = layout
                    .order
                    .iter()
                    .copied()
                    .find(|&tab| toolbar.right_panel_tool_visible(tab))
                    .unwrap_or(fallback);
                layout.show(next);
            }
        }
        if !layout.open {
            self.sftp_retire_revalidation();
        }
        let opening = layout.open;
        self.store_tool_layout(&layout, cx);
        self.begin_panel_slide(crate::ui::panel_slide::PanelBoundary::Right, opening, cx);
    }

    /// Registers or lifts one covering overlay with the surface coordinator
    /// and pushes the new visibility into the browser surfaces straight
    /// away, so a cover change does not wait for the watchdog tick (#391).
    pub(crate) fn set_surface_cover(
        &mut self,
        source: crate::ui::surface_coordinator::CoverSource,
        cover: bool,
        cx: &mut Context<Self>,
    ) {
        if cover {
            self.surface_coordinator.cover(source);
        } else {
            self.surface_coordinator.uncover(source);
        }
        self.sync_browser_surfaces(cx);
        // A page concealed for longer than the paint grace is no longer in
        // the paint set; this frame re-anchors it and paints the still frame
        // (or lifts it) on the same turn the cover changed.
        cx.notify();
    }

    /// Enter the panel's tab list from terminal or editor content, landing on
    /// the selected tab without activating a different page. The panel opens
    /// first when it was closed; the tab list is `Tabs`, so the selected tab
    /// is the group's one roving stop.
    pub(crate) fn focus_right_panel_navigation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.is_empty()
            || self.right_panel_nav_focus.within_focused(window, cx)
            || self.sidebar_nav_overlay_open(window, cx)
        {
            return;
        }
        self.right_panel_nav_return = window.focused(cx);
        self.right_panel_nav_wait.set(0);
        let was_open = self.right_panel_open(cx);
        if !self.right_panel_visible {
            self.right_panel_visible = true;
            self.update_config(cx, |cfg| cfg.right_panel_visible = true);
        }
        if was_open && self.right_panel_nav_renders.get() >= 2 {
            self.focus_right_panel_selected_tab(window, cx);
        } else {
            // The tab list has to lay out twice before the framework has
            // settled its roving stop into the window's tab order.
            self.right_panel_nav_wait.set(3);
        }
        cx.notify();
    }

    /// Put focus back on whatever content owned it before the panel's tab
    /// list was entered. Called by Escape and by pointer activation.
    pub(crate) fn leave_right_panel_navigation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.right_panel_nav_wait.set(0);
        let target = self
            .right_panel_nav_return
            .take()
            .filter(|handle| handle.is_rendered(window));
        match target {
            Some(handle) => window.focus(&handle, cx),
            None => self.focus_active(window, cx),
        }
        cx.notify();
    }

    /// A pointer press on a tab is the established content-focus route: the
    /// list must not keep or take the keyboard. A press during entry cancels
    /// the pending hand-off to the selected item.
    pub(crate) fn right_panel_navigation_pointer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.right_panel_nav_focus.contains_focused(window, cx) {
            self.leave_right_panel_navigation(window, cx);
        } else {
            self.right_panel_nav_wait.set(0);
            self.right_panel_nav_return = None;
        }
    }

    fn focus_right_panel_selected_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.right_panel_nav_focus, cx);
        window.focus_next(cx);
        if window
            .focused(cx)
            .is_some_and(|focused| focused == self.right_panel_nav_focus)
        {
            // The stop was not in the map yet; one more render will settle it.
            self.right_panel_nav_wait.set(1);
        }
    }

    /// Consumed at the top of each panel render while an entry is pending.
    /// Cancels if anything else took focus first, so a slow hand-off never
    /// steals focus back from a pointer or shortcut.
    fn poll_right_panel_navigation_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wait = self.right_panel_nav_wait.get();
        if wait == 0 {
            return;
        }
        // A failed focus_next leaves our own non-stop scope focused. That is
        // the retry's intermediate state, not an external focus change.
        let own_scope = self.right_panel_nav_focus.is_focused(window);
        if window.focused(cx) != self.right_panel_nav_return && !own_scope {
            self.right_panel_nav_wait.set(0);
            self.right_panel_nav_return = None;
            return;
        }
        if wait > 1 {
            self.right_panel_nav_wait.set(wait - 1);
            cx.notify();
            return;
        }
        self.right_panel_nav_wait.set(0);
        self.focus_right_panel_selected_tab(window, cx);
        cx.notify();
    }

    pub(crate) fn set_right_panel_tab(
        &mut self,
        tab: RightPanelTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !cx.global::<Config>().toolbar.right_panel_tool_visible(tab) {
            return;
        }
        // The Files field still takes focus on its next frame rather than
        // here: a tab switch does not preempt the entry-cancel below. Search
        // is the Files tool's input mode, not a tool of its own — stored and
        // commanded as Files, with the field focused.
        if tab == RightPanelTab::Search {
            self.panel_search.focus_pending = true;
        }
        let tab = shown_tab(tab);
        if self.right_panel_nav_wait.get() != 0 {
            // An explicit show command retires a pending keyboard entry even
            // when it names the tab already selected: the user asked for the
            // page, not for the roving stop, so the entry's origin keeps the
            // keyboard rather than staying inside a scope the entry
            // abandoned mid-flight.
            self.leave_right_panel_navigation(window, cx);
        }
        let was_open = self.right_panel_open(cx);
        let mut layout = self.tool_layout();
        if layout.active != tab {
            self.sftp_retire_revalidation();
            self.right_panel.last_tab_switch_keyboard = false;
        }
        layout.show(tab);
        self.store_tool_layout(&layout, cx);
        if !was_open && self.right_panel_open(cx) {
            self.begin_panel_slide(crate::ui::panel_slide::PanelBoundary::Right, true, cx);
        }
    }

    /// Raises one of the workspace's pages in the Browser tool: the tool
    /// comes to the front and the page becomes the live detail in the
    /// document column, without switching to another tool or rerouting
    /// anything else. The strip's page rows and Search Everywhere's page
    /// results share this one target (#382).
    pub(crate) fn reveal_browser_page(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !cx
            .global::<Config>()
            .toolbar
            .right_panel_tool_visible(RightPanelTab::Browser)
        {
            return;
        }
        if self.right_panel_nav_wait.get() != 0 {
            self.leave_right_panel_navigation(window, cx);
        }
        let was_open = self.right_panel_open(cx);
        let tool_in_front = self.tool_layout().active != RightPanelTab::Browser;
        let mut layout = self.tool_layout();
        if !layout.web_tabs.iter().any(|tab| tab.id == id) {
            return;
        }
        if tool_in_front {
            self.sftp_retire_revalidation();
        }
        layout.show(RightPanelTab::Browser);
        self.store_tool_layout(&layout, cx);
        self.reveal_browser_detail(id.to_string(), cx);
        if !was_open && self.right_panel_open(cx) {
            self.begin_panel_slide(crate::ui::panel_slide::PanelBoundary::Right, true, cx);
        }
    }

    /// Close `tab` in the Side Panel header. Ordinary switches
    /// never move the keyboard; closing only takes focus back when the panel
    /// collapsed under it or the closed tool owned the focus — otherwise the
    /// pointer and the keyboard stay wherever they were.
    pub(crate) fn close_right_panel_tab(
        &mut self,
        tab: RightPanelTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = shown_tab(tab);
        let mut layout = self.tool_layout();
        let tab_list_focused = self.right_panel_nav_focus.contains_focused(window, cx);
        let moved_to = layout.close(tab);
        // The SFTP browser belongs to the Files tool: retire its revalidation
        // when the tool in front changes or the panel goes away, exactly as
        // a tab switch does.
        if moved_to.is_some() || !layout.open {
            self.sftp_retire_revalidation();
        }
        self.store_tool_layout(&layout, cx);
        self.after_tab_close(&layout, moved_to, tab_list_focused, window, cx);
    }

    /// Closes one page row. What a close destroys: the live page goes with
    /// its tab and never revives on restore (#391). The strip is untouched —
    /// pages are the Browser tool's content, not strip entries — so the
    /// close never moves the tool selection. When the closed page was the
    /// raised detail, the row's right-then-left neighbour in the page list
    /// takes its place; with no neighbour the detail stays cleared and the
    /// Browser tool shows its list again — never an automatic replacement
    /// out of nowhere (#382).
    pub(crate) fn close_right_panel_web_tab(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_detail = self.active_browser_detail() == Some(id.as_str());
        let mut layout = self.tool_layout();
        let removed_at = layout.close_web(&id);
        self.right_panel.web_pages.remove(&id);
        self.store_tool_layout(&layout, cx);
        // The parent clears the detail stack and focuses previous content
        // when the cleared detail was the one in front; a neighbour reveal
        // below then raises the replacement without stealing the keyboard.
        self.remove_browser_detail(&id, window, cx);
        if was_detail
            && let Some(at) = removed_at
            && let Some(next) = layout
                .web_tabs
                .get(at)
                .or_else(|| at.checked_sub(1).and_then(|left| layout.web_tabs.get(left)))
        {
            self.reveal_browser_detail(next.id.clone(), cx);
        }
    }

    fn after_tab_close(
        &mut self,
        layout: &ToolLayout,
        moved_to: Option<RightPanelTab>,
        tab_list_focused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus_gone = window
            .focused(cx)
            .is_some_and(|focused| !focused.is_rendered(window));
        if !layout.open && tab_list_focused {
            self.leave_right_panel_navigation(window, cx);
        } else if layout.open && moved_to.is_some() && tab_list_focused {
            // The next layout registers the neighbour as the new roving stop.
            window.focus(&self.right_panel_nav_focus, cx);
            self.right_panel_nav_wait.set(2);
        } else if !layout.open || focus_gone {
            self.focus_previous_content(window, cx);
        }
    }

    /// The live title a page reported, mirrored into the in-memory layout so
    /// the list row and a later restore hint read it. Memory only: the
    /// persisted record picks the hint up on the next real layout write,
    /// never on every title change.
    pub(crate) fn retitle_web_tab(&mut self, tab_id: &str, title: String) {
        let mut layout = self.tool_layout();
        let mut changed = false;
        for tab in &mut layout.web_tabs {
            if tab.id == tab_id && tab.title != title {
                tab.title = title.clone();
                changed = true;
            }
        }
        if changed {
            // The caller notifies (the browser event pump does); remember is
            // memory-only, so no store and no extra notify here.
            self.remember_tool_layout(layout);
        }
    }

    fn sync_right_panel_render_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.fold_mirror_into_tool_layout();
        let panel_open = self.right_panel_open(cx);
        if panel_open {
            let context_identity = self.context_pane_identity(window, cx);
            self.right_panel.context_nudge.sync(context_identity);
            self.right_panel_nav_renders
                .set(self.right_panel_nav_renders.get().saturating_add(1));
            if self.right_panel_nav_wait.get() == 0 && self.right_panel_nav_focus.is_focused(window)
            {
                self.leave_right_panel_navigation(window, cx);
            } else {
                self.poll_right_panel_navigation_focus(window, cx);
            }
        } else {
            self.right_panel.context_nudge.reset();
            self.right_panel_nav_renders.set(0);
            if self.right_panel_nav_wait.get() != 0 {
                self.right_panel_nav_wait.set(0);
                self.right_panel_nav_return = None;
            }
        }
        if let Some(open) = self.sftp_panel.open_pane_id
            && (!panel_open || self.remote_files_pane(window, cx).map(|(id, _)| id) != Some(open))
        {
            self.sftp_close_browser(cx);
        }
        panel_open
    }

    pub(crate) fn render_right_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let panel_open = self.sync_right_panel_render_state(window, cx);
        if !panel_open {
            // Losing the last terminal tab also unmounts the panel, without a
            // tool layout write or another paint from the native page.
            self.sync_browser_surfaces(cx);
            self.sftp_panel.panel_was_closed = true;
            return None;
        }
        Some(self.render_right_panel_mount(window, cx))
    }

    /// The panel body at its settled width. Shared by the settled mount and
    /// the boundary slide's clip, so a sliding panel paints exactly what the
    /// settled one will.
    fn render_right_panel_mount(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let width = self.right_panel_px(window, cx);
        let header = self.tool_host(window, cx);
        let header = self.with_context_nudge(header, window, cx);

        // The layout's selection is what renders: the mirror fields were
        // reconciled into it at the render choke point above, so a tool
        // selected through any entry point paints its page here. The Browser
        // tool's body is the workspace's page list; a raised page paints in
        // the document column, beside the panel, not inside it (#382).
        let selected = self.visible_tool_layout(cx).active;
        let body = match selected {
            RightPanelTab::Info => self.render_panel_info(window, cx),
            RightPanelTab::Scm => self.render_panel_scm(window, cx),
            RightPanelTab::Files | RightPanelTab::Search => self.render_panel_files(window, cx),
            RightPanelTab::GitHub => self.render_panel_github(window, cx),
            RightPanelTab::Sessions => self.render_panel_sessions(window, cx),
            RightPanelTab::Monitor => self.render_panel_monitor(window, cx),
            RightPanelTab::Browser => self.render_browser_page_list(window, cx),
        };
        let body = v_flex()
            .id("right-panel-context-body")
            .test_support()
            .flex_1()
            .min_h_0()
            .child(body)
            .into_any_element();
        let body = self.with_tool_page_entrance(body, cx);
        let (backing, handle) = self.right_panel_resize(window, cx);

        v_flex()
            .id("right-panel")
            .relative()
            .flex_none()
            .w(px(width))
            .h_full()
            .child(backing)
            .bg(crate::ui::theme::workspace_surface_color(cx))
            .border_l(crate::ui::theme::hairline(window))
            .border_color(cx.theme().sidebar_border)
            .child(header)
            .child(body)
            .children(self.sftp_transfers_footer(cx))
            .child(handle)
            .into_any_element()
    }

    /// The panel painted for a boundary slide, at its settled width; the
    /// composition layer clips it to the travelling seam. Deliberately not
    /// gated on the panel being open: a closing slide still paints the panel
    /// for the slide's duration, and the settled open/closed decision stays
    /// with `render_work_area`.
    pub(crate) fn render_right_panel_for_slide(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let _ = self.sync_right_panel_render_state(window, cx);
        self.render_right_panel_mount(window, cx)
    }

    /// The Browser tool's body: the workspace's page list. Choosing Browser
    /// from the `+` menu or the strip lands here — never straight on a new
    /// blank page; the New action in the title row opens one (#382). Each
    /// row raises the page it names into the document column beside the
    /// panel (`reveal_browser_page` — the tool stays, nothing reroutes),
    /// shows the page's title and its current URL in the Host's own
    /// spelling — with the agent preview's source badge beside the URL when
    /// one asked for the page — and carries its own close: the page goes
    /// away, the list remains. The row of the raised page reads as current.
    ///
    /// The list is one keyboard scope, the same `List` context the Session
    /// tool uses: arrows move the selection, Enter raises it, and every row
    /// and its close button carry accessible names.
    fn render_browser_page_list(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use gpui_kit::base::actions::{Confirm, SelectDown, SelectUp};
        let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().sidebar;
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        use gpui_kit::MouseButton;
        let new_page = Button::new("browser-list-new")
            .icon(Icon::new(IconName::Plus))
            .label(t(L10nKey::BrowserListNew))
            .custom(
                gpui_kit::component::button::ButtonCustomVariant::new(cx)
                    .color(cx.theme().transparent)
                    .foreground(muted)
                    .hover(fg.opacity(TOOL_HOVER_OPACITY))
                    .active(fg.opacity(TOOL_SELECTED_OPACITY)),
            )
            .small()
            .h(px(HEADING_TILE))
            .rounded(px(TOOL_TAB_RADIUS / STEP))
            .accessibility_label(t(L10nKey::BrowserListNew))
            .tooltip(t(L10nKey::BrowserListNew))
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_web_page("about:blank", None, cx);
                this.focus_browser_address(window, cx);
            }));
        let title = self.panel_title(
            t(L10nKey::PanelBrowserTitle),
            None,
            Some(new_page.into_any_element()),
            window,
            cx,
        );
        self.title_bridge.begin_browser_panel_render();
        let layout = self.tool_layout();
        let len = layout.web_tabs.len();
        // Clamp a selection left over from a longer list.
        let selected = self
            .right_panel
            .browser_list_selected
            .filter(|ix| *ix < len);
        let raised = self.active_browser_detail().map(|id| id.to_string());
        if len == 0 {
            return self.panel_scroll(
                self.panel_empty(
                    t(L10nKey::BrowserListEmpty),
                    Some(t(L10nKey::BrowserListEmptyHint)),
                    cx,
                ),
                title,
            );
        }
        let focus = self
            .right_panel
            .browser_list_focus
            .clone()
            .unwrap_or_else(|| {
                let handle = cx.focus_handle().tab_stop(true);
                self.right_panel.browser_list_focus = Some(handle.clone());
                handle
            });
        let mut list = v_flex()
            .id("browser-list")
            .test_support()
            .w_full()
            .py(px(4.))
            .track_focus(&focus)
            .key_context("List")
            .on_action(cx.listener(|this, _: &SelectUp, _window, cx| {
                this.move_browser_list_selection(false, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectDown, _window, cx| {
                this.move_browser_list_selection(true, cx);
            }))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                this.confirm_browser_list_selection(window, cx);
            }))
            .on_key_down(
                cx.listener(|this, ev: &gpui_kit::KeyDownEvent, _window, cx| {
                    if let Some(step) =
                        lyrel_ui_base::config::picker_ctrl_jk_step(&ev.keystroke, false, cx)
                    {
                        this.move_browser_list_selection(step.is_down(), cx);
                        cx.stop_propagation();
                    }
                }),
            );
        for (ix, tab) in layout.web_tabs.iter().enumerate() {
            // Two lines a row: the title reads live once the page reports
            // one (the stored hint covers restore until then), the URL is
            // the page's current display URL — the Host's own spelling, the
            // forwarded endpoint is an implementation detail (#392). A page
            // an agent preview asked for carries that pane's badge on the
            // URL line, where it can crowd the URL without ever touching
            // the title's layout.
            let page = self.right_panel.web_pages.get(&tab.id);
            let label = page.map(|page| page.display_title(tab)).unwrap_or_else(|| {
                if tab.title.is_empty() {
                    tab.address.clone()
                } else {
                    tab.title.clone()
                }
            });
            let url = page
                .map(|page| page.display_url.clone())
                .filter(|url| !url.is_empty())
                .or_else(|| tab.html_path.clone())
                .unwrap_or_else(|| tab.address.clone());
            let source = self.agent_preview_source_label(tab, cx);
            let row_id = gpui_kit::SharedString::from(format!("browser-list-row-{}", tab.id));
            let close_tip = t_fmt(L10nKey::ToolHostCloseWeb, &[("page", label.as_str())]);
            let is_raised = raised.as_deref() == Some(tab.id.as_str());
            let is_selected = selected == Some(ix);
            let tab_id = tab.id.clone();
            let close_id = tab.id.clone();
            let a11y = format!("{label} — {url}");
            let row_label = label.clone();
            list = list.child(
                h_flex()
                    .id(row_id)
                    .test_support()
                    .relative()
                    .child(self.title_bridge.browser_row_probe(tab.id.clone()))
                    .w_full()
                    // Two text lines with a pixel of breathing room: one row
                    // reads as one page, not two stacked rows.
                    .h(px(2. * INFO_ROW_H + 4.))
                    .px(px(TEXT_INSET))
                    .items_center()
                    .rounded(ROW_FILL_RADIUS)
                    .gap(px(8.))
                    .cursor_pointer()
                    .role(gpui_kit::Role::ListItem)
                    .aria_label(gpui_kit::SharedString::from(a11y))
                    .aria_selected(is_selected)
                    .when(is_raised, |r| r.bg(gpui_kit::rgb(sf.selected)))
                    .when(!is_raised, |r| r.hover(|s| s.bg(gpui_kit::rgb(sf.hover))))
                    .on_mouse_down(MouseButton::Left, {
                        let focus = focus.clone();
                        move |_, window, cx| {
                            cx.stop_propagation();
                            focus.focus(window, cx);
                        }
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let was_closed = this.document_front().is_none();
                        let row_bounds = this.title_bridge.visible_browser_row_bounds(&tab_id);
                        this.right_panel.browser_list_selected = Some(ix);
                        this.reveal_browser_page(&tab_id, window, cx);
                        this.begin_side_panel_open_bridge(
                            crate::ui::title_bridge::TitleBridgeSpec {
                                surface: crate::ui::tab::OverlayTop::Browser,
                                source: crate::ui::title_bridge::BridgeSource::Browser {
                                    tab_id: tab_id.clone(),
                                },
                                icon: crate::ui::title_bridge::BridgeIcon::Browser,
                                label: row_label.clone(),
                                from: row_bounds,
                                was_closed,
                            },
                            window,
                            cx,
                        );
                    }))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(rems(TEXT))
                                    .when(is_raised, |title| {
                                        title.font_weight(gpui_kit::FontWeight::MEDIUM)
                                    })
                                    .text_color(fg)
                                    .child(label),
                            )
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(rems(META))
                                            .text_color(muted)
                                            .child(url),
                                    )
                                    .children(source.map(|source| {
                                        div()
                                            .flex_none()
                                            .text_size(rems(META))
                                            .text_color(muted)
                                            .child(source)
                                    })),
                            ),
                    )
                    .child(
                        crate::ui::window_chrome::chrome_tile_sized(
                            Button::new(format!("browser-list-row-close-{}", tab.id))
                                .icon(Icon::new(IconName::Close))
                                .accessibility_label(close_tip.clone()),
                            TILE_SIZE_XS,
                            TILE_GLYPH_XS,
                            false,
                            cx,
                        )
                        .rounded(px(4.))
                        .tooltip(gpui_kit::SharedString::from(close_tip))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_right_panel_web_tab(close_id.clone(), window, cx);
                            },
                        )),
                    ),
            );
        }
        self.panel_scroll(list.into_any_element(), title)
    }

    /// Move the Browser list's keyboard selection one row, clamped at both
    /// ends. Entering the list from nothing lands on the first row going
    /// down, the last going up.
    pub(crate) fn move_browser_list_selection(&mut self, forward: bool, cx: &mut Context<Self>) {
        let len = self.tool_layout().web_tabs.len();
        if len == 0 {
            return;
        }
        let next = match self.right_panel.browser_list_selected {
            Some(ix) => {
                let ix = ix as i64 + if forward { 1 } else { -1 };
                (ix.clamp(0, len as i64 - 1)) as usize
            }
            None => {
                if forward {
                    0
                } else {
                    len - 1
                }
            }
        };
        if self.right_panel.browser_list_selected != Some(next) {
            self.right_panel.browser_list_selected = Some(next);
            cx.notify();
        }
    }

    /// Raise the page under the Browser list's keyboard selection — what
    /// Enter runs, the same target a row's click reaches.
    pub(crate) fn confirm_browser_list_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.right_panel.browser_list_selected else {
            return;
        };
        let Some(tab_id) = self
            .tool_layout()
            .web_tabs
            .get(ix)
            .map(|tab| tab.id.clone())
        else {
            return;
        };
        self.reveal_browser_page(&tab_id, window, cx);
    }

    /// Returns the side panel's context identity `(HostId, repo_or_cwd_root)`
    /// from pure in-memory state (never steals focus or triggers `HostOps`).
    fn context_pane_identity(
        &self,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> Option<(lyrel_ui_base::host_ops::HostId, PathBuf)> {
        let leaf = self.context_pane(window, cx)?;
        let view = leaf.read(cx);
        let host = view.host_id();
        let cwd = view
            .git_status_cwd()
            .map(|p| p.to_path_buf())
            .or_else(|| view.effective_cwd())?;
        let root = cx
            .try_global::<crate::ui::scm::status_cache::GitStatusCache>()
            .and_then(|cache| cache.repo_root_for(host, &cwd).map(|p| p.to_path_buf()))
            .or_else(|| {
                self.scm
                    .roots
                    .get(&(host, cwd.clone()))
                    .and_then(|(_, root)| root.clone())
            })
            .unwrap_or(cwd);
        Some((host, root))
    }

    /// Subtle `140ms` (`0.25rem`) vertical refresh nudge on the side-panel
    /// context header when the context pane shifts to a different repository
    /// root or host. Keeps the scrollable panel body below completely steady.
    /// Same-repository switches leave `active == false` and schedule 0 frames.
    fn with_context_nudge(
        &self,
        header: AnyElement,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> AnyElement {
        let ContextNudgeMotion {
            generation, active, ..
        } = self.right_panel.context_nudge;
        let inner = div()
            .id("right-panel-context-header")
            .test_support()
            .relative()
            .w_full()
            .child(header);
        if !active || crate::ui::motion::is_reduced(cx) {
            return div().flex_none().child(inner).into_any_element();
        }
        let nudge_px = crate::ui::motion::rem_px(crate::ui::motion::CONTEXT_NUDGE, window).as_f32();
        div()
            .flex_none()
            .overflow_hidden()
            .child(
                inner.with_animation(
                    ("right-panel-context-nudge", generation),
                    gpui_kit::Animation::new(crate::ui::motion::animation_duration_ms(
                        crate::ui::motion::TRANSITION_MS,
                        cx,
                    ))
                    .with_easing(gpui_kit::ease_out_quint()),
                    move |el, delta| el.top(px(nudge_px * (1. - delta))),
                ),
            )
            .into_any_element()
    }

    /// Offset only the incoming body, clipped to the panel's content band.
    /// The header, resize handle, transfer footer and PTY keep their geometry.
    fn with_tool_page_entrance(&self, body: AnyElement, cx: &gpui_kit::App) -> AnyElement {
        let ToolSwitchMotion {
            generation,
            direction,
        } = self.right_panel.tool_switch;
        if direction == 0. || crate::ui::motion::is_reduced(cx) {
            return body;
        }
        v_flex()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(
                v_flex()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(body)
                    .with_animation(
                        ("tool-page-enter", generation),
                        gpui_kit::Animation::new(crate::ui::motion::animation_duration_ms(
                            TOOL_SWITCH_ENTER_MS,
                            cx,
                        ))
                        .with_easing(gpui_kit::ease_out_quint()),
                        move |page, delta| {
                            page.left(px(direction * TOOL_SWITCH_ENTER_OFFSET * (1. - delta)))
                                .opacity(
                                    TOOL_SWITCH_ENTER_OPACITY
                                        + (1. - TOOL_SWITCH_ENTER_OPACITY) * delta,
                                )
                        },
                    ),
            )
            .into_any_element()
    }

    fn right_panel_resize(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, AnyElement) {
        use gpui_kit::{Bounds, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, canvas};
        use std::cell::Cell as StdCell;
        use std::rc::Rc;

        let container: Rc<StdCell<Option<Bounds<Pixels>>>> = Rc::new(StdCell::new(None));
        // Read while there is still a `cx` to read it from: the drag handler
        // below only ever sees a `Window`, and the cap it clamps against has to
        // be the same one the layout applies or the panel springs back from
        // wherever it was dropped.
        let others_floor = self.sidebar_floor(cx) + self.document_floor(cx);
        let own_floor = self.right_panel_min_px(window, cx);
        let backing = canvas(
            {
                let container = container.clone();
                move |bounds, _window, _cx| container.set(Some(bounds))
            },
            {
                let container = container.clone();
                let width_cell = self.right_panel_width.clone();
                let dragging = self.right_panel_dragging.clone();
                move |_bounds, _state, window, _cx| {
                    window.on_mouse_event({
                        let container = container.clone();
                        let width_cell = width_cell.clone();
                        let dragging = dragging.clone();
                        move |ev: &MouseMoveEvent, _phase, window, _cx| {
                            if !dragging.get() {
                                return;
                            }
                            let Some(b) = container.get() else {
                                return;
                            };
                            let right = b.origin.x + b.size.width;
                            let raw = (right - ev.position.x).as_f32();
                            let max = crate::ui::app::side_panel_max(
                                window.viewport_size().width.as_f32(),
                                own_floor,
                                others_floor,
                            );
                            width_cell.set(raw.clamp(own_floor, max));
                            window.refresh();
                        }
                    });
                    window.on_mouse_event({
                        let width_cell = width_cell.clone();
                        let dragging = dragging.clone();
                        move |_ev: &MouseUpEvent, _phase, window, cx| {
                            if !dragging.get() {
                                return;
                            }
                            dragging.set(false);
                            let w = width_cell.get();
                            let cfg = cx.global_mut::<Config>();
                            if cfg.right_panel_width != w {
                                cfg.right_panel_width = w;
                                cfg.save();
                            }
                            window.refresh();
                        }
                    });
                }
            },
        )
        .absolute()
        .size_full()
        .into_any_element();

        let active = self.right_panel_dragging.get();
        let handle = div()
            .id("right-panel-resize")
            .test_support()
            .occlude()
            .absolute()
            .top_0()
            .left(px(-(RESIZE_HANDLE_WIDTH / 2.)))
            .w(px(RESIZE_HANDLE_WIDTH))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_col_resize()
            .child(
                div()
                    .w(px(1.))
                    .h_full()
                    .when(active, |d| d.bg(cx.theme().drag_border)),
            )
            .on_mouse_down(MouseButton::Left, {
                let dragging = self.right_panel_dragging.clone();
                move |_ev, window, _cx| {
                    dragging.set(true);
                    window.refresh();
                }
            })
            .into_any_element();

        (backing, handle)
    }

    /// A sub-view's action band beneath the Side Panel header. Tool names
    /// and the Changes count belong to the header, not a second tab row.
    pub(crate) fn panel_title(
        &self,
        _text: &str,
        _count: Option<String>,
        trailing: Option<AnyElement>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(trailing) = trailing else {
            return div().into_any_element();
        };
        h_flex()
            .id("panel-title")
            .flex_none()
            .h(rems(TAB_ROW_HEIGHT / 16.))
            .items_center()
            .pl(rems(CONTENT_INSET / 16.))
            .pr(rems(tile_trailing_inset() / 16.))
            .child(div().flex_1().min_w_0())
            .child(trailing)
            .into_any_element()
    }

    /// The Side Panel's own header. Only its tabs scroll; the add button
    /// remains at the trailing edge of the panel.
    fn tool_host(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::{
            Animation, AnimationExt as _, MouseButton, MouseDownEvent, MouseMoveEvent,
            MouseUpEvent, canvas, ease_out_quint,
        };

        let selected_fill = cx.theme().foreground.opacity(TOOL_SELECTED_OPACITY);
        let hover_fill = cx.theme().foreground.opacity(TOOL_HOVER_OPACITY);
        let close_hover = cx.theme().foreground.opacity(0.10);
        let divider = cx.theme().foreground.opacity(TOOL_DIVIDER_OPACITY);
        let body_ink = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let ring = cx.theme().ring;
        // Only Changes may carry a real count; the host asks for the same
        // pane status the tool page itself renders from.
        let changes_count = self.tool_changes_count(window, cx);
        let strip_state =
            window.use_keyed_state("tool-strip", cx, |_, _| ToolStripState::default());
        let state = strip_state.read(cx).clone();
        let layout = self.visible_tool_layout(cx);

        // Reveal again once the strip has laid out its new viewport. GPUI
        // applies scroll_to_item before refreshing the handle's viewport,
        // so the first pass can use the previous frame's width or origin.
        let offset_x_before_reveal = state.scroll.offset().x.as_f32();
        if state.prev_active.as_ref() != Some(&layout.active)
            && let Some(index) = layout.order.iter().position(|open| *open == layout.active)
        {
            state.scroll.scroll_to_item(index);
            let active = layout.active;
            let strip = strip_state.downgrade();
            window.defer(cx, move |window, cx| {
                let Some(strip) = strip.upgrade() else {
                    return;
                };
                let state = strip.read(cx);
                if state.prev_active.as_ref() == Some(&active) {
                    state.scroll.scroll_to_item(index);
                    window.refresh();
                }
            });
        }
        // The slots the strip rendered last frame, in last frame's order —
        // the geometry a drag and the selection pill measure against for one
        // whole frame.
        let slot_count = state.rendered_order.len().max(layout.order.len());
        let slots: Vec<Option<gpui_kit::Bounds<gpui_kit::Pixels>>> = (0..slot_count)
            .map(|slot| state.scroll.bounds_for_item(slot))
            .collect();
        let view = state.scroll.bounds();
        let viewport_w = view.size.width.as_f32();
        let offset_x = state.scroll.offset().x;
        let drag = state.drag.clone().filter(|drag| drag.started);
        let rendered_order = state.rendered_order.clone();

        // Compute deterministic content-space `(x, width)` for the active tab.
        // When `order` is unchanged, `bounds_for_item` gives the exact laid-out
        // slot; when a tab was just closed or reordered, sum the known widths
        // of preceding tabs plus `.gap_0p5()` (`0.125rem`) so the pill starts
        // gliding on the very first frame without any prepaint writeback.
        let active_slot = layout.order.iter().position(|open| *open == layout.active);
        let target_rect = active_slot.and_then(|slot| {
            if rendered_order == layout.order {
                slots
                    .get(slot)
                    .and_then(|bounds| *bounds)
                    .map(|b| ((b.origin.x - view.origin.x).as_f32(), b.size.width.as_f32()))
            } else {
                let gap_px = window.rem_size().as_f32() * 0.125;
                let mut x = 0.0_f32;
                for (i, tab) in layout.order.iter().enumerate().take(slot + 1) {
                    let old_idx = rendered_order.iter().position(|other| other == tab)?;
                    let width = slots.get(old_idx).and_then(|b| *b)?.size.width.as_f32();
                    if i == slot {
                        return Some((x, width));
                    }
                    x += width + gap_px;
                }
                None
            }
        });

        let (pill, next_pill_active, next_pill_rect) = if let Some((raw_x, raw_w)) = target_rect {
            let drag_float_x = drag
                .as_ref()
                .filter(|d| d.tab == layout.active)
                .and_then(|d| {
                    active_slot
                        .and_then(|slot| slots.get(slot).and_then(|b| *b))
                        .map(|b| (d.pointer.x - (b.center().x + offset_x)).as_f32())
                })
                .unwrap_or(0.0);
            let target_x = raw_x + drag_float_x;
            let prev_absent_or_offscreen = match state.pill_prev_active {
                None => true,
                Some(prev) if prev == layout.active => false,
                Some(prev) => match rendered_order
                    .iter()
                    .position(|open| *open == prev)
                    .and_then(|idx| slots.get(idx).and_then(|b| *b))
                {
                    None => true,
                    Some(prev_bounds) if viewport_w > 0. => {
                        let prev_content_x = (prev_bounds.origin.x - view.origin.x).as_f32();
                        let prev_w = prev_bounds.size.width.as_f32();
                        let offscreen_at = |ox: f32| {
                            let left = prev_content_x + ox;
                            let right = left + prev_w;
                            right <= 0. || left >= viewport_w
                        };
                        offscreen_at(offset_x_before_reveal) || offscreen_at(offset_x.as_f32())
                    }
                    Some(_) => false,
                },
            };
            let should_snap = drag.is_some() || prev_absent_or_offscreen;
            let policy = if should_snap {
                gpui_kit::base::Transition::new(std::time::Duration::ZERO)
            } else {
                let base_ms = if self.right_panel.last_tab_switch_keyboard {
                    (crate::ui::motion::TRANSITION_MS as f32 * crate::ui::motion::KEYBOARD_SCALE)
                        .round() as u64
                } else {
                    crate::ui::motion::TRANSITION_MS
                };
                crate::ui::motion::transition_quint(base_ms, cx)
            };
            let pill_x =
                gpui_kit::base::transition("tool-tab-pill-x", target_x, policy.clone(), window, cx);
            let pill_w = gpui_kit::base::transition("tool-tab-pill-w", raw_w, policy, window, cx);
            let pill_el = div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .overflow_hidden()
                .child(
                    div()
                        .id("tool-tab-pill")
                        .test_support()
                        .relative()
                        .flex_none()
                        .left(px(pill_x + offset_x.as_f32()))
                        .w(px(pill_w))
                        .h(rems(TOOL_TILE))
                        .rounded(rems(TOOL_TAB_RADIUS))
                        .bg(selected_fill),
                );
            (Some(pill_el), Some(layout.active), Some((raw_x, raw_w)))
        } else if let Some((hold_x, hold_w)) = state.pill_last_rect {
            let policy = gpui_kit::base::Transition::new(std::time::Duration::ZERO);
            let pill_x =
                gpui_kit::base::transition("tool-tab-pill-x", hold_x, policy.clone(), window, cx);
            let pill_w = gpui_kit::base::transition("tool-tab-pill-w", hold_w, policy, window, cx);
            let pill_el = div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .overflow_hidden()
                .child(
                    div()
                        .id("tool-tab-pill")
                        .test_support()
                        .relative()
                        .flex_none()
                        .left(px(pill_x + offset_x.as_f32()))
                        .w(px(pill_w))
                        .h(rems(TOOL_TILE))
                        .rounded(rems(TOOL_TAB_RADIUS))
                        .bg(selected_fill),
                );
            (Some(pill_el), state.pill_prev_active, state.pill_last_rect)
        } else {
            (None, None, None)
        };
        let has_pill = pill.is_some();
        let tabs = layout.order.iter().enumerate().map(|(slot, open)| {
            let entry = *open;
            let current = entry == layout.active;
            // Per-tab chrome: the label and icon spell from the tool
            // registry, the close tip names the tool.
            let element_id = gpui_kit::SharedString::from(tool_tab_id(entry));
            let group = element_id.clone();
            let animation_id = element_id.clone();
            let (_, label_key, icon) = tool_spec(entry);
            let label = t(label_key).to_string();
            let close_tip = t_fmt(L10nKey::ToolHostClose, &[("tool", t(label_key))]);
            let close_id = gpui_kit::SharedString::from(tool_tab_close_id(entry));
            let is_scm = entry == RightPanelTab::Scm;
            let ink = match current {
                true => body_ink,
                false => muted,
            };
            let el = NavTab::new(element_id)
                .selected(current)
                .accessibility_label(label.clone())
                .line_height(gpui_kit::relative(std::f32::consts::GOLDEN_RATIO))
                // Keep content focus and arm before NavTab stops bubbling.
                .capture_any_mouse_down({
                    let strip_state = strip_state.clone();
                    move |event: &MouseDownEvent, window, cx| {
                        window.prevent_default();
                        if event.button != MouseButton::Left {
                            return;
                        }
                        strip_state.update(cx, |state, _| {
                            state.drag = Some(ToolTabDrag {
                                tab: entry,
                                grab: event.position,
                                pointer: event.position,
                                started: false,
                                generation: 0,
                            });
                        });
                    }
                })
                .focus(move |style| {
                    style.shadow(vec![gpui_kit::BoxShadow {
                        color: ring,
                        offset: gpui_kit::point(px(0.), px(0.)),
                        blur_radius: px(0.),
                        spread_radius: px(2.),
                        inset: true,
                    }])
                })
                .flex_none()
                .group(group.clone())
                .h(rems(TOOL_TILE))
                .max_w(rems(TOOL_TAB_MAX_WIDTH))
                .flex()
                .items_center()
                .gap(rems(5. * STEP))
                .pl_2()
                .pr_1()
                .rounded(rems(TOOL_TAB_RADIUS))
                .text_size(rems(HEADING))
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(ink)
                .when(current && !has_pill, |tab| tab.bg(selected_fill))
                .when(!current, |tab| {
                    tab.hover(move |style| style.bg(hover_fill).text_color(body_ink))
                })
                .child(Icon::empty().path(icon).size(rems(11. * STEP)).flex_none())
                .child(
                    h_flex()
                        .min_w_0()
                        .gap_1()
                        .child(div().min_w_0().truncate().child(label))
                        // Only Changes may show a real changed-item count,
                        // the same number its tool page headlines with.
                        .when(is_scm, |label| {
                            label.when_some(changes_count.clone(), |label, count| {
                                label.child(
                                    div()
                                        .id("right-panel-change-count")
                                        .test_support()
                                        .aria_label(count.clone())
                                        .font_weight(gpui_kit::FontWeight::NORMAL)
                                        .text_color(muted)
                                        .child(count),
                                )
                            })
                        }),
                )
                // The close slot is reserved on every tab whether or not its
                // button is painted, so showing the button never rewraps the
                // strip; the button itself paints on hover or selection.
                .child(
                    div()
                        .id(close_id)
                        .test_support()
                        .flex_shrink_0()
                        .size(rems(TOOL_CLOSE_SLOT))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(rems(TOOL_TAB_RADIUS))
                        .role(gpui_kit::Role::Button)
                        .aria_label(close_tip.clone())
                        .tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(close_tip.clone())
                                .build(window, cx)
                        })
                        .hover(move |style| style.bg(close_hover))
                        .child(
                            div()
                                .invisible()
                                .when(current, |icon| icon.visible())
                                .group_hover(group, |style| style.visible())
                                .child(
                                    Icon::new(IconName::Close)
                                        .size(rems(10. * STEP))
                                        .text_color(muted),
                                ),
                        )
                        // A press on the close button is never the start of a
                        // tab drag.
                        .capture_any_mouse_down({
                            let strip_state = strip_state.clone();
                            move |event, _, cx| {
                                if event.button == MouseButton::Left {
                                    strip_state.update(cx, |state, _| state.drag = None);
                                }
                            }
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click({
                            cx.listener(move |this, event: &gpui_kit::ClickEvent, window, cx| {
                                if window.default_prevented() {
                                    return;
                                }
                                cx.stop_propagation();
                                this.right_panel.last_tab_switch_keyboard = !matches!(
                                    event,
                                    gpui_kit::ClickEvent::Mouse(_) | gpui_kit::ClickEvent::Touch(_)
                                );
                                this.close_right_panel_tab(entry, window, cx);
                            })
                        }),
                )
                .on_click(
                    cx.listener(move |this, event: &gpui_kit::ClickEvent, window, cx| {
                        if window.default_prevented() {
                            return;
                        }
                        let keyboard = !matches!(
                            event,
                            gpui_kit::ClickEvent::Mouse(_) | gpui_kit::ClickEvent::Touch(_)
                        );
                        if !keyboard {
                            this.right_panel_navigation_pointer(window, cx);
                        }
                        let layout = this.tool_layout();
                        if !layout.open || layout.active != entry {
                            this.set_right_panel_tab(entry, window, cx);
                            this.right_panel.last_tab_switch_keyboard = keyboard;
                        }
                    }),
                );
            // Drag visuals. The dragged tab rides the pointer, painted last
            // so it crosses over its neighbours; the tabs it is crossing
            // slide from the slot they rendered last frame to their committed
            // one. Layout positions, not these offsets, own the hit geometry,
            // so the window-level handlers keep working while the pointer
            // travels.
            enum ToolTabVisual {
                Plain,
                Float(gpui_kit::Pixels),
                Slide(gpui_kit::Pixels),
            }
            let visual = match drag.as_ref() {
                Some(drag) if drag.tab == *open => ToolTabVisual::Float(
                    slots
                        .get(slot)
                        .and_then(|bounds| {
                            bounds.map(|b| drag.pointer.x - (b.center().x + offset_x))
                        })
                        .unwrap_or(px(0.)),
                ),
                Some(_) => {
                    let from = rendered_order.iter().position(|other| *other == *open);
                    match from.and_then(|from| match (slots.get(from), slots.get(slot)) {
                        (Some(Some(from)), Some(Some(to))) => Some(from.center().x - to.center().x),
                        _ => None,
                    }) {
                        Some(flip) if flip != px(0.) => ToolTabVisual::Slide(flip),
                        _ => ToolTabVisual::Plain,
                    }
                }
                None => ToolTabVisual::Plain,
            };
            let generation = drag.as_ref().map(|drag| drag.generation).unwrap_or(0);
            match visual {
                ToolTabVisual::Plain => el.into_any_element(),
                ToolTabVisual::Float(offset) => {
                    gpui_kit::deferred(el.relative().left(offset)).into_any_element()
                }
                ToolTabVisual::Slide(flip) => {
                    if crate::ui::motion::is_reduced(cx) {
                        el.into_any_element()
                    } else {
                        el.with_animation(
                            gpui_kit::SharedString::from(format!(
                                "tool-tab-slide-{}-{}",
                                animation_id, generation
                            )),
                            Animation::new(crate::ui::motion::animation_duration_ms(
                                crate::ui::tab_strip::REORDER_SLIDE_MS,
                                cx,
                            ))
                            .with_easing(ease_out_quint()),
                            move |el, delta| el.left(px(flip.as_f32() * (1. - delta))),
                        )
                        .into_any_element()
                    }
                }
            }
        });
        let strip = NavTabs::new("tool-tabs")
            .axis(gpui_kit::Axis::Horizontal)
            // One roving tab stop: focusing this scope then moving on lands
            // on the selected tab, while the scope itself is never a stop.
            .track_focus(&self.right_panel_nav_focus)
            .tab_stop(false)
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .h_full()
            // The header's width is definite, so filling it bounds the scroll
            // viewport: the tabs overflow *inside* the strip instead of the
            // header growing past the panel.
            .flex_1()
            .min_w_0()
            .on_key_down(
                cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape"
                        && this.right_panel_nav_focus.contains_focused(window, cx)
                    {
                        this.leave_right_panel_navigation(window, cx);
                        cx.stop_propagation();
                    }
                    if event.keystroke.key == "w" && event.keystroke.modifiers.control {
                        // The roving stop sits on the selected tab, so
                        // closing it from the keyboard follows the same rule
                        // as the pointer: right neighbour, otherwise left.
                        this.right_panel.last_tab_switch_keyboard = true;
                        this.close_right_panel_tab(this.tool_layout().active, window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .children(pill)
            // Only the tab strip scrolls; the header around it — the fixed
            // `+` included — does not travel with it. The scroll container's
            // own children are the tabs, so the tracked handle addresses each
            // tab by its strip index for reveals and drag geometry.
            .child(
                div()
                    .id("side-panel-tool-scroll")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .overflow_x_scroll()
                    .track_scroll(&state.scroll)
                    .children(tabs)
                    .test_support(),
            )
            .child(gpui_kit::base::ScrollableMask::vertical_wheel(
                &state.scroll,
            ));
        // Remember what this frame rendered so the next can slide changed
        // slots and reveal a changed selection. Written only on change: the
        // write notifies, and an unconditional one would render forever.
        let prev_active = Some(layout.active);
        if state.rendered_order != layout.order
            || strip_state.read(cx).prev_active != prev_active
            || state.pill_prev_active != next_pill_active
            || state.pill_last_rect != next_pill_rect
        {
            strip_state.update(cx, |state, _| {
                state.rendered_order = layout.order.clone();
                state.prev_active = prev_active;
                state.pill_prev_active = next_pill_active;
                state.pill_last_rect = next_pill_rect;
            });
        }
        h_flex()
            .id("side-panel-tool-header")
            .test_support()
            .relative()
            .flex_none()
            .w_full()
            .h(rems(2.625))
            .pl(rems(7. * STEP))
            .pr_2()
            .gap_1()
            .border_b(crate::ui::theme::hairline(window))
            .border_color(divider)
            // Window-level pointer handling for the drag: the pressed tab
            // may leave the strip (and its hitboxes) before the release, so
            // the move/up handling lives here rather than on the tabs.
            .child(
                canvas(|_, _, _| {}, {
                    let strip_state = strip_state.clone();
                    let app = cx.entity().downgrade();
                    move |_bounds, _state, window, _cx| {
                        window.on_mouse_event({
                            let strip_state = strip_state.clone();
                            let app = app.clone();
                            move |event: &MouseMoveEvent, phase, window, cx| {
                                if !phase.capture() {
                                    return;
                                }
                                let Some(app) = app.upgrade() else { return };
                                let state = strip_state.read(cx).clone();
                                let order = &state.rendered_order;
                                let Some(drag) = state.drag.clone() else {
                                    return;
                                };
                                if !drag.started {
                                    let dx = (event.position.x - drag.grab.x).as_f32().abs();
                                    let dy = (event.position.y - drag.grab.y).as_f32().abs();
                                    if dx.max(dy) <= TOOL_DRAG_THRESHOLD {
                                        return;
                                    }
                                    strip_state.update(cx, |state, _| {
                                        if let Some(drag) = state.drag.as_mut() {
                                            drag.pointer = event.position;
                                            drag.started = true;
                                        }
                                    });
                                } else {
                                    strip_state.update(cx, |state, _| {
                                        if let Some(drag) = state.drag.as_mut() {
                                            drag.pointer = event.position;
                                        }
                                    });
                                }
                                // Follow the pointer past the viewport
                                // edges so off-screen tabs stay reachable.
                                let view = state.scroll.bounds();
                                let max = state.scroll.max_offset().x.as_f32();
                                let mut offset = state.scroll.offset();
                                let mut ox = offset.x.as_f32();
                                if event.position.x.as_f32()
                                    > view.right().as_f32() - TOOL_SCROLL_EDGE
                                    && ox > -max
                                {
                                    ox = (ox - TOOL_SCROLL_STEP).max(-max);
                                } else if event.position.x.as_f32()
                                    < view.left().as_f32() + TOOL_SCROLL_EDGE
                                    && ox < 0.
                                {
                                    ox = (ox + TOOL_SCROLL_STEP).min(0.);
                                }
                                if ox != offset.x.as_f32() {
                                    offset.x = px(ox);
                                    state.scroll.set_offset(offset);
                                }
                                // Commit the reorder under the pointer:
                                // the layout is what the strip renders,
                                // so the tabs settle into the preview as
                                // the drag crosses them. The mirror and
                                // config are stored once, on release.
                                let pointer_x = event.position.x - state.scroll.offset().x;
                                let slots: Vec<_> = (0..order.len())
                                    .map(|slot| state.scroll.bounds_for_item(slot))
                                    .collect();
                                let target = strip_target(&slots, order, &drag.tab, pointer_x);
                                if Some(target) != order.iter().position(|open| *open == drag.tab) {
                                    app.update(cx, |this, _cx| {
                                        let mut layout = this.tool_layout();
                                        layout.move_entry(drag.tab, target);
                                        this.right_panel
                                            .tool_layouts
                                            .insert(this.workspace, layout);
                                    });
                                    strip_state.update(cx, |state, _| {
                                        if let Some(drag) = state.drag.as_mut() {
                                            drag.generation += 1;
                                        }
                                    });
                                }
                                window.refresh();
                            }
                        });
                        window.on_mouse_event({
                            let strip_state = strip_state.clone();
                            let app = app.clone();
                            move |event: &MouseUpEvent, phase, window, cx| {
                                if !phase.capture() || event.button != MouseButton::Left {
                                    return;
                                }
                                let drag = strip_state.update(cx, |state, _| state.drag.take());
                                let Some(drag) = drag.filter(|drag| drag.started) else {
                                    return;
                                };
                                // Clear the normal mouse-up state, but don't activate
                                // a tab (or its close control) on drag release.
                                window.prevent_default();
                                if let Some(app) = app.upgrade() {
                                    app.update(cx, |this, cx| {
                                        let mut layout = this.tool_layout();
                                        let state = strip_state.read(cx).clone();
                                        let pointer_x = event.position.x - state.scroll.offset().x;
                                        let slots: Vec<_> = (0..state.rendered_order.len())
                                            .map(|slot| state.scroll.bounds_for_item(slot))
                                            .collect();
                                        let target = strip_target(
                                            &slots,
                                            &state.rendered_order,
                                            &drag.tab,
                                            pointer_x,
                                        );
                                        layout.move_entry(drag.tab, target);
                                        this.store_tool_layout(&layout, cx);
                                    });
                                }
                                window.refresh();
                            }
                        });
                    }
                })
                .absolute()
                .size_full(),
            )
            .child(strip)
            .child(self.tool_add_button(cx))
            .into_any_element()
    }

    /// The real changed-item count for the Context Pane's repository, when
    /// one is known — the only badge a tool tab may carry.
    fn tool_changes_count(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let (host, cwd) = self.scm_pane_target(window, cx)?;
        let root = match self.scm_repo_root(&host, &cwd, cx) {
            crate::ui::scm::panel::RepoLookup::Root(root) => root,
            _ => return None,
        };
        let status = crate::ui::scm::data::status_of(cx, host.id(), &root)?;
        (status.total_entries > 0).then(|| status.total_entries.to_string())
    }

    fn tool_add_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let app = cx.entity().downgrade();
        // The menu builder moves its own copy; the open-state callback keeps
        // this one.
        let menu_app = app.clone();
        Button::new("side-panel-tool-add")
            .icon(Icon::new(IconName::Plus))
            .custom(
                gpui_kit::component::button::ButtonCustomVariant::new(cx)
                    .color(cx.theme().transparent)
                    .foreground(cx.theme().muted_foreground)
                    .hover(cx.theme().foreground.opacity(0.06))
                    .active(cx.theme().foreground.opacity(TOOL_SELECTED_OPACITY)),
            )
            .with_size(px(13. / crate::ui::window_chrome::BUTTON_ICON_SCALE))
            .w(rems(TOOL_TILE))
            .h(rems(TOOL_TILE))
            .rounded(px(TOOL_TAB_RADIUS / STEP))
            .accessibility_label(t(L10nKey::ToolHostAdd))
            .tooltip(t(L10nKey::ToolHostAdd))
            // Built when the menu opens, not when the strip draws. While the
            // menu is up it covers whatever the panel shows — including a
            // native browser surface — so its open state registers with the
            // surface coordinator (#391's first overlay seam; #403 adds the
            // rest).
            .dropdown_menu(move |menu, _window, cx| {
                let mut menu = menu.min_w(px(180.));
                let toolbar = cx.global::<Config>().toolbar;
                // The Browser is one of the host tools: choosing it here
                // shows the tool's page list — a new blank page comes from
                // the list's own New action, not from the menu (#382).
                for (tab, label_key, icon) in TOOL_HOST_TOOLS {
                    if !toolbar.right_panel_tool_visible(tab) {
                        continue;
                    }
                    let app = menu_app.clone();
                    let id = format!("tool-add-{}", tool_name(tab));
                    menu = menu.item(
                        gpui_kit::component::menu::PopupMenuItem::element(move |_, _| {
                            h_flex()
                                .id(id.clone())
                                .test_support()
                                .w_full()
                                .items_center()
                                .gap(px(8.))
                                .child(Icon::empty().path(icon).size(px(14.)))
                                .child(div().child(t(label_key)))
                        })
                        .accessibility_label(t(label_key))
                        .on_click(move |_, window, cx| {
                            if let Some(app) = app.upgrade() {
                                app.update(cx, |this, cx| {
                                    this.set_right_panel_tab(tab, window, cx);
                                });
                            }
                        }),
                    );
                }
                menu
            })
            .on_open_change({
                let app = app.clone();
                move |open, _window, cx| {
                    if let Some(app) = app.upgrade() {
                        app.update(cx, |this, cx| {
                            this.set_surface_cover(
                                crate::ui::surface_coordinator::CoverSource::ToolAddMenu,
                                *open,
                                cx,
                            );
                        });
                    }
                }
            })
    }

    pub(crate) fn panel_search(
        &self,
        input: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.panel_search_with(input, None, cx)
    }

    /// [`Self::panel_search`] with a tile at its far end. The tile sits
    /// inside the same `CONTENT_INSET` as the well, so its edge lines up with
    /// the commit row's above it.
    pub(crate) fn panel_search_with(
        &self,
        input: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
        trailing: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let has_trailing = trailing.is_some();
        // A 28px well on the faint fill, the same shape as the sidebar's
        // search. It is a list-width box — `CONTENT_INSET` from both edges,
        // like a row's hover fill — with its glyph on the text column.
        h_flex()
            .flex_none()
            .items_center()
            .h(px(INFO_ROW_H))
            .px(px(CONTENT_INSET))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(SEARCH_GLYPH_GAP))
                    .h(px(INFO_ROW_H))
                    .px(px(ROW_INSET))
                    .rounded(px(7.))
                    .bg(cx.theme().muted)
                    .child(
                        Icon::new(IconName::Search)
                            .size(px(SEARCH_GLYPH))
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            // A filter with no way out of it but selecting the
                            // text and deleting it is a filter people leave on
                            // and then wonder where their files went. The
                            // button only exists while there is something to
                            // clear, so an empty field still reads as one line
                            // of chrome.
                            .child(Input::new(input).appearance(false).xsmall().cleanable(true)),
                    ),
            )
            .when(has_trailing, |row| row.gap(px(6.)))
            .children(trailing)
            .into_any_element()
    }

    pub(crate) fn panel_scroll(&self, inner: AnyElement, title: AnyElement) -> AnyElement {
        let body = div()
            .id("right-panel-body")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.right_panel.scroll)
            .child(inner);
        v_flex()
            .flex_1()
            .min_h_0()
            .child(title)
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(self.title_bridge.browser_viewport_probe())
                    .child(with_vertical_scrollbar(
                        "right-panel-body-scrollbar",
                        body,
                        &self.right_panel.scroll,
                    )),
            )
            .into_any_element()
    }

    pub(crate) fn panel_empty(
        &self,
        text: &str,
        hint: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .px(px(TEXT_INSET))
            .py(px(4.))
            .gap(px(3.))
            .text_size(rems(TEXT))
            .text_color(muted)
            .child(text.to_string())
            .children(hint.map(|h| {
                div()
                    .text_size(rems(META))
                    .text_color(muted)
                    .child(h.to_string())
            }))
            .into_any_element()
    }

    fn render_panel_info(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let title = self.panel_title(t(L10nKey::PanelInfoTitle), None, None, window, cx);
        let mut rows: Vec<InfoRow> = Vec::new();
        // Which pane the sections below describe, and what can be done with
        // its ports. Worked out once, by the same call the watch uses.
        let ctx = self.pane_forward_ctx(window, cx);
        // Where the `changes` row's counts lead. Same source as the sidebar's.
        let mut diff_target: Option<(lyrel_ui_base::host_ops::HostId, PathBuf)> = None;
        let mut git: Option<crate::ui::scm::status_cache::GitStatus> = None;

        // Which pane the sections describe comes from the canonical Context
        // Pane resolution, the same call the port watch uses below.
        if self.tabs.get(self.tabs.active_index()).is_some() {
            if let Some(leaf) = self.context_pane(window, cx) {
                let view = leaf.read(cx);
                let pane_id = Some(view.pane_id);
                diff_target = view
                    .git_status_cwd()
                    .map(|cwd| (view.host_id(), cwd.to_path_buf()));
                if let Some(cwd) = view.effective_cwd() {
                    let home = view.display_home(cx);
                    // Whether this pane's paths are this machine's decides
                    // both tiles: reveal only means anything on the machine
                    // the file manager can see, and only a local path may be
                    // re-spelled with this OS's separators — a remote one is
                    // already native where it lives.
                    let local = view.local_cwd().is_some();
                    rows.push(InfoRow {
                        label: t(L10nKey::PanelCwd),
                        value: InfoValue::Path(compact_path(&cwd, home.as_deref())),
                        // The compacted `~/…` spelling is for reading; what
                        // goes on the clipboard is the path a shell can use.
                        copy: Some(match local {
                            true => lyrel_ui_base::path_display::native_separators(&cwd)
                                .display()
                                .to_string(),
                            false => cwd.display().to_string(),
                        }),
                        reveal: local.then(|| cwd.clone()),
                    });
                }
                // A pane on the default shell runs whatever the server picked,
                // which is not always the login shell the inventory names: a
                // server started from bash spawns bash. The process at the root
                // of the pane's tree is the shell itself, so it has the say
                // once the tree is in.
                let root = self
                    .procs(pane_id)
                    .and_then(|p| p.procs.first())
                    .filter(|p| p.depth == 0)
                    .map(|p| p.name.trim_start_matches('-').to_string())
                    .filter(|name| !name.is_empty());
                let shell = if view.ssh_spec().is_some() {
                    // Native SSH does not report the remote login shell, but
                    // the root of the remote process tree is that shell. The
                    // local default (e.g. PowerShell) is not a remote fact.
                    root.unwrap_or_else(|| EMPTY.to_string())
                } else {
                    match view.shell_spec().map(|s| s.program.clone()) {
                        Some(program) => crate::core::shells::default_shell_name(Some(&program)),
                        None => root.unwrap_or_else(|| self.default_shell_label(cx)),
                    }
                };
                rows.push(InfoRow::text(t(L10nKey::PanelShell), shell));
                if let Some(ssh) = view.ssh_spec() {
                    rows.push(InfoRow::text(t(L10nKey::PanelSsh), ssh.host.clone()).copyable());
                }
                // Only where there is a network between here and the shell. On
                // a pane of this machine's own the row would be reporting the
                // round trip to a Unix socket, which is a number with nothing
                // to compare it against.
                if self.right_panel.link_host.is_some() {
                    rows.push(InfoRow::text(
                        t(L10nKey::PanelLatency),
                        // A link whose first ping has not come back yet,
                        // rather than one measured at zero. The dash is the
                        // table's empty cell, the same one a clean working
                        // tree gets.
                        self.right_panel
                            .link_rtt
                            .map(format_rtt)
                            .unwrap_or_else(|| EMPTY.to_string()),
                    ));
                }
                git = view.git_status(cx);
            }
            // Read off the same pane the rows above describe, rather than off
            // `Tab::git_status`, which resolves a split tab to its *first* leaf
            // while `detail_pane` resolves it to the *last focused* one. The
            // two agreed while the row was inert text; now that the counts open
            // a diff, disagreeing means a click that opens a repository other
            // than the one whose numbers were clicked.
            if let Some(git) = git {
                rows.push(InfoRow::text(t(L10nKey::PanelBranch), git.branch.clone()).copyable());
                rows.push(InfoRow {
                    label: t(L10nKey::PanelChangesRow),
                    value: InfoValue::Diff {
                        added: git.added,
                        removed: git.removed,
                        // A clean tree has no diff to open, so the row keeps
                        // its place in the table but stops being a button.
                        open: (git.added > 0 || git.removed > 0)
                            .then_some(diff_target.clone())
                            .flatten(),
                    },
                    copy: None,
                    reveal: None,
                });
            }
        }

        if rows.is_empty() {
            return self.panel_scroll(
                self.panel_empty(
                    t(L10nKey::PanelNoSession),
                    Some(t(L10nKey::PanelNoSessionHint)),
                    cx,
                ),
                title,
            );
        }

        let label_w = info_label_column(&rows, window, cx);
        // Rows pad themselves in to `TEXT_INSET`, so their hover fill bleeds
        // past the text on both sides — the geometry the Source Control tab's
        // rows are on, one tab over.
        let mut list = v_flex().px(px(CONTENT_INSET));
        for (i, row) in rows.into_iter().enumerate() {
            list = list.child(self.info_row(i, row, label_w, cx));
        }

        let inner = v_flex()
            .pb(px(SECTION_GAP))
            .gap(px(SECTION_GAP))
            .child(
                v_flex()
                    .child(self.panel_subtitle(t(L10nKey::PanelSessionSubtitle), None, cx))
                    .child(list),
            )
            // The process tree lives in the Activity Monitor now (#371);
            // Info keeps its Session and Ports sections.
            .children(self.ports_section(ctx.as_ref(), cx))
            .into_any_element();
        self.panel_scroll(inner, title)
    }

    /// One label/value line, with whatever it can do revealed on hover.
    ///
    /// The two cwd buttons used to sit in a strip of their own under the whole
    /// table, unlabelled, four rows below the path they acted on and closer to
    /// the Processes heading than to it — "copy" and "open" with no stated
    /// object. Hanging them off the row they belong to is what makes them
    /// answerable, and it buys the panel the hover feedback it had none of.
    fn info_row(
        &self,
        i: usize,
        row: InfoRow,
        label_w: gpui_kit::Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().sidebar;
        let mono = cx.theme().mono_font_family.clone();
        let id = gpui_kit::SharedString::from(format!("panel-info-row-{i}"));
        let interactive = row.interactive();
        let tiles_wide = usize::from(row.reveal.is_some()) + usize::from(row.copy.is_some());
        // "Copy" is honest on a branch or a host, but on the working directory
        // it is the file tree's *Copy Path*, and the two live a right-click
        // apart from each other. Say the same words for the same act.
        let copy_label = match row.value {
            InfoValue::Path(_) => t(L10nKey::FileTreeContextCopyPath),
            _ => t(L10nKey::CmdCopy),
        };

        // "cwd, /tmp/project": the row as one line. The path drawn is split
        // and may be elided; this is the whole of it.
        let a11y_name = format!(
            "{}, {}",
            row.label,
            match &row.value {
                InfoValue::Text(v) | InfoValue::Path(v) => v.clone(),
                InfoValue::Diff { added, removed, .. } => format!("+{added} −{removed}"),
            }
        );
        let value = match row.value {
            // A path identifies a pane by its last segment, and plain
            // truncation eats exactly that: a deep checkout read
            // "/private/tmp/claude-501…" and told you nothing. Let the head
            // absorb the shrinking so the leaf survives, the way a file
            // manager shows a path.
            InfoValue::Path(v) => {
                let (head, leaf) = lyrel_ui_base::path_display::split_path_leaf(&v);
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .text_size(rems(TEXT))
                    .text_color(cx.theme().foreground)
                    .child(
                        div()
                            .min_w_0()
                            .flex_shrink(999.)
                            .truncate()
                            .text_color(cx.theme().muted_foreground)
                            .child(head),
                    )
                    .child(div().min_w_0().flex_shrink(1.).truncate().child(leaf))
                    .into_any_element()
            }
            InfoValue::Text(v) => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(rems(TEXT))
                .text_color(cx.theme().foreground)
                .child(v)
                .into_any_element(),
            InfoValue::Diff {
                added,
                removed,
                open,
            } => {
                let clean = added == 0 && removed == 0;
                // Sized to the two numbers, not to the row: `flex_1` here made
                // the whole rest of the line a button, so a click on the empty
                // half of the row opened the overlay and a pointer crossing it
                // underlined counts it was nowhere near. The slack belongs to
                // the value slot around this, which is what holds it.
                let counts = h_flex()
                    .flex_none()
                    .items_baseline()
                    .gap(px(6.))
                    .text_size(rems(TEXT_MONO))
                    .font_family(mono.clone())
                    // A clean tree said "+0 −0", which is two numbers to read
                    // before learning there was nothing to read. The dash is
                    // the table convention for an empty cell, and it needs no
                    // translating.
                    .when(clean, |this| {
                        this.child(
                            div()
                                .text_color(cx.theme().muted_foreground)
                                .child(EMPTY.to_string()),
                        )
                    })
                    .when(added > 0, |this| {
                        this.child(
                            div()
                                .text_color(cx.theme().success)
                                .child(format!("+{added}")),
                        )
                    })
                    .when(removed > 0, |this| {
                        this.child(
                            div()
                                .text_color(cx.theme().danger)
                                .child(format!("−{removed}")),
                        )
                    });
                match open {
                    // The row's hover fill says the line reacts; the underline
                    // says where the button inside it starts — the same pair
                    // the sidebar's counts wear.
                    Some((host, cwd)) => counts
                        .id(("panel-info-diff", i))
                        .cursor_pointer()
                        .hover(|s| s.underline())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.toggle_diff_overlay(host, cwd.clone(), window, cx);
                        }))
                        .into_any_element(),
                    None => counts.into_any_element(),
                }
            }
        };

        // The strip is opaque and pinned to the row's right edge, so whatever
        // sits under it is unreadable for as long as the pointer is on the row
        // — and on the working-directory row what sits there is the leaf, the
        // one segment the head-first elision exists to keep. Hold that much
        // width back from the value for good rather than only while hovered:
        // taking it on hover would re-elide the path under the pointer, which
        // is the pixel-shifting the strip is absolutely positioned to avoid.
        let value = h_flex()
            .flex_1()
            .min_w_0()
            .items_baseline()
            .when(tiles_wide > 0, |this| {
                this.pr(px(tiles_wide as f32 * (TILE_SIZE_XS + 1.) + 4.))
            })
            .child(value);

        let mut tiles = action_strip(&id, sf.hover);
        let mut has_tiles = false;
        if let Some(cwd) = row.reveal {
            has_tiles = true;
            tiles = tiles.child(
                self.info_tile(
                    "panel-info-reveal",
                    IconName::FolderOpen,
                    reveal_label(),
                    cx,
                )
                .on_click(move |_, _window, cx| {
                    cx.reveal_path(&lyrel_ui_base::path_display::native_separators(&cwd))
                }),
            );
        }
        if let Some(text) = row.copy {
            has_tiles = true;
            tiles = tiles.child(
                self.info_tile(("panel-info-copy", i), IconName::Copy, copy_label, cx)
                    .on_click(move |_, _window, cx| {
                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.clone()));
                    }),
            );
        }
        // A row with nothing to reveal gets no strip at all, rather than an
        // empty one carrying a hover subscription for a set of buttons that
        // does not exist.
        let actions = has_tiles.then_some(tiles);

        h_flex()
            .id(id.clone())
            .test_support()
            .role(gpui_kit::Role::Label)
            .aria_label(a11y_name)
            .group(id)
            .relative()
            .items_center()
            .gap(px(INFO_LABEL_GAP))
            .h(px(INFO_ROW_H))
            .px(px(ROW_INSET))
            .rounded(ROW_FILL_RADIUS)
            .text_size(rems(TEXT))
            // Only rows that can do something light up, so the fill is never a
            // promise the row cannot keep.
            .when(interactive, |this| {
                this.hover(|s| s.bg(gpui_kit::rgb(sf.hover)))
            })
            .child(
                div()
                    .flex_none()
                    .w(label_w)
                    .text_size(rems(TEXT))
                    .whitespace_nowrap()
                    .text_color(cx.theme().muted_foreground)
                    .child(row.label),
            )
            .child(value)
            .children(actions)
            .into_any_element()
    }

    /// The tile an Info row's hover strip is made of — the [`TILE_SIZE_XS`]
    /// box the Source Control rows use, because three `TILE_SIZE_SM` squares
    /// would eat a quarter of the width a path has to live in.
    fn info_tile(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        icon: IconName,
        tooltip: &'static str,
        cx: &mut Context<Self>,
    ) -> Button {
        crate::ui::window_chrome::chrome_tile_sized(
            Button::new(id).icon(Icon::new(icon)),
            TILE_SIZE_XS,
            TILE_GLYPH_XS,
            false,
            cx,
        )
        .rounded(px(4.))
        .tooltip(tooltip)
    }

    /// A section heading of the Info tab: a 28px row, the label a half step
    /// under captions, medium and muted. Sections are told apart by the space
    /// between them, not by rules, so there is no divider to ask for.
    pub(crate) fn panel_subtitle(
        &self,
        text: &str,
        trailing: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        h_flex()
            .flex_none()
            .h(px(INFO_ROW_H))
            .items_center()
            .justify_between()
            .pl(px(TEXT_INSET))
            .pr(px(if trailing.is_some() {
                TEXT_INSET - HEADING_TILE_OUTDENT
            } else {
                TEXT_INSET
            }))
            .child(
                // Weight and ink, not capitals, set a compact heading apart.
                div()
                    .text_size(rems(HEADING))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(cx.theme().muted_foreground)
                    .child(text.to_string()),
            )
            .when_some(trailing, |this, t| this.child(t))
            .into_any_element()
    }

    /// The ports this pane is serving, and what it takes to reach them.
    ///
    /// One list, not two. Ports and forwards used to be separate sections, so
    /// a remote :3000 and the forward that reaches :3000 sat under different
    /// headings with nothing saying they were the same thing — and the ports
    /// half offered no way to build the forward the other half was for. A row
    /// is a port here, and the forward, when there is one, is where that row
    /// says it comes out.
    fn ports_section(
        &self,
        ctx: Option<&PaneForwardCtx>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ctx = ctx?;
        let pane_id = ctx.pane_id;
        use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
        // No answer yet for this pane defaults to a probe that is fine, not a
        // broken one: the panel has nothing to doubt until it has been told
        // something.
        let (ports, probe) = self
            .procs(Some(pane_id))
            .map(|p| (p.ports.clone(), p.probe.clone()))
            .unwrap_or_default();
        let forwards: Vec<ManagedForward> = self
            .loopback_panel
            .managed()
            .iter()
            .filter(|m| m.pane_id == pane_id)
            .cloned()
            .collect();
        let form_open = self.loopback_panel.is_open_for(pane_id);
        // A pane that cannot hold a forward and is serving nothing has no
        // section: the heading alone would be an empty promise.
        //
        // Unless the reason it is serving nothing is that nobody managed to
        // look. Then the heading and one muted line under it are the only
        // place the panel can admit it does not know, and a silently absent
        // section is the bug (#731): someone whose server is plainly up reads
        // the missing section as lyrel saying there is no server.
        if ports.is_empty() && forwards.is_empty() && ctx.route.is_none() && probe.is_ok() {
            return None;
        }

        let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().sidebar;
        let mono = cx.theme().mono_font_family.clone();
        let openable = ctx.port_route != crate::legacy_terminal::view::PortRoute::Blocked;
        let mut list = v_flex().px(px(CONTENT_INSET)).py(px(1.));
        // Which forwards a port row has already accounted for; whatever is
        // left over gets a row of its own below.
        let mut paired: Vec<u64> = Vec::new();

        for (i, p) in ports.iter().enumerate() {
            let forward = forwards.iter().find(|m| forwards_port(m, p.port));
            if let Some(f) = forward {
                paired.push(f.id);
            }
            // What a click and a copy are about: the address that works from
            // here. Once a forward exists that is the local end of it, not the
            // far side's own spelling of the port.
            let here = forward.map(|f| f.bind_port);
            let authority = here
                .map(|local| format!("127.0.0.1:{local}"))
                .unwrap_or_else(|| p.authority());
            // Keyed by the row, not by the port: `listening_ports` drops a
            // duplicate only when the port *and* the pid match, so a
            // pre-forking server — nginx, gunicorn, a node cluster — puts one
            // row per worker on screen, all on port 8000. Sharing an id makes
            // gpui hand them one interactive state between them, and a click on
            // the last row lights up the tooltip and the pressed fill on all
            // the others.
            let id = gpui_kit::SharedString::from(format!("panel-port-{}-{}", p.port, p.pid));
            let mut tiles_wide = 1;
            let mut actions = action_strip(&id, sf.hover);
            if openable {
                tiles_wide += 1;
                let port = p.port;
                let direct = p.authority();
                // A managed remote Workspace opens the preview in the Side
                // Panel, bound to its Host (#392). A socket pinned to one
                // specific interface is not a loopback forward target, so it
                // keeps the existing system-browser path.
                let preview_host = ctx
                    .remote_ref
                    .clone()
                    .filter(|_| lyrel_core::daemon::protocol::PortEntry::reaches_loopback(&p.addr));
                actions = actions.child(
                    self.info_tile(
                        ("panel-port-open", i),
                        IconName::Globe,
                        t(L10nKey::PanelOpenInBrowser),
                        cx,
                    )
                    .on_click(cx.listener(
                        move |this, ev: &gpui_kit::ClickEvent, _window, cx| {
                            this.open_pane_port(
                                port,
                                direct.clone(),
                                preview_host.clone(),
                                if ev.modifiers().shift {
                                    lyrel_ui_base::web_preview::WebOpenDestination::SystemBrowser
                                } else {
                                    lyrel_ui_base::web_preview::WebOpenDestination::Browser
                                },
                                cx,
                            )
                        },
                    )),
                );
            }
            actions = actions.child(
                self.info_tile(
                    ("panel-port-copy", i),
                    IconName::Copy,
                    t(L10nKey::CmdCopy),
                    cx,
                )
                .on_click({
                    let authority = authority.clone();
                    move |_, _window, cx| {
                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                            authority.clone(),
                        ));
                    }
                }),
            );
            if let Some(f) = forward {
                tiles_wide += 2;
                let forward_id = f.id;
                // Switched off, the forward stops speaking for this row and
                // comes out as a row of its own with the switch to turn it
                // back on.
                actions = actions.child(
                    crate::ui::window_chrome::chrome_tile_sized(
                        Button::new(("panel-port-switch-off", i))
                            .icon(Icon::empty().path("icons/power.svg")),
                        TILE_SIZE_XS,
                        TILE_GLYPH_XS,
                        false,
                        cx,
                    )
                    .rounded(px(4.))
                    .tooltip(t(L10nKey::ForwardTooltipTurnOff))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_managed_forward_enabled(pane_id, forward_id, false, window, cx)
                    })),
                );
                actions = actions.child(
                    self.info_tile(
                        ("panel-port-unforward", i),
                        IconName::Close,
                        t(L10nKey::ForwardTooltipRemove),
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.remove_managed_forward(pane_id, forward_id, cx)
                    })),
                );
            }
            let context_preview_host = ctx
                .remote_ref
                .clone()
                .filter(|_| lyrel_core::daemon::protocol::PortEntry::reaches_loopback(&p.addr));
            let context_direct = p.authority();
            let context_port = p.port;
            let context_authority = authority.clone();
            let app = cx.entity().downgrade();
            list = list.child(
                h_flex()
                    .id(id.clone())
                    .test_support()
                    .group(id)
                    .relative()
                    .items_center()
                    .gap(px(8.))
                    .h(px(PROC_ROW_H))
                    .px(px(ROW_INSET))
                    .rounded(ROW_FILL_RADIUS)
                    .hover(|s| s.bg(gpui_kit::rgb(sf.hover)))
                    .child(info_chip(
                        &p.port.to_string(),
                        cx.theme().accent,
                        cx.theme().foreground,
                        &mono,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            // Room held back for the strip, so the process name
                            // ends where the buttons begin instead of under
                            // them. Same reservation the Info rows make.
                            .pr(px(tiles_wide as f32 * (TILE_SIZE_XS + 1.) + 4.))
                            .text_size(rems(TEXT_MONO))
                            .font_family(mono.clone())
                            .text_color(cx.theme().muted_foreground)
                            .child(p.name.clone()),
                    )
                    // Where the port comes out on this machine. Just the
                    // number: the host is always this machine's loopback, and
                    // spelling it out on every row would bury the one part
                    // that differs.
                    .children(here.map(|local| {
                        div()
                            .flex_none()
                            .text_size(rems(META_MONO))
                            .font_family(mono.clone())
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("→ :{local}"))
                    }))
                    .child(actions)
                    .context_menu(move |mut menu, _window, _cx| {
                        if openable {
                            let app_browser = app.clone();
                            let direct_browser = context_direct.clone();
                            let host_browser = context_preview_host.clone();
                            let app_system = app.clone();
                            let direct_system = context_direct.clone();
                            let host_system = context_preview_host.clone();
                            menu = menu
                                .item(PopupMenuItem::new(t(L10nKey::PanelOpenInBrowser)).on_click(
                                    move |_, _window, cx| {
                                        let _ = app_browser.update(cx, |this, cx| {
                                            this.open_pane_port(
                                                context_port,
                                                direct_browser.clone(),
                                                host_browser.clone(),
                                                lyrel_ui_base::web_preview::WebOpenDestination::Browser,
                                                cx,
                                            );
                                        });
                                    },
                                ))
                                .item(PopupMenuItem::new(t(L10nKey::BrowserOpenExternal)).on_click(
                                    move |_, _window, cx| {
                                        let _ = app_system.update(cx, |this, cx| {
                                            this.open_pane_port(
                                                context_port,
                                                direct_system.clone(),
                                                host_system.clone(),
                                                lyrel_ui_base::web_preview::WebOpenDestination::SystemBrowser,
                                                cx,
                                            );
                                        });
                                    },
                                ))
                                .separator();
                        }
                        let authority = context_authority.clone();
                        menu.item(PopupMenuItem::new(t(L10nKey::CmdCopy)).on_click(
                            move |_, _window, cx| {
                                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                                    authority.clone(),
                                ));
                            },
                        ))
                    }),
            );
        }

        // Forwards no port row spoke for: the remote and dynamic ones, and any
        // local forward pointed somewhere this pane is not itself serving.
        for forward in forwards.iter().filter(|m| !paired.contains(&m.id)) {
            list = list.child(self.forward_row(forward, &mono, cx));
        }

        let add = ctx.route.is_some().then(|| {
            crate::ui::window_chrome::chrome_tile_sized(
                Button::new(("ssh-forward-add-toggle", pane_id))
                    .icon(Icon::empty().path("icons/plus.svg"))
                    .aria_expanded(form_open),
                HEADING_TILE,
                HEADING_TILE_GLYPH,
                form_open,
                cx,
            )
            .rounded(px(5.))
            .tooltip(if form_open {
                t(L10nKey::Cancel)
            } else {
                t(L10nKey::ForwardTooltipAdd)
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.toggle_managed_forward_form(pane_id, window, cx)
            }))
            .into_any_element()
        });

        Some(
            v_flex()
                .child(self.panel_subtitle(t(L10nKey::PanelPortsSubtitle), add, cx))
                .when(
                    ports.is_empty() && forwards.is_empty() && !form_open,
                    |this| {
                        // "Nothing is listening" and "nobody could tell us"
                        // look identical on screen unless the panel says which
                        // one it means — and every one of the second kind is a
                        // fixable thing: a far end running a server too old to
                        // answer, a probe that could not be run at all, a
                        // server started under `sudo` whose sockets this user
                        // is not allowed to see. Still one muted line in the
                        // place the word "None" would have gone; the panel is
                        // reporting what it knows, not raising an alarm.
                        let key = match (self.right_panel.procs_unsupported, &probe) {
                            (true, _) => L10nKey::PanelPortsUnsupported,
                            (false, PortProbe::Unavailable(_)) => L10nKey::PanelPortsProbeFailed,
                            (false, PortProbe::Restricted) => L10nKey::PanelPortsRestricted,
                            (false, PortProbe::Ok) => L10nKey::PanelPortsEmpty,
                        };
                        this.child(
                            div()
                                .px(px(TEXT_INSET))
                                .min_h(px(PROC_ROW_H))
                                .flex()
                                .items_center()
                                .text_size(rems(TEXT))
                                .text_color(cx.theme().muted_foreground)
                                .child(t(key)),
                        )
                    },
                )
                .child(list)
                .when(form_open, |this| this.child(self.forward_form(pane_id, cx)))
                .into_any_element(),
        )
    }

    /// Open one of this pane's ports in a browser, building the forward it
    /// needs first when it needs one.
    ///
    /// The forward is the part the user should not have to think about: they
    /// asked to see :3000, and where :3000 has to be tunnelled to be seen,
    /// that is this function's problem and not theirs.
    pub(crate) fn open_pane_port(
        &mut self,
        port: u16,
        direct_authority: String,
        preview_host: Option<lyrel_core::core::session::RemoteRef>,
        destination: lyrel_ui_base::web_preview::WebOpenDestination,
        cx: &mut Context<Self>,
    ) {
        use crate::legacy_terminal::view::PortRoute;
        use lyrel_ui_base::web_preview::WebOpenDestination;
        match self.right_panel.port_route {
            PortRoute::Blocked => {}
            PortRoute::Direct => {
                let url = format!("http://{direct_authority}");
                match destination {
                    WebOpenDestination::Browser => self.open_web_page(&url, None, cx),
                    WebOpenDestination::SystemBrowser => cx.open_url(&url),
                }
            }
            PortRoute::Forward => {
                match destination {
                    WebOpenDestination::Browser => {
                        // A managed remote Workspace previews the page in the Side
                        // Panel, bound to its Host: the original `localhost:port`
                        // address stays the page's identity and the browser verifies
                        // the forward before load and external open (#392).
                        if let Some(host) = preview_host {
                            self.open_web_page(&format!("http://localhost:{port}"), Some(host), cx);
                            return;
                        }
                        if let Some(f) = self
                            .loopback_panel
                            .managed()
                            .iter()
                            .find(|m| forwards_port(m, port))
                        {
                            self.open_web_page(
                                &format!("http://127.0.0.1:{}", f.bind_port),
                                None,
                                cx,
                            );
                            return;
                        }
                    }
                    WebOpenDestination::SystemBrowser => {
                        if let Some(f) = self
                            .loopback_panel
                            .managed()
                            .iter()
                            .find(|m| forwards_port(m, port))
                        {
                            cx.open_url(&format!("http://127.0.0.1:{}", f.bind_port));
                            return;
                        }
                        if let Some(host) = preview_host {
                            self.open_url_in_system_browser(
                                &format!("http://localhost:{port}"),
                                Some(host),
                                cx,
                            );
                            return;
                        }
                    }
                }
                let Some(route) = self.right_panel.procs_forwards.clone() else {
                    return;
                };
                let owner = route.owner_key();
                cx.spawn(async move |this, cx| {
                    let built = cx
                        .background_executor()
                        .spawn(async move {
                            crate::legacy_terminal::forward_client::ForwardClient::ensure_loopback(
                                &route,
                                "127.0.0.1",
                                port,
                            )
                        })
                        .await;
                    let _ = this.update_in(cx, |app, window, cx| match built {
                        Ok(f) => {
                            // Claimed, so the watch does not offer this port a
                            // second time after the user has just opened it.
                            app.right_panel
                                .auto_forwarded
                                .entry(owner)
                                .or_default()
                                .insert(port);
                            let url = format!("http://127.0.0.1:{}", f.local_port);
                            match destination {
                                WebOpenDestination::Browser => app.open_web_page(&url, None, cx),
                                WebOpenDestination::SystemBrowser => cx.open_url(&url),
                            }
                            if let Some(pane_id) = app.right_panel.procs_pane {
                                app.refresh_managed_forwards(pane_id, cx);
                            }
                        }
                        Err(e) => window.notify_app(
                            lyrel_ui_base::host_ops::failure(
                                t_fmt(
                                    L10nKey::LoopbackForwardFailed,
                                    &[("port", &port.to_string()), ("error", &e.to_string())],
                                ),
                                &e,
                            ),
                            cx,
                        ),
                    });
                })
                .detach();
            }
        }
    }

    fn procs(&self, pane_id: Option<u64>) -> Option<&PaneProcs> {
        (pane_id.is_some() && self.right_panel.procs_pane == pane_id)
            .then_some(self.right_panel.procs.as_ref())?
    }

    /// What the Ports and Forwards sections are describing: which pane, how
    /// forward requests about it reach a daemon, and whether the loopback
    /// ports it is serving can be opened from this machine.
    ///
    /// One answer for both readers. The panel draws from it and the watch polls
    /// from it, and when they were each working it out for themselves the panel
    /// could offer to open a port the watch had already given up on.
    pub(crate) fn pane_forward_ctx(
        &self,
        window: &Window,
        cx: &gpui_kit::App,
    ) -> Option<PaneForwardCtx> {
        let leaf = self.context_pane(window, cx)?;
        let view = leaf.read(cx);
        // A pane holds managed forwards once it has somewhere to hold them:
        // a live native-ssh connection, or the workspace's shared one.
        let connected_ssh = view
            .remote_context()
            .is_some_and(|c| c.kind == crate::daemon::protocol::RemoteKind::NativeSsh)
            && matches!(
                view.ssh_phase(),
                Some(crate::daemon::protocol::SshPhase::Connected)
            );
        Some(PaneForwardCtx {
            pane_id: view.pane_id,
            route: (connected_ssh || view.workspace().is_some()).then(|| view.forward_route()),
            port_route: view.port_route(cx),
            host: (!view.host_id().is_local())
                .then(|| view.host(cx))
                .flatten(),
            remote_ref: view.workspace().and_then(|workspace| {
                lyrel_ui_base::session::WorkspaceStore::remote_ref(cx, workspace.workspace)
            }),
        })
    }

    /// Point the port watch at whatever pane is in front, once a frame.
    ///
    /// Driven from the app's own render rather than the panel's: the watch has
    /// to run with the panel shut, which is exactly when a new port appearing
    /// is worth saying something about.
    pub(crate) fn sync_port_watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ctx = self.pane_forward_ctx(window, cx);
        self.right_panel.port_route = ctx
            .as_ref()
            .map_or(crate::legacy_terminal::view::PortRoute::Blocked, |c| c.port_route);
        let pane_id = ctx.as_ref().map(|c| c.pane_id);
        let host = ctx.as_ref().and_then(|c| c.host.clone());
        let route = ctx.and_then(|c| c.route);
        self.sync_procs(pane_id, route, host, cx);
    }

    /// Whether the process/port poll should run at all this round.
    ///
    /// The snapshot feeds two readers — Info's Ports section and the
    /// Activity Monitor's process tree — so the poll runs while either tool
    /// is on screen, not only for the tab that happened to open it.
    fn procs_wanted(&self) -> bool {
        (self.right_panel_visible
            && matches!(
                self.right_panel_tab,
                RightPanelTab::Info | RightPanelTab::Monitor
            ))
            || self.watching_ports()
    }

    /// Whether the poll has to keep going with the panel closed: on a pane
    /// whose ports need forwarding, noticing a new listener *is* the feature,
    /// and a shut panel is not a reason to stop looking.
    fn watching_ports(&self) -> bool {
        self.right_panel.port_route == crate::legacy_terminal::view::PortRoute::Forward
            && self.right_panel.procs_forwards.is_some()
    }

    /// Forward the loopback ports this poll saw for the first time, and say so.
    ///
    /// Once per port, not once per poll: a forward the user then deletes stays
    /// deleted. Only ports bound somewhere this machine could reach through the
    /// tunnel — a listener pinned to one of the far host's own interfaces is a
    /// different service, and guessing at it would build a forward to nothing.
    fn auto_forward_ports(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.watching_ports() {
            return;
        }
        let Some(route) = self.right_panel.procs_forwards.clone() else {
            return;
        };
        // Read out before the ledger is touched: the ports are behind the same
        // borrow the `seen` entry needs.
        let listening: Vec<u16> = match self.right_panel.procs.as_ref() {
            Some(procs) => procs
                .ports
                .iter()
                .filter(|p| crate::daemon::protocol::PortEntry::reaches_loopback(&p.addr))
                .map(|p| p.port)
                .collect(),
            None => return,
        };
        let owner = route.owner_key();
        let seen = self.right_panel.auto_forwarded.entry(owner).or_default();
        let mut fresh: Vec<u16> = Vec::new();
        for port in listening {
            if fresh.len() >= AUTO_FORWARD_BURST {
                break;
            }
            // Two rows may name one port — a pre-forking server puts one per
            // worker on screen — and they want one forward between them.
            if seen.contains(&port) || fresh.contains(&port) {
                continue;
            }
            fresh.push(port);
        }
        if fresh.is_empty() {
            return;
        }
        let origin = match owner {
            crate::legacy_terminal::route::ForwardOwnerKey::Pane(pane) => {
                lyrel_core::core::pane_sidecar::ScopedPane::client_local(pane)
            }
            crate::legacy_terminal::route::ForwardOwnerKey::Workspace(_) => {
                let Some(pane) = self.right_panel.procs_pane else {
                    return;
                };
                lyrel_core::core::pane_sidecar::ScopedPane::workspace(pane)
            }
        };
        // Claimed before the request goes out, so the next poll — two seconds
        // away, and this round trip crosses a network — does not ask again.
        seen.extend(fresh.iter().copied());
        let source = self.notification_source_for_pane(Some(origin), window, cx);
        cx.spawn(async move |this, cx| {
            let built = cx
                .background_executor()
                .spawn(async move {
                    fresh
                        .into_iter()
                        .map(|port| {
                            let local =
                                crate::legacy_terminal::forward_client::ForwardClient::ensure_loopback(
                                    &route,
                                    "127.0.0.1",
                                    port,
                                )
                                .map(|f| f.local_port);
                            (port, local)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update_in(cx, |app, window, cx| {
                for (port, local) in built {
                    match local {
                        Ok(local) => window.notify_app(
                            crate::ui::notification_history::Notification::info(t_fmt(
                                L10nKey::PortAutoForwarded,
                                &[("port", &port.to_string()), ("local", &local.to_string())],
                            ))
                            .source(source.clone()),
                            cx,
                        ),
                        Err(e) => {
                            // Usually a connection that is not up yet. Let the
                            // next poll try again rather than writing the port
                            // off for the life of the pane.
                            log::debug!("could not auto-forward :{port}: {e}");
                            if let Some(seen) = app.right_panel.auto_forwarded.get_mut(&owner) {
                                seen.remove(&port);
                            }
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn sync_procs(
        &mut self,
        pane_id: Option<u64>,
        forwards: Option<crate::legacy_terminal::route::ForwardRoute>,
        host: Option<lyrel_ui_base::host_ops::SharedHost>,
        cx: &mut Context<Self>,
    ) {
        let Some(pane_id) = pane_id else {
            // No context pane at all: nobody owns a tree. Retire the watch
            // instead of polling a stale pane forever, and drop the snapshot
            // with it — a later pane must not open on another pane's list.
            if self.right_panel.procs_pane.is_some()
                || self.right_panel.procs_host.is_some()
                || self.right_panel.procs.is_some()
            {
                self.right_panel.procs_pane = None;
                self.right_panel.procs = None;
                self.right_panel.procs_host = None;
                self.right_panel.procs_host_key = None;
                self.loopback_panel.clear_panel();
                self.right_panel.procs_gen += 1;
                self.right_panel.procs_loading = false;
                self.right_panel.procs_unsupported = false;
                self.monitor.reset_branches();
            }
            return;
        };
        self.right_panel.procs_forwards = forwards.clone();
        self.right_panel.procs_host = host.clone();
        // The host instance, not just its id: after a reconnect the registry
        // holds a replacement serving the same pane id, and an answer fetched
        // by the old instance must not land on the new one's tree. The
        // generation bump retires anything already in flight.
        let host_key = host
            .as_ref()
            .map(|host| std::sync::Arc::as_ptr(host) as *const u8 as usize);
        // Per host, not per pane — see `link_host`. A pane of this machine's
        // own has no host at all, which is what clears the section rather than
        // leaving the last remote pane's numbers under a local one.
        let link_host = host.as_ref().map(|h| h.id());
        if self.right_panel.link_host != link_host {
            self.right_panel.link_host = link_host;
            self.right_panel.link_rtt = None;
        }
        if self.right_panel.procs_pane != Some(pane_id)
            || self.right_panel.procs_host_key != host_key
        {
            self.right_panel.procs_pane = Some(pane_id);
            self.right_panel.procs_host_key = host_key;
            self.right_panel.procs = None;
            self.loopback_panel.clear_panel();
            self.right_panel.procs_gen += 1;
            self.right_panel.procs_loading = false;
            self.right_panel.procs_unsupported = false;
            // The Activity Monitor's expansion and selection belong to one
            // owner — pane and host instance together; either changing starts
            // folded at the new Shell root.
            self.monitor.pane_changed(pane_id);
            self.monitor.reset_branches();
        }
        // Asked before the first query as well as before every later one. This
        // used to be reached only from the Info panel's own render, where the
        // panel being open was implied; driven from the app's render it is not,
        // and starting a round trip per frame for a pane nobody is watching is
        // both wasted IPC and, under a test executor, a queue that never
        // empties.
        if !self.right_panel.procs_loading && self.procs_wanted() {
            self.right_panel.procs_loading = true;
            // A new chain follows a gap — the panel was shut, or the pane
            // changed — and a CPU% across the gap would be its long average
            // shown as if it were now. A dash for one round is honest.
            self.right_panel.cpu = Default::default();
            let generation = self.right_panel.procs_gen;
            self.spawn_procs_query(pane_id, generation, forwards, host, cx);
        }
    }

    fn spawn_procs_query(
        &mut self,
        pane_id: u64,
        generation: u64,
        forwards: Option<crate::legacy_terminal::route::ForwardRoute>,
        host: Option<lyrel_ui_base::host_ops::SharedHost>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let route = forwards.clone();
            // Only while someone is looking. This poll also runs with the panel
            // shut, watching for ports to forward, and a round trip per round
            // for a row nobody can see is the far end's time spent on nothing.
            let want_link = this
                .read_with(cx, |app, _| {
                    app.right_panel_visible && app.right_panel_tab == RightPanelTab::Info
                })
                .unwrap_or(false);
            let (procs, managed, link) = cx
                .background_executor()
                .spawn(async move {
                    // A remote workspace's pane runs on the peer, so the peer
                    // is the only one that can walk its process tree; the local
                    // daemon does not have the pane at all and would answer
                    // with an empty list. `None` back from the host means it
                    // could not be asked, which is not the same as an empty
                    // answer — see `Host::pane_procs`.
                    let procs = match &host {
                        Some(host) => host.pane_procs(pane_id),
                        None => Some(crate::legacy_terminal::RemoteTerminal::query_procs(pane_id)),
                    };
                    let managed = route
                        .as_ref()
                        .and_then(crate::legacy_terminal::forward_client::ForwardClient::list);
                    let link = match (want_link, &host) {
                        (true, Some(host)) => host.link_rtt(),
                        _ => None,
                    };
                    (procs, managed, link)
                })
                .await;
            let keep_polling = this
                .update(cx, |app, cx| {
                    if app.right_panel.procs_gen != generation {
                        return false;
                    }
                    app.right_panel.procs_unsupported = procs.is_none();
                    // A host that could not answer leaves the last list it did
                    // answer with in place: blanking it on one failed poll
                    // would make the panel flicker on a link that hiccups.
                    if let Some(procs) = procs {
                        app.right_panel
                            .cpu
                            .sample(&procs.procs, std::time::Instant::now());
                        app.right_panel.procs = Some(procs);
                        // Rows without a birth stamp identify a pid, not a
                        // process; nothing keyed on one may cross a refresh.
                        app.monitor.snapshot_landed();
                    }
                    app.loopback_panel.accept_list(managed);
                    // Only when this round actually asked. A round that did not
                    // leaves the last answer in place, so reopening the panel
                    // shows the number it was closed on rather than a dash
                    // until the next poll lands.
                    if want_link {
                        app.right_panel.link_rtt = link;
                    }
                    cx.notify();
                    let wanted = app.procs_wanted();
                    if !wanted {
                        app.right_panel.procs_loading = false;
                    }
                    wanted
                })
                .unwrap_or(false);
            // After the list has landed, so the ports it forwards are the ones
            // this poll actually saw.
            let _ = this.update_in(cx, |app, window, cx| app.auto_forward_ports(window, cx));
            if !keep_polling {
                return;
            }
            let gap = this
                .read_with(cx, |app, _| {
                    // The watch cadence only matters with the panel shut; while
                    // a tool that shows the snapshot is visible the on-screen
                    // poll applies, whichever of the two readers it is.
                    match app.right_panel_visible
                        && matches!(
                            app.right_panel_tab,
                            RightPanelTab::Info | RightPanelTab::Monitor
                        ) {
                        true => PROCS_POLL,
                        false => PORT_WATCH_POLL,
                    }
                })
                .unwrap_or(PORT_WATCH_POLL);
            cx.background_executor().timer(gap).await;
            let _ = this.update(cx, |app, cx| {
                if app.right_panel.procs_gen != generation {
                    return;
                }
                if app.procs_wanted() {
                    let forwards = app.right_panel.procs_forwards.clone();
                    let host = app.right_panel.procs_host.clone();
                    app.spawn_procs_query(pane_id, generation, forwards, host, cx);
                } else {
                    app.right_panel.procs_loading = false;
                }
            });
        })
        .detach();
    }

    fn render_panel_files(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let remote = self.remote_files_pane(window, cx);
        if self.sftp_sync_pane(remote.map(|(id, _)| id), window, cx) {
            return self.render_panel_sftp(cx);
        }

        if std::mem::take(&mut self.panel_search.focus_pending) {
            self.file_search
                .update(cx, |input, cx| input.focus(window, cx));
        }
        // Roots follow the panes' working directories; the tree announces
        // what changed and the panel below renders the entity itself.
        self.file_tree_refresh_roots(window, cx);
        let title = self.panel_title(t(L10nKey::PanelFilesTitle), None, None, window, cx);
        // One field for names and text alike. The switches only shape the
        // text search; names are always matched loosely.
        let toggles = self.panel_search_toggles(cx);
        let search = self.panel_search_with(&self.file_search.clone(), Some(toggles), cx);
        // The frame's presentation for the tree: which host, what the shared
        // field holds, which decorations the SCM cache produced, and how the
        // "In file contents" rows render. The tree owns everything else.
        let host = self.active_host(cx);
        let host_id = self.spawn_host(cx);
        let roots = self.file_tree.read(cx).roots().to_vec();
        let decor = self.file_tree_decorations(host.as_ref(), host_id, &roots, cx);
        let contents = self.panel_search_section(window, cx);
        let render_content_row = {
            let app = cx.entity().downgrade();
            std::rc::Rc::new(
                move |row: &crate::ui::panel_search::PanelSearchRow, cx: &mut gpui_kit::App| {
                    app.update(cx, |app, cx| app.render_panel_search_row(row, cx))
                        .unwrap_or_else(|_| div().into_any_element())
                },
            )
        };
        let query = self.file_tree_query(cx);
        let searching = !query.is_empty();
        let machine_label: gpui_kit::SharedString = self.remote_machine_label(cx).into();
        self.file_tree.update(cx, |tree, cx| {
            tree.sync_view(
                crate::ui::file_tree::FileTreeView {
                    host: host_id,
                    active_host: host,
                    query,
                    searching,
                    machine_label,
                    decor,
                    contents,
                    render_content_row,
                },
                cx,
            );
        });
        v_flex()
            .flex_1()
            .min_h_0()
            .child(title)
            // The well and the tree are two blocks, not a field glued to its
            // list: a pause between them, the same 10px the Changes tab keeps
            // between its pinned parts.
            .child(div().flex_none().pb(px(FILES_SEARCH_GAP)).child(search))
            .child(self.file_tree.clone())
            .into_any_element()
    }

    /// The host label for whatever the Files panel is currently showing over
    /// SFTP, for copy that has to name the machine it is about to change.
    pub(crate) fn remote_files_host(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        self.remote_files_pane(window, cx).map(|(_, host)| host)
    }

    fn remote_files_pane(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(u64, String)> {
        use crate::daemon::protocol::{RemoteKind, SshPhase};
        let slot = self
            .tabs
            .get(self.tabs.active_index())?
            .command_target(window, cx)?;
        if let crate::ui::pane::PaneSlot::Next(view) = &slot {
            let (_, host) = view.read(cx).bare_files()?;
            return Some((
                crate::ui::sftp::next_files_pane_id(view.entity_id()),
                host.host.clone(),
            ));
        }
        let view = slot.terminal()?.read(cx);
        let remote = view.remote_context()?;
        if remote.kind != RemoteKind::NativeSsh
            || !matches!(view.ssh_phase(), Some(SshPhase::Connected))
        {
            return None;
        }
        Some((view.pane_id, remote.target))
    }
}

/// Width of the fixed cell a git status letter is centred in: the widest
/// letter at `META_MONO`, and nothing more, so the name after it starts
/// `ROW_INSET + 10 + 8` = 18px past the row's fill edge.
///
/// Load-bearing beyond this function: `scm/panel.rs` sets its group-header
/// chevron in a box no wider than this, flush with the cell's leading edge, so
/// the group arrows sit over the status letters, and it keeps its own
/// `BADGE_W` in step. Changing it here without changing it there breaks that
/// column.
pub(crate) const BADGE_W: f32 = 10.;

/// A single-letter git status marker in a fixed-width cell.
///
/// Mono and SEMIBOLD so `M`, `A`, `D` and `U` all read as the same kind of
/// mark at a glance, and centred in a cell wide enough for the widest of them
/// at [`PANEL_TEXT_META`] — that is what makes a column of them line up
/// instead of drifting with the glyph widths.
pub(crate) fn git_badge(
    letter: &str,
    color: gpui_kit::Hsla,
    mono: &gpui_kit::SharedString,
) -> AnyElement {
    div()
        .flex_none()
        .w(px(BADGE_W))
        .text_center()
        .text_size(rems(META_MONO))
        .font_family(mono.clone())
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(color)
        .child(letter.to_string())
        .into_any_element()
}

/// A small filled pill around a mono token — a pid, a port number.
///
/// The padding and the radius are derived from the text size: at
/// [`PANEL_TEXT_META`] the line box is `round(10.5 × 1.618) = 17px`, so 1.5px
/// of vertical padding makes the pill 20px tall — one pixel more than the 19px
/// line of [`PANEL_TEXT`] beside it, which is what sets the height of a ports
/// row. Horizontal padding of 5px is about half an em of breathing room on
/// each side, and radius 4 is a fifth of the pill's height.
pub(crate) fn info_chip(
    text: &str,
    bg: gpui_kit::Hsla,
    fg: gpui_kit::Hsla,
    mono: &gpui_kit::SharedString,
) -> AnyElement {
    div()
        .flex_none()
        .px(px(5.))
        .py(px(1.5))
        .rounded(px(4.))
        .bg(bg)
        .text_size(rems(META_MONO))
        .font_family(mono.clone())
        .text_color(fg)
        .child(text.to_string())
        .into_any_element()
}

pub fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        t(L10nKey::PanelRevealInFinder)
    } else {
        t(L10nKey::PanelOpenFolder)
    }
}

/// `home` is the home directory of the machine `path` lives on. A remote
/// pane's cwd is measured against *its* host's home, never this machine's
/// (#580) — and against nothing at all while the host has not said.
fn compact_path(path: &std::path::Path, home: Option<&std::path::Path>) -> String {
    lyrel_ui_base::path_display::abbreviate_home(&path.to_string_lossy(), home).into_owned()
}

#[cfg(test)]
mod tests {
    use super::{InfoRow, InfoValue, ToolLayout, WebTab, format_rtt, forwards_port, shown_tab};
    use crate::daemon::protocol::{ForwardStatus, ManagedForward, SshForwardKind};
    use lyrel_core::core::config::RightPanelTab::{Browser, Files, GitHub, Info, Scm, Search};

    fn web(id: &str, address: &str) -> WebTab {
        WebTab {
            id: id.to_string(),
            address: address.to_string(),
            title: String::new(),
            host: None,
            source: None,
            html_path: None,
        }
    }

    /// A workspace's first layout: only Info prepared, behind a collapsed
    /// panel, whatever an old global config selection said (#345).
    #[test]
    fn a_fresh_layout_prepares_only_info_collapsed() {
        let layout = ToolLayout::default();
        assert_eq!(layout.order, [Info]);
        assert_eq!(layout.active, Info);
        assert!(layout.web_tabs.is_empty());
        assert_eq!(layout.last_used, Info);
        assert!(!layout.open);
    }

    /// One instance per tool: showing an open tool activates its existing
    /// tab instead of adding a second, and showing any tool opens the panel.
    #[test]
    fn showing_tools_keeps_single_instances_and_opens_the_panel() {
        let mut layout = ToolLayout::default();
        layout.show(Files);
        layout.show(Files);
        assert_eq!(layout.order, [Info, Files], "one tab per tool");
        layout.show(GitHub);
        assert_eq!(layout.order, [Info, Files, GitHub]);
        assert!(layout.open);
        assert_eq!(layout.active, GitHub);
        assert_eq!(layout.last_used, GitHub);
    }

    /// Search is the Files tool's explicit input mode, never a tab identity.
    #[test]
    fn search_is_files_input_mode_not_a_tool_identity() {
        assert_eq!(shown_tab(Search), Files);
        let mut layout = ToolLayout::default();
        layout.show(Search);
        assert_eq!(layout.order, [Info, Files]);
        assert!(!layout.order.contains(&Search));
        assert_eq!(layout.active, Files);
    }

    /// Closing the active tab lands on the right neighbour.
    #[test]
    fn closing_the_active_tab_selects_the_right_neighbor() {
        let mut layout = ToolLayout::default();
        layout.show(Files);
        layout.show(Scm);
        layout.show(Files);
        assert_eq!(layout.close(Files), Some(Scm));
        assert_eq!(layout.active, Scm);
        assert_eq!(layout.order, [Info, Scm]);
        assert!(layout.open, "a remaining tab keeps the panel open");
    }

    /// A rightmost active tab has no right neighbour and falls back to the
    /// left one.
    #[test]
    fn closing_the_last_tab_selects_its_left_neighbor() {
        let mut layout = ToolLayout::default();
        layout.show(Files);
        assert_eq!(layout.close(Files), Some(Info));
        assert_eq!(layout.active, Info);
        assert_eq!(layout.order, [Info]);
    }

    /// Closing a tool that is not selected changes neither the selection nor
    /// the panel's visibility.
    #[test]
    fn closing_a_background_tab_preserves_selection() {
        let mut layout = ToolLayout::default();
        layout.show(Files);
        layout.show(Scm);
        assert_eq!(layout.active, Scm);
        assert_eq!(layout.close(Info), None);
        assert_eq!(layout.active, Scm);
        assert_eq!(layout.order, [Files, Scm]);
        assert!(layout.open);
    }

    /// Closing the final tab collapses the panel instead of leaving an empty
    /// shell, and remembers the tool for the reopen.
    #[test]
    fn closing_the_final_tab_collapses_and_remembers_the_tool() {
        let mut layout = ToolLayout::default();
        layout.show(Files);
        layout.close(Info);
        assert_eq!(layout.close(Files), None, "the last tab has no neighbour");
        assert!(layout.order.is_empty());
        assert!(!layout.open);
        assert_eq!(layout.last_used, Files);
    }

    /// Reopening an emptied panel resumes the last-used tool.
    #[test]
    fn expanding_an_emptied_panel_restores_the_last_used_tool() {
        let mut layout = ToolLayout::default();
        layout.show(Files);
        layout.close(Info);
        layout.close(Files);
        assert!(layout.order.is_empty());
        layout.expand();
        assert_eq!(layout.order, [Files]);
        assert_eq!(layout.active, Files);
        assert!(layout.open);
    }

    /// With no history at all, an emptied panel falls back to Info.
    #[test]
    fn expanding_without_history_falls_back_to_info() {
        let mut layout = ToolLayout::default();
        layout.close(Info);
        assert!(layout.order.is_empty());
        layout.expand();
        assert_eq!(layout.order, [Info]);
        assert_eq!(layout.active, Info);
        assert!(layout.open);
    }

    /// Collapsing keeps the tab set, so expansion returns to the same tool.
    #[test]
    fn collapsing_keeps_the_tab_set() {
        let mut layout = ToolLayout::default();
        layout.show(Files);
        layout.collapse();
        assert!(!layout.open);
        assert_eq!(layout.order, [Info, Files]);
        layout.expand();
        assert!(layout.open);
        assert_eq!(layout.active, Files);
    }

    /// Dragging a tab to a new slot reorders the strip without touching the
    /// selection, the last-used tool or the panel's openness — and the entry
    /// is the tool's identity, so nothing its instance was showing is lost
    /// (#347).
    #[test]
    fn moving_a_tab_reorders_without_changing_the_selection() {
        let mut layout = ToolLayout::default();
        layout.show(Files);
        layout.show(Scm);
        layout.show(GitHub);
        layout.show(Scm);
        assert_eq!(layout.order, [Info, Files, Scm, GitHub]);
        // Drag Info across both neighbours to the trailing end while
        // Changes stays selected.
        layout.move_entry(Info, 3);
        assert_eq!(layout.order, [Files, Scm, GitHub, Info]);
        assert_eq!(layout.active, Scm);
        assert_eq!(layout.last_used, Scm);
        assert!(layout.open);
        // And back to the front.
        layout.move_entry(Info, 0);
        assert_eq!(layout.order, [Info, Files, Scm, GitHub]);
        assert_eq!(layout.active, Scm, "reordering never reselects");
    }

    /// A landing past the end clamps to the last slot, and a drag that never
    /// crosses a neighbour leaves the strip alone. A tool that is not open
    /// has no slot to move.
    #[test]
    fn moving_a_tab_clamps_the_landing_and_ignores_closed_tools() {
        let mut layout = ToolLayout::default();
        layout.show(Files);
        layout.move_entry(Info, 99);
        assert_eq!(layout.order, [Files, Info], "the landing clamps");
        let settled = layout.clone();
        layout.move_entry(Info, 1);
        assert_eq!(layout.order, [Files, Info], "no neighbour crossed");
        layout.move_entry(GitHub, 0);
        assert_eq!(layout, settled, "a closed tool has no slot to move");
    }

    /// A page is the Browser tool's content, not a strip entry: opening one
    /// lists it and shows the Browser tool (#382).
    #[test]
    fn showing_a_page_lists_it_and_selects_the_browser_tool() {
        let mut layout = ToolLayout::default();
        layout.show_web(web("a", "http://a.test"));
        assert_eq!(layout.order, [Info, Browser], "pages never join the strip");
        assert_eq!(layout.active, Browser);
        assert_eq!(layout.last_used, Browser);
        assert!(layout.open);
        assert_eq!(layout.web_tabs, [web("a", "http://a.test")]);
    }

    /// A page's id is its identity: re-showing the same id never duplicates
    /// the row, and the first address wins — the original address is what
    /// the tab persists.
    #[test]
    fn pages_are_deduped_by_id() {
        let mut layout = ToolLayout::default();
        layout.show_web(web("a", "http://a.test"));
        layout.show_web(web("a", "http://elsewhere.test"));
        assert_eq!(layout.web_tabs.len(), 1);
        assert_eq!(layout.web_tabs[0].address, "http://a.test");
    }

    /// Closing the Browser tool hides the list; the pages survive for the
    /// tool's next show. Closing a page never touches the strip (#382).
    #[test]
    fn closing_the_browser_tool_keeps_its_pages() {
        let mut layout = ToolLayout::default();
        layout.show_web(web("a", "http://a.test"));
        layout.show_web(web("b", "http://b.test"));
        assert_eq!(layout.close(Browser), Some(Info), "strip neighbour rule");
        assert_eq!(layout.order, [Info]);
        assert_eq!(
            layout.web_tabs,
            [web("a", "http://a.test"), web("b", "http://b.test")],
            "pages are the tool's content, not its tab"
        );
        layout.show(Browser);
        assert_eq!(layout.web_tabs.len(), 2, "the list reopens as it was");
        // Closing a page reports the row's index and leaves the strip alone.
        assert_eq!(layout.close_web("a"), Some(0));
        assert_eq!(layout.web_tabs, [web("b", "http://b.test")]);
        assert_eq!(layout.order, [Info, Browser]);
        assert_eq!(layout.active, Browser);
        assert_eq!(layout.close_web("gone"), None);
    }

    fn page_state(id: &str, address: &str) -> lyrel_core::core::session::WebTabState {
        lyrel_core::core::session::WebTabState {
            id: id.to_string(),
            address: address.to_string(),
            host: None,
            title: String::new(),
            html_path: None,
        }
    }

    /// The #391 → #382 migration: a v2 record mixed pages into the strip
    /// order. It restores with the pages as the Browser tool's list, the
    /// Browser tool synthesized where the first page sat, and a page
    /// selection opening the list.
    #[test]
    fn a_v2_layout_migrates_pages_into_the_browser_tool() {
        use lyrel_core::core::session::{TabEntryState, TabSelectionState, ToolLayoutState};
        let state = ToolLayoutState {
            version: 2,
            order: vec![
                TabEntryState::Tool(Files),
                TabEntryState::Web(page_state("a", "http://a.test")),
                TabEntryState::Tool(Scm),
                TabEntryState::Web(page_state("b", "http://b.test")),
            ],
            active: TabSelectionState::Web("b".into()),
            last_used: Files,
            open: true,
        };
        let layout = ToolLayout::from_state(&state);
        assert_eq!(
            layout.order,
            [Files, Browser, Scm],
            "the Browser tool lands at the first old page position"
        );
        assert_eq!(layout.active, Browser, "a page selection opens the list");
        assert_eq!(
            layout.web_tabs,
            [web("a", "http://a.test"), web("b", "http://b.test")],
            "the pages keep their order and addresses"
        );
        assert_eq!(layout.last_used, Files, "the resume target is untouched");
        assert!(layout.open);
    }

    /// A v2 record whose selection was a tool keeps it — the Browser tool
    /// is added for the pages, not pushed in front of the user.
    #[test]
    fn a_v2_tool_selection_survives_the_browser_synthesis() {
        use lyrel_core::core::session::{TabEntryState, TabSelectionState, ToolLayoutState};
        let state = ToolLayoutState {
            version: 2,
            order: vec![
                TabEntryState::Tool(Files),
                TabEntryState::Web(page_state("a", "http://a.test")),
            ],
            active: TabSelectionState::Tool(Files),
            last_used: Files,
            open: true,
        };
        let layout = ToolLayout::from_state(&state);
        assert_eq!(layout.order, [Files, Browser]);
        assert_eq!(layout.active, Files);
        assert_eq!(layout.web_tabs.len(), 1);
    }

    /// A v2 record without pages gains no Browser tool.
    #[test]
    fn a_v2_layout_without_pages_stays_browser_free() {
        use lyrel_core::core::session::{TabEntryState, TabSelectionState, ToolLayoutState};
        let state = ToolLayoutState {
            version: 2,
            order: vec![TabEntryState::Tool(Files), TabEntryState::Tool(Scm)],
            active: TabSelectionState::Tool(Scm),
            last_used: Files,
            open: true,
        };
        let layout = ToolLayout::from_state(&state);
        assert_eq!(layout.order, [Files, Scm]);
        assert_eq!(layout.active, Scm);
        assert!(layout.web_tabs.is_empty());
    }

    /// A v2 page selection whose pages are all gone resolves to the
    /// last-used tool: reopening an emptied panel returns to Info, never
    /// revives a closed page (#391's rule, kept by the migration).
    #[test]
    fn a_dangling_v2_page_selection_resolves_to_last_used() {
        use lyrel_core::core::session::{TabEntryState, TabSelectionState, ToolLayoutState};
        let state = ToolLayoutState {
            version: 2,
            order: vec![TabEntryState::Tool(Info)],
            active: TabSelectionState::Web("gone".into()),
            last_used: Files,
            open: true,
        };
        let layout = ToolLayout::from_state(&state);
        assert_eq!(layout.order, [Info]);
        assert_eq!(layout.active, Files);
        assert!(layout.web_tabs.is_empty());
    }

    /// The v3 write: tool entries in strip position order, then the page
    /// records appended — kept whether or not the Browser tool's tab is
    /// open. The selection is a tool identity; the raised page is live-only
    /// and never persisted.
    #[test]
    fn a_v3_layout_round_trips_tools_then_appended_pages() {
        use lyrel_core::core::session::{TabEntryState, TabSelectionState, ToolLayoutState};
        let mut layout = ToolLayout::default();
        layout.show(Files);
        layout.show(Browser);
        layout.show(Scm);
        layout.show(Browser);
        layout.show_web(web("a", "http://a.test"));
        layout.show_web(web("b", "http://b.test"));
        let state = layout.to_state();
        assert_eq!(state.version, ToolLayoutState::CURRENT_VERSION);
        assert_eq!(
            state.order,
            [
                TabEntryState::Tool(Info),
                TabEntryState::Tool(Files),
                TabEntryState::Tool(Browser),
                TabEntryState::Tool(Scm),
                TabEntryState::Web(page_state("a", "http://a.test")),
                TabEntryState::Web(page_state("b", "http://b.test")),
            ],
            "tools keep their strip positions; pages append"
        );
        assert_eq!(
            state.active,
            TabSelectionState::Tool(Browser),
            "the selection is the tool, not a page"
        );

        let back = ToolLayout::from_state(&state);
        assert_eq!(back, layout, "a v3 record restores exactly");

        // The Browser tool closed: the pages are stored anyway.
        let mut closed = layout.clone();
        closed.close(Browser);
        let closed_state = closed.to_state();
        assert_eq!(
            closed_state.order.last(),
            Some(&TabEntryState::Web(page_state("b", "http://b.test"))),
            "pages append regardless of the tool's open state"
        );
        let back = ToolLayout::from_state(&closed_state);
        assert_eq!(back.web_tabs.len(), 2);
        assert!(!back.order.contains(&Browser));
    }

    fn forward(kind: SshForwardKind, target_host: &str, target_port: u16) -> ManagedForward {
        ManagedForward {
            id: 1,
            pane_id: 7,
            kind,
            bind_host: "127.0.0.1".to_string(),
            bind_port: 51000,
            target_host: target_host.to_string(),
            target_port,
            description: None,
            status: ForwardStatus::Listening,
            enabled: true,
            state: Some(crate::daemon::protocol::ForwardState::Active),
            saved: false,
        }
    }

    /// A port row and the forward that reaches it are one line, so this is
    /// what decides whether a forward is *that* row's or a line of its own.
    #[test]
    fn a_port_row_claims_only_the_forward_that_reaches_it() {
        assert!(forwards_port(
            &forward(SshForwardKind::Local, "localhost", 3000),
            3000
        ));
        assert!(
            forwards_port(&forward(SshForwardKind::Local, "127.0.0.1", 3000), 3000),
            "the far side's loopback spells itself several ways"
        );
        assert!(
            !forwards_port(&forward(SshForwardKind::Local, "localhost", 3000), 8080),
            "a different port is a different row"
        );
        assert!(
            !forwards_port(&forward(SshForwardKind::Local, "10.0.0.5", 3000), 3000),
            "same number, another machine — pairing them would claim it leads \
             somewhere it does not"
        );
        assert!(
            !forwards_port(&forward(SshForwardKind::Remote, "localhost", 3000), 3000),
            "a remote forward listens on the far side, so it is not how this \
             port is reached from here"
        );
    }

    /// A switched-off forward reaches nothing, so it must not take over the
    /// port row — its own row is the only place its switch is.
    #[test]
    fn a_switched_off_forward_is_not_the_way_to_a_port() {
        let mut off = forward(SshForwardKind::Local, "localhost", 3000);
        off.enabled = false;
        assert!(!forwards_port(&off, 3000));

        let mut waiting = forward(SshForwardKind::Local, "localhost", 3000);
        waiting.state = Some(crate::daemon::protocol::ForwardState::WaitingToReconnect);
        assert!(
            !forwards_port(&waiting, 3000),
            "a forward waiting to reconnect is not currently reachable"
        );
    }

    fn diff(added: u32, removed: u32, open: bool) -> InfoRow {
        InfoRow {
            label: "changes",
            value: InfoValue::Diff {
                added,
                removed,
                open: open.then(|| {
                    (
                        lyrel_ui_base::host_ops::HostId::LOCAL,
                        std::path::PathBuf::from("/w/repo"),
                    )
                }),
            },
            copy: None,
            reveal: None,
        }
    }

    #[test]
    fn a_row_lights_up_only_when_there_is_something_behind_it() {
        // The hover fill is the panel's only "this line does something", so a
        // row that cannot do anything must not draw one.
        assert!(
            !InfoRow::text("shell", "zsh".into()).interactive(),
            "a plain readout is not a control"
        );
        assert!(
            InfoRow::text("branch", "main".into())
                .copyable()
                .interactive(),
            "a copy tile is something to hover for"
        );
        assert!(
            InfoRow {
                reveal: Some(std::path::PathBuf::from("/w/repo")),
                ..InfoRow::text("cwd", "/w/repo".into())
            }
            .interactive(),
            "so is Reveal, even with nothing else on the row"
        );
    }

    #[test]
    fn counts_are_a_button_only_when_there_is_a_diff_to_open() {
        assert!(
            diff(3, 1, true).interactive(),
            "changes with somewhere to go open the overlay"
        );
        // Both halves have to hold: a clean tree has no diff to show, and the
        // setting that governs the sidebar's counts can take the target away
        // from a dirty one.
        assert!(
            !diff(0, 0, false).interactive(),
            "a clean tree is a readout, not a link"
        );
        assert!(
            !diff(3, 1, false).interactive(),
            "no target means no link, however dirty the tree"
        );
    }

    #[test]
    fn a_round_trip_is_read_at_the_precision_it_is_worth() {
        use std::time::Duration;
        // A peer on the same machine or the same LAN. "0 ms" would read as a
        // measurement that failed rather than one that was fast.
        assert_eq!(format_rtt(Duration::from_micros(120)), "<1 ms");
        assert_eq!(format_rtt(Duration::from_micros(999)), "<1 ms");
        assert_eq!(format_rtt(Duration::from_millis(1)), "1 ms");
        assert_eq!(format_rtt(Duration::from_micros(23_400)), "23 ms");
        assert_eq!(format_rtt(Duration::from_millis(999)), "999 ms");
        // Rounding up out of the millisecond's own range hands the number to
        // the unit above rather than printing a four-digit millisecond.
        assert_eq!(format_rtt(Duration::from_micros(999_600)), "1.0 s");
        // Past a second the millisecond has stopped carrying information, and
        // the second is the unit anyone would say the number in.
        assert_eq!(format_rtt(Duration::from_millis(1_450)), "1.4 s");
        assert_eq!(format_rtt(Duration::from_secs(4)), "4.0 s");
    }

    #[test]
    fn copyable_takes_the_text_the_row_shows_and_nothing_else() {
        // `copyable()` reads the value it was given; rows built with an
        // explicit clipboard string (the cwd, which copies the real path
        // rather than the `~/…` spelling) set `copy` themselves.
        assert_eq!(
            InfoRow::text("ssh", "box".into())
                .copyable()
                .copy
                .as_deref(),
            Some("box")
        );
        assert_eq!(
            diff(3, 1, true).copyable().copy,
            None,
            "there is no sensible clipboard form of two coloured numbers"
        );
    }
}

#[cfg(test)]
mod persistence_tests {
    //! #348's consumer: the production workbench, not a serialization test.
    //! Two workspaces keep their own ordered tools, selection and open state
    //! across a simulated restart — the store global reloaded from the pinned
    //! scratch `views.json` standing in for the process relaunch — and a
    //! workspace without a written layout starts from Info, collapsed,
    //! whatever the old global config selection says. #382's shape joins
    //! them: the Browser is a tool, its pages are the tool's list, and a
    //! pre-#382 record still restores — pages and all.

    use super::{ToolLayout, WebTab};
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{TestAppContext, VisualTestContext};
    use lyrel_core::core::config::RightPanelTab::{Browser, Files, GitHub, Info, Scm};
    use lyrel_core::core::session::{
        TabEntryState, TabSelectionState, ToolLayoutState, WebTabState,
    };
    use lyrel_ui_base::actions::{
        ShowRightPanelChanges, ShowRightPanelFiles, ShowRightPanelGitHub,
    };
    use lyrel_ui_base::config::Config;
    use lyrel_ui_base::session::{Session, WorkspaceId, WorkspaceStore};

    /// Only this module writes the scratch `views.json`, and the scenarios
    /// below each reload the store from it; the lock keeps their fixtures
    /// apart even as the suite grows more store-aware tests.
    static VIEWS_FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// #382's consumer: pages live in the Browser tool's list, keep their
    /// order and original addresses across a restart, and closing every page
    /// — then the tools — reopens on Info rather than reviving a closed page.
    #[gpui_kit::test]
    fn browser_pages_persist_and_an_emptied_panel_reopens_on_info(cx: &mut TestAppContext) {
        let _views = VIEWS_FILE.lock().unwrap_or_else(|e| e.into_inner());
        cx.update(WorkspaceStore::init);
        let ws = claim_workspace(cx);
        let (app, mut vcx) = crate::ui::app::test_window::harness_on_workspace(cx, ws);
        app.update_in(&mut vcx, |app, _window, cx| {
            app.open_web_page("http://one.test", None, cx);
            app.open_web_page("https://two.test/path", None, cx);
        });
        settle(&mut vcx);
        let written = app.read_with(&vcx, |app, _| app.tool_layout());
        assert_eq!(
            written.order,
            [Info, Browser],
            "pages never join the strip — the Browser tool represents them"
        );
        assert_eq!(written.web_tabs.len(), 2);
        assert_eq!(written.active, Browser);
        assert_eq!(
            written.web_tabs[0],
            WebTab {
                id: written.web_tabs[0].id.clone(),
                address: "http://one.test".into(),
                title: String::new(),
                host: None,
                source: None,
                html_path: None,
            },
            "the original address is the tab's identity"
        );
        assert_eq!(
            written.web_tabs[1].address, "https://two.test/path",
            "the newest page lists last"
        );
        // The stored record is the v3 shape: tools in strip position order,
        // then the page records appended.
        let state = written.to_state();
        assert_eq!(state.version, ToolLayoutState::CURRENT_VERSION);
        assert_eq!(
            state.order,
            [
                TabEntryState::Tool(Info),
                TabEntryState::Tool(Browser),
                TabEntryState::Web(WebTabState {
                    id: written.web_tabs[0].id.clone(),
                    address: "http://one.test".into(),
                    host: None,
                    title: String::new(),
                    html_path: None,
                }),
                TabEntryState::Web(WebTabState {
                    id: written.web_tabs[1].id.clone(),
                    address: "https://two.test/path".into(),
                    host: None,
                    title: String::new(),
                    html_path: None,
                }),
            ]
        );
        assert_eq!(
            state.active,
            TabSelectionState::Tool(Browser),
            "the selection is the tool; the raised page is live-only"
        );

        // Relaunch: the tool strip, the page rows and the open state come
        // back; the transient detail does not (it belongs to the terminal
        // tab, like the GitHub detail's).
        cx.update(WorkspaceStore::init);
        let (relaunched, mut vcx) = crate::ui::app::test_window::open_window_on(cx, Some(ws));
        settle(&mut vcx);
        let restored = relaunched.read_with(&vcx, |app, _| app.tool_layout());
        assert_eq!(restored.order, written.order, "order survives the restart");
        assert_eq!(
            restored.web_tabs, written.web_tabs,
            "the page rows survive with their addresses"
        );
        assert_eq!(restored.active, Browser, "the Browser tool is selected");
        assert!(restored.open, "the panel was open, and comes back open");

        // Closing the pages empties the list; the strip is untouched.
        // Closing the Browser tool then resumes Info, closing Info collapses
        // the panel, and reopening it resumes Info — never a closed page.
        relaunched.update_in(&mut vcx, |app, window, cx| {
            app.close_right_panel_web_tab(written.web_tabs[0].id.clone(), window, cx);
            app.close_right_panel_web_tab(written.web_tabs[1].id.clone(), window, cx);
        });
        settle(&mut vcx);
        let after_close = relaunched.read_with(&vcx, |app, _| app.tool_layout());
        assert!(
            after_close.web_tabs.is_empty(),
            "closed pages are gone from the list"
        );
        assert_eq!(
            after_close.order,
            [Info, Browser],
            "closing pages never touches the strip"
        );
        relaunched.update_in(&mut vcx, |app, window, cx| {
            app.close_right_panel_tab(Browser, window, cx);
            app.close_right_panel_tab(Info, window, cx);
        });
        settle(&mut vcx);
        let emptied = relaunched.read_with(&vcx, |app, _| app.tool_layout());
        assert!(emptied.order.is_empty(), "the last tab collapses the panel");
        assert!(!emptied.open);
        relaunched.update_in(&mut vcx, |app, _window, cx| app.toggle_right_panel(cx));
        settle(&mut vcx);
        let resumed = relaunched.read_with(&vcx, |app, _| app.tool_layout());
        assert_eq!(
            resumed.order,
            [Info],
            "reopening an emptied panel returns to Info"
        );
        assert!(resumed.open);
    }

    /// The #391 → #382 migration, end to end: a v2 record mixed pages into
    /// the strip and could select one. It restores with the Browser tool
    /// synthesized at the first old page position, the pages as its list,
    /// and the selection opening that list.
    #[gpui_kit::test]
    fn a_v2_layout_restores_its_pages_into_the_browser_list(cx: &mut TestAppContext) {
        let _views = VIEWS_FILE.lock().unwrap_or_else(|e| e.into_inner());
        cx.update(WorkspaceStore::init);
        let ws = claim_workspace(cx);
        let legacy = ToolLayoutState {
            version: 2,
            order: vec![
                TabEntryState::Tool(Info),
                TabEntryState::Web(WebTabState {
                    id: "legacy-a".into(),
                    address: "http://legacy.test".into(),
                    host: None,
                    title: "Legacy page".into(),
                    html_path: None,
                }),
                TabEntryState::Tool(Files),
                TabEntryState::Web(WebTabState {
                    id: "legacy-b".into(),
                    address: "https://legacy.test/two".into(),
                    host: None,
                    title: String::new(),
                    html_path: None,
                }),
            ],
            active: TabSelectionState::Web("legacy-b".into()),
            last_used: Info,
            open: true,
        };
        cx.update(|cx| WorkspaceStore::record_tool_layout(cx, ws, &legacy));
        let (app, mut vcx) = crate::ui::app::test_window::harness_on_workspace(cx, ws);
        settle(&mut vcx);
        let restored = app.read_with(&vcx, |app, _| app.tool_layout());
        assert_eq!(
            restored.order,
            [Info, Browser, Files],
            "the Browser tool takes the first old page position"
        );
        assert_eq!(restored.active, Browser, "a page selection opens the list");
        assert_eq!(
            restored
                .web_tabs
                .iter()
                .map(|tab| (tab.id.as_str(), tab.address.as_str()))
                .collect::<Vec<_>>(),
            [
                ("legacy-a", "http://legacy.test"),
                ("legacy-b", "https://legacy.test/two")
            ],
            "the pages keep their order, addresses and title hints"
        );
        assert_eq!(
            restored.web_tabs[0].title, "Legacy page",
            "the restore-time title hint is preserved"
        );
        assert_eq!(restored.last_used, Info);
        assert!(restored.open);
    }

    fn settle(vcx: &mut VisualTestContext) {
        for _ in 0..4 {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.render_frame(cx);
            });
        }
        vcx.run_until_parked();
    }

    fn claim_workspace(cx: &mut TestAppContext) -> WorkspaceId {
        cx.update(|cx| WorkspaceStore::claim(cx, None))
    }

    #[gpui_kit::test]
    fn workspaces_keep_their_own_tool_layout_across_relaunch(cx: &mut TestAppContext) {
        let _views = VIEWS_FILE.lock().unwrap_or_else(|e| e.into_inner());
        cx.update(WorkspaceStore::init);

        // — First session: two workspaces used differently. —
        let alpha = claim_workspace(cx);
        let (app, mut vcx) = crate::ui::app::test_window::harness_on_workspace(cx, alpha);
        vcx.dispatch_action(ShowRightPanelFiles);
        vcx.dispatch_action(ShowRightPanelChanges);
        vcx.dispatch_action(ShowRightPanelGitHub);
        settle(&mut vcx);
        // Select a tool that is not the last-opened one, then collapse: the
        // persisted state has to carry order, active tool, last-used tool
        // and open state together.
        vcx.dispatch_action(ShowRightPanelFiles);
        settle(&mut vcx);
        app.update_in(&mut vcx, |app, _window, cx| app.toggle_right_panel(cx));
        settle(&mut vcx);
        let written_alpha = app.read_with(&vcx, |app, _| app.tool_layout());
        assert_eq!(written_alpha.order, [Info, Files, Scm, GitHub]);
        assert_eq!(written_alpha.active, Files);
        assert_eq!(written_alpha.last_used, Files);
        assert!(!written_alpha.open, "alpha's panel was left collapsed");
        assert_eq!(
            cx.update(|cx| {
                WorkspaceStore::all(cx)
                    .get(alpha)
                    .and_then(|view| view.tool_layout.clone())
            }),
            Some(written_alpha.to_state()),
            "the store record is exactly the layout — search text, filters, \
             expansion and drafts stay in memory"
        );

        // Switching in place takes up the other workspace's layout: beta has
        // never been given one, so it starts from Info, collapsed — alpha's
        // Files-first panel is not projected onto it.
        let beta = claim_workspace(cx);
        app.update_in(&mut vcx, |app, window, cx| {
            app.adopt_workspace(beta, Session::default(), window, cx)
        });
        settle(&mut vcx);
        assert_eq!(
            app.read_with(&vcx, |app, _| app.tool_layout()),
            ToolLayout::default()
        );
        assert_eq!(
            app.read_with(&vcx, |app, _| (
                app.right_panel_visible,
                app.right_panel_tab
            )),
            (false, Info)
        );

        // Beta closes every tool it had: the written layout stays empty and
        // keeps last-used, the state an emptied panel resumes from.
        vcx.dispatch_action(ShowRightPanelChanges);
        settle(&mut vcx);
        app.update_in(&mut vcx, |app, window, cx| {
            app.close_right_panel_tab(Info, window, cx);
            app.close_right_panel_tab(Scm, window, cx);
        });
        settle(&mut vcx);
        let written_beta = app.read_with(&vcx, |app, _| app.tool_layout());
        assert!(written_beta.order.is_empty(), "beta's tools are all closed");
        assert!(!written_beta.open);
        assert_eq!(written_beta.last_used, Scm);

        // — Restart: the store global is rebuilt from disk, the windows are
        // reopened on the same workspaces. —
        cx.update(WorkspaceStore::init);
        let (relaunched, mut vcx) = crate::ui::app::test_window::open_window_on(cx, Some(alpha));
        settle(&mut vcx);
        assert_eq!(
            relaunched.read_with(&vcx, |app, _| app.tool_layout()),
            written_alpha,
            "alpha comes back with its own order, selection and open state"
        );
        assert_eq!(
            relaunched.read_with(&vcx, |app, _| {
                (app.right_panel_visible, app.right_panel_tab)
            }),
            (written_alpha.open, Files),
            "the live mirror fields the panel renders from agree"
        );

        // Switching to beta finds the emptied layout as written, and opening
        // the panel resumes the last-used tool rather than Info.
        relaunched.update_in(&mut vcx, |app, window, cx| {
            app.adopt_workspace(beta, Session::default(), window, cx)
        });
        settle(&mut vcx);
        assert_eq!(
            relaunched.read_with(&vcx, |app, _| app.tool_layout()),
            written_beta
        );
        relaunched.update_in(&mut vcx, |app, _window, cx| app.toggle_right_panel(cx));
        let resumed = relaunched.read_with(&vcx, |app, _| app.tool_layout());
        assert_eq!(resumed.order, [Scm]);
        assert_eq!(resumed.active, Scm);
        assert!(resumed.open);

        // A workspace without layout data starts from Info, collapsed — even
        // though the shared config still carries the old global selection
        // (the newest session's resumed Scm) for an older build: every
        // stored layout keeps that legacy field current, and gamma's start
        // does not read it.
        assert_eq!(
            cx.update(|cx| cx.global::<Config>().right_panel_tab),
            Scm,
            "the legacy global follows the most recent stored layout"
        );
        let gamma = claim_workspace(cx);
        relaunched.update_in(&mut vcx, |app, window, cx| {
            app.adopt_workspace(gamma, Session::default(), window, cx)
        });
        settle(&mut vcx);
        assert_eq!(
            relaunched.read_with(&vcx, |app, _| app.tool_layout()),
            ToolLayout::default()
        );
        assert_eq!(
            relaunched.read_with(&vcx, |app, _| {
                (app.right_panel_visible, app.right_panel_tab)
            }),
            (false, Info)
        );
    }

    #[gpui_kit::test]
    fn toolbar_visibility_hides_disabled_right_panel_tools(cx: &mut TestAppContext) {
        let _views = VIEWS_FILE.lock().unwrap_or_else(|e| e.into_inner());
        cx.update(WorkspaceStore::init);
        let ws = claim_workspace(cx);
        let (app, mut vcx) = crate::ui::app::test_window::harness_on_workspace(cx, ws);
        let tab = app.update_in(&mut vcx, |app, window, cx| {
            app.set_right_panel_tab(Files, window, cx);
            app.set_right_panel_tab(Scm, window, cx);
            app.tool_layout()
        });
        assert_eq!(tab.order, [Info, Files, Scm]);
        assert_eq!(tab.active, Scm);

        // Disabling Scm hides it from the visible strip and falls back to Info.
        vcx.update(|_, cx| {
            cx.global_mut::<Config>().toolbar.panel_scm = false;
        });
        let visible = app.read_with(&vcx, |app, cx| app.visible_tool_layout(cx));
        assert_eq!(visible.order, [Info, Files]);
        assert_eq!(visible.active, Info);

        // Disabled tools cannot be opened via set_right_panel_tab.
        app.update_in(&mut vcx, |app, window, cx| {
            app.set_right_panel_tab(Scm, window, cx);
        });
        assert_eq!(
            app.read_with(&vcx, |app, cx| app.visible_tool_layout(cx).active),
            Info
        );

        // Disabling every open tool leaves no visible tab and hides the panel.
        vcx.update(|_, cx| {
            let toolbar = &mut cx.global_mut::<Config>().toolbar;
            toolbar.panel_info = false;
            toolbar.panel_files = false;
        });
        assert!(app.read_with(&vcx, |app, cx| app.visible_tool_layout(cx).order.is_empty()));
        assert!(!app.read_with(&vcx, |app, cx| app.right_panel_open(cx)));

        // Reopening falls back to the first still-enabled tool (GitHub).
        app.update_in(&mut vcx, |app, _window, cx| app.toggle_right_panel(cx));
        let reopened = app.read_with(&vcx, |app, cx| app.visible_tool_layout(cx));
        assert!(reopened.open);
        assert_eq!(reopened.active, GitHub);
        assert_eq!(reopened.order, [GitHub]);
    }
}

#[cfg(test)]
mod motion_tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{TestAppContext, VisualTestContext, px, size};
    use lyrel_core::core::config::{MotionPreference, RightPanelTab};
    use lyrel_ui_base::actions::{ShowRightPanelChanges, ShowRightPanelFiles, ShowRightPanelInfo};
    use lyrel_ui_base::config::Config;
    use std::time::Duration;

    fn set_motion(vcx: &mut VisualTestContext, pref: MotionPreference) {
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.motion_preference = pref;
            cx.set_global(cfg);
            crate::ui::motion::apply(cx);
        });
    }

    fn render_and_step(vcx: &mut VisualTestContext) -> usize {
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.render_frame(cx);
            window.simulate_next_frame(cx)
        })
    }

    fn settle_frames(vcx: &mut VisualTestContext) {
        for _ in 0..8 {
            vcx.executor().advance_clock(Duration::from_millis(60));
            let scheduled = render_and_step(vcx);
            if scheduled == 0 {
                break;
            }
        }
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.render_frame(cx);
        });
    }

    fn tab_bounds(
        vcx: &mut VisualTestContext,
        id: &'static str,
    ) -> gpui_kit::Bounds<gpui_kit::Pixels> {
        vcx.update(|window, _| window.find(id).bounds())
    }

    #[gpui_kit::test]
    fn tool_tab_pill_glides_on_pointer_scales_with_speed_and_settles_zero_frame_when_off(
        cx: &mut TestAppContext,
    ) {
        lyrel_ui_base::i18n::set_locale("en");
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.simulate_resize(size(px(1000.), px(720.)));
        set_motion(&mut vcx, MotionPreference::Allow);

        let content = app.update_in(&mut vcx, |app, window, cx| {
            app.focus_active(window, cx);
            window.focused(cx).expect("terminal owns focus")
        });

        // Open Info, Files, and Changes tabs, then settle on Info.
        vcx.dispatch_action(ShowRightPanelFiles);
        vcx.dispatch_action(ShowRightPanelChanges);
        vcx.dispatch_action(ShowRightPanelInfo);
        settle_frames(&mut vcx);

        let info_bounds = tab_bounds(&mut vcx, "tool-tab-info");
        let scm_bounds = tab_bounds(&mut vcx, "tool-tab-changes");
        let pill_start = tab_bounds(&mut vcx, "tool-tab-pill");
        assert!(
            (pill_start.origin.x - info_bounds.origin.x).as_f32().abs() < 1.5,
            "pill should rest on Info: pill={pill_start:?} info={info_bounds:?}"
        );

        // Pointer click on Changes under Normal (140ms): mid-flight at 40ms, settled by 160ms.
        vcx.update(|window, cx| {
            window.click("tool-tab-changes", cx);
            assert!(
                content.is_focused(window),
                "pointer click on tool tab must not steal terminal focus"
            );
        });
        vcx.executor().advance_clock(Duration::from_millis(40));
        let mid_frames = render_and_step(&mut vcx);
        assert!(mid_frames > 0, "Normal pill glide must be active at 40ms");
        let pill_mid = tab_bounds(&mut vcx, "tool-tab-pill");
        assert!(
            pill_mid.origin.x > info_bounds.origin.x + px(1.)
                && pill_mid.origin.x < scm_bounds.origin.x - px(1.),
            "pill should be strictly between Info and Changes at 40ms: mid={pill_mid:?}, info={info_bounds:?}, scm={scm_bounds:?}"
        );

        // Still in flight at 80ms under Normal (140ms > 80ms).
        vcx.executor().advance_clock(Duration::from_millis(40));
        let normal_80_frames = render_and_step(&mut vcx);
        assert!(
            normal_80_frames > 0,
            "Normal (140ms) should still be running at 80ms"
        );

        // Settle completely (past both 140ms pill and 190ms page entrance).
        vcx.executor().advance_clock(Duration::from_millis(160));
        let _ = render_and_step(&mut vcx);
        let settled_frames = render_and_step(&mut vcx);
        assert_eq!(settled_frames, 0, "pill must settle with 0 trailing frames");
        let scm_settled = tab_bounds(&mut vcx, "tool-tab-changes");
        let pill_end = tab_bounds(&mut vcx, "tool-tab-pill");
        assert!(
            (pill_end.origin.x - scm_settled.origin.x).as_f32().abs() < 1.5
                && (pill_end.size.width - scm_settled.size.width)
                    .as_f32()
                    .abs()
                    < 1.5,
            "pill must rest on Changes: pill={pill_end:?} scm={scm_settled:?}"
        );

        // Under Snappy (0.5x = 70ms), switching back to Info lands on Info by 75ms
        // (whereas Normal 140ms was still in flight at 80ms).
        set_motion(&mut vcx, MotionPreference::Snappy);
        vcx.update(|window, cx| window.click("tool-tab-info", cx));
        vcx.executor().advance_clock(Duration::from_millis(75));
        let _ = render_and_step(&mut vcx);
        let info_settled = tab_bounds(&mut vcx, "tool-tab-info");
        let pill_snappy = tab_bounds(&mut vcx, "tool-tab-pill");
        assert!(
            (pill_snappy.origin.x - info_settled.origin.x)
                .as_f32()
                .abs()
                < 1.5,
            "Snappy (70ms) pill must already rest on Info at 75ms: pill={pill_snappy:?} info={info_settled:?}"
        );
        vcx.executor().advance_clock(Duration::from_millis(40));
        let _ = render_and_step(&mut vcx);
        assert_eq!(
            render_and_step(&mut vcx),
            0,
            "Snappy switch must settle with 0 trailing frames"
        );

        // Under Fast (0.75x = 105ms), switching to Files is in flight at 35ms and lands by 115ms.
        set_motion(&mut vcx, MotionPreference::Fast);
        vcx.update(|window, cx| window.click("tool-tab-files", cx));
        vcx.executor().advance_clock(Duration::from_millis(35));
        assert!(
            render_and_step(&mut vcx) > 0,
            "Fast (105ms) pill must be active at 35ms"
        );
        vcx.executor().advance_clock(Duration::from_millis(80));
        let _ = render_and_step(&mut vcx);
        let files_fast = tab_bounds(&mut vcx, "tool-tab-files");
        let pill_fast = tab_bounds(&mut vcx, "tool-tab-pill");
        assert!(
            (pill_fast.origin.x - files_fast.origin.x).as_f32().abs() < 1.5,
            "Fast (105ms) pill must have landed on Files by 115ms: pill={pill_fast:?} files={files_fast:?}"
        );
        settle_frames(&mut vcx);

        // Under Off (Reduce), switching to Changes settles in 0 animation frames.
        set_motion(&mut vcx, MotionPreference::Reduce);
        vcx.update(|window, cx| window.click("tool-tab-changes", cx));
        let off_frames = render_and_step(&mut vcx);
        assert_eq!(off_frames, 0, "Off mode must settle in 0 animation frames");
        let scm_off = tab_bounds(&mut vcx, "tool-tab-changes");
        let pill_off = tab_bounds(&mut vcx, "tool-tab-pill");
        assert!(
            (pill_off.origin.x - scm_off.origin.x).as_f32().abs() < 1.5
                && (pill_off.size.width - scm_off.size.width).as_f32().abs() < 1.5,
            "pill must land immediately on Changes under Off: pill={pill_off:?} scm={scm_off:?}"
        );
        assert_eq!(
            app.read_with(&vcx, |app, _| app.right_panel_tab),
            RightPanelTab::Scm
        );
    }

    #[gpui_kit::test]
    fn tool_tab_pill_accelerates_on_keyboard_and_glides_on_active_tab_close(
        cx: &mut TestAppContext,
    ) {
        use lyrel_ui_base::actions::{FocusRightPanelNavigation, ShowRightPanelGitHub};

        lyrel_ui_base::i18n::set_locale("en");
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.simulate_resize(size(px(1200.), px(720.)));
        set_motion(&mut vcx, MotionPreference::Allow);
        // Widen right panel so Info, Files, Changes fit without horizontal scroll.
        app.update_in(&mut vcx, |app, _, _| {
            app.right_panel_width.set(360.);
        });

        vcx.dispatch_action(ShowRightPanelFiles);
        vcx.dispatch_action(ShowRightPanelChanges);
        vcx.dispatch_action(ShowRightPanelInfo);
        settle_frames(&mut vcx);

        let info_bounds = tab_bounds(&mut vcx, "tool-tab-info");
        let scm_bounds = tab_bounds(&mut vcx, "tool-tab-changes");

        // Keyboard navigation (0.7x = 98ms): rove from Info to Changes and press Enter.
        vcx.dispatch_action(FocusRightPanelNavigation);
        settle_frames(&mut vcx);
        vcx.update(|window, cx| {
            assert_eq!(window.find("tool-tab-info").focused(), Some(true));
            window.press("right", cx);
            window.press("right", cx);
            assert_eq!(window.find("tool-tab-changes").focused(), Some(true));
            window.press("enter", cx);
        });

        // Mid-flight at 30ms.
        vcx.executor().advance_clock(Duration::from_millis(30));
        let _ = render_and_step(&mut vcx);
        let pill_kbd_mid = tab_bounds(&mut vcx, "tool-tab-pill");
        assert!(
            pill_kbd_mid.origin.x > info_bounds.origin.x + px(1.)
                && pill_kbd_mid.origin.x < scm_bounds.origin.x - px(1.),
            "keyboard glide should be in flight at 30ms: {pill_kbd_mid:?}"
        );

        // Already landed on Changes at 105ms (98ms keyboard duration).
        vcx.executor().advance_clock(Duration::from_millis(75));
        let _ = render_and_step(&mut vcx);
        let scm_live = tab_bounds(&mut vcx, "tool-tab-changes");
        let pill_kbd_done = tab_bounds(&mut vcx, "tool-tab-pill");
        assert!(
            (pill_kbd_done.origin.x - scm_live.origin.x).as_f32().abs() < 1.5,
            "keyboard glide (98ms) must have landed by 105ms: pill={pill_kbd_done:?} scm={scm_live:?}"
        );
        settle_frames(&mut vcx);

        // Pointer click back to Info takes full 140ms — still clearly in flight at 60ms
        // (ease_out_quint(60/140) ≈ 0.939, whereas keyboard 98ms is > 99% at 60ms).
        vcx.update(|window, cx| window.click("tool-tab-info", cx));
        vcx.executor().advance_clock(Duration::from_millis(60));
        let _ = render_and_step(&mut vcx);
        let info_live = tab_bounds(&mut vcx, "tool-tab-info");
        let pill_ptr_60 = tab_bounds(&mut vcx, "tool-tab-pill");
        assert!(
            pill_ptr_60.origin.x > info_live.origin.x + px(1.5),
            "pointer glide (140ms) should still be moving at 60ms: pill={pill_ptr_60:?} info={info_live:?}"
        );
        settle_frames(&mut vcx);

        // Close active rightmost tab (Changes -> left neighbor Files): pill glides from Changes to Files.
        vcx.update(|window, cx| window.click("tool-tab-changes", cx));
        settle_frames(&mut vcx);
        let files_bounds = tab_bounds(&mut vcx, "tool-tab-files");
        let scm_before_close = tab_bounds(&mut vcx, "tool-tab-changes");
        vcx.update(|window, cx| window.click("tool-tab-close-changes", cx));
        vcx.executor().advance_clock(Duration::from_millis(35));
        let _ = render_and_step(&mut vcx);
        let pill_close_mid = tab_bounds(&mut vcx, "tool-tab-pill");
        assert!(
            pill_close_mid.origin.x > files_bounds.origin.x + px(1.)
                && pill_close_mid.origin.x < scm_before_close.origin.x - px(1.),
            "closing active rightmost tab should glide pill toward left neighbor Files: mid={pill_close_mid:?}, files={files_bounds:?}, scm={scm_before_close:?}"
        );
        settle_frames(&mut vcx);
        let files_after_close = tab_bounds(&mut vcx, "tool-tab-files");
        let pill_close_end = tab_bounds(&mut vcx, "tool-tab-pill");
        assert!(
            (pill_close_end.origin.x - files_after_close.origin.x)
                .as_f32()
                .abs()
                < 1.5
                && (pill_close_end.size.width - files_after_close.size.width)
                    .as_f32()
                    .abs()
                    < 1.5,
            "pill should settle on left neighbor Files: pill={pill_close_end:?} files={files_after_close:?}"
        );

        // Open GitHub so strip is [Info, Files, GitHub], close active middle tab Files -> right neighbor GitHub.
        vcx.dispatch_action(ShowRightPanelGitHub);
        settle_frames(&mut vcx);
        vcx.update(|window, cx| window.click("tool-tab-files", cx));
        settle_frames(&mut vcx);
        vcx.update(|window, cx| window.click("tool-tab-close-files", cx));
        settle_frames(&mut vcx);
        let github_after = tab_bounds(&mut vcx, "tool-tab-github");
        let pill_right_neighbor = tab_bounds(&mut vcx, "tool-tab-pill");
        assert!(
            (pill_right_neighbor.origin.x - github_after.origin.x)
                .as_f32()
                .abs()
                < 1.5
                && (pill_right_neighbor.size.width - github_after.size.width)
                    .as_f32()
                    .abs()
                    < 1.5,
            "closing middle tab should settle pill on right neighbor GitHub: pill={pill_right_neighbor:?} github={github_after:?}"
        );
    }

    #[gpui_kit::test]
    fn tool_tab_pill_snaps_from_offscreen_and_freezes_during_drag_reorder(cx: &mut TestAppContext) {
        use gpui_kit::{Modifiers, MouseButton, point};
        use lyrel_ui_base::actions::{
            ShowRightPanelGitHub, ShowRightPanelMonitor, ShowRightPanelSessions,
        };

        lyrel_ui_base::i18n::set_locale("en");
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        vcx.simulate_resize(size(px(1000.), px(720.)));
        set_motion(&mut vcx, MotionPreference::Allow);
        // Keep panel narrow (240px) so 6 tabs overflow the horizontal strip.
        app.update_in(&mut vcx, |app, _, _| {
            app.right_panel_width.set(240.);
        });

        vcx.dispatch_action(ShowRightPanelFiles);
        vcx.dispatch_action(ShowRightPanelChanges);
        vcx.dispatch_action(ShowRightPanelGitHub);
        vcx.dispatch_action(ShowRightPanelSessions);
        vcx.dispatch_action(ShowRightPanelMonitor);
        vcx.dispatch_action(ShowRightPanelInfo);
        settle_frames(&mut vcx);

        // Scroll the horizontal tab strip all the way right so Info is off-screen left.
        let strip_bounds = tab_bounds(&mut vcx, "side-panel-tool-scroll");
        vcx.simulate_event(gpui_kit::ScrollEvent {
            position: strip_bounds.center(),
            delta: gpui_kit::ScrollDelta::Pixels(point(px(-500.), px(0.))),
            ..Default::default()
        });
        settle_frames(&mut vcx);
        let info_scrolled = tab_bounds(&mut vcx, "tool-tab-info");
        assert!(
            info_scrolled.right() <= strip_bounds.left(),
            "Info tab should be scrolled off-screen left: info={info_scrolled:?}, strip={strip_bounds:?}"
        );

        // Selecting Monitor while previous tab (Info) is off-screen must snap directly (no fly-in).
        vcx.update(|window, cx| window.click("tool-tab-monitor", cx));
        let _ = render_and_step(&mut vcx);
        let monitor_bounds = tab_bounds(&mut vcx, "tool-tab-monitor");
        let pill_snapped = tab_bounds(&mut vcx, "tool-tab-pill");
        assert!(
            (pill_snapped.origin.x - monitor_bounds.origin.x)
                .as_f32()
                .abs()
                < 1.5
                && (pill_snapped.size.width - monitor_bounds.size.width)
                    .as_f32()
                    .abs()
                    < 1.5,
            "pill must snap directly to Monitor when previous tab was off-screen: pill={pill_snapped:?}, monitor={monitor_bounds:?}"
        );
        settle_frames(&mut vcx);

        // Drag-reorder freeze: switch back to Info (scrolling it into view) and drag it past Files.
        vcx.dispatch_action(ShowRightPanelInfo);
        settle_frames(&mut vcx);

        let info_drag_start = tab_bounds(&mut vcx, "tool-tab-info");
        let files_drag_start = tab_bounds(&mut vcx, "tool-tab-files");
        let grab = info_drag_start.center();
        let drag_to = point(files_drag_start.center().x + px(12.), grab.y);
        vcx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(drag_to, Some(MouseButton::Left), Modifiers::none());
        let _ = render_and_step(&mut vcx);

        // During drag, the pill tracks the live dragged tab coordinate immediately (no lag behind pointer).
        let pill_during_drag = tab_bounds(&mut vcx, "tool-tab-pill");
        assert!(
            (pill_during_drag.center().x - drag_to.x).as_f32().abs() < 4.0,
            "pill must freeze onto live dragged tab coordinates without lag: pill={pill_during_drag:?}, drag_to={drag_to:?}"
        );

        vcx.simulate_mouse_up(drag_to, MouseButton::Left, Modifiers::none());
        settle_frames(&mut vcx);
        let info_after_drag = tab_bounds(&mut vcx, "tool-tab-info");
        let pill_after_drag = tab_bounds(&mut vcx, "tool-tab-pill");
        assert!(
            (pill_after_drag.origin.x - info_after_drag.origin.x)
                .as_f32()
                .abs()
                < 1.5,
            "pill must rest on reordered active tab after drop: pill={pill_after_drag:?}, info={info_after_drag:?}"
        );
    }

    #[gpui_kit::test]
    fn context_pane_nudge_fires_on_cross_repo_and_cross_host_but_is_silent_on_same_repo(
        cx: &mut TestAppContext,
    ) {
        use crate::ui::app::{LyrelApp, test_window::harness};
        use crate::ui::pane::{Pane, PaneSlot};
        use crate::ui::scm::status_cache::{GitStatusCache, RepoSnapshot};
        use lyrel_core::core::session::{RemoteTarget, WorkspaceId};
        use crate::legacy_terminal::view::quiet_test_pane;
        use lyrel_ui_base::host_ops::HostId;
        use crate::legacy_terminal::route::PaneWorkspace;

        lyrel_ui_base::i18n::set_locale("en");
        let (app, mut vcx) = harness(cx);
        vcx.simulate_resize(size(px(1200.), px(720.)));
        set_motion(&mut vcx, MotionPreference::Allow);
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.cursor_blink = false;
            cx.set_global(cfg);
        });

        let remote_target = RemoteTarget::Wsl {
            distro: "Ubuntu".into(),
        };
        let remote_host_id = remote_target.host_id();
        assert_ne!(remote_host_id, HostId::LOCAL);

        let (pane_a1, pane_a2, pane_b, pane_remote, _streams) =
            app.update_in(&mut vcx, |app, window, cx| {
                let (a1, s1) = quiet_test_pane(11, window, cx);
                let (a2, s2) = quiet_test_pane(12, window, cx);
                let (b, s3) = quiet_test_pane(13, window, cx);
                let (rem, s4) = quiet_test_pane(14, window, cx);
                for view in [&a1, &a2, &b, &rem] {
                    LyrelApp::watch_terminal(view, window, cx);
                }
                let left = Pane::split_node(
                    gpui_kit::Axis::Vertical,
                    0.5,
                    Pane::leaf(PaneSlot::Ready(a1.clone())),
                    Pane::leaf(PaneSlot::Ready(a2.clone())),
                );
                let right = Pane::split_node(
                    gpui_kit::Axis::Vertical,
                    0.5,
                    Pane::leaf(PaneSlot::Ready(b.clone())),
                    Pane::leaf(PaneSlot::Ready(rem.clone())),
                );
                app.tabs.push(crate::ui::tab::Tab::new(Pane::split_node(
                    gpui_kit::Axis::Horizontal,
                    0.5,
                    left,
                    right,
                )));
                app.tabs.select(0);

                // Seed two panes in the same repo (/repo-a/src and /repo-a/tests),
                // one pane in a different repo (/repo-b), and one pane with /repo-b on a remote host.
                let seed = |view: &gpui_kit::Entity<crate::legacy_terminal::view::TerminalView>,
                            host: HostId,
                            cwd: &str,
                            root: &str,
                            cx: &mut gpui_kit::Context<LyrelApp>| {
                    let cwd_pb = std::path::PathBuf::from(cwd);
                    let root_pb = std::path::PathBuf::from(root);
                    view.update(cx, |view, _| {
                        view.set_git_status_cwd_for_test(Some(cwd_pb.clone()));
                        view.terminal.seed_cwd(Some(cwd_pb.clone()));
                    });
                    cx.default_global::<GitStatusCache>().finish_probe(
                        host,
                        &cwd_pb,
                        Some(RepoSnapshot {
                            root: root_pb.clone(),
                            home: root_pb,
                            branch: "main".into(),
                            counts: Some((0, 0)),
                        }),
                    );
                };
                seed(&a1, HostId::LOCAL, "/repo-a/src", "/repo-a", cx);
                seed(&a2, HostId::LOCAL, "/repo-a/tests", "/repo-a", cx);
                seed(&b, HostId::LOCAL, "/repo-b", "/repo-b", cx);
                rem.update(cx, |view, _| {
                    view.set_workspace(Some(PaneWorkspace {
                        workspace: WorkspaceId::new(),
                        target: remote_target.clone(),
                        spec: None,
                        label: Some("Ubuntu".into()),
                        resize_echo: false,
                    }));
                });
                seed(&rem, remote_host_id, "/repo-b", "/repo-b", cx);
                cx.notify();
                (a1, a2, b, rem, (s1, s2, s3, s4))
            });

        // Focus pane_a1 and open the side panel on Info; settle completely.
        app.update_in(&mut vcx, |_, window, cx| {
            pane_a1.read(cx).focus_handle.clone().focus(window, cx);
        });
        vcx.dispatch_action(ShowRightPanelInfo);
        settle_frames(&mut vcx);

        let resting_y = tab_bounds(&mut vcx, "right-panel-context-header").origin.y;
        let body_resting_y = tab_bounds(&mut vcx, "right-panel-context-body").origin.y;

        // 1. Switching to pane_a2 (same HostId::LOCAL, same repo root "/repo-a") produces ZERO animation.
        app.update_in(&mut vcx, |_, window, cx| {
            pane_a2.read(cx).focus_handle.clone().focus(window, cx);
        });
        let _ = render_and_step(&mut vcx);
        assert_eq!(
            tab_bounds(&mut vcx, "right-panel-context-header").origin.y,
            resting_y,
            "same-repo switch must not offset the context header on frame 0"
        );
        vcx.executor().advance_clock(Duration::from_millis(25));
        let same_repo_frames = render_and_step(&mut vcx);
        assert_eq!(
            same_repo_frames, 0,
            "switching panes within the same repo root must produce 0 animation frames"
        );
        assert_eq!(
            tab_bounds(&mut vcx, "right-panel-context-header").origin.y,
            resting_y,
            "same-repo switch must not offset the context header"
        );

        // 2. Switching to pane_b (different repo root "/repo-b") triggers a 140ms 0.25rem vertical nudge on the header only.
        app.update_in(&mut vcx, |_, window, cx| {
            pane_b.read(cx).focus_handle.clone().focus(window, cx);
        });
        vcx.executor().advance_clock(Duration::from_millis(25));
        let cross_repo_frames = render_and_step(&mut vcx);
        assert!(
            cross_repo_frames > 0,
            "cross-repo context shift must animate the context header nudge"
        );
        let nudged_y = tab_bounds(&mut vcx, "right-panel-context-header").origin.y;
        assert!(
            nudged_y > resting_y + px(0.2),
            "context header should be vertically nudged during cross-repo shift: nudged={nudged_y:?}, resting={resting_y:?}"
        );
        assert_eq!(
            tab_bounds(&mut vcx, "right-panel-context-body").origin.y,
            body_resting_y,
            "scrollable panel body must remain steady during context header nudge"
        );
        // Terminal focus must remain on pane_b.
        app.update_in(&mut vcx, |_, window, cx| {
            assert!(
                pane_b.read(cx).focus_handle.is_focused(window),
                "context nudge must never steal terminal focus"
            );
        });
        // Settle after 140ms -> returns to exact resting_y with 0 trailing frames.
        vcx.executor().advance_clock(Duration::from_millis(140));
        let _ = render_and_step(&mut vcx);
        assert_eq!(render_and_step(&mut vcx), 0, "nudge must settle cleanly");
        assert!(
            (tab_bounds(&mut vcx, "right-panel-context-header").origin.y - resting_y)
                .as_f32()
                .abs()
                < 0.5,
            "context header must return to resting_y after settle"
        );

        // 3. Switching to pane_remote (same path "/repo-b", different HostId) also triggers the header nudge.
        app.update_in(&mut vcx, |_, window, cx| {
            pane_remote.read(cx).focus_handle.clone().focus(window, cx);
        });
        vcx.executor().advance_clock(Duration::from_millis(25));
        assert!(
            render_and_step(&mut vcx) > 0,
            "cross-host context shift must animate the context header nudge"
        );
        assert!(
            tab_bounds(&mut vcx, "right-panel-context-header").origin.y > resting_y + px(0.2),
            "cross-host switch should vertically nudge the context header"
        );
        assert_eq!(
            tab_bounds(&mut vcx, "right-panel-context-body").origin.y,
            body_resting_y,
            "scrollable panel body must remain steady during cross-host header nudge"
        );
        settle_frames(&mut vcx);

        // 4. Snappy (0.5x = 70ms) settles by 80ms.
        set_motion(&mut vcx, MotionPreference::Snappy);
        app.update_in(&mut vcx, |_, window, cx| {
            pane_a1.read(cx).focus_handle.clone().focus(window, cx);
        });
        vcx.executor().advance_clock(Duration::from_millis(80));
        let _ = render_and_step(&mut vcx);
        assert_eq!(
            render_and_step(&mut vcx),
            0,
            "Snappy (70ms) context nudge must settle by 80ms"
        );

        // 5. Off (Reduce) settles in 0 animation frames immediately at resting_y.
        set_motion(&mut vcx, MotionPreference::Reduce);
        app.update_in(&mut vcx, |_, window, cx| {
            pane_b.read(cx).focus_handle.clone().focus(window, cx);
        });
        let _ = render_and_step(&mut vcx);
        assert!(
            (tab_bounds(&mut vcx, "right-panel-context-header").origin.y - resting_y)
                .as_f32()
                .abs()
                < 0.5,
            "Off mode must keep context header at resting_y immediately"
        );
        vcx.executor().advance_clock(Duration::from_millis(25));
        assert_eq!(
            render_and_step(&mut vcx),
            0,
            "Off mode must produce 0 animation frames on cross-repo shift"
        );
    }
}
