//! Native view for the Runtime's revisioned viewport. It never interprets PTY output.

mod connection;
#[cfg(feature = "test-support")]
mod document;
mod graphics;
mod grid;
mod input;
#[cfg(feature = "test-support")]
pub(crate) mod transport_gate;
pub(crate) mod tsp;

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    scroll::Scrollbar,
};
use gpui_kit::{
    AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use lyrel_terminal::cmd_editor::CmdEditor;
use lyrel_terminal::fuzzy::match_line as fuzzy_match_line;
use lyrel_terminal::highlight::{TokenKind, highlight as highlight_shell_line};
use lyrel_terminal::input::{KeyEventType, KeyFlags, key_event_to_bytes, key_release_to_bytes};
use lyrel_terminal::prompt_completion::{ghost_completion, rank_completions};
use lyrel_terminal::reverse_search::{Action as ReverseSearchAction, ReverseSearch};
use lyrel_terminal::scrollbar::{GridScroll, TerminalScrollHandle};
use lyrel_terminal::view::PasteText;
use lyrel_ui_base::actions::{
    FindNext, FindPrevious, JumpToNextPrompt, JumpToPreviousPrompt, SendBackTab, SendTab,
};
use lyrel_ui_base::i18n::{L10nKey, t};
use lyrel_wire::push::{CellSize, SurfaceEnvironment};
use lyrel_wire::terminal::{
    Color as WireColor, DrainingConnection, Launch, Process, Row, Screen, Size, Terminal,
    TerminalModes, TerminalNotification, TerminalProgress, TerminalProgressState,
};
use smol::channel::Sender;

pub(crate) use self::connection::Route;
pub(crate) use self::connection::connect_push;
use self::connection::{Command, Entry, Event};

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingPtyConfirm {
    confirm_id: uuid::Uuid,
    sender_label: String,
    submit: bool,
    preview: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PathPickerMode {
    GoToDirectory,
    InsertPath,
}

struct PathPickerState {
    mode: PathPickerMode,
    base_dir: PathBuf,
    entries: Vec<(String, PathBuf, bool)>,
    query: String,
    selected: usize,
    input: Entity<InputState>,
    _sub: Subscription,
}

pub(crate) type TerminalOpenedHandler = Arc<dyn Fn(Terminal, &mut Window, &mut gpui_kit::App)>;

pub struct TerminalView {
    focus: FocusHandle,
    commands: Sender<Command>,
    identity: Option<Terminal>,
    on_opened: Option<TerminalOpenedHandler>,
    on_open_path: Option<tsp::OpenPathSink>,
    route: Route,
    live: Option<(Screen, Arc<[Row]>)>,
    painted: Option<Arc<connection::Painted>>,
    #[cfg(feature = "test-support")]
    gate: Option<Arc<std::sync::Mutex<transport_gate::PaintLog>>>,
    graphics: Arc<graphics::Graphics>,
    tsp: tsp::TspSurfaceStore,
    draft_checker: Option<tsp::DraftConflictChecker>,
    program_status: Option<lyrel_wire::push::ProgramStatusSnapshot>,
    pending_pty_confirms: Vec<PendingPtyConfirm>,
    history: Arc<[Row]>,
    history_pending: bool,
    size: Size,
    grid_origin: gpui_kit::Point<gpui_kit::Pixels>,
    cell_size: gpui_kit::Size<gpui_kit::Pixels>,
    selection: Option<lyrel_terminal::smart_select::SelectionSpan>,
    drag_anchor: Option<(usize, usize)>,
    drag_end: Option<(usize, usize)>,
    selecting: bool,
    scroll_accum: f32,
    hovered_link: Option<lyrel_terminal::link::HoveredLink>,
    search_query: String,
    search_open: bool,
    search_case_sensitive: bool,
    search_index: usize,
    search_input: Option<Entity<InputState>>,
    _search_sub: Option<Subscription>,
    scroll_handle: TerminalScrollHandle,
    scroll_offset: usize,
    cmd_editor: CmdEditor,
    cmd_editor_open: bool,
    command_history: Vec<String>,
    reverse_search: Option<ReverseSearch>,
    font_size: f32,
    error: Option<String>,
    marked_text: String,
    connected: bool,
    title: String,
    cwd: Option<PathBuf>,
    shell_name: Option<String>,
    muted: bool,
    unread: bool,
    prompt_rows: Vec<usize>,
    prompt_anchors: Vec<u64>,
    progress: Option<TerminalProgress>,
    progress_percent: Option<u8>,
    last_notification_seq: u64,
    path_picker: Option<PathPickerState>,
    window_visible: bool,
    pane_visible: bool,
    hour12: bool,
    last_sent_environment: Option<(bool, bool, SurfaceEnvironment)>,
    _theme_sub: Subscription,
    _visibility_sub: Subscription,
}

pub(crate) const INITIAL_SIZE: Size = Size { cols: 80, rows: 24 };

impl TerminalView {
    pub(crate) fn new(
        route: Route,
        launch: Result<Launch, anyhow::Error>,
        identity: Option<Terminal>,
        font_size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (commands, receive) = smol::channel::bounded(1024);
        let (send, events) = smol::channel::bounded(2);
        let disk_history = cx
            .try_global::<lyrel_ui_base::config::Config>()
            .map_or_else(
                || lyrel_foundation::core::config::Config::load().disk_history,
                |cfg| cfg.disk_history,
            );
        let initial_cwd = launch
            .as_ref()
            .ok()
            .and_then(|l| l.cwd.as_deref())
            .map(PathBuf::from);
        let shell_name = launch
            .as_ref()
            .ok()
            .and_then(|l| l.argv.first())
            .map(|program| {
                std::path::Path::new(program)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(program)
                    .to_string()
            });
        let start = match identity {
            Some(terminal) => Ok(Entry::Attach(terminal)),
            None => launch.map(|launch| Entry::Open {
                launch,
                disk_history,
            }),
        };
        // Unit tests under GPUI's deterministic `TestScheduler` must not spawn
        // real OS threads that wake the test executor across threads.
        let error = if cfg!(test) {
            start.err().map(|error| format!("{error:#}"))
        } else {
            start
                .and_then(|entry| connection::start(route.clone(), entry, receive, send))
                .err()
                .map(|error| format!("{error:#}"))
        };
        cx.spawn_in(window, async move |view, cx| {
            while let Ok(event) = events.recv().await {
                if view
                    .update_in(cx, |view, window, cx| view.accept(event, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.on_release(|view, cx| view.graphics.retire(None, cx))
            .detach();
        let window_visible = window.is_visible();
        let theme_sub = cx.observe_global::<gpui_kit::component::Theme>(|this, cx| {
            this.sync_environment(cx);
        });
        let visibility_sub =
            cx.observe_window_visibility(window, |this, visibility, _window, cx| {
                this.window_visible = visibility.is_visible();
                this.sync_environment(cx);
            });
        if matches!(route, Route::Local) {
            let bg = cx
                .background_executor()
                .spawn(async move { load_local_shell_history(600) });
            cx.spawn(async move |view, cx| {
                let seeded = bg.await;
                if !seeded.is_empty() {
                    let _ = view.update(cx, |this, _| {
                        if this.command_history.is_empty() {
                            this.command_history = seeded;
                        } else {
                            let tail = std::mem::take(&mut this.command_history);
                            this.command_history = seeded;
                            for cmd in tail {
                                this.record_command_history(cmd);
                            }
                        }
                    });
                }
            })
            .detach();
        }
        Self {
            focus: cx.focus_handle(),
            commands,
            identity,
            on_opened: None,
            on_open_path: None,
            route,
            live: None,
            painted: None,
            #[cfg(feature = "test-support")]
            gate: None,
            graphics: Arc::default(),
            tsp: tsp::TspSurfaceStore::default(),
            draft_checker: None,
            program_status: None,
            pending_pty_confirms: Vec::new(),
            history: Arc::from([]),
            history_pending: false,
            size: INITIAL_SIZE,
            grid_origin: gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(0.)),
            cell_size: gpui_kit::size(gpui_kit::px(8.), gpui_kit::px(16.)),
            selection: None,
            drag_anchor: None,
            drag_end: None,
            selecting: false,
            scroll_accum: 0.0,
            hovered_link: None,
            search_query: String::new(),
            search_open: false,
            search_case_sensitive: false,
            search_index: 0,
            search_input: None,
            _search_sub: None,
            scroll_handle: TerminalScrollHandle::default(),
            scroll_offset: 0,
            cmd_editor: CmdEditor::new(),
            cmd_editor_open: false,
            command_history: Vec::new(),
            reverse_search: None,
            font_size,
            error,
            marked_text: String::new(),
            connected: false,
            title: "Terminal".to_string(),
            cwd: initial_cwd,
            shell_name,
            muted: false,
            unread: false,
            prompt_rows: Vec::new(),
            prompt_anchors: Vec::new(),
            progress: None,
            progress_percent: None,
            last_notification_seq: 0,
            path_picker: None,
            window_visible,
            pane_visible: true,
            hour12: regional_hour12(),
            last_sent_environment: None,
            _theme_sub: theme_sub,
            _visibility_sub: visibility_sub,
        }
    }

    /// Updates whether this terminal's tab/pane is currently shown in the
    /// workbench (inactive tabs and zoom-hidden splits are not visible).
    pub(crate) fn set_pane_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.pane_visible != visible {
            self.pane_visible = visible;
            self.sync_environment(cx);
        }
    }

    /// Whether this terminal's tab/pane is currently shown in the workbench.
    /// Lets render passes skip redundant entity updates when nothing changed.
    pub(crate) fn is_pane_visible(&self) -> bool {
        self.pane_visible
    }

    /// Pushes the controlling window's live environment (`cell`, `dark`,
    /// `hour12`, `visible`) to the runtime whenever any component changes.
    ///
    /// Read-only observers also report `visible` so the runtime can pause
    /// paint acks when every attached window is hidden; the runtime ignores
    /// their `cell`/`dark`/`hour12` fields (ADR-0008). The controller flag is
    /// part of the dedup key: when a read-only observer is promoted to
    /// controller, the runtime re-keys the authoritative environment to this
    /// window, so the same values MUST be re-sent even though nothing in the
    /// tuple itself changed.
    fn sync_environment(&mut self, cx: &mut Context<Self>) {
        if !self.connected {
            return;
        }
        let environment = SurfaceEnvironment {
            cell: Some(CellSize {
                w: self.cell_size.width.as_f32().round().max(1.0) as u32,
                h: self.cell_size.height.as_f32().round().max(1.0) as u32,
            }),
            dark: Some(cx.theme().mode.is_dark()),
            hour12: Some(self.hour12),
        };
        let visible = self.window_visible && self.pane_visible;
        let controlling = self.controller();
        if self.last_sent_environment == Some((controlling, visible, environment)) {
            return;
        }
        if self
            .commands
            .try_send(Command::SyncEnvironment {
                visible,
                environment,
            })
            .is_ok()
        {
            self.last_sent_environment = Some((controlling, visible, environment));
        }
    }

    pub(crate) fn set_font_size(&mut self, font_size: f32, cx: &mut Context<Self>) {
        self.font_size = font_size;
        cx.notify();
    }

    pub(crate) fn set_draft_conflict_checker(&mut self, checker: tsp::DraftConflictChecker) {
        self.draft_checker = Some(checker);
    }

    pub(crate) fn set_on_opened(&mut self, handler: TerminalOpenedHandler) {
        self.on_opened = Some(handler);
    }

    /// Installs the workbench Block opener used by TSP `actions.open` and
    /// Markdown links for local/workspace paths. Never invokes the OS opener.
    pub(crate) fn set_on_open_path(&mut self, handler: tsp::OpenPathSink) {
        self.on_open_path = Some(handler);
    }

    fn tsp_host_env(&self) -> tsp::TspHostEnv {
        tsp::TspHostEnv {
            cwd: self.cwd.clone(),
            on_open_path: self.on_open_path.clone(),
        }
    }

    #[cfg(test)]
    pub(crate) fn open_tsp_path_for_test(
        &self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut gpui_kit::App,
    ) {
        if let Some(sink) = &self.on_open_path {
            sink(path, window, cx);
        }
    }

    /// Explicitly asks `lyrel-runtime` to close this terminal (`ClientRequest::Close`),
    /// terminating the underlying `lyrel-holder` and shell/agent process and releasing
    /// associated runtime resources.
    pub(crate) fn close_terminal(&mut self, cx: &mut Context<Self>) {
        self.connected = false;
        self.send(Command::Close, cx);
        cx.notify();
    }

    pub(crate) fn apply_patch_request(
        &mut self,
        request: lyrel_wire::patch::PatchApplyRequest,
        cx: &mut Context<Self>,
    ) {
        self.send(Command::ApplyPatch(request), cx);
        cx.notify();
    }

    fn handle_patch_action(&mut self, action: tsp::PatchAction, cx: &mut Context<Self>) {
        let bare_ssh = self.route.is_bare_ssh();
        let controlling = self.controller();
        match action {
            tsp::PatchAction::Approve(request) => {
                match self.tsp.begin_patch_approval(
                    request,
                    bare_ssh,
                    controlling,
                    self.draft_checker.as_ref(),
                ) {
                    tsp::PatchDispatchDecision::Dispatch(req) => {
                        self.send(Command::ApplyPatch(req), cx);
                    }
                    tsp::PatchDispatchDecision::InterceptedDraftConflict(_) => {}
                    tsp::PatchDispatchDecision::Blocked(msg) => {
                        self.error = Some(msg.to_owned());
                    }
                }
            }
            tsp::PatchAction::ConfirmDraftConflict {
                surface_id,
                node_id,
            } => {
                if let Some(req) = self.tsp.confirm_draft_conflict(&surface_id, &node_id) {
                    self.send(Command::ApplyPatch(req), cx);
                }
            }
            tsp::PatchAction::ConfirmSensitive {
                surface_id,
                node_id,
            } => {
                if let Some(req) = self.tsp.confirm_sensitive_patch(&surface_id, &node_id) {
                    self.send(Command::ApplyPatch(req), cx);
                }
            }
            tsp::PatchAction::CancelPrompt {
                surface_id,
                node_id,
            } => {
                self.tsp.cancel_patch_prompt(&surface_id, &node_id);
            }
        }
        cx.notify();
    }

    fn respond_pty_confirm(
        &mut self,
        confirm_id: uuid::Uuid,
        approved: bool,
        cx: &mut Context<Self>,
    ) {
        self.pending_pty_confirms
            .retain(|item| item.confirm_id != confirm_id);
        self.send(
            Command::RespondPtyConfirm {
                confirm_id,
                approved,
            },
            cx,
        );
        cx.notify();
    }

    pub(crate) fn send_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if !text.is_empty() {
            self.send(Command::Input(text.as_bytes().to_vec()), cx);
        }
    }

    pub(crate) fn terminal_focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.live.as_ref().and_then(|(s, _)| match s.process {
            Process::Running { pid } => Some(pid),
            _ => None,
        })
    }

    pub(crate) fn toggle_find(&mut self, cx: &mut Context<Self>) {
        self.search_open = !self.search_open;
        cx.notify();
    }

    pub(crate) fn clear_screen(&mut self, cx: &mut Context<Self>) {
        self.clear_scrollback(cx);
    }

    pub(crate) fn clear_scrollback(&mut self, cx: &mut Context<Self>) {
        self.history = Arc::from([]);
        self.scroll_offset = 0;
        self.selection = None;
        self.drag_anchor = None;
        self.drag_end = None;
        let alt = self
            .live
            .as_ref()
            .is_some_and(|(s, _)| s.modes.contains(TerminalModes::ALT_SCREEN));
        if alt {
            self.send(Command::Input(b"\x0c".to_vec()), cx);
        } else {
            self.send(Command::Input(b"\x1b[2J\x1b[3J\x1b[H\x0c".to_vec()), cx);
        }
        cx.notify();
    }

    pub(crate) fn is_running(&self) -> bool {
        self.live.as_ref().is_some_and(|(s, _)| {
            matches!(s.process, Process::Running { .. } | Process::SshConnected)
        })
    }

    pub(crate) fn has_selection(&self) -> bool {
        self.selection.is_some()
            || matches!((self.drag_anchor, self.drag_end), (Some(a), Some(b)) if a != b)
    }

    fn combined_rows(&self) -> Vec<Row> {
        let alt_screen = self
            .live
            .as_ref()
            .is_some_and(|(s, _)| s.modes.contains(TerminalModes::ALT_SCREEN));
        let live_rows = self
            .live
            .as_ref()
            .map_or_else(|| Arc::from([]), |(_, rows)| rows.clone());
        let live_visible = self.tsp.visible_rows(&live_rows, alt_screen);
        if alt_screen || self.history.is_empty() {
            return live_visible.to_vec();
        }
        let mut out = Vec::with_capacity(self.history.len() + live_visible.len());
        out.extend(self.history.iter().cloned());
        out.extend(live_visible.iter().cloned());
        out
    }

    fn viewport_rows(&self) -> (Arc<[Row]>, usize) {
        let combined = self.combined_rows();
        let total = combined.len();
        let screen_rows = usize::from(self.size.rows).max(1);
        if total <= screen_rows {
            return (Arc::from(combined), 0);
        }
        let max_offset = total.saturating_sub(screen_rows);
        let offset = self.scroll_offset.min(max_offset);
        let end = total - offset;
        let start = end.saturating_sub(screen_rows);
        (Arc::from(&combined[start..end]), start)
    }

    fn selection_spans_for(&self, rows: &[Row]) -> Vec<(usize, usize, usize)> {
        if let Some(span) = self.selection {
            if span.row < rows.len() {
                return vec![(span.row, span.start_col, span.end_col)];
            }
            return Vec::new();
        }
        let (Some(a), Some(b)) = (self.drag_anchor, self.drag_end) else {
            return Vec::new();
        };
        if a == b || rows.is_empty() {
            return Vec::new();
        }
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        let max_col = usize::from(self.size.cols).saturating_sub(1);
        let mut out = Vec::new();
        let last_row = end.0.min(rows.len().saturating_sub(1));
        for r in start.0..=last_row {
            let c0 = if r == start.0 { start.1 } else { 0 };
            let c1 = if r == end.0 { end.1 } else { max_col };
            if c0 <= c1 {
                out.push((r, c0, c1));
            }
        }
        out
    }

    pub(crate) fn selected_text(&self, cx: &gpui_kit::App) -> Option<String> {
        let (rows, _) = self.viewport_rows();
        let spans = self.selection_spans_for(&rows);
        if spans.is_empty() {
            return None;
        }
        let trim_trailing = cx
            .try_global::<lyrel_ui_base::config::Config>()
            .is_none_or(|c| c.clipboard_trim_trailing_spaces);
        let mut lines = Vec::with_capacity(spans.len());
        for (row_idx, start_col, end_col) in spans {
            let Some(row) = rows.get(row_idx) else {
                continue;
            };
            let (text, col_to_byte) = lyrel_terminal::smart_select::row_text_with_columns(row);
            if text.is_empty() || start_col >= col_to_byte.len() {
                lines.push(String::new());
                continue;
            }
            let b0 = col_to_byte[start_col];
            let b1 = if end_col + 1 < col_to_byte.len() {
                col_to_byte[end_col + 1]
            } else {
                text.len()
            };
            let slice = text.get(b0..b1).unwrap_or("");
            if trim_trailing {
                lines.push(slice.trim_end().to_string());
            } else {
                lines.push(slice.to_string());
            }
        }
        let joined = lines.join("\n");
        if joined.is_empty() {
            None
        } else {
            Some(joined)
        }
    }

    pub(crate) fn copy_selection(&self, cx: &mut gpui_kit::App) -> bool {
        if let Some(text) = self.selected_text(cx) {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
            true
        } else {
            false
        }
    }

    pub(crate) fn paste_from_clipboard(&mut self, cx: &mut Context<Self>) {
        if !self.controller() && !self.cmd_editor_open {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let bracketed = self
            .live
            .as_ref()
            .is_some_and(|(screen, _)| screen.modes.contains(TerminalModes::BRACKETED_PASTE));
        let text = if let Some(text) = item.text() {
            Some(text)
        } else {
            item.entries().iter().find_map(|entry| match entry {
                gpui_kit::ClipboardEntry::Image(img) => {
                    lyrel_terminal::clipboard::stage_clipboard_image(img.bytes(), img.format())
                        .ok()
                        .map(|path| path.to_string_lossy().into_owned())
                }
                _ => None,
            })
        };
        if let Some(text) = text {
            if self.cmd_editor_open {
                self.cmd_editor.insert_pasted(&text);
                cx.notify();
                return;
            }
            self.scroll_offset = 0;
            let bytes = if bracketed {
                format!("\x1b[200~{text}\x1b[201~")
            } else {
                text
            };
            self.send(Command::Input(bytes.into_bytes()), cx);
        }
    }

    fn scroll_to_search_match(
        &mut self,
        matches: &[lyrel_terminal::search::SearchMatch],
        combined_len: usize,
    ) {
        if matches.is_empty() {
            return;
        }
        let m = matches[self.search_index % matches.len()];
        let screen_rows = usize::from(self.size.rows).max(1);
        let max_offset = combined_len.saturating_sub(screen_rows);
        let cur_end = combined_len.saturating_sub(self.scroll_offset.min(max_offset));
        let cur_start = cur_end.saturating_sub(screen_rows);
        if m.row < cur_start || m.row >= cur_end {
            let target_end = (m.row + screen_rows / 2 + 1).min(combined_len);
            self.scroll_offset = combined_len.saturating_sub(target_end).min(max_offset);
        }
    }

    fn open_link_target(&self, target: &str) {
        if target.starts_with("http://") || target.starts_with("https://") {
            crate::core::update::open_url(target);
        } else {
            let resolved = if is_abs_path_str(target) {
                PathBuf::from(target)
            } else if let Some(cwd) = &self.cwd {
                cwd.join(target)
            } else {
                PathBuf::from(target)
            };
            crate::ui::open_external_path(&resolved);
        }
    }

    fn shell_quote_path(path: &std::path::Path) -> String {
        let s = path.to_string_lossy();
        if s.chars()
            .any(|c| c.is_whitespace() || matches!(c, '\'' | '"' | '(' | ')' | '&' | ';'))
        {
            format!("'{}'", s.replace('\'', "''"))
        } else {
            s.into_owned()
        }
    }

    pub(crate) fn identity_live(&self) -> Option<Terminal> {
        self.identity
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn identity(&self) -> Option<Terminal> {
        self.identity
    }

    pub(crate) fn smart_select_at(
        &self,
        row: usize,
        col: usize,
    ) -> Option<lyrel_terminal::smart_select::SelectionSpan> {
        let (rows, _) = self.viewport_rows();
        lyrel_terminal::smart_select::select_word_in_row(&rows, row, col)
    }

    pub(crate) fn search_matches(
        &self,
        query: &str,
        case_sensitive: bool,
    ) -> Vec<lyrel_terminal::search::SearchMatch> {
        let rows = self.combined_rows();
        lyrel_terminal::search::find_matches(&rows, query, case_sensitive)
    }

    pub(crate) fn hovered_link_at(
        &self,
        row: usize,
        col: usize,
    ) -> Option<lyrel_terminal::link::HoveredLink> {
        let (rows, _) = self.viewport_rows();
        lyrel_terminal::link::link_at(&rows, row, col)
    }

    fn cell_at(&self, position: gpui_kit::Point<gpui_kit::Pixels>) -> Option<(usize, usize)> {
        if self.cell_size.width <= gpui_kit::px(0.) || self.cell_size.height <= gpui_kit::px(0.) {
            return None;
        }
        let dx = position.x - self.grid_origin.x;
        let dy = position.y - self.grid_origin.y;
        if dx < gpui_kit::px(0.) || dy < gpui_kit::px(0.) {
            return None;
        }
        let col = (dx / self.cell_size.width).floor().max(0.0) as usize;
        let row = (dy / self.cell_size.height).floor().max(0.0) as usize;
        Some((row, col))
    }

    fn mouse_reporting_active(&self) -> Option<(u64, TerminalModes)> {
        if !self.controller() {
            return None;
        }
        let (screen, _) = self.live.as_ref()?;
        let modes = screen.modes;
        let active = modes.contains(TerminalModes::MOUSE_REPORT_CLICK)
            || modes.contains(TerminalModes::MOUSE_DRAG)
            || modes.contains(TerminalModes::MOUSE_MOTION)
            || modes.contains(TerminalModes::MOUSE_REPORT_X10);
        active.then_some((screen.geometry_rev, modes))
    }

    fn send_pointer_sgr(
        &mut self,
        geometry_rev: u64,
        button_code: u8,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        press: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((row, col)) = self.cell_at(position) else {
            return;
        };
        let suffix = if press { 'M' } else { 'm' };
        let bytes = format!("\x1b[<{button_code};{};{}{suffix}", col + 1, row + 1).into_bytes();
        self.send(
            Command::PointerInput {
                geometry_rev,
                bytes,
            },
            cx,
        );
    }

    fn update_grid_metrics(&mut self, metrics: grid::GridMetrics, cx: &mut Context<Self>) {
        self.grid_origin = metrics.origin;
        self.cell_size = metrics.cell;
        self.scroll_handle.set_viewport(metrics.bounds);
        let history_len = self
            .live
            .as_ref()
            .map_or(self.history.len(), |(screen, _)| {
                let total = screen.history.end.saturating_sub(screen.history.first) as usize;
                total.max(self.history.len())
            });
        self.scroll_handle.sync(GridScroll {
            history: history_len,
            display_offset: self.scroll_offset,
            screen_lines: usize::from(metrics.size.rows),
            line_height: metrics.cell.height.as_f32().max(1.0),
        });
        if let Some(target_offset) = self.scroll_handle.take_pending()
            && target_offset != self.scroll_offset
        {
            let combined_len = self.combined_rows().len();
            let screen_rows = usize::from(metrics.size.rows).max(1);
            if target_offset + screen_rows > combined_len.saturating_sub(screen_rows) {
                self.read_history(cx);
            }
            self.scroll_offset = target_offset;
            cx.notify();
        }
        self.resize(metrics.size);
        self.sync_environment(cx);
    }

    pub(crate) fn title(&self) -> &str {
        &self.title
    }

    #[cfg(test)]
    pub(crate) fn set_title(&mut self, title: impl Into<String>, cx: &mut Context<Self>) {
        self.title = title.into();
        cx.notify();
    }

    pub(crate) fn cwd(&self) -> Option<&PathBuf> {
        self.cwd.as_ref()
    }

    pub(crate) fn shell_name(&self) -> Option<&str> {
        self.shell_name.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn set_cwd(&mut self, cwd: Option<PathBuf>, cx: &mut Context<Self>) {
        self.cwd = cwd;
        cx.notify();
    }

    pub(crate) fn set_muted(&mut self, muted: bool, cx: &mut Context<Self>) {
        self.muted = muted;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn mark_unread(&mut self, cx: &mut Context<Self>) {
        if !self.muted {
            self.unread = true;
            cx.notify();
        }
    }

    pub(crate) fn clear_unread(&mut self, cx: &mut Context<Self>) {
        self.unread = false;
        cx.notify();
    }

    pub(crate) fn is_unread(&self) -> bool {
        self.unread
    }

    #[cfg(test)]
    pub(crate) fn set_progress(&mut self, pct: Option<u8>, cx: &mut Context<Self>) {
        let clamped = pct.map(|p| p.min(100));
        self.progress_percent = clamped;
        self.progress = clamped.map(|p| TerminalProgress {
            state: TerminalProgressState::Normal,
            percent: Some(p),
        });
        cx.notify();
    }

    pub(crate) fn progress_percent(&self) -> Option<u8> {
        self.progress_percent
    }

    pub(crate) fn progress(&self) -> Option<TerminalProgress> {
        self.progress
    }

    pub(crate) fn is_hibernated(&self) -> bool {
        self.live
            .as_ref()
            .is_some_and(|(screen, _)| screen.hibernated)
    }

    pub(crate) fn hibernate(&mut self, cx: &mut Context<Self>) -> bool {
        let shell = self.shell_name.clone().map(|s| (s, Vec::new()));
        let Ok(mut req) = launch(self.cwd.clone(), shell) else {
            return false;
        };
        req.size = self.size;
        self.send(Command::Hibernate(req), cx)
    }

    pub(crate) fn scrollback_plain_text(&self) -> String {
        let rows = self.combined_rows();
        let mut lines = Vec::with_capacity(rows.len());
        for row in &rows {
            let (text, _) = lyrel_terminal::smart_select::row_text_with_columns(row);
            lines.push(text.trim_end().to_owned());
        }
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        lines.join("\n")
    }

    fn all_prompt_offsets(&self) -> Vec<usize> {
        let mut offsets = self.prompt_rows.clone();
        if let Some((screen, _)) = &self.live {
            let end = screen.history.end;
            for &anchor in &self.prompt_anchors {
                if anchor <= end {
                    offsets.push((end - anchor) as usize);
                }
            }
        }
        offsets.sort_unstable();
        offsets.dedup();
        offsets
    }

    #[cfg(test)]
    pub(crate) fn record_prompt_row(&mut self, row: usize) {
        if self.prompt_rows.last().copied() != Some(row) {
            self.prompt_rows.push(row);
        }
    }

    pub(crate) fn jump_to_previous_prompt(&mut self, cx: &mut Context<Self>) -> Option<usize> {
        let current = self.scroll_offset;
        let offsets = self.all_prompt_offsets();
        let target = offsets.into_iter().rev().find(|&r| r > current)?;
        let combined_len = self.combined_rows().len();
        let screen_rows = usize::from(self.size.rows).max(1);
        if target + screen_rows > combined_len.saturating_sub(screen_rows) {
            self.read_history(cx);
        }
        self.scroll_offset = target;
        cx.notify();
        Some(target)
    }

    pub(crate) fn jump_to_next_prompt(&mut self, cx: &mut Context<Self>) -> Option<usize> {
        let current = self.scroll_offset;
        let offsets = self.all_prompt_offsets();
        let target = offsets.into_iter().find(|&r| r < current)?;
        self.scroll_offset = target;
        cx.notify();
        Some(target)
    }

    pub(crate) fn program_status_snapshot(
        &self,
    ) -> Option<&lyrel_wire::push::ProgramStatusSnapshot> {
        self.program_status.as_ref()
    }

    pub(crate) fn record_command_history(&mut self, cmd: impl Into<String>) {
        let cmd = cmd.into();
        let trimmed = cmd.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.command_history.last().map(String::as_str) != Some(trimmed) {
            self.command_history.push(trimmed.to_owned());
        }
    }

    pub(crate) fn toggle_cmd_editor(&mut self, cx: &mut Context<Self>) {
        self.cmd_editor_open = !self.cmd_editor_open;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn cmd_editor_text(&self) -> String {
        self.cmd_editor.text()
    }

    pub(crate) fn cmd_editor_insert(&mut self, text: &str, cx: &mut Context<Self>) {
        self.cmd_editor.insert_str(text);
        cx.notify();
    }

    pub(crate) fn cmd_editor_ghost(&self) -> Option<String> {
        let text = self.cmd_editor.text();
        let refs: Vec<&str> = self
            .command_history
            .iter()
            .rev()
            .map(String::as_str)
            .collect();
        ghost_completion(&text, &refs)
    }

    pub(crate) fn cmd_editor_suggestions(&self) -> Vec<String> {
        let text = self.cmd_editor.text();
        let refs: Vec<&str> = self
            .command_history
            .iter()
            .rev()
            .map(String::as_str)
            .collect();
        rank_completions(&text, &refs)
            .into_iter()
            .take(5)
            .map(str::to_owned)
            .collect()
    }

    pub(crate) fn cmd_editor_accept_completion(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(suffix) = self.cmd_editor_ghost() else {
            return false;
        };
        self.cmd_editor.insert_str(&suffix);
        cx.notify();
        true
    }

    pub(crate) fn cmd_editor_submit(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let text = self.cmd_editor.text();
        if text.trim().is_empty() {
            return None;
        }
        let pasted_or_multiline = self.cmd_editor.pasted() || text.contains('\n');
        let bracketed = self
            .live
            .as_ref()
            .is_some_and(|(screen, _)| screen.modes.contains(TerminalModes::BRACKETED_PASTE));
        self.record_command_history(&text);
        let payload = if pasted_or_multiline && bracketed {
            format!("\x1b[200~{text}\x1b[201~\r")
        } else {
            format!("{text}\r")
        };
        self.scroll_offset = 0;
        self.send(Command::Input(payload.into_bytes()), cx);
        self.cmd_editor.clear();
        cx.notify();
        Some(text)
    }

    pub(crate) fn open_goto_directory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_path_picker(PathPickerMode::GoToDirectory, window, cx);
    }

    pub(crate) fn open_insert_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_path_picker(PathPickerMode::InsertPath, window, cx);
    }

    fn open_path_picker(
        &mut self,
        mode: PathPickerMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let base_dir = self
            .cwd
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let placeholder = match mode {
            PathPickerMode::GoToDirectory => {
                message("Filter directories to cd…", "过滤目录以跳转 (cd)…")
            }
            PathPickerMode::InsertPath => message(
                "Filter files or folders to insert…",
                "过滤要插入的文件或目录…",
            ),
        };
        let input = cx.new(|cx| {
            let st = InputState::new(window, cx).placeholder(placeholder);
            st.focus(window, cx);
            st
        });
        let sub = cx.subscribe_in(&input, window, |this, inp, ev, window, cx| match ev {
            InputEvent::Change => {
                let q = inp.read(cx).value().to_string();
                if let Some(picker) = this.path_picker.as_mut() {
                    picker.query = q;
                    picker.selected = 0;
                    cx.notify();
                }
            }
            InputEvent::PressEnter { .. } => {
                this.accept_path_picker(window, cx);
            }
            _ => {}
        });
        self.path_picker = Some(PathPickerState {
            mode,
            base_dir: base_dir.clone(),
            entries: Vec::new(),
            query: String::new(),
            selected: 0,
            input,
            _sub: sub,
        });
        let dirs_only = matches!(mode, PathPickerMode::GoToDirectory);
        let bg = cx
            .background_executor()
            .spawn(async move { scan_local_paths(&base_dir, dirs_only, 400) });
        cx.spawn(async move |view, cx| {
            let entries = bg.await;
            let _ = view.update(cx, |this, cx| {
                if let Some(picker) = this.path_picker.as_mut() {
                    picker.entries = entries;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn close_path_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.path_picker = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn filtered_path_entries(&self) -> Vec<(String, PathBuf, bool)> {
        let Some(picker) = &self.path_picker else {
            return Vec::new();
        };
        let q = picker.query.trim();
        if q.is_empty() {
            return picker.entries.iter().take(12).cloned().collect();
        }
        let mut scored: Vec<(i32, (String, PathBuf, bool))> = picker
            .entries
            .iter()
            .filter_map(|entry| fuzzy_match_line(&entry.0, q).map(|m| (m.score, entry.clone())))
            .collect();
        scored.sort_by_key(|a| std::cmp::Reverse(a.0));
        scored.into_iter().take(12).map(|(_, e)| e).collect()
    }

    fn accept_path_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let filtered = self.filtered_path_entries();
        let Some(picker) = &self.path_picker else {
            return;
        };
        let mode = picker.mode;
        let idx = picker.selected.min(filtered.len().saturating_sub(1));
        let chosen = filtered.get(idx).map(|(_, p, _)| p.clone()).or_else(|| {
            let typed = picker.query.trim();
            (!typed.is_empty()).then(|| {
                if is_abs_path_str(typed) {
                    PathBuf::from(typed)
                } else {
                    picker.base_dir.join(typed)
                }
            })
        });
        self.path_picker = None;
        window.focus(&self.focus, cx);
        if let Some(target) = chosen {
            let quoted = Self::shell_quote_path(&target);
            match mode {
                PathPickerMode::GoToDirectory => {
                    self.scroll_offset = 0;
                    self.send_text(&format!("cd {quoted}\r"), cx);
                }
                PathPickerMode::InsertPath => {
                    if self.cmd_editor_open {
                        self.cmd_editor.insert_pasted(&quoted);
                    } else {
                        self.scroll_offset = 0;
                        self.send_text(&quoted, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn open_reverse_search(&mut self, cx: &mut Context<Self>) {
        let frecency = vec![1.0; self.command_history.len()];
        self.reverse_search = Some(ReverseSearch::new(&self.command_history, &frecency));
        cx.notify();
    }

    pub(crate) fn close_reverse_search(&mut self, cx: &mut Context<Self>) {
        self.reverse_search = None;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn reverse_search_query(&self) -> Option<&str> {
        self.reverse_search.as_ref().map(ReverseSearch::query)
    }

    #[cfg(test)]
    pub(crate) fn reverse_search_selected(&self) -> Option<&str> {
        self.reverse_search
            .as_ref()
            .and_then(|rs| rs.selected_line(&self.command_history))
    }

    pub(crate) fn handle_reverse_search_key(
        &mut self,
        keystroke: &gpui_kit::Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        let frecency = vec![1.0; self.command_history.len()];
        let Some(rs) = self.reverse_search.as_mut() else {
            return false;
        };
        let is_control_key = matches!(
            keystroke.key.as_str(),
            "enter" | "escape" | "backspace" | "up" | "down"
        ) || keystroke.modifiers.control
            || keystroke.modifiers.alt
            || keystroke.modifiers.platform;
        if !is_control_key
            && let Some(ch) = keystroke.key_char.as_deref()
            && !ch.is_empty()
            && ch.chars().all(|c| !c.is_control())
        {
            rs.push_query(ch, &self.command_history, &frecency);
            cx.notify();
            return true;
        }
        if keystroke.key == "enter"
            && (keystroke.modifiers.control || keystroke.modifiers.platform)
            && let Some(line) = rs.selected_line(&self.command_history).map(str::to_owned)
        {
            self.reverse_search = None;
            self.record_command_history(&line);
            self.scroll_offset = 0;
            self.send(Command::Input(format!("{line}\r").into_bytes()), cx);
            cx.notify();
            return true;
        }
        match rs.handle_key(keystroke, &self.command_history, &frecency) {
            ReverseSearchAction::Redraw => {}
            ReverseSearchAction::Cancel => {
                self.reverse_search = None;
            }
            ReverseSearchAction::Accept(Some(line)) => {
                self.reverse_search = None;
                self.cmd_editor_open = true;
                self.cmd_editor.clear();
                self.cmd_editor.insert_str(&line);
            }
            ReverseSearchAction::Accept(None) => {
                self.reverse_search = None;
            }
            ReverseSearchAction::Run(line) => {
                self.reverse_search = None;
                self.record_command_history(&line);
                self.send(Command::Input(format!("{line}\r").into_bytes()), cx);
            }
        }
        cx.notify();
        true
    }

    /// Dispatches non-blocking `BULK` blob reads for uncached TSP `image`
    /// nodes. `take_blob_requests` marks blobs in-flight so repeated render
    /// passes never duplicate requests or emit `cx.notify()` loops.
    fn request_tsp_blobs(&mut self) {
        if !self.connected {
            return;
        }
        for request in self.tsp.take_blob_requests() {
            let blob_id = request.blob_id;
            if self
                .commands
                .try_send(Command::ReadBlob {
                    blob_id: blob_id.clone(),
                })
                .is_err()
            {
                self.tsp.cancel_blob_request(&blob_id);
            }
        }
    }

    /// Decodes fetched TSP blob bytes off the UI thread and installs the
    /// resulting `RenderImage` (or failure) into the surface store's cache.
    fn handle_tsp_blob(
        &mut self,
        blob_id: String,
        result: Result<(Option<String>, Vec<u8>), String>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok((mime, bytes)) => {
                cx.spawn(async move |this, cx| {
                    let decoded = cx
                        .background_spawn(
                            async move { tsp::decode_blob_image(&bytes, mime.as_deref()) },
                        )
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        this.tsp.complete_blob(&blob_id, decoded, cx);
                        cx.notify();
                    });
                })
                .detach();
            }
            Err(error) => {
                log::debug!("TSP blob {blob_id} unavailable: {error}");
                self.tsp.complete_blob(&blob_id, Err(error), cx);
            }
        }
    }

    fn accept(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Opened(terminal) => {
                let changed = self.identity != Some(terminal);
                self.identity = Some(terminal);
                self.connected = true;
                self.request_tsp_blobs();
                self.sync_environment(cx);
                if changed && let Some(handler) = self.on_opened.clone() {
                    handler(terminal, window, cx);
                }
            }
            Event::Frame(screen, rows, graphics, painted) => {
                self.painted = painted;
                if !Arc::ptr_eq(&self.graphics, &graphics) {
                    self.graphics.retire(Some(&graphics), cx);
                    self.graphics = graphics;
                }
                if self.identity.is_none() {
                    let term = screen.terminal;
                    self.identity = Some(term);
                    if let Some(handler) = self.on_opened.clone() {
                        handler(term, window, cx);
                    }
                }
                self.connected = true;
                let was_hibernated = self
                    .live
                    .as_ref()
                    .is_some_and(|(screen, _)| screen.hibernated);
                if screen.hibernated != was_hibernated {
                    self.history = Arc::from([]);
                    self.history_pending = false;
                }
                if let Some(title) = screen.title.as_deref().filter(|t| !t.trim().is_empty())
                    && self.title != title
                {
                    self.title = title.to_string();
                }
                if let Some(cwd_str) = screen.cwd.as_deref().filter(|c| !c.trim().is_empty()) {
                    let parsed = PathBuf::from(cwd_str);
                    if self.cwd.as_ref() != Some(&parsed) {
                        self.cwd = Some(parsed);
                    }
                }
                self.progress = screen.progress;
                self.progress_percent = screen.progress.and_then(|p| {
                    p.percent.or_else(|| {
                        matches!(p.state, TerminalProgressState::Indeterminate).then_some(50)
                    })
                });
                if !screen.prompt_anchors.is_empty() {
                    self.prompt_anchors = screen.prompt_anchors.clone();
                }
                if let Some(note) = screen.last_notification.clone()
                    && note.seq > self.last_notification_seq
                {
                    self.last_notification_seq = note.seq;
                    self.deliver_osc_notification(screen.terminal.id, note, window, cx);
                }
                self.live = Some((screen, rows));
                self.sync_environment(cx);
            }
            Event::Reliable(lyrel_wire::push::Change::Process(process), _) => {
                if let Some((screen, _)) = &mut self.live {
                    screen.process = process;
                }
            }
            Event::Reliable(lyrel_wire::push::Change::Controller(controller), client) => {
                if let Some((screen, _)) = &mut self.live {
                    screen.controlling = client.is_some() && client == controller;
                    if !screen.controlling {
                        self.pending_pty_confirms.clear();
                    }
                }
                self.sync_environment(cx);
            }
            Event::Reliable(lyrel_wire::push::Change::ProgramStatus(status), _) => {
                self.deliver_program_status_transition(&status, window, cx);
                self.program_status = Some(status);
            }
            Event::Reliable(
                lyrel_wire::push::Change::PtyConfirmRequest {
                    confirm_id,
                    sender,
                    submit,
                    preview,
                    ..
                },
                _,
            ) => {
                if self.controller()
                    && !self
                        .pending_pty_confirms
                        .iter()
                        .any(|item| item.confirm_id == confirm_id)
                {
                    let sender_label = sender
                        .block_id
                        .map(|b| format!("block:{b}"))
                        .unwrap_or_else(|| sender.client_id.to_string());
                    self.pending_pty_confirms.push(PendingPtyConfirm {
                        confirm_id,
                        sender_label,
                        submit,
                        preview,
                    });
                }
            }
            Event::Reliable(lyrel_wire::push::Change::CommandBoundary(boundary), _) => {
                if !boundary.cmdline.trim().is_empty() {
                    self.record_command_history(&boundary.cmdline);
                }
                self.deliver_command_boundary(&boundary, window, cx);
            }
            Event::Reliable(lyrel_wire::push::Change::Lifecycle(_), _) => {}
            Event::Surface(frame) => {
                self.tsp.apply_frame(frame);
                self.tsp.prepare_node_views(cx);
                self.request_tsp_blobs();
            }
            Event::SurfaceSnapshot(bytes) => {
                self.tsp.apply_snapshot_bytes(&bytes);
                self.tsp.prepare_node_views(cx);
                self.request_tsp_blobs();
            }
            Event::Blob { blob_id, result } => {
                self.handle_tsp_blob(blob_id, result, cx);
            }
            Event::PatchApplied(result) => {
                self.tsp.record_patch_result(result);
            }
            Event::History(older) => {
                self.history_pending = false;
                if !older.is_empty() {
                    if self.history.is_empty() {
                        self.history = older.into();
                    } else {
                        let first_existing = self.history[0].anchor;
                        let mut merged: Vec<Row> = older
                            .into_iter()
                            .filter(|r| r.anchor < first_existing)
                            .collect();
                        merged.extend(self.history.iter().cloned());
                        // Cap client-side cached scrollback to avoid unbounded RAM.
                        const MAX_CLIENT_HISTORY: usize = 20_000;
                        if merged.len() > MAX_CLIENT_HISTORY {
                            let trim = merged.len() - MAX_CLIENT_HISTORY;
                            merged.drain(0..trim);
                        }
                        self.history = merged.into();
                    }
                }
            }
            Event::UpdateBlocked(terminals, connections) => {
                self.confirm_disconnect(terminals, connections, window, cx);
            }
            Event::Error(error) => {
                self.history_pending = false;
                self.error = Some(error);
            }
            Event::Disconnected(error) => {
                self.history_pending = false;
                self.connected = false;
                self.error = Some(error);
                // Remote Host connections dropping must release every HTML
                // Preview mount bound to a now-dead Host (ADR-0002).
                if let Some(svc) = cx.try_global::<crate::ui::browser::HtmlPreviewService>() {
                    svc.clone().purge_disconnected();
                }
            }
            Event::Reconnected => {
                self.error = None;
                self.last_sent_environment = None;
                self.tsp.retry_failed_blobs();
                self.request_tsp_blobs();
                self.sync_environment(cx);
            }
        }
        cx.notify();
    }

    fn confirm_disconnect(
        &mut self,
        terminals: Vec<Terminal>,
        connections: Vec<DrainingConnection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use std::fmt::Write as _;

        let mut detail = message(
            "Disconnecting will end the remote sessions listed below. You can postpone the handover and leave them running.",
            "断开后，下列远程会话将结束。你也可以推迟交接，让它们继续运行。",
        );
        for terminal in &terminals {
            if let Some(connection) = connections
                .iter()
                .find(|connection| connection.terminal == *terminal)
            {
                let _ = write!(detail, "\n{} · {}", connection.destination, terminal.id);
            } else {
                let _ = write!(detail, "\n{}", terminal.id);
            }
        }
        let answer = window.prompt(
            gpui_kit::PromptLevel::Warning,
            &message(
                "SSH connections are blocking handover",
                "SSH 连接正在阻止交接",
            ),
            Some(&detail),
            &[
                gpui_kit::PromptButton::cancel(message("Postpone", "推迟")),
                gpui_kit::PromptButton::ok(message("Disconnect and hand over", "断开并交接")),
            ],
            cx,
        );
        cx.spawn(async move |view, cx| {
            if matches!(answer.await, Ok(1)) {
                let _ = view.update(cx, |view, cx| {
                    view.send(Command::DisconnectDraining(terminals), cx);
                });
            }
        })
        .detach();
    }

    fn send(&mut self, command: Command, cx: &mut Context<Self>) -> bool {
        if self.commands.try_send(command).is_ok() {
            if self.error.is_some() {
                self.error = None;
            }
            return true;
        }
        self.error = Some(message(
            "The terminal is unavailable or busy. Try again.",
            "终端不可用或正忙，请重试。",
        ));
        cx.notify();
        false
    }

    fn controller(&self) -> bool {
        self.connected
            && self
                .live
                .as_ref()
                .is_some_and(|(screen, _)| screen.controlling)
    }

    fn key_flags(&self) -> KeyFlags {
        let modes = self
            .live
            .as_ref()
            .map_or_else(TerminalModes::default, |(screen, _)| screen.modes);
        KeyFlags::from_terminal_modes(modes, self.route.local_conpty())
    }

    fn resize(&mut self, size: Size) {
        if self.size != size && self.commands.try_send(Command::Resize(size)).is_ok() {
            self.size = size;
        }
    }

    fn read_history(&mut self, cx: &mut Context<Self>) {
        if self.history_pending || !self.connected {
            return;
        }
        let Some((screen, _)) = &self.live else {
            return;
        };
        let before = self
            .history
            .first()
            .map_or(screen.history.end, |row| row.anchor);
        if before > screen.history.first {
            self.history_pending = self.send(Command::History(before, self.size.rows), cx);
        }
    }

    pub(crate) fn wake(&mut self, cx: &mut Context<Self>) -> bool {
        self.send(Command::Wake, cx)
    }

    fn deliver_osc_notification(
        &mut self,
        terminal_id: uuid::Uuid,
        note: TerminalNotification,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.muted {
            return;
        }
        let watched = self.focus.is_focused(window) && window.is_window_active();
        if !watched {
            self.unread = true;
        }
        let cfg = cx
            .try_global::<lyrel_ui_base::config::Config>()
            .cloned()
            .unwrap_or_default();
        if !cfg.toolbar.notifications {
            return;
        }
        let summary = if note.title.trim().is_empty() {
            note.body.trim().to_owned()
        } else if note.body.trim().is_empty() {
            note.title.trim().to_owned()
        } else {
            format!("{} — {}", note.title.trim(), note.body.trim())
        };
        if summary.is_empty() {
            return;
        }
        lyrel_ui_base::notification_history::ensure(cx);
        let id = lyrel_ui_base::notification_history::stable_record_id(&format!(
            "v1|osc|{terminal_id}|{}|{}",
            note.seq, note.title
        ));
        let first_time = lyrel_ui_base::notification_history::history(cx)
            .clone()
            .update(cx, |inbox, cx| {
                let inserted = inbox.append(lyrel_ui_base::notification_history::Record::event(
                    id,
                    lyrel_ui_base::notification_history::Severity::Info,
                    summary.clone(),
                    None,
                ));
                if inserted {
                    cx.notify();
                }
                inserted
            });
        if first_time && cfg.notify_on_command_finish.allows(watched) {
            if cfg.terminal_notifications.osc_desktop {
                let title = (!note.title.trim().is_empty())
                    .then_some(note.title.trim())
                    .or(Some(self.title.as_str()));
                let body = if note.body.trim().is_empty() {
                    summary.as_str()
                } else {
                    note.body.trim()
                };
                lyrel_terminal::desktop_notification::notify_desktop_for_pane(
                    title,
                    body,
                    Some(cx.entity_id()),
                );
            }
            if cfg.notification_volume > 0.0 {
                lyrel_terminal::desktop_notification::play_activity_sound_with_volume(
                    cfg.notification_volume,
                );
            }
        }
    }

    fn deliver_command_boundary(
        &mut self,
        boundary: &lyrel_wire::push::CommandBoundary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.muted {
            return;
        }
        let Some(code) = boundary.exit_code.filter(|&c| c != 0) else {
            return;
        };
        let cmd = boundary.cmdline.trim();
        if cmd.is_empty() {
            return;
        }
        let watched = self.focus.is_focused(window) && window.is_window_active();
        if !watched {
            self.unread = true;
        }
        let cfg = cx
            .try_global::<lyrel_ui_base::config::Config>()
            .cloned()
            .unwrap_or_default();
        if !cfg.toolbar.notifications || !cfg.notify_on_command_finish.allows(watched) {
            return;
        }
        let term_id = self.identity.map_or_else(uuid::Uuid::nil, |t| t.id);
        let id = lyrel_ui_base::notification_history::stable_record_id(&format!(
            "v1|cmd|{term_id}|{}|{}|{code}|{cmd}",
            boundary.start_anchor, boundary.end_anchor
        ));
        let msg = format!("{cmd} (exit {code})");
        lyrel_ui_base::notification_history::ensure(cx);
        let first_time = lyrel_ui_base::notification_history::history(cx)
            .clone()
            .update(cx, |inbox, cx| {
                let inserted = inbox.append(lyrel_ui_base::notification_history::Record::event(
                    id,
                    lyrel_ui_base::notification_history::Severity::Error,
                    msg.clone(),
                    None,
                ));
                if inserted {
                    cx.notify();
                }
                inserted
            });
        if first_time && cfg.terminal_notifications.command_desktop {
            lyrel_terminal::desktop_notification::notify_desktop_for_pane(
                Some(&self.title),
                &msg,
                Some(cx.entity_id()),
            );
        }
    }

    fn deliver_program_status_transition(
        &mut self,
        next: &lyrel_wire::push::ProgramStatusSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.muted {
            return;
        }
        let watched = self.focus.is_focused(window) && window.is_window_active();
        let cfg = cx
            .try_global::<lyrel_ui_base::config::Config>()
            .cloned()
            .unwrap_or_default();
        let term_id = self.identity.map_or_else(uuid::Uuid::nil, |t| t.id);
        for rec in &next.records {
            let prev_state = self
                .program_status
                .as_ref()
                .and_then(|prev| prev.records.iter().find(|r| r.id == rec.id))
                .map(|r| r.state);
            if prev_state == Some(rec.state) {
                continue;
            }
            let (sev, channels) = match rec.state {
                lyrel_wire::push::ProgramState::Blocked => (
                    lyrel_ui_base::notification_history::Severity::Warning,
                    cfg.program_activity.waiting,
                ),
                lyrel_wire::push::ProgramState::Error => (
                    lyrel_ui_base::notification_history::Severity::Error,
                    cfg.program_activity.failed,
                ),
                lyrel_wire::push::ProgramState::Done
                    if prev_state == Some(lyrel_wire::push::ProgramState::Working) =>
                {
                    (
                        lyrel_ui_base::notification_history::Severity::Success,
                        cfg.program_activity.ended,
                    )
                }
                _ => continue,
            };
            if channels.tab && !watched {
                self.unread = true;
            }
            if !cfg.toolbar.notifications {
                continue;
            }
            let app = rec.app.as_deref().unwrap_or("Agent");
            let detail =
                rec.message
                    .as_deref()
                    .or(rec.title.as_deref())
                    .unwrap_or(match rec.state {
                        lyrel_wire::push::ProgramState::Blocked => "Waiting for input",
                        lyrel_wire::push::ProgramState::Error => "Failed",
                        _ => "Completed",
                    });
            let text = format!("{app} — {detail}");
            let id = lyrel_ui_base::notification_history::stable_record_id(&format!(
                "v1|prog|{term_id}|{}|{}|{:?}",
                rec.id, rec.result_version, rec.state
            ));
            lyrel_ui_base::notification_history::ensure(cx);
            let first_time = lyrel_ui_base::notification_history::history(cx)
                .clone()
                .update(cx, |inbox, cx| {
                    let inserted =
                        inbox.append(lyrel_ui_base::notification_history::Record::event(
                            id,
                            sev,
                            text.clone(),
                            None,
                        ));
                    if inserted {
                        cx.notify();
                    }
                    inserted
                });
            if first_time && cfg.notify_on_command_finish.allows(watched) {
                if channels.desktop {
                    lyrel_terminal::desktop_notification::notify_desktop_for_pane(
                        Some(app),
                        detail,
                        Some(cx.entity_id()),
                    );
                }
                if channels.sound && cfg.notification_volume > 0.0 {
                    lyrel_terminal::desktop_notification::play_activity_sound_with_volume(
                        cfg.notification_volume,
                    );
                }
            }
        }
    }
}

fn message(en: &str, zh: &str) -> String {
    if lyrel_ui_base::i18n::current_language_code() == "zh-CN" {
        zh.into()
    } else {
        en.into()
    }
}

/// Reads the OS regional short-time preference (`h:mm tt` vs `HH:mm`).
/// Defaults to 24-hour (`false`) when the platform does not expose one.
fn regional_hour12() -> bool {
    static HOUR12: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        #[cfg(windows)]
        {
            windows_short_time_uses_hour12().unwrap_or(false)
        }
        #[cfg(not(windows))]
        {
            false
        }
    });
    *HOUR12
}

#[cfg(windows)]
fn windows_short_time_uses_hour12() -> Option<bool> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let subkey = wide("Control Panel\\International");
    let value = wide("sShortTime");
    let mut bytes: u32 = 0;
    // SAFETY: null data pointer performs a sizing query on NUL-terminated UTF-16 names.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut bytes,
        )
    };
    if rc != 0 || bytes == 0 {
        return None;
    }
    let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
    let mut size = bytes;
    // SAFETY: `buf` holds `size` bytes as reported by the sizing call.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if rc != 0 {
        return None;
    }
    let len = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    let format = String::from_utf16_lossy(&buf[..len]);
    Some(short_time_format_uses_hour12(&format))
}

/// Windows `sShortTime` uses uppercase `H` for 24-hour and lowercase `h`
/// (usually with `tt` AM/PM designators) for 12-hour clocks.
#[cfg(any(windows, test))]
fn short_time_format_uses_hour12(format: &str) -> bool {
    !format.contains('H') && (format.contains('h') || format.contains("tt"))
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Render passes must not scan or allocate for blob fetches unless a
        // frame actually left uncached image nodes behind; surface frames and
        // reconnects already trigger their own dispatches.
        if self.tsp.has_pending_blob_requests() {
            self.request_tsp_blobs();
        }
        if self.search_open && self.search_input.is_none() {
            let input = cx.new(|cx| {
                let st = InputState::new(window, cx).placeholder(t(L10nKey::PaneFindScrollback));
                st.focus(window, cx);
                st
            });
            let sub = cx.subscribe_in(&input, window, |this, inp, ev, _window, cx| match ev {
                InputEvent::Change => {
                    this.search_query = inp.read(cx).value().to_string();
                    this.search_index = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { secondary, .. } => {
                    let combined_len = this.combined_rows().len();
                    let matches =
                        this.search_matches(&this.search_query, this.search_case_sensitive);
                    let total = matches.len();
                    if total > 0 {
                        if *secondary {
                            this.search_index = (this.search_index + total - 1) % total;
                        } else {
                            this.search_index = (this.search_index + 1) % total;
                        }
                        this.scroll_to_search_match(&matches, combined_len);
                        cx.notify();
                    }
                }
                _ => {}
            });
            self.search_input = Some(input);
            self._search_sub = Some(sub);
        }
        self.tsp.prepare_node_views(cx);
        let owner = cx.weak_entity();
        let theme = cx.theme();
        let screen = self.live.as_ref().map(|(screen, _)| screen);
        let alive = screen.is_some_and(|screen| {
            matches!(
                screen.process,
                Process::Running { .. } | Process::SshConnected
            )
        });
        let controlling = self.controller();
        let viewing_history = self.scroll_offset > 0;
        let hibernated = screen.is_some_and(|s| s.hibernated);
        let disconnected_notice = screen.and_then(|screen| match screen.process {
            Process::Exited { code, .. } => Some(message(
                &format!("Exited · code {code}"),
                &format!("已退出 · 状态码 {code}"),
            )),
            Process::HolderLost { .. } => {
                Some(message("Holder unavailable", "终端进程持有者不可用"))
            }
            Process::SshDisconnected { .. } => Some(message("SSH disconnected", "SSH 已断开")),
            _ => None,
        });
        let show_context_strip = hibernated
            || viewing_history
            || (alive && self.connected && !controlling)
            || disconnected_notice.is_some();
        let alt_screen = screen.is_some_and(|s| s.modes.contains(TerminalModes::ALT_SCREEN));
        let (rows, viewport_start) = self.viewport_rows();
        let search_matches_all = if self.search_open && !self.search_query.is_empty() {
            self.search_matches(&self.search_query, self.search_case_sensitive)
        } else {
            Vec::new()
        };
        let active_match_ix = if search_matches_all.is_empty() {
            None
        } else {
            Some(self.search_index % search_matches_all.len())
        };
        let viewport_end = viewport_start + rows.len();
        let search_spans: Vec<(usize, usize, usize, bool)> = search_matches_all
            .iter()
            .enumerate()
            .filter_map(|(ix, m)| {
                if m.row >= viewport_start && m.row < viewport_end {
                    Some((
                        m.row - viewport_start,
                        m.start_col,
                        m.end_col,
                        active_match_ix == Some(ix),
                    ))
                } else {
                    None
                }
            })
            .collect();
        let selection_spans = self.selection_spans_for(&rows);
        let hovered_link_span = self
            .hovered_link
            .as_ref()
            .map(|l| (l.row, l.start_col, l.end_col));
        let overlay = grid::GridOverlay {
            selection_spans,
            search_spans,
            hovered_link: hovered_link_span,
            marked_text: (!self.marked_text.is_empty()).then(|| self.marked_text.clone()),
        };
        let cursor = (!viewing_history)
            .then(|| screen.map(|screen| screen.cursor))
            .flatten();
        let terminal = cx.entity();
        let focus = self.focus.clone();
        let paint_receipt = screen
            .filter(|_| !viewing_history)
            .zip(self.painted.as_ref())
            .map(|(screen, painted)| (screen.rev, painted.clone()));
        let surface_paint_receipt = (!viewing_history)
            .then(|| self.painted.clone())
            .flatten()
            .map(|painted| (self.tsp.paintable_seqs(), painted));
        #[cfg(feature = "test-support")]
        let gate = self.gate.clone();
        let is_focused = self.focus.is_focused(window);
        let grid = grid::canvas(
            rows.clone(),
            cursor,
            screen
                .filter(|_| !viewing_history)
                .map(|screen| (self.graphics.clone(), screen.history.end as i64)),
            overlay,
            self.font_size,
            is_focused,
            cx,
            move |metrics, caret, window, cx| {
                if controlling && focus.is_focused(window) {
                    window.handle_input(
                        &focus,
                        input::TerminalInput {
                            view: terminal,
                            caret,
                        },
                        cx,
                    );
                }
                window.defer(cx, move |_, cx| {
                    let _ = owner.update(cx, |view, cx| view.update_grid_metrics(metrics, cx));
                });
            },
            move |_rows| {
                #[cfg(feature = "test-support")]
                if let Some(gate) = gate {
                    gate.lock().unwrap().paint(_rows);
                }
                if let Some((revision, painted)) = paint_receipt {
                    painted.record(revision);
                }
                if let Some((seqs, painted)) = surface_paint_receipt {
                    painted.record_surfaces(&seqs);
                }
            },
        );
        let mut key_ctx = String::from("Terminal");
        if alt_screen {
            key_ctx.push_str(" alt_screen");
        }
        if screen.is_some_and(|s| s.modes.contains(TerminalModes::REPORT_EVENT_TYPES)) {
            key_ctx.push_str(" keyboard_events");
        }
        if self.reverse_search.is_some() {
            key_ctx.push_str(" reverse_search");
        }
        let tsp_enabled = cx
            .try_global::<lyrel_ui_base::config::Config>()
            .is_none_or(|c| c.tsp_enabled);
        let tsp_pane_owner = tsp_enabled && self.tsp.has_pane_owner();
        let fill_program_bg = alt_screen
            && cx
                .try_global::<lyrel_ui_base::config::Config>()
                .is_some_and(|c| c.fill_padding_with_program_colors);
        let surface_bg = if fill_program_bg {
            dominant_edge_bg(&rows, cx).unwrap_or(theme.background)
        } else {
            theme.background
        };
        div()
            .id("terminal-surface")
            .role(gpui_kit::Role::MultilineTextInput)
            .key_context(key_ctx.as_str())
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(surface_bg)
            .on_drop::<gpui_kit::ExternalPaths>(cx.listener(
                |this, paths: &gpui_kit::ExternalPaths, window, cx| {
                    if !this.controller() {
                        return;
                    }
                    let joined = paths
                        .paths()
                        .iter()
                        .map(|p| Self::shell_quote_path(p))
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !joined.is_empty() {
                        this.scroll_offset = 0;
                        this.send_text(&joined, cx);
                        window.focus(&this.focus, cx);
                    }
                },
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui_kit::MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    if let Some((geometry_rev, _)) = this.mouse_reporting_active() {
                        this.send_pointer_sgr(geometry_rev, 0, event.position, true, cx);
                        return;
                    }
                    // Ctrl+Click / Cmd+Click opens hovered hyperlink.
                    if (event.modifiers.control || event.modifiers.platform)
                        && let Some((row, col)) = this.cell_at(event.position)
                        && let Some(link) = this.hovered_link_at(row, col)
                    {
                        this.open_link_target(&link.target);
                        cx.stop_propagation();
                        return;
                    }
                    if let Some((row, col)) = this.cell_at(event.position) {
                        if event.click_count >= 3 {
                            this.drag_anchor = None;
                            this.drag_end = None;
                            this.selecting = false;
                            this.selection = Some(lyrel_terminal::smart_select::SelectionSpan {
                                row,
                                start_col: 0,
                                end_col: usize::from(this.size.cols).saturating_sub(1),
                            });
                            cx.notify();
                        } else if event.click_count == 2 {
                            this.drag_anchor = None;
                            this.drag_end = None;
                            this.selecting = false;
                            this.selection = this.smart_select_at(row, col);
                            cx.notify();
                        } else {
                            this.selection = None;
                            this.drag_anchor = Some((row, col));
                            this.drag_end = Some((row, col));
                            this.selecting = true;
                            cx.notify();
                        }
                    } else if this.has_selection() {
                        this.selection = None;
                        this.drag_anchor = None;
                        this.drag_end = None;
                        this.selecting = false;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &gpui_kit::MouseUpEvent, _, cx| {
                    if let Some((geometry_rev, _)) = this.mouse_reporting_active() {
                        this.send_pointer_sgr(geometry_rev, 0, event.position, false, cx);
                        return;
                    }
                    if this.selecting {
                        this.selecting = false;
                        if this.drag_anchor == this.drag_end {
                            this.drag_anchor = None;
                            this.drag_end = None;
                        }
                    }
                    let copy_on_select = cx
                        .try_global::<lyrel_ui_base::config::Config>()
                        .is_some_and(|c| c.copy_on_select);
                    if copy_on_select && this.has_selection() {
                        let _ = this.copy_selection(cx);
                    }
                }),
            )
            .on_mouse_move(
                cx.listener(|this, event: &gpui_kit::MouseMoveEvent, _, cx| {
                    if let Some((geometry_rev, modes)) = this.mouse_reporting_active() {
                        let report = modes.contains(TerminalModes::MOUSE_MOTION)
                            || (modes.contains(TerminalModes::MOUSE_DRAG)
                                && event.pressed_button == Some(MouseButton::Left));
                        if report {
                            let code = if event.pressed_button == Some(MouseButton::Left) {
                                32
                            } else {
                                35
                            };
                            this.send_pointer_sgr(geometry_rev, code, event.position, true, cx);
                        }
                        return;
                    }
                    if this.selecting && event.pressed_button == Some(MouseButton::Left) {
                        if let Some((row, col)) = this.cell_at(event.position)
                            && this.drag_end != Some((row, col))
                        {
                            this.drag_end = Some((row, col));
                            cx.notify();
                        }
                        return;
                    }
                    let next = this
                        .cell_at(event.position)
                        .and_then(|(row, col)| this.hovered_link_at(row, col));
                    if this.hovered_link != next {
                        this.hovered_link = next;
                        cx.notify();
                    }
                }),
            )
            .on_key_down(
                cx.listener(move |this, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if event.prefer_character_input
                        || !this.focus.is_focused(window)
                        || !this.marked_text.is_empty()
                    {
                        return;
                    }
                    // Ctrl+R opens or drives interactive fuzzy reverse history search (only outside alt_screen!).
                    if this.reverse_search.is_some() {
                        if this.handle_reverse_search_key(&event.keystroke, cx) {
                            cx.stop_propagation();
                            return;
                        }
                    } else if !alt_screen
                        && event.keystroke.modifiers.control
                        && !event.keystroke.modifiers.shift
                        && event.keystroke.key == "r"
                    {
                        this.open_reverse_search(cx);
                        cx.stop_propagation();
                        return;
                    }
                    // Ctrl+Shift+E / Ctrl+Shift+I toggles the syntax-highlighted CmdEditor bar.
                    if event.keystroke.modifiers.control
                        && event.keystroke.modifiers.shift
                        && (event.keystroke.key.eq_ignore_ascii_case("e")
                            || event.keystroke.key.eq_ignore_ascii_case("i"))
                    {
                        this.toggle_cmd_editor(cx);
                        cx.stop_propagation();
                        return;
                    }
                    // Ctrl+Shift+F toggles inline search bar.
                    if event.keystroke.modifiers.control
                        && event.keystroke.modifiers.shift
                        && event.keystroke.key.eq_ignore_ascii_case("f")
                    {
                        this.search_open = !this.search_open;
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                    if this.cmd_editor_open {
                        let mods = &event.keystroke.modifiers;
                        match event.keystroke.key.as_str() {
                            "tab" => {
                                if this.cmd_editor_accept_completion(cx) {
                                    cx.stop_propagation();
                                    return;
                                }
                            }
                            "enter" if mods.shift => {
                                this.cmd_editor_insert("\n", cx);
                                cx.stop_propagation();
                                return;
                            }
                            "enter" => {
                                if this.cmd_editor_submit(cx).is_some() {
                                    cx.stop_propagation();
                                    return;
                                }
                            }
                            "backspace" => {
                                if mods.control || mods.alt {
                                    this.cmd_editor.delete_word_left();
                                } else {
                                    this.cmd_editor.backspace();
                                }
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            "delete" => {
                                if mods.control || mods.alt {
                                    this.cmd_editor.delete_word_right();
                                } else {
                                    this.cmd_editor.delete();
                                }
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            "left" => {
                                if mods.control || mods.alt {
                                    this.cmd_editor.move_word_left();
                                } else {
                                    this.cmd_editor.move_left();
                                }
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            "right" => {
                                if mods.control || mods.alt {
                                    this.cmd_editor.move_word_right();
                                } else if this.cmd_editor.cursor() == this.cmd_editor.len()
                                    && this.cmd_editor_accept_completion(cx)
                                {
                                    cx.stop_propagation();
                                    return;
                                } else {
                                    this.cmd_editor.move_right();
                                }
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            "home" => {
                                this.cmd_editor.move_home();
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            "end" => {
                                this.cmd_editor.move_end();
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            "a" if mods.control || mods.platform => {
                                this.cmd_editor.select_all();
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            "w" if mods.control => {
                                this.cmd_editor.delete_path_component_left();
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            "u" if mods.control => {
                                this.cmd_editor.delete_to_start();
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            "k" if mods.control => {
                                this.cmd_editor.delete_to_end();
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            "y" if mods.control => {
                                this.cmd_editor.yank();
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            "v" if mods.control || mods.platform => {
                                this.paste_from_clipboard(cx);
                                cx.stop_propagation();
                                return;
                            }
                            "escape" => {
                                this.cmd_editor_open = false;
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            "z" if mods.control || mods.platform => {
                                if mods.shift {
                                    this.cmd_editor.redo();
                                } else {
                                    this.cmd_editor.undo();
                                }
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            _ => {
                                if let Some(ch) = event.keystroke.key_char.as_deref()
                                    && !mods.control
                                    && !mods.alt
                                    && !mods.platform
                                {
                                    this.cmd_editor_insert(ch, cx);
                                    cx.stop_propagation();
                                    return;
                                }
                            }
                        }
                    }
                    #[cfg(target_os = "macos")]
                    if !window.has_pending_keystrokes()
                        && lyrel_terminal::input::defer_to_ime(&event.keystroke, this.key_flags())
                    {
                        return;
                    }
                    if this.search_open && event.keystroke.key == "escape" {
                        this.search_open = false;
                        this.search_input = None;
                        this._search_sub = None;
                        window.focus(&this.focus, cx);
                        cx.notify();
                        cx.stop_propagation();
                        return;
                    }
                    if this.controller()
                        && let Some((bytes, _)) = key_event_to_bytes(
                            &event.keystroke,
                            this.key_flags(),
                            KeyEventType::Press,
                        )
                    {
                        if this.scroll_offset > 0 {
                            this.scroll_offset = 0;
                        }
                        this.send(Command::Input(bytes), cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_key_up(cx.listener(|this, event: &gpui_kit::KeyUpEvent, _, cx| {
                if this.controller()
                    && let Some(bytes) = key_release_to_bytes(&event.keystroke, this.key_flags())
                {
                    this.send(Command::Input(bytes), cx);
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &crate::ui::keymap::CopyText, _, cx| {
                if this.copy_selection(cx) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &PasteText, _, cx| {
                this.paste_from_clipboard(cx);
            }))
            .on_action(
                cx.listener(|this, _: &crate::ui::keymap::AlternatePaste, _, cx| {
                    this.paste_from_clipboard(cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::ui::keymap::SelectAll, _, cx| {
                    let (rows, _) = this.viewport_rows();
                    if !rows.is_empty() {
                        this.selection = None;
                        this.drag_anchor = Some((0, 0));
                        this.drag_end = Some((
                            rows.len().saturating_sub(1),
                            usize::from(this.size.cols).saturating_sub(1),
                        ));
                        cx.notify();
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::ui::keymap::ClearScrollback, _, cx| {
                    this.clear_scrollback(cx);
                }),
            )
            .on_action(cx.listener(|this, _: &SendTab, _, cx| {
                if this.controller() {
                    this.scroll_offset = 0;
                    this.send(Command::Input(b"\t".to_vec()), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SendBackTab, _, cx| {
                if this.controller() {
                    this.scroll_offset = 0;
                    this.send(Command::Input(b"\x1b[Z".to_vec()), cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &crate::ui::keymap::InsertNewline, _, cx| {
                    if this.controller() {
                        this.scroll_offset = 0;
                        this.send(Command::Input(b"\n".to_vec()), cx);
                    }
                }),
            )
            .on_action(cx.listener(
                |this, _: &crate::ui::keymap::InsertNewlineFallback, _, cx| {
                    if this.controller() {
                        this.scroll_offset = 0;
                        this.send(Command::Input(b"\n".to_vec()), cx);
                    }
                },
            ))
            .on_action(
                cx.listener(|this, _: &crate::ui::keymap::ToggleComposer, _, cx| {
                    this.toggle_cmd_editor(cx);
                }),
            )
            .on_action(cx.listener(|this, _: &FindNext, _, cx| {
                if !this.search_open || this.search_query.is_empty() {
                    return;
                }
                let combined_len = this.combined_rows().len();
                let matches = this.search_matches(&this.search_query, this.search_case_sensitive);
                if !matches.is_empty() {
                    this.search_index = (this.search_index + 1) % matches.len();
                    this.scroll_to_search_match(&matches, combined_len);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &FindPrevious, _, cx| {
                if !this.search_open || this.search_query.is_empty() {
                    return;
                }
                let combined_len = this.combined_rows().len();
                let matches = this.search_matches(&this.search_query, this.search_case_sensitive);
                if !matches.is_empty() {
                    this.search_index = (this.search_index + matches.len() - 1) % matches.len();
                    this.scroll_to_search_match(&matches, combined_len);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &JumpToPreviousPrompt, _, cx| {
                let _ = this.jump_to_previous_prompt(cx);
            }))
            .on_action(cx.listener(|this, _: &JumpToNextPrompt, _, cx| {
                let _ = this.jump_to_next_prompt(cx);
            }))
            .on_scroll(cx.listener(|this, event: &gpui_kit::ScrollEvent, _, cx| {
                let cell_h = this.cell_size.height.as_f32().max(this.font_size).max(1.0);
                let delta = event.delta.pixel_delta(gpui_kit::px(cell_h));
                if let Some((geometry_rev, _)) = this.mouse_reporting_active() {
                    let button = if delta.y > gpui_kit::px(0.) { 64 } else { 65 };
                    this.send_pointer_sgr(geometry_rev, button, event.position, true, cx);
                    return;
                }
                let mult = cx
                    .try_global::<lyrel_ui_base::config::Config>()
                    .map_or(1.0_f32, |c| c.mouse_scroll_multiplier.clamp(0.25, 6.0));
                let delta_lines = (delta.y.as_f32() / cell_h) * mult * 3.0;
                this.scroll_accum += delta_lines;
                let step = this.scroll_accum.trunc() as isize;
                if step == 0 {
                    return;
                }
                this.scroll_accum -= step as f32;
                let combined_len = this.combined_rows().len();
                let screen_rows = usize::from(this.size.rows).max(1);
                let max_cached = combined_len.saturating_sub(screen_rows);
                if step > 0 {
                    let next = this.scroll_offset.saturating_add(step as usize);
                    if next + screen_rows > max_cached {
                        this.read_history(cx);
                    }
                    this.scroll_offset = next.min(max_cached.max(this.scroll_offset));
                    cx.notify();
                } else {
                    let down = (-step) as usize;
                    this.scroll_offset = this.scroll_offset.saturating_sub(down);
                    cx.notify();
                }
            }))
            .when(show_context_strip, |view| {
                view.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.secondary)
                        .when_some(disconnected_notice.clone(), |bar, text| bar.child(text))
                        .when(alive && self.connected && !controlling, |bar| {
                            bar.child(t(L10nKey::PaneReadOnlyObserver).to_string())
                                .child(
                                    Button::new("next-take-control")
                                        .ghost()
                                        .xsmall()
                                        .label(t(L10nKey::PaneTakeControl))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.send(Command::TakeControl, cx);
                                            window.focus(&this.focus, cx);
                                        })),
                                )
                        })
                        .when(hibernated, |bar| {
                            bar.child(message("Hibernated", "已休眠")).child(
                                Button::new("next-wake")
                                    .ghost()
                                    .xsmall()
                                    .label(message("Wake terminal", "唤醒终端"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.wake(cx);
                                    })),
                            )
                        })
                        .when(viewing_history, |bar| {
                            bar.child(
                                Button::new("next-live")
                                    .ghost()
                                    .xsmall()
                                    .label(message("Return to live", "返回实时画面"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.scroll_offset = 0;
                                        window.focus(&this.focus, cx);
                                        cx.notify();
                                    })),
                            )
                        }),
                )
            })
            .when(self.search_open, |view| {
                let total = search_matches_all.len();
                let counter = if self.search_query.is_empty() {
                    String::new()
                } else if total == 0 {
                    "0 / 0".to_string()
                } else {
                    format!("{} / {total}", (self.search_index % total) + 1)
                };
                let case_on = self.search_case_sensitive;
                let input_el = self.search_input.as_ref().map(|inp| {
                    div()
                        .w(px(190.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_key_down(cx.listener(
                            |this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                                if ev.keystroke.key == "escape" {
                                    this.search_open = false;
                                    this.search_input = None;
                                    this._search_sub = None;
                                    window.focus(&this.focus, cx);
                                    cx.notify();
                                    cx.stop_propagation();
                                }
                            },
                        ))
                        .child(Input::new(inp).xsmall())
                });
                view.child(
                    div()
                        .id("next-search-bar")
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap_1p5()
                        .px_3()
                        .py_1()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .text_xs()
                        .children(input_el)
                        .when(!counter.is_empty(), |bar| {
                            bar.child(
                                div()
                                    .px_1()
                                    .text_color(theme.muted_foreground)
                                    .child(counter),
                            )
                        })
                        .child(
                            Button::new("next-search-case")
                                .ghost()
                                .xsmall()
                                .label("Aa")
                                .when(case_on, |b| b.bg(theme.muted))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.search_case_sensitive = !this.search_case_sensitive;
                                    this.search_index = 0;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("next-search-prev")
                                .ghost()
                                .xsmall()
                                .label("↑")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let combined_len = this.combined_rows().len();
                                    let matches = this.search_matches(
                                        &this.search_query,
                                        this.search_case_sensitive,
                                    );
                                    if !matches.is_empty() {
                                        this.search_index =
                                            (this.search_index + matches.len() - 1) % matches.len();
                                        this.scroll_to_search_match(&matches, combined_len);
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            Button::new("next-search-next")
                                .ghost()
                                .xsmall()
                                .label("↓")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let combined_len = this.combined_rows().len();
                                    let matches = this.search_matches(
                                        &this.search_query,
                                        this.search_case_sensitive,
                                    );
                                    if !matches.is_empty() {
                                        this.search_index = (this.search_index + 1) % matches.len();
                                        this.scroll_to_search_match(&matches, combined_len);
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            Button::new("next-search-close")
                                .ghost()
                                .xsmall()
                                .label("×")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.search_open = false;
                                    this.search_input = None;
                                    this._search_sub = None;
                                    window.focus(&this.focus, cx);
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when_some(self.error.clone(), |view, error| {
                view.child(div().px_2().text_sm().text_color(theme.danger).child(error))
            })
            .when(
                controlling && !self.pending_pty_confirms.is_empty(),
                |view| {
                    let mut stack = div()
                        .id("next-pty-confirm-banner")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .border_b_1()
                        .border_color(theme.warning)
                        .bg(theme.secondary);
                    for req in self.pending_pty_confirms.clone() {
                        let id_approve = format!("next-pty-confirm-approve-{}", req.confirm_id);
                        let id_deny = format!("next-pty-confirm-deny-{}", req.confirm_id);
                        let confirm_id = req.confirm_id;
                        let submit_tag = if req.submit { " [Enter]" } else { "" };
                        let summary = format!(
                            "PTY injection request from {}{}: {}",
                            req.sender_label, submit_tag, req.preview
                        );
                        stack = stack.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(summary)
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .child(
                                            Button::new(gpui_kit::SharedString::from(id_approve))
                                                .primary()
                                                .xsmall()
                                                .label(message("Approve", "批准"))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.respond_pty_confirm(confirm_id, true, cx);
                                                })),
                                        )
                                        .child(
                                            Button::new(gpui_kit::SharedString::from(id_deny))
                                                .danger()
                                                .xsmall()
                                                .label(message("Deny", "拒绝"))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.respond_pty_confirm(confirm_id, false, cx);
                                                })),
                                        ),
                                ),
                        );
                    }
                    view.child(stack)
                },
            )
            .when(tsp_pane_owner, |view| {
                let commands = self.commands.clone();
                let sink: tsp::SurfaceEventSink = Arc::new(move |surface_id, event| {
                    let _ = commands.try_send(Command::SurfaceEvent { surface_id, event });
                });
                let entity = cx.entity().downgrade();
                let toggle_raw: tsp::LensToggleSink = Arc::new(move |surface_id, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.tsp.toggle_lens_raw(&surface_id);
                        cx.notify();
                    });
                });
                let entity_fold = cx.entity().downgrade();
                let fold_sink: tsp::NodeFoldSink =
                    Arc::new(move |surface_id, node_id, default_collapsed, cx| {
                        let _ = entity_fold.update(cx, |this, cx| {
                            this.tsp
                                .toggle_node_fold(&surface_id, &node_id, default_collapsed);
                            cx.notify();
                        });
                    });
                let entity_patch = cx.entity().downgrade();
                let patch_sink: tsp::PatchActionSink = Arc::new(move |action, cx| {
                    let _ = entity_patch.update(cx, |this, cx| {
                        this.handle_patch_action(action, cx);
                    });
                });
                let entity_flow = cx.entity().downgrade();
                let flow_sink: tsp::FlowActionSink = Arc::new(move |action, cx| {
                    let _ = entity_flow.update(cx, |this, cx| {
                        for (surface_id, event) in
                            this.tsp.apply_flow_action(action, this.controller())
                        {
                            let _ = this
                                .commands
                                .try_send(Command::SurfaceEvent { surface_id, event });
                        }
                        cx.notify();
                    });
                });
                let bare_ssh = self.route.is_bare_ssh();
                let tsp_env = self.tsp_host_env();
                view.child(tsp::render_tsp_surfaces_with_fold(
                    &self.tsp,
                    controlling,
                    bare_ssh,
                    sink,
                    Some(toggle_raw),
                    Some(fold_sink),
                    Some(patch_sink),
                    Some(flow_sink),
                    &tsp_env,
                    window,
                    cx,
                ))
            })
            .when(self.cmd_editor_open, |view| {
                let text = self.cmd_editor.text();
                let cursor_byte = self.cmd_editor.cursor_byte().min(text.len());
                let (before_caret, after_caret) = text.split_at(cursor_byte);
                let ghost = (self.cmd_editor.cursor() == self.cmd_editor.len())
                    .then(|| self.cmd_editor_ghost())
                    .flatten();
                let suggestions = self.cmd_editor_suggestions();
                let mut line_row = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_0p5()
                    .text_xs();
                line_row = line_row.child(div().text_color(theme.primary).child("❯ "));
                let color_for = |kind: TokenKind| match kind {
                    TokenKind::Command => theme.primary,
                    TokenKind::Flag => theme.info,
                    TokenKind::Path => theme.success,
                    TokenKind::StringLit => theme.warning,
                    TokenKind::Operator => theme.danger,
                    TokenKind::Comment => theme.muted_foreground,
                    TokenKind::Arg | TokenKind::Whitespace => theme.foreground,
                };
                for span in highlight_shell_line(before_caret) {
                    line_row =
                        line_row.child(div().text_color(color_for(span.kind)).child(span.text));
                }
                line_row = line_row.child(div().w(px(1.5)).h(px(14.)).bg(theme.caret).flex_none());
                for span in highlight_shell_line(after_caret) {
                    line_row =
                        line_row.child(div().text_color(color_for(span.kind)).child(span.text));
                }
                if let Some(ghost_text) = ghost {
                    line_row =
                        line_row.child(div().text_color(theme.muted_foreground).child(ghost_text));
                }
                let mut bar = div()
                    .id("next-cmd-editor-bar")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .py_1p5()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(line_row)
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(message(
                                        "Tab complete · Shift+Enter newline · Esc close",
                                        "Tab 补全 · Shift+Enter 换行 · Esc 关闭",
                                    )),
                            ),
                    );
                if !suggestions.is_empty() {
                    bar = bar.child(div().text_xs().text_color(theme.muted_foreground).child(
                        format!(
                            "{}: {}",
                            message("History", "历史补全"),
                            suggestions.join(" · ")
                        ),
                    ));
                }
                view.child(bar)
            })
            .when_some(self.reverse_search.as_ref(), |view, rs| {
                let query = rs.query().to_owned();
                let matches = rs.matches();
                let total = matches.len();
                let selected_ix = rs.selected();
                let window_start = selected_ix.saturating_sub(3);
                let visible_slice: Vec<(usize, String, Vec<usize>)> = matches
                    .iter()
                    .enumerate()
                    .skip(window_start)
                    .take(8)
                    .map(|(ix, m)| {
                        (
                            ix,
                            self.command_history
                                .get(m.index)
                                .cloned()
                                .unwrap_or_default(),
                            m.positions.clone(),
                        )
                    })
                    .collect();
                let mut list_box = div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .max_h(px(180.))
                    .overflow_hidden();
                if visible_slice.is_empty() {
                    list_box = list_box.child(
                        div()
                            .flex_none()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(message("No matching history commands", "无匹配的历史命令")),
                    );
                } else {
                    for (ix, line, positions) in visible_slice {
                        let is_sel = ix == selected_ix;
                        let line_run = line.clone();
                        let mut chars_el = div().flex().flex_row().items_center().truncate();
                        for (c_ix, ch) in line.chars().enumerate() {
                            let hit = positions.contains(&c_ix);
                            chars_el = chars_el.child(
                                div()
                                    .text_color(if hit {
                                        theme.primary
                                    } else if is_sel {
                                        theme.foreground
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .child(ch.to_string()),
                            );
                        }
                        list_box = list_box.child(
                            div()
                                .id(gpui_kit::ElementId::Name(gpui_kit::SharedString::from(
                                    format!("next-rs-row-{ix}"),
                                )))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_between()
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .cursor_pointer()
                                .when(is_sel, |d| d.bg(theme.list_active))
                                .hover(|d| d.bg(theme.list_hover))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(
                                        move |this, ev: &gpui_kit::MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            this.reverse_search = None;
                                            if ev.modifiers.control || ev.modifiers.platform {
                                                this.record_command_history(&line_run);
                                                this.scroll_offset = 0;
                                                this.send(
                                                    Command::Input(
                                                        format!("{line_run}\r").into_bytes(),
                                                    ),
                                                    cx,
                                                );
                                            } else {
                                                this.cmd_editor_open = true;
                                                this.cmd_editor.clear();
                                                this.cmd_editor.insert_str(&line_run);
                                            }
                                            cx.notify();
                                        },
                                    ),
                                )
                                .child(chars_el),
                        );
                    }
                }
                view.child(
                    div()
                        .id("next-reverse-search-bar")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px_3()
                        .py_1p5()
                        .border_b_1()
                        .border_color(theme.ring)
                        .bg(theme.popover)
                        .text_xs()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .text_color(theme.primary)
                                                .child(message("History Search:", "历史命令搜索:")),
                                        )
                                        .child(
                                            div()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(theme.secondary)
                                                .text_color(theme.foreground)
                                                .child(if query.is_empty() {
                                                    message("type to filter…", "输入关键字过滤…")
                                                } else {
                                                    query
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_color(theme.muted_foreground)
                                                .child(format!("({total})")),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(div().text_color(theme.muted_foreground).child(
                                            message(
                                                "↑↓ select · Enter edit · Ctrl+Enter run · Esc",
                                                "↑↓ 选择 · Enter 编辑 · Ctrl+Enter 执行 · Esc",
                                            ),
                                        ))
                                        .child(
                                            Button::new("next-reverse-search-close")
                                                .ghost()
                                                .xsmall()
                                                .label("×")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.close_reverse_search(cx);
                                                })),
                                        ),
                                ),
                        )
                        .child(list_box),
                )
            })
            .when(self.path_picker.is_some(), |view| {
                let entries = self.filtered_path_entries();
                let Some(picker) = self.path_picker.as_ref() else {
                    return view;
                };
                let mode_label = match picker.mode {
                    PathPickerMode::GoToDirectory => message("Go to Directory", "跳转目录 (cd)"),
                    PathPickerMode::InsertPath => message("Insert Path", "插入路径"),
                };
                let selected_ix = picker.selected.min(entries.len().saturating_sub(1));
                let input_entity = picker.input.clone();
                let mut rows_box = div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .max_h(px(180.))
                    .overflow_hidden();
                for (ix, (rel, full_path, is_dir)) in entries.into_iter().enumerate() {
                    let is_sel = ix == selected_ix;
                    let target_path = full_path.clone();
                    let mode = picker.mode;
                    rows_box = rows_box.child(
                        div()
                            .id(gpui_kit::ElementId::Name(gpui_kit::SharedString::from(
                                format!("next-path-row-{ix}"),
                            )))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .when(is_sel, |d| d.bg(theme.list_active))
                            .hover(|d| d.bg(theme.list_hover))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.path_picker = None;
                                    window.focus(&this.focus, cx);
                                    let quoted = Self::shell_quote_path(&target_path);
                                    match mode {
                                        PathPickerMode::GoToDirectory => {
                                            this.scroll_offset = 0;
                                            this.send_text(&format!("cd {quoted}\r"), cx);
                                        }
                                        PathPickerMode::InsertPath => {
                                            if this.cmd_editor_open {
                                                this.cmd_editor.insert_pasted(&quoted);
                                            } else {
                                                this.scroll_offset = 0;
                                                this.send_text(&quoted, cx);
                                            }
                                        }
                                    }
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .text_color(if is_dir {
                                        theme.primary
                                    } else {
                                        theme.foreground
                                    })
                                    .child(if is_dir { format!("{rel}/") } else { rel }),
                            ),
                    );
                }
                view.child(
                    div()
                        .id("next-path-picker-bar")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px_3()
                        .py_1p5()
                        .border_b_1()
                        .border_color(theme.ring)
                        .bg(theme.popover)
                        .text_xs()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_key_down(cx.listener(
                            |this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                                match ev.keystroke.key.as_str() {
                                    "escape" => {
                                        this.close_path_picker(window, cx);
                                        cx.stop_propagation();
                                    }
                                    "up" => {
                                        if let Some(p) = this.path_picker.as_mut() {
                                            p.selected = p.selected.saturating_sub(1);
                                            cx.notify();
                                        }
                                        cx.stop_propagation();
                                    }
                                    "down" => {
                                        let max_ix =
                                            this.filtered_path_entries().len().saturating_sub(1);
                                        if let Some(p) = this.path_picker.as_mut() {
                                            p.selected = (p.selected + 1).min(max_ix);
                                            cx.notify();
                                        }
                                        cx.stop_propagation();
                                    }
                                    _ => {}
                                }
                            },
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .flex_1()
                                        .child(div().text_color(theme.primary).child(mode_label))
                                        .child(
                                            div()
                                                .w(px(260.))
                                                .child(Input::new(&input_entity).xsmall()),
                                        ),
                                )
                                .child(
                                    Button::new("next-path-picker-close")
                                        .ghost()
                                        .xsmall()
                                        .label("×")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_path_picker(window, cx);
                                        })),
                                ),
                        )
                        .child(rows_box),
                )
            })
            .child(if tsp_pane_owner {
                // Keep a 0px paint trigger for DisplayPainted acks when an `inline` or `screen` surface owns the pane.
                div()
                    .h(gpui_kit::px(0.0))
                    .overflow_hidden()
                    .child(grid)
                    .into_any_element()
            } else {
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .size_full()
                    .flex()
                    .flex_col()
                    .px_3()
                    .py_1()
                    .child(grid)
                    .when(screen.is_none() && self.error.is_none(), |container| {
                        container.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(message(
                                    "Connecting to local runtime…",
                                    "正在连接本地运行时…",
                                )),
                        )
                    })
                    .when_some(self.hovered_link.as_ref(), |container, link| {
                        container.child(
                            div()
                                .absolute()
                                .bottom_1()
                                .left_2()
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme.popover)
                                .border_1()
                                .border_color(theme.border)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(link.target.clone()),
                        )
                    })
                    .child(Scrollbar::vertical(&self.scroll_handle))
                    .into_any_element()
            })
            .when(
                tsp_enabled && !tsp_pane_owner && self.tsp.has_visible_flow_surfaces(),
                |view| {
                    let commands = self.commands.clone();
                    let sink: tsp::SurfaceEventSink = Arc::new(move |surface_id, event| {
                        let _ = commands.try_send(Command::SurfaceEvent { surface_id, event });
                    });
                    let entity = cx.entity().downgrade();
                    let toggle_raw: tsp::LensToggleSink = Arc::new(move |surface_id, cx| {
                        let _ = entity.update(cx, |this, cx| {
                            this.tsp.toggle_lens_raw(&surface_id);
                            cx.notify();
                        });
                    });
                    let entity_fold = cx.entity().downgrade();
                    let fold_sink: tsp::NodeFoldSink =
                        Arc::new(move |surface_id, node_id, default_collapsed, cx| {
                            let _ = entity_fold.update(cx, |this, cx| {
                                this.tsp
                                    .toggle_node_fold(&surface_id, &node_id, default_collapsed);
                                cx.notify();
                            });
                        });
                    let entity_patch = cx.entity().downgrade();
                    let patch_sink: tsp::PatchActionSink = Arc::new(move |action, cx| {
                        let _ = entity_patch.update(cx, |this, cx| {
                            this.handle_patch_action(action, cx);
                        });
                    });
                    let entity_flow = cx.entity().downgrade();
                    let flow_sink: tsp::FlowActionSink = Arc::new(move |action, cx| {
                        let _ = entity_flow.update(cx, |this, cx| {
                            for (surface_id, event) in
                                this.tsp.apply_flow_action(action, this.controller())
                            {
                                let _ = this
                                    .commands
                                    .try_send(Command::SurfaceEvent { surface_id, event });
                            }
                            cx.notify();
                        });
                    });
                    let bare_ssh = self.route.is_bare_ssh();
                    let tsp_env = self.tsp_host_env();
                    view.child(tsp::render_tsp_surfaces_with_fold(
                        &self.tsp,
                        controlling,
                        bare_ssh,
                        sink,
                        Some(toggle_raw),
                        Some(fold_sink),
                        Some(patch_sink),
                        Some(flow_sink),
                        &tsp_env,
                        window,
                        cx,
                    ))
                },
            )
    }
}

pub(crate) fn launch(
    cwd: Option<PathBuf>,
    shell: Option<(String, Vec<String>)>,
) -> anyhow::Result<Launch> {
    let (program, mut args) = shell.unwrap_or_else(|| {
        #[cfg(windows)]
        let program = lyrel_foundation::core::shells::windows_default_shell().to_owned();
        #[cfg(not(windows))]
        let program = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        (program, Vec::new())
    });
    let exe_lower = std::path::Path::new(&program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if args.is_empty()
        && matches!(
            exe_lower.as_str(),
            "pwsh" | "pwsh.exe" | "powershell" | "powershell.exe"
        )
    {
        args.push("-NoLogo".to_owned());
        args.push("-NoExit".to_owned());
        args.push("-Command".to_owned());
        // Wrap the active PowerShell prompt (including Starship/oh-my-posh) to
        // emit OSC 7 so live CWD updates flow into lyrel-vt on every prompt.
        args.push(
            "$global:__lyrelOrigPrompt = $function:prompt; function global:prompt { $p = $executionContext.SessionState.Path.CurrentLocation.ProviderPath; if ($p) { $u = 'file:///' + ($p -replace '\\\\','/') -replace '%','%25'; [Console]::Write(([char]27) + ']7;' + $u + ([char]7)) }; if ($global:__lyrelOrigPrompt) { & $global:__lyrelOrigPrompt } else { \"PS $($executionContext.SessionState.Path.CurrentLocation)> \" } }"
                .to_owned(),
        );
    }
    let cwd = cwd
        .map(|path| {
            path.into_os_string().into_string().map_err(|_| {
                anyhow::anyhow!("The terminal directory cannot be represented as UTF-8")
            })
        })
        .transpose()?;
    Ok(Launch {
        argv: std::iter::once(program).chain(args).collect(),
        cwd,
        size: INITIAL_SIZE,
    })
}

fn dominant_edge_bg(rows: &[Row], cx: &gpui_kit::App) -> Option<gpui_kit::Hsla> {
    let first = rows.first()?;
    let run = first.runs.first()?;
    match run.style.bg {
        WireColor::Rgb(r, g, b) => Some(gpui_kit::rgb(u32::from_be_bytes([0, r, g, b])).into()),
        WireColor::Indexed(idx) | WireColor::Named(idx) if idx < 16 => cx
            .try_global::<lyrel_ui_base::palette::ActivePalette>()
            .map(|p| {
                let [r, g, b] = p.ansi16()[usize::from(idx)];
                gpui_kit::rgb(u32::from_be_bytes([0, r, g, b])).into()
            }),
        _ => None,
    }
}

fn is_abs_path_str(s: &str) -> bool {
    s.starts_with('/') || s.starts_with('\\') || (s.len() >= 2 && s.as_bytes()[1] == b':')
}

fn load_local_shell_history(limit: usize) -> Vec<String> {
    let mut candidates = Vec::new();
    #[cfg(windows)]
    if let Ok(appdata) = std::env::var("APPDATA") {
        candidates.push(
            PathBuf::from(appdata)
                .join("Microsoft")
                .join("Windows")
                .join("PowerShell")
                .join("PSReadLine")
                .join("ConsoleHost_history.txt"),
        );
    }
    if let Some(home) = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
    {
        candidates.push(home.join(".zsh_history"));
        candidates.push(home.join(".bash_history"));
        candidates.push(home.join(".local/share/fish/fish_history"));
    }
    let mut out = Vec::new();
    for path in candidates {
        let path_c = path.clone();
        let Ok(bytes) = crate::ui::off_ui_thread(move || {
            lyrel_host::local::shared().read_file(&path_c, 4 * 1024 * 1024)
        }) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let is_fish = path.file_name().is_some_and(|n| n == "fish_history");
        for raw_line in text.lines() {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let cmd = if is_fish {
                let Some(rest) = trimmed.strip_prefix("- cmd: ") else {
                    continue;
                };
                rest.trim()
            } else if let Some(rest) = trimmed.strip_prefix(": ")
                && let Some((_, after_semi)) = rest.split_once(';')
            {
                after_semi.trim()
            } else {
                trimmed
            };
            if !cmd.is_empty() && out.last().map(String::as_str) != Some(cmd) {
                out.push(cmd.to_owned());
            }
        }
        if !out.is_empty() {
            break;
        }
    }
    if out.len() > limit {
        out.drain(0..out.len() - limit);
    }
    out
}

fn scan_local_paths(
    base_dir: &std::path::Path,
    dirs_only: bool,
    limit: usize,
) -> Vec<(String, PathBuf, bool)> {
    let mut out = Vec::new();
    if dirs_only && let Some(parent) = base_dir.parent() {
        out.push(("..".to_owned(), parent.to_path_buf(), true));
    }
    let mut queue = std::collections::VecDeque::new();
    queue.push_back((base_dir.to_path_buf(), String::new(), 0usize));
    let host = lyrel_host::local::shared();
    while let Some((dir, prefix, depth)) = queue.pop_front() {
        if out.len() >= limit {
            break;
        }
        let Ok(mut children) = host.read_dir(&dir, None) else {
            continue;
        };
        children.sort_by(|a, b| a.name.cmp(&b.name));
        for entry in children {
            if out.len() >= limit {
                break;
            }
            let name = entry.name;
            if name == ".git" || name == "target" || name == "node_modules" {
                continue;
            }
            let is_dir = entry.is_dir;
            if dirs_only && !is_dir {
                continue;
            }
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let full = dir.join(&name);
            out.push((rel.clone(), full.clone(), is_dir));
            if is_dir && depth < 2 && !name.starts_with('.') {
                queue.push_back((full, rel, depth + 1));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;
    use lyrel_wire::agent::SenderIdentity;
    use lyrel_wire::push::Change;
    use lyrel_wire::terminal::{Cursor, HistoryRange, Precision, TerminalModes};
    use uuid::Uuid;

    fn test_screen(controlling: bool) -> Screen {
        Screen {
            terminal: Terminal {
                id: Uuid::new_v4(),
                generation: Uuid::new_v4(),
            },
            process: Process::Running { pid: 1 },
            precision: Precision::Exact,
            history: HistoryRange { first: 0, end: 0 },
            retained_output: None,
            holder_memory_lost: false,
            hibernated: false,
            controlling,
            rev: 1,
            geometry_rev: 1,
            size: INITIAL_SIZE,
            viewport: INITIAL_SIZE,
            cursor: Cursor {
                col: 0,
                row: 0,
                visible: true,
                shape: Default::default(),
            },
            modes: TerminalModes::default(),
            resume_verified: false,
            title: None,
            cwd: None,
            progress: None,
            last_notification: None,
            prompt_anchors: Vec::new(),
        }
    }

    #[gpui_kit::test]
    fn pty_confirm_banner_is_controller_only_and_dispatches_approve_and_deny(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(lyrel_ui_base::config::Config::default());
        });
        let (commands_tx, commands_rx) = smol::channel::bounded(16);
        let confirm_approve = Uuid::new_v4();
        let confirm_deny = Uuid::new_v4();
        let sender = SenderIdentity {
            client_id: Uuid::new_v4(),
            terminal: None,
            block_id: Some(Uuid::new_v4()),
        };

        let (view, cx_window) = cx.add_window_view(|window, cx| TerminalView {
            focus: cx.focus_handle(),
            commands: commands_tx,
            identity: None,
            on_opened: None,
            on_open_path: None,
            route: Route::Local,
            live: Some((test_screen(false), Arc::from([]))),
            painted: None,
            #[cfg(feature = "test-support")]
            gate: None,
            graphics: Arc::default(),
            tsp: tsp::TspSurfaceStore::default(),
            draft_checker: None,
            program_status: None,
            pending_pty_confirms: Vec::new(),
            history: Arc::from([]),
            history_pending: false,
            size: INITIAL_SIZE,
            grid_origin: gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(0.)),
            cell_size: gpui_kit::size(gpui_kit::px(8.), gpui_kit::px(16.)),
            selection: None,
            drag_anchor: None,
            drag_end: None,
            selecting: false,
            scroll_accum: 0.0,
            hovered_link: None,
            search_query: String::new(),
            search_open: false,
            search_case_sensitive: false,
            search_index: 0,
            search_input: None,
            _search_sub: None,
            scroll_handle: TerminalScrollHandle::default(),
            scroll_offset: 0,
            cmd_editor: CmdEditor::new(),
            cmd_editor_open: false,
            command_history: Vec::new(),
            reverse_search: None,
            font_size: 13.0,
            error: None,
            marked_text: String::new(),
            connected: true,
            title: "Terminal".to_string(),
            cwd: None,
            shell_name: None,
            muted: false,
            unread: false,
            prompt_rows: Vec::new(),
            prompt_anchors: Vec::new(),
            progress: None,
            progress_percent: None,
            last_notification_seq: 0,
            path_picker: None,
            window_visible: true,
            pane_visible: true,
            hour12: false,
            last_sent_environment: None,
            _theme_sub: cx.observe_global::<gpui_kit::component::Theme>(|_, _| {}),
            _visibility_sub: cx.observe_window_visibility(window, |_, _, _, _| {}),
        });

        // 1. Non-controller observer ignores PtyConfirmRequest.
        cx_window.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.accept(
                    Event::Reliable(
                        Change::PtyConfirmRequest {
                            confirm_id: confirm_approve,
                            target_block: Uuid::new_v4(),
                            sender: sender.clone(),
                            submit: true,
                            preview: "rm -rf /tmp/demo".into(),
                        },
                        None,
                    ),
                    window,
                    cx,
                );
                assert!(
                    this.pending_pty_confirms.is_empty(),
                    "observer must ignore PtyConfirmRequest"
                );
            });
        });

        // 2. Promote to controller, receive two confirmation requests, approve one and deny one.
        let client_id = Uuid::new_v4();
        cx_window.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.accept(
                    Event::Reliable(Change::Controller(Some(client_id)), Some(client_id)),
                    window,
                    cx,
                );
                assert!(this.controller());

                this.accept(
                    Event::Reliable(
                        Change::PtyConfirmRequest {
                            confirm_id: confirm_approve,
                            target_block: Uuid::new_v4(),
                            sender: sender.clone(),
                            submit: true,
                            preview: "echo approve".into(),
                        },
                        Some(client_id),
                    ),
                    window,
                    cx,
                );
                this.accept(
                    Event::Reliable(
                        Change::PtyConfirmRequest {
                            confirm_id: confirm_deny,
                            target_block: Uuid::new_v4(),
                            sender: sender.clone(),
                            submit: false,
                            preview: "echo deny".into(),
                        },
                        Some(client_id),
                    ),
                    window,
                    cx,
                );
                assert_eq!(this.pending_pty_confirms.len(), 2);

                this.respond_pty_confirm(confirm_approve, true, cx);
                this.respond_pty_confirm(confirm_deny, false, cx);
                assert!(this.pending_pty_confirms.is_empty());
            });
        });

        // Verify both Approve and Deny commands were dispatched (ignoring any initial Resize).
        let mut confirm_replies = Vec::new();
        while let Ok(cmd) = commands_rx.try_recv() {
            if let Command::RespondPtyConfirm {
                confirm_id,
                approved,
            } = cmd
            {
                confirm_replies.push((confirm_id, approved));
            }
        }
        assert_eq!(
            confirm_replies,
            vec![(confirm_approve, true), (confirm_deny, false)]
        );

        // 3. Losing controller role clears any pending confirmation prompts.
        cx_window.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.accept(
                    Event::Reliable(
                        Change::PtyConfirmRequest {
                            confirm_id: Uuid::new_v4(),
                            target_block: Uuid::new_v4(),
                            sender: sender.clone(),
                            submit: false,
                            preview: "pending".into(),
                        },
                        Some(client_id),
                    ),
                    window,
                    cx,
                );
                assert_eq!(this.pending_pty_confirms.len(), 1);
                this.accept(
                    Event::Reliable(Change::Controller(None), Some(client_id)),
                    window,
                    cx,
                );
                assert!(!this.controller());
                assert!(this.pending_pty_confirms.is_empty());
            });
        });
    }

    #[gpui_kit::test]
    fn terminal_view_mounts_cmd_editor_completion_reverse_search_and_scrollbar(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(lyrel_ui_base::config::Config::default());
        });
        let (view, cx_window) = cx.add_window_view(|window, cx| {
            TerminalView::new(
                Route::Local,
                Err(anyhow::anyhow!("unit fixture")),
                None,
                14.0,
                window,
                cx,
            )
        });
        cx_window.update(|_window, cx| {
            view.update(cx, |this, cx| {
                this.record_command_history("cargo test -p lyrel-wire");
                this.record_command_history("git status --short");
                this.toggle_cmd_editor(cx);
                this.cmd_editor_insert("cargo t", cx);
                assert_eq!(
                    this.cmd_editor_ghost().as_deref(),
                    Some("est -p lyrel-wire")
                );
                assert!(this.cmd_editor_accept_completion(cx));
                assert_eq!(this.cmd_editor_text(), "cargo test -p lyrel-wire");

                this.open_reverse_search(cx);
                let mut ks = gpui_kit::Keystroke::parse("g").unwrap();
                ks.key_char = Some("g".into());
                assert!(this.handle_reverse_search_key(&ks, cx));
                assert_eq!(this.reverse_search_query(), Some("g"));
                assert_eq!(this.reverse_search_selected(), Some("git status --short"));

                let enter = gpui_kit::Keystroke::parse("enter").unwrap();
                assert!(this.handle_reverse_search_key(&enter, cx));
                assert!(this.reverse_search_query().is_none());
                assert_eq!(this.cmd_editor_text(), "git status --short");

                this.record_prompt_row(10);
                this.record_prompt_row(25);
                assert_eq!(this.jump_to_previous_prompt(cx), Some(25));
                assert_eq!(this.jump_to_next_prompt(cx), Some(10));

                this.set_progress(Some(72), cx);
                assert_eq!(this.progress_percent(), Some(72));
                this.set_muted(true, cx);
                this.mark_unread(cx);
                assert!(!this.is_unread(), "muted terminal must not mark unread");
                this.set_muted(false, cx);
                this.mark_unread(cx);
                assert!(this.is_unread());
                this.clear_unread(cx);
                assert!(!this.is_unread());
            });
        });
    }

    #[gpui_kit::test]
    fn controller_handoff_resends_environment_to_runtime(cx: &mut TestAppContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(lyrel_ui_base::config::Config::default());
        });
        let (commands_tx, commands_rx) = smol::channel::bounded(32);
        let (view, cx_window) = cx.add_window_view(|window, cx| {
            let mut view = TerminalView::new(
                Route::Local,
                Err(anyhow::anyhow!("unit fixture")),
                None,
                14.0,
                window,
                cx,
            );
            view.commands = commands_tx;
            view.connected = true;
            view.cell_size = gpui_kit::size(gpui_kit::px(9.0), gpui_kit::px(19.0));
            // Start attached as a read-only observer.
            view.live = Some((test_screen(false), Arc::from([])));
            view
        });
        cx_window.run_until_parked();

        let take_sync = |rx: &smol::channel::Receiver<Command>| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .filter_map(|cmd| match cmd {
                    Command::SyncEnvironment {
                        visible,
                        environment,
                    } => Some((visible, environment)),
                    _ => None,
                })
                .last()
        };
        // Drain the initial observer report, then confirm repeat observer
        // syncs are deduplicated.
        assert!(take_sync(&commands_rx).is_some());
        cx_window.update(|_, cx| view.update(cx, |this, cx| this.sync_environment(cx)));
        assert!(
            commands_rx.try_recv().is_err(),
            "unchanged observer environment must stay deduplicated"
        );

        // Promote the window to controller. Even though neither the environment
        // nor visibility changed, the runtime must be re-keyed with the new
        // controller's authoritative values.
        let client_id = Uuid::new_v4();
        cx_window.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.accept(
                    Event::Reliable(Change::Controller(Some(client_id)), Some(client_id)),
                    window,
                    cx,
                );
                assert!(this.controller());
                this.sync_environment(cx);
            });
        });
        let (visible, environment) =
            take_sync(&commands_rx).expect("controller handoff must resend SyncEnvironment");
        assert!(visible);
        assert!(
            environment.cell.is_some(),
            "the resent report must carry the controller's cell metrics"
        );

        // Losing controllership likewise re-keys the runtime.
        cx_window.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.accept(
                    Event::Reliable(Change::Controller(Some(client_id)), None),
                    window,
                    cx,
                );
                assert!(!this.controller());
                this.sync_environment(cx);
            });
        });
        assert!(
            take_sync(&commands_rx).is_some(),
            "stepping down to observer must resend SyncEnvironment"
        );
    }

    #[gpui_kit::test]
    fn terminal_view_syncs_live_cell_theme_hour12_and_pane_window_visibility(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::component::{Theme, ThemeMode};
        use lyrel_wire::push::CellSize;

        lyrel_ui_base::config::pin_test_config_dir();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(lyrel_ui_base::config::Config::default());
        });
        let (commands_tx, commands_rx) = smol::channel::bounded(32);
        let (view, cx_window) = cx.add_window_view(|window, cx| {
            let mut view = TerminalView::new(
                Route::Local,
                Err(anyhow::anyhow!("unit fixture")),
                None,
                14.0,
                window,
                cx,
            );
            view.commands = commands_tx;
            view.connected = true;
            view.cell_size = gpui_kit::size(gpui_kit::px(9.0), gpui_kit::px(19.0));
            view
        });
        let window_handle = cx_window.update(|_, cx| cx.windows().first().copied().unwrap());
        cx_window.run_until_parked();

        // Drain initial layout/resize commands from the first frame, then take
        // the latest environment sync from each subsequent transition.
        let take_sync = |rx: &smol::channel::Receiver<Command>| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .filter_map(|cmd| match cmd {
                    Command::SyncEnvironment {
                        visible,
                        environment,
                    } => Some((visible, environment)),
                    _ => None,
                })
                .last()
                .expect("expected SyncEnvironment command")
        };
        let _ = take_sync(&commands_rx);

        cx_window.update(|_, cx| {
            view.update(cx, |this, cx| {
                this.cell_size = gpui_kit::size(gpui_kit::px(9.0), gpui_kit::px(19.0));
                this.sync_environment(cx);
            });
        });
        let (visible, initial) = take_sync(&commands_rx);
        assert!(visible);
        assert_eq!(initial.cell, Some(CellSize { w: 9, h: 19 }));
        assert_eq!(
            initial.dark,
            Some(cx_window.update(|_, cx| cx.theme().mode.is_dark()))
        );
        assert_eq!(
            initial.hour12,
            Some(view.read_with(&*cx_window, |v, _| v.hour12))
        );

        // Identical environment reports are deduplicated.
        cx_window.update(|_, cx| view.update(cx, |this, cx| this.sync_environment(cx)));
        assert!(commands_rx.try_recv().is_err());

        // Light/dark theme switches emit the updated `dark` flag.
        let initial_dark = initial.dark.unwrap();
        cx_window.update(|window, cx| {
            Theme::change(
                if initial_dark {
                    ThemeMode::Light
                } else {
                    ThemeMode::Dark
                },
                Some(window),
                cx,
            );
        });
        let (_, themed) = take_sync(&commands_rx);
        assert_eq!(themed.dark, Some(!initial_dark));
        // Theme change re-rendered the grid, which re-measured the real font cell.
        let measured_cell = themed.cell.expect("measured cell metrics");

        // Pane hide/show transitions emit `visible` without losing metrics.
        cx_window.update(|_, cx| view.update(cx, |this, cx| this.set_pane_visible(false, cx)));
        let (visible, hidden_pane) = take_sync(&commands_rx);
        assert!(!visible);
        assert_eq!(hidden_pane.cell, Some(measured_cell));
        cx_window.update(|_, cx| view.update(cx, |this, cx| this.set_pane_visible(true, cx)));
        assert!(take_sync(&commands_rx).0);

        // OS window minimize/occlusion hides the surface; restoring shows it again.
        cx_window
            .simulate_window_visibility_change(window_handle, gpui_kit::WindowVisibility::Hidden);
        cx_window.run_until_parked();
        assert!(!take_sync(&commands_rx).0);
        cx_window
            .simulate_window_visibility_change(window_handle, gpui_kit::WindowVisibility::Visible);
        cx_window.run_until_parked();
        assert!(take_sync(&commands_rx).0);

        // Font/DPI cell changes propagate even when grid cols/rows stay unchanged.
        cx_window.update(|_, cx| {
            view.update(cx, |this, cx| {
                this.cell_size = gpui_kit::size(gpui_kit::px(12.0), gpui_kit::px(25.0));
                this.sync_environment(cx);
            });
        });
        let (_, resized) = take_sync(&commands_rx);
        assert_eq!(resized.cell, Some(CellSize { w: 12, h: 25 }));
    }

    #[gpui_kit::test]
    fn terminal_view_fetches_tsp_blob_images_async_and_renders_without_notify_loops(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::{Role, VisualTestContext, test::TestWindowExt as _};
        use lyrel_wire::push::SurfaceFrame;
        use serde_json::json;

        const PNG_2X2: &[u8] = &[
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x72, 0xb6, 0x0d, 0x24, 0x00, 0x00, 0x00, 0x1d, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x01, 0x01, 0x12, 0x00, 0xed, 0xff, 0x00, 0xff, 0x00, 0x00, 0xff, 0x00, 0xff, 0x00,
            0xff, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x49, 0xc8, 0x09, 0xf7,
            0xad, 0xab, 0x56, 0x1b, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42,
            0x60, 0x82,
        ];

        lyrel_ui_base::config::pin_test_config_dir();
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(lyrel_ui_base::config::Config::default());
        });
        let (commands_tx, commands_rx) = smol::channel::bounded(64);
        let mut view_handle = None;
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| {
                let mut view = TerminalView::new(
                    Route::Local,
                    Err(anyhow::anyhow!("unit fixture")),
                    None,
                    14.0,
                    window,
                    cx,
                );
                view.commands = commands_tx;
                view.connected = true;
                view.live = Some((test_screen(true), Arc::from([])));
                view
            });
            view_handle = Some(view.clone());
            gpui_kit::component::Root::new(view, window, cx)
        });
        let view = view_handle.expect("terminal view entity");
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        while commands_rx.try_recv().is_ok() {}

        let png_id = "a".repeat(64);
        let corrupt_id = "b".repeat(64);
        let missing_id = "c".repeat(64);
        vcx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.accept(
                    Event::Surface(SurfaceFrame::Ops {
                        surface_id: "sf".into(),
                        seq: 1,
                        payload: json!({
                            "op": "open",
                            "snapshot": {
                                "id": "sf",
                                "mode": "flow",
                                "open": true,
                                "seq": 1,
                                "main": [
                                    { "id": "img-ok", "k": "image", "p": { "src": format!("blob:{png_id}"), "alt": "Diagram", "w": 48, "h": 48 } },
                                    { "id": "img-bad", "k": "image", "p": { "src": format!("blob:{corrupt_id}"), "alt": "Broken" } },
                                    { "id": "img-missing", "k": "image", "p": { "blob": missing_id, "alt": "Gone" } }
                                ]
                            }
                        }),
                    }),
                    window,
                    cx,
                );
            });
            window.render_frame(cx);
        });

        let take_blob_commands = |rx: &smol::channel::Receiver<Command>| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .filter_map(|cmd| match cmd {
                    Command::ReadBlob { blob_id } => Some(blob_id),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let mut requested = take_blob_commands(&commands_rx);
        requested.sort();
        assert_eq!(
            requested,
            vec![png_id.clone(), corrupt_id.clone(), missing_id.clone()],
            "TerminalView must dispatch async ReadBlob commands for uncached image blobs"
        );

        // Repeated frames must neither re-request in-flight blobs nor spin cx.notify().
        vcx.update(|window, cx| {
            for _ in 0..5 {
                window.render_frame(cx);
            }
        });
        assert!(take_blob_commands(&commands_rx).is_empty());

        // Valid PNG blob decodes off-thread and renders via gpui_kit::img.
        vcx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.accept(
                    Event::Blob {
                        blob_id: png_id.clone(),
                        result: Ok((Some("image/png".into()), PNG_2X2.to_vec())),
                    },
                    window,
                    cx,
                );
            });
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.render_frame(cx);
            let el = window.find("tsp-sf-img-ok");
            assert_eq!(el.role(), Some(Role::Image));
            assert_eq!(el.label(), Some("Diagram"));
            assert_eq!(f32::from(el.bounds().size.width), 48.0);
            assert_eq!(f32::from(el.bounds().size.height), 48.0);
            let this = view.read(cx);
            assert!(matches!(
                this.tsp.image_state("sf", "img-ok"),
                Some(tsp::TspImageState::Ready(_))
            ));
            assert_eq!(this.tsp.cached_blob_count(), 1);
        });

        // Corrupt and missing blobs fall back cleanly and never retry in a loop.
        vcx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.accept(
                    Event::Blob {
                        blob_id: corrupt_id.clone(),
                        result: Ok((Some("image/png".into()), b"not a png".to_vec())),
                    },
                    window,
                    cx,
                );
                this.accept(
                    Event::Blob {
                        blob_id: missing_id.clone(),
                        result: Err("unknown blob".into()),
                    },
                    window,
                    cx,
                );
            });
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            for _ in 0..5 {
                window.render_frame(cx);
            }
            let this = view.read(cx);
            assert!(matches!(
                this.tsp.image_state("sf", "img-bad"),
                Some(tsp::TspImageState::Failed)
            ));
            assert!(matches!(
                this.tsp.image_state("sf", "img-missing"),
                Some(tsp::TspImageState::Failed)
            ));
            assert_eq!(window.find("tsp-sf-img-bad").label(), Some("Broken"));
            assert_eq!(window.find("tsp-sf-img-missing").label(), Some("Gone"));
        });
        assert!(
            take_blob_commands(&commands_rx).is_empty(),
            "failed blobs must not re-dispatch ReadBlob on render"
        );

        // Closing the surface evicts its cached RenderImage entries.
        vcx.update(|window, cx| {
            view.update(cx, |this, cx| {
                this.accept(
                    Event::Surface(SurfaceFrame::Ops {
                        surface_id: "sf".into(),
                        seq: 2,
                        payload: json!({ "op": "close", "keep": false }),
                    }),
                    window,
                    cx,
                );
            });
            window.render_frame(cx);
            let this = view.read(cx);
            assert_eq!(this.tsp.cached_blob_count(), 0);
            assert!(this.tsp.image_state("sf", "img-ok").is_none());
            assert!(window.try_find("tsp-sf-img-ok").is_none());
        });
    }
}
