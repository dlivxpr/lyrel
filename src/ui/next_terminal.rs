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
    scroll::Scrollbar,
};
use gpui_kit::{
    Context, FocusHandle, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Render, StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _,
};
use lyrel_terminal::cmd_editor::CmdEditor;
use lyrel_terminal::fuzzy::match_line as fuzzy_match_line;
use lyrel_terminal::highlight::{TokenKind, highlight as highlight_shell_line};
use lyrel_terminal::input::{KeyEventType, KeyFlags, key_event_to_bytes, key_release_to_bytes};
use lyrel_terminal::prompt_completion::{ghost_completion, rank_completions};
use lyrel_terminal::reverse_search::{Action as ReverseSearchAction, ReverseSearch};
use lyrel_terminal::scrollbar::{GridScroll, TerminalScrollHandle};
use lyrel_terminal::view::PasteText;
use lyrel_ui_base::i18n::{L10nKey, t};
use lyrel_wire::terminal::{
    DrainingConnection, Launch, Precision, Process, Row, Screen, Size, Terminal, TerminalModes,
};
use smol::channel::Sender;

pub(crate) use self::connection::Route;
use self::connection::{Command, Entry, Event};

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingPtyConfirm {
    confirm_id: uuid::Uuid,
    sender_label: String,
    submit: bool,
    preview: String,
}

pub struct NextTerminal {
    focus: FocusHandle,
    commands: Sender<Command>,
    identity: Option<Terminal>,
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
    hovered_link: Option<lyrel_terminal::link::HoveredLink>,
    search_query: String,
    search_open: bool,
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
    muted: bool,
    unread: bool,
    prompt_rows: Vec<usize>,
    progress_percent: Option<u8>,
}

pub(crate) const INITIAL_SIZE: Size = Size { cols: 80, rows: 24 };

impl NextTerminal {
    pub(crate) fn new(
        route: Route,
        launch: Result<Launch, anyhow::Error>,
        identity: Option<Terminal>,
        font_size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (commands, receive) = smol::channel::bounded(64);
        let (send, events) = smol::channel::bounded(2);
        let disk_history = cx
            .try_global::<lyrel_ui_base::config::Config>()
            .map_or_else(
                || lyrel_foundation::core::config::Config::load().disk_history,
                |cfg| cfg.disk_history,
            );
        let start = match identity {
            Some(terminal) => Ok(Entry::Attach(terminal)),
            None => launch.map(|launch| Entry::Open {
                launch,
                disk_history,
            }),
        };
        let error = start
            .and_then(|entry| connection::start(route.clone(), entry, receive, send))
            .err()
            .map(|error| format!("{error:#}"));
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
        Self {
            focus: cx.focus_handle(),
            commands,
            identity,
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
            hovered_link: None,
            search_query: String::new(),
            search_open: false,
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
            cwd: None,
            muted: false,
            unread: false,
            prompt_rows: Vec::new(),
            progress_percent: None,
        }
    }

    pub(crate) fn set_font_size(&mut self, font_size: f32, cx: &mut Context<Self>) {
        self.font_size = font_size;
        cx.notify();
    }

    pub(crate) fn set_draft_conflict_checker(&mut self, checker: tsp::DraftConflictChecker) {
        self.draft_checker = Some(checker);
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
        let (_, rows) = self.live.as_ref()?;
        lyrel_terminal::smart_select::select_word_in_row(rows, row, col)
    }

    pub(crate) fn search_matches(
        &self,
        query: &str,
        case_sensitive: bool,
    ) -> Vec<lyrel_terminal::search::SearchMatch> {
        let Some((_, rows)) = self.live.as_ref() else {
            return Vec::new();
        };
        lyrel_terminal::search::find_matches(rows, query, case_sensitive)
    }

