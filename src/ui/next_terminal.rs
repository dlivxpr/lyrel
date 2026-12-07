//! Native view for the Runtime's revisioned viewport. It never interprets PTY output.

mod connection;
mod document;
mod graphics;
mod grid;
mod input;
#[cfg(feature = "test-support")]
pub(crate) mod transport_gate;
pub(crate) mod tsp;

pub(super) use self::connection::connect_local;
pub(super) use self::document::{document_writer, register_document_route};
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::{
    Context, EventEmitter, FocusHandle, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _,
};
use lyrel_terminal::input::{KeyEventType, KeyFlags, key_event_to_bytes, key_release_to_bytes};
use lyrel_terminal::view::PasteText;
use lyrel_ui_base::i18n::{L10nKey, t};
use lyrel_wire::terminal::{
    DrainingConnection, Launch, Precision, Process, Row, Screen, Size, Terminal, TerminalModes,
};
use smol::channel::Sender;

pub(crate) use self::connection::Route;
use self::connection::{Command, Entry, Event};

pub(crate) struct Opened(pub(crate) Terminal);
impl EventEmitter<Opened> for NextTerminal {}

pub(crate) struct Closed;
impl EventEmitter<Closed> for NextTerminal {}

pub(crate) struct SleepChanged(pub(crate) bool);
impl EventEmitter<SleepChanged> for NextTerminal {}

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
    recipe: Option<Launch>,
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
    font_size: f32,
    error: Option<String>,
    marked_text: String,
    connected: bool,
    closed: bool,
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
        let recipe = launch.as_ref().ok().cloned();
        let start = match identity {
            Some(terminal) => Ok(Entry::Attach(terminal)),
            None => launch.map(Entry::Open),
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
            recipe,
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
            font_size,
            error,
            marked_text: String::new(),
            connected: false,
            closed: false,
        }
    }

    pub(crate) fn set_draft_conflict_checker(&mut self, checker: tsp::DraftConflictChecker) {
        self.draft_checker = Some(checker);
    }

    fn handle_patch_action(&mut self, action: tsp::PatchAction, cx: &mut Context<Self>) {
        let bare_ssh = matches!(self.route, Route::Bare { .. });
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

    pub(crate) fn focus(&self) -> &FocusHandle {
        &self.focus
    }

    #[allow(dead_code)]
    pub(crate) fn set_surface_visibility(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.send(Command::SurfaceVisibility(visible), cx);
    }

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
        self.resize(metrics.size);
    }

    pub(crate) fn launch_source(&self) -> (&Route, Option<&Launch>) {
        (&self.route, self.recipe.as_ref())
    }

    pub(crate) fn bare_files(
        &self,
    ) -> Option<(
        &lyrel_foundation::ssh_spec::NativeSshSpec,
        &lyrel_wire::terminal::SshHost,
    )> {
        let Route::Bare { spec, host } = &self.route else {
            return None;
        };
        let (screen, _) = self.live.as_ref()?;
        (self.connected && matches!(screen.process, Process::SshConnected)).then_some((spec, host))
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
                    cx.emit(Opened(screen.terminal));
                }
                self.connected = true;
                let was_hibernated = self
                    .live
                    .as_ref()
                    .is_some_and(|(screen, _)| screen.hibernated);
                if screen.hibernated != was_hibernated {
                    self.history = Arc::from([]);
                    self.history_pending = false;
                    cx.emit(SleepChanged(screen.hibernated));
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
            Event::Closed => {
                self.closed = true;
                self.connected = false;
                cx.emit(Closed);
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

    pub(crate) fn run(&mut self, command: String, cx: &mut Context<Self>) {
        self.send(Command::Run(command), cx);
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

    pub(crate) fn can_hibernate(&self) -> bool {
        !matches!(self.route, Route::Bare { .. })
            && self.recipe.is_some()
            && self.controller()
            && self
                .live
                .as_ref()
                .is_some_and(|(screen, _)| matches!(screen.process, Process::Running { .. }))
    }

    pub(crate) fn hibernate(&mut self, cx: &mut Context<Self>) {
        if self.can_hibernate()
            && let Some(mut recipe) = self.recipe.clone()
        {
            recipe.size = self.size;
            self.send(Command::Hibernate(recipe), cx);
        }
    }

    pub(crate) fn wake(&mut self, cx: &mut Context<Self>) -> bool {
        self.send(Command::Wake, cx)
    }

    /// Ask the controller to end the original process before its layout is removed.
    pub(crate) fn close_is_pending(&mut self, cx: &mut Context<Self>) -> bool {
        if self.closed
            || self.live.as_ref().is_some_and(|(screen, _)| {
                matches!(
                    screen.process,
                    Process::Exited { .. }
                        | Process::HolderLost { .. }
                        | Process::SshDisconnected { .. }
                )
            })
        {
            return false;
        }
        if self.controller() {
            self.send(Command::Close, cx);
        } else {
            self.error = Some(message(
                "Take control before closing this terminal.",
                "请先接管控制权，再关闭终端。",
            ));
            cx.notify();
        }
        true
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
                let bare_ssh = matches!(self.route, Route::Bare { .. });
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
            .child(if self.tsp.has_active_screen() {
                // Keep a 0px paint trigger for DisplayPainted acks when a `screen` surface covers the pane.
                div()
                    .h(gpui_kit::px(0.0))
                    .overflow_hidden()
                    .child(grid)
                    .into_any_element()
            } else {
                grid.into_any_element()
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
            recipe: None,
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
            font_size: 13.0,
            error: None,
            marked_text: String::new(),
            connected: true,
            closed: false,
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
}