    pub(crate) fn hovered_link_at(
        &self,
        row: usize,
        col: usize,
    ) -> Option<lyrel_terminal::link::HoveredLink> {
        let (_, rows) = self.live.as_ref()?;
        lyrel_terminal::link::link_at(rows, row, col)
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

    fn update_grid_metrics(&mut self, metrics: grid::GridMetrics) {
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
        if let Some(target_offset) = self.scroll_handle.take_pending() {
            self.scroll_offset = target_offset;
        }
        self.resize(metrics.size);
    }

    pub(crate) fn size(&self) -> Size {
        self.size
    }

    pub(crate) fn title(&self) -> &str {
        &self.title
    }

    pub(crate) fn set_title(&mut self, title: impl Into<String>, cx: &mut Context<Self>) {
        self.title = title.into();
        cx.notify();
    }

    pub(crate) fn cwd(&self) -> Option<&PathBuf> {
        self.cwd.as_ref()
    }

    pub(crate) fn set_cwd(&mut self, cwd: Option<PathBuf>, cx: &mut Context<Self>) {
        self.cwd = cwd;
        cx.notify();
    }

    pub(crate) fn set_muted(&mut self, muted: bool, cx: &mut Context<Self>) {
        self.muted = muted;
        cx.notify();
    }

    pub(crate) fn is_muted(&self) -> bool {
        self.muted
    }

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

    pub(crate) fn set_progress(&mut self, pct: Option<u8>, cx: &mut Context<Self>) {
        self.progress_percent = pct.map(|p| p.min(100));
        cx.notify();
    }

    pub(crate) fn progress_percent(&self) -> Option<u8> {
        self.progress_percent
    }

    pub(crate) fn record_prompt_row(&mut self, row: usize) {
        if self.prompt_rows.last().copied() != Some(row) {
            self.prompt_rows.push(row);
        }
    }

    pub(crate) fn jump_to_previous_prompt(&mut self, cx: &mut Context<Self>) -> Option<usize> {
        let current = self.scroll_offset;
        let target = self
            .prompt_rows
            .iter()
            .copied()
            .rev()
            .find(|&r| r > current)?;
        self.scroll_offset = target;
        cx.notify();
        Some(target)
    }

    pub(crate) fn jump_to_next_prompt(&mut self, cx: &mut Context<Self>) -> Option<usize> {
        let current = self.scroll_offset;
        let target = self.prompt_rows.iter().copied().find(|&r| r < current)?;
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
        self.record_command_history(&text);
        let payload = format!("{text}\r");
        self.send(Command::Input(payload.into_bytes()), cx);
        self.cmd_editor.clear();
        cx.notify();
        Some(text)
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

    pub(crate) fn reverse_search_query(&self) -> Option<&str> {
        self.reverse_search.as_ref().map(ReverseSearch::query)
    }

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

    fn accept(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Frame(screen, rows, graphics, painted) => {
                self.painted = painted;
                if !Arc::ptr_eq(&self.graphics, &graphics) {
                    self.graphics.retire(Some(&graphics), cx);
                    self.graphics = graphics;
                }
                if self.identity.is_none() {
                    self.identity = Some(screen.terminal);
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
                self.live = Some((screen, rows));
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
            }
            Event::Reliable(lyrel_wire::push::Change::ProgramStatus(status), _) => {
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
            Event::Reliable(lyrel_wire::push::Change::CommandBoundary(_), _)
            | Event::Reliable(lyrel_wire::push::Change::Lifecycle(_), _) => {}
            Event::Surface(frame) => {
                self.tsp.apply_frame(frame);
                self.tsp.prepare_markdown_views(cx);
            }
            Event::SurfaceSnapshot(bytes) => {
                self.tsp.apply_snapshot_bytes(&bytes);
                self.tsp.prepare_markdown_views(cx);
            }
            Event::PatchApplied(result) => {
                self.tsp.record_patch_result(result);
            }
            Event::History(older) => {
                self.history_pending = false;
                if !older.is_empty() {
                    self.history = older.into();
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
            }
            Event::Reconnected => self.error = None,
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
                gpui_kit::PromptButton::cancel(&message("Postpone", "推迟")),
                gpui_kit::PromptButton::ok(&message("Disconnect and hand over", "断开并交接")),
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
}

fn message(en: &str, zh: &str) -> String {
    if lyrel_ui_base::i18n::current_language_code() == "zh-CN" {
        zh.into()
    } else {
        en.into()
    }
}

impl Render for NextTerminal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        let viewing_history = !self.history.is_empty();
        let (status, precision) = screen.map_or_else(
            || (message("Connecting…", "正在连接…"), String::new()),
            |screen| {
                let process = if screen.hibernated {
                    message("Hibernated", "已休眠")
                } else {
                    match screen.process {
                        Process::Running { pid } => message(
                            &format!("Running · PID {pid}"),
                            &format!("运行中 · PID {pid}"),
                        ),
                        Process::Exited { code, .. } => message(
                            &format!("Exited · code {code}"),
                            &format!("已退出 · 状态码 {code}"),
                        ),
                        Process::HolderLost { .. } => {
                            message("Holder unavailable", "终端进程持有者不可用")
                        }
                        Process::SshConnected => message("SSH connected", "SSH 已连接"),
                        Process::SshDisconnected { .. } => {
                            message("SSH disconnected", "SSH 已断开")
                        }
                    }
                };
                let precision = match &screen.precision {
                    Precision::Exact => message("Exact screen", "画面精确"),
                    Precision::Inexact { reason, .. } => message(
                        &format!("Partial screen · {reason}"),
                        &format!("画面不完整 · {reason}"),
                    ),
                };
                (
                    process,
                    format!(
                        "{precision} · {}–{}",
                        screen.history.first, screen.history.end
                    ),
                )
            },
        );
        let role = if controlling {
            message("Controller", "控制者")
        } else {
            t(L10nKey::PaneReadOnlyObserver).to_string()
        };
        let alt_screen = screen.is_some_and(|s| s.modes.contains(TerminalModes::ALT_SCREEN));
        let rows = if viewing_history {
            self.history.clone()
        } else {
            let raw = self
                .live
                .as_ref()
                .map_or_else(|| Arc::from([]), |(_, rows)| rows.clone());
            self.tsp.visible_rows(&raw, alt_screen)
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
        let grid = grid::canvas(
            rows,
            cursor,
            screen
                .filter(|_| !viewing_history)
                .map(|screen| (self.graphics.clone(), screen.history.end as i64)),
            self.font_size,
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
                    let _ = owner.update(cx, |view, _| view.update_grid_metrics(metrics));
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
        div()
            .id("next-terminal-surface")
            .role(gpui_kit::Role::MultilineTextInput)
            .key_context("Terminal")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.background)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui_kit::MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    if let Some((geometry_rev, _)) = this.mouse_reporting_active() {
                        this.send_pointer_sgr(geometry_rev, 0, event.position, true, cx);
                        return;
                    }
                    if event.click_count >= 2
                        && let Some((row, col)) = this.cell_at(event.position)
                    {
                        this.selection = this.smart_select_at(row, col);
                        cx.notify();
                    } else if this.selection.is_some() {
                        this.selection = None;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &gpui_kit::MouseUpEvent, _, cx| {
                    if let Some((geometry_rev, _)) = this.mouse_reporting_active() {
                        this.send_pointer_sgr(geometry_rev, 0, event.position, false, cx);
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
                cx.listener(|this, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if event.prefer_character_input
                        || !this.focus.is_focused(window)
                        || !this.marked_text.is_empty()
                    {
                        return;
                    }
                    // Ctrl+R opens or drives interactive fuzzy reverse history search.
                    if this.reverse_search.is_some() {
                        if this.handle_reverse_search_key(&event.keystroke, cx) {
                            cx.stop_propagation();
                            return;
                        }
                    } else if event.keystroke.modifiers.control
                        && !event.keystroke.modifiers.shift
                        && event.keystroke.key == "r"
                    {
                        this.open_reverse_search(cx);
                        cx.stop_propagation();
                        return;
                    }
                    // Ctrl+Shift+E toggles the syntax-highlighted CmdEditor bar.
                    if event.keystroke.modifiers.control
                        && event.keystroke.modifiers.shift
                        && event.keystroke.key.eq_ignore_ascii_case("e")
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
                        match event.keystroke.key.as_str() {
                            "tab" => {
                                if this.cmd_editor_accept_completion(cx) {
                                    cx.stop_propagation();
                                    return;
                                }
                            }
                            "enter" => {
                                if this.cmd_editor_submit(cx).is_some() {
                                    cx.stop_propagation();
                                    return;
                                }
                            }
                            "backspace" => {
                                this.cmd_editor.backspace();
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            "escape" => {
                                this.cmd_editor_open = false;
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            "z" if event.keystroke.modifiers.control => {
                                if event.keystroke.modifiers.shift {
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
                                    && !event.keystroke.modifiers.control
                                    && !event.keystroke.modifiers.alt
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
                    if this.controller()
                        && let Some((bytes, _)) = key_event_to_bytes(
                            &event.keystroke,
                            this.key_flags(),
                            KeyEventType::Press,
                        )
                    {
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
            .on_action(cx.listener(|this, _: &PasteText, _, cx| {
                if !this.controller() {
                    return;
                }
                let Some(item) = cx.read_from_clipboard() else {
                    return;
                };
                let bracketed = this.live.as_ref().is_some_and(|(screen, _)| {
                    screen.modes.contains(TerminalModes::BRACKETED_PASTE)
                });
                let text = if let Some(text) = item.text() {
                    Some(text)
                } else {
                    item.entries().iter().find_map(|entry| match entry {
                        gpui_kit::ClipboardEntry::Image(img) => {
                            lyrel_terminal::clipboard::stage_clipboard_image(
                                img.bytes(),
                                img.format(),
                            )
                            .ok()
                            .map(|path| path.to_string_lossy().into_owned())
                        }
                        _ => None,
                    })
                };
                if let Some(text) = text {
                    let bytes = if bracketed {
                        format!("\x1b[200~{text}\x1b[201~")
                    } else {
                        text
                    };
                    this.send(Command::Input(bytes.into_bytes()), cx);
                }
            }))
            .on_scroll(cx.listener(|this, event: &gpui_kit::ScrollEvent, _, cx| {
                let delta = event.delta.pixel_delta(gpui_kit::px(this.font_size));
                if let Some((geometry_rev, _)) = this.mouse_reporting_active() {
                    let button = if delta.y > gpui_kit::px(0.) { 64 } else { 65 };
                    this.send_pointer_sgr(geometry_rev, button, event.position, true, cx);
                    return;
                }
                if delta.y > gpui_kit::px(0.) {
                    this.read_history(cx);
                } else if delta.y < gpui_kit::px(0.) && !this.history.is_empty() {
                    this.history = Arc::from([]);
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .border_b_1()
                    .border_color(theme.border)
                    .child(status)
                    .child(precision)
                    .when(screen.is_some(), |bar| bar.child(role))
                    .when(alive && self.connected && !controlling, |bar| {
                        bar.child(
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
                    .when(screen.is_some_and(|screen| screen.hibernated), |bar| {
                        bar.child(
                            Button::new("next-wake")
                                .ghost()
                                .xsmall()
                                .label(message("Wake terminal", "唤醒终端"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.wake(cx);
                                })),
                        )
                    })
                    .when(alive && controlling, |bar| {
                        bar.child(
                            Button::new("next-handover")
                                .ghost()
                                .xsmall()
                                .label(message("Hand over runtime", "交接运行时"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.send(Command::Handover, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("next-history")
                            .ghost()
                            .xsmall()
                            .label(message("Earlier history", "更早的历史"))
                            .on_click(cx.listener(|this, _, _, cx| this.read_history(cx))),
                    )
                    .when(viewing_history, |bar| {
                        bar.child(
                            Button::new("next-live")
                                .ghost()
                                .xsmall()
                                .label(message("Return to live", "返回实时画面"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.history = Arc::from([]);
                                    window.focus(&this.focus, cx);
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("next-cmd-editor-toggle")
                            .ghost()
                            .xsmall()
                            .label(if self.cmd_editor_open {
                                "Cmd [ON]"
                            } else {
                                "Cmd"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_cmd_editor(cx);
                            })),
                    )
                    .child(
                        Button::new("next-reverse-search-toggle")
                            .ghost()
                            .xsmall()
                            .label("History (Ctrl+R)")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.reverse_search.is_some() {
                                    this.close_reverse_search(cx);
                                } else {
                                    this.open_reverse_search(cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("next-search-toggle")
                            .ghost()
                            .xsmall()
                            .label(if self.search_open {
                                format!(
                                    "Find ({})",
                                    self.search_matches(&self.search_query, false).len()
                                )
                            } else {
                                "Find".into()
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.search_open = !this.search_open;
                                cx.notify();
                            })),
                    )
                    .when_some(self.hovered_link.as_ref(), |bar, link| {
                        bar.child(div().text_color(theme.info).child(link.target.clone()))
                    })
                    .when_some(self.selection.as_ref(), |bar, span| {
                        bar.child(div().text_color(theme.muted_foreground).child(format!(
                            "Sel {}:{}..{}",
                            span.row, span.start_col, span.end_col
                        )))
                    }),
            )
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
            .when(!self.tsp.is_empty(), |view| {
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
                let entity_patch = cx.entity().downgrade();
                let patch_sink: tsp::PatchActionSink = Arc::new(move |action, cx| {
                    let _ = entity_patch.update(cx, |this, cx| {
                        this.handle_patch_action(action, cx);
                    });
                });
                let bare_ssh = self.route.is_bare_ssh();
                view.child(tsp::render_tsp_surfaces(
                    &self.tsp,
                    controlling,
                    bare_ssh,
                    sink,
                    Some(toggle_raw),
                    Some(patch_sink),
                    cx,
                ))
            })
            .when(self.cmd_editor_open, |view| {
                let text = self.cmd_editor.text();
                let spans = highlight_shell_line(&text);
                let ghost = self.cmd_editor_ghost();
                let suggestions = self.cmd_editor_suggestions();
                let mut line_row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_0p5()
                    .text_xs();
                line_row = line_row.child(div().text_color(theme.primary).child("❯ "));
                for span in spans {
                    let color = match span.kind {
                        TokenKind::Command => theme.primary,
                        TokenKind::Flag => theme.info,
                        TokenKind::Path => theme.success,
                        TokenKind::StringLit => theme.warning,
                        TokenKind::Operator => theme.danger,
                        TokenKind::Comment => theme.muted_foreground,
                        TokenKind::Arg | TokenKind::Whitespace => theme.foreground,
                    };
                    line_row = line_row.child(div().text_color(color).child(span.text));
                }
                if let Some(ghost_text) = ghost {
                    line_row = line_row.child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(ghost_text),
                    );
                }
                let mut bar = div()
                    .id("next-cmd-editor-bar")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .child(line_row);
                if !suggestions.is_empty() {
                    bar = bar.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("Suggestions: {}", suggestions.join(" · "))),
                    );
                }
                view.child(bar)
            })
            .when_some(self.reverse_search.as_ref(), |view, rs| {
                let query = rs.query().to_owned();
                let selected = rs
                    .selected_line(&self.command_history)
                    .unwrap_or("(no match)")
                    .to_owned();
                let score_hint = if query.is_empty() {
                    String::new()
                } else {
                    fuzzy_match_line(&selected, &query)
                        .map(|m| format!(" (score {})", m.score))
                        .unwrap_or_default()
                };
                view.child(
                    div()
                        .id("next-reverse-search-bar")
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .border_b_1()
                        .border_color(theme.ring)
                        .bg(theme.secondary)
                        .text_xs()
                        .child(format!(
                            "Reverse Search ({} matches): `{query}` → {selected}{score_hint}",
                            rs.matches().len()
                        ))
                        .child(
                            Button::new("next-reverse-search-close")
                                .ghost()
                                .xsmall()
                                .label("Close")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.close_reverse_search(cx);
                                })),
                        ),
                )
            })
            .child(if self.tsp.has_active_screen() {
                // Keep a 0px paint trigger for DisplayPainted acks when a `screen` surface covers the pane.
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
                    .w_full()
                    .child(grid)
                    .child(Scrollbar::vertical(&self.scroll_handle))
                    .into_any_element()
            })
    }
}

pub(crate) fn launch(
    cwd: Option<PathBuf>,
    shell: Option<(String, Vec<String>)>,
) -> anyhow::Result<Launch> {
    let (program, args) = shell.unwrap_or_else(|| {
        #[cfg(windows)]
        let program = lyrel_foundation::core::shells::windows_default_shell().to_owned();
        #[cfg(not(windows))]
        let program = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        (program, Vec::new())
    });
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

        let (view, cx_window) = cx.add_window_view(|_window, cx| NextTerminal {
            focus: cx.focus_handle(),
            commands: commands_tx,
            identity: None,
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
            hovered_link: None,
            search_query: String::new(),
            search_open: false,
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
            muted: false,
            unread: false,
            prompt_rows: Vec::new(),
            progress_percent: None,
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
    fn next_terminal_mounts_cmd_editor_completion_reverse_search_and_scrollbar(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(lyrel_ui_base::config::Config::default());
        });
        let (view, cx_window) = cx.add_window_view(|window, cx| {
            NextTerminal::new(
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
}
