//! Title, bell and notification adaptation for the retained terminal entity.
//! AgentActivity remains authoritative for read marks and cancellable Done notices.

use super::*;
use gpui_kit::component::ActiveTheme as _;
use lyrel_protocol::core::pane_sidecar::ScopedPane;
use lyrel_ui_base::notification_history::{
    Record, Severity, attach_source, ensure, history, stable_record_id,
};

pub const INTEGRATION_GRACE: std::time::Duration = std::time::Duration::from_secs(8);

const INTEGRATION_NOTICE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// How long a title the program set has to stand before the tab adopts it.
///
/// Long enough that a command which is over almost as soon as it started never
/// reaches the label, short enough that one still running is named while the
/// wait for it is still what the reader is doing.
pub const TITLE_SETTLE: std::time::Duration = std::time::Duration::from_millis(400);

/// What a pane does with a title the program just set — see
/// `TerminalView::set_title_when_settled`.
#[derive(Debug, PartialEq, Eq)]
enum TitleSettle {
    /// The tab already reads this, so whatever was waiting to replace it never
    /// has to happen. This is the case a short command lands in, and the one an
    /// agent's spinner lands in: a frame that only changes the status mark in
    /// front of the title reads the same on the tab, so it asks for no repaint.
    Revert,
    /// Hold it: a wait is already running and adopts the newest title when it
    /// elapses. Restarting the wait instead would let a program that rewrites
    /// its title faster than the wait — a download reporting progress — put
    /// off the tab's next update forever.
    Queue,
    /// Hold it and start the wait.
    QueueAndWait,
}

fn settle_title(showing: &str, waiting: bool, incoming: &str) -> TitleSettle {
    if lyrel_core::core::tab_view::same_title_ignoring_status_mark(incoming, showing) {
        return TitleSettle::Revert;
    }
    match waiting {
        true => TitleSettle::Queue,
        false => TitleSettle::QueueAndWait,
    }
}

fn known_pty_shim(fg: &str) -> Option<&'static str> {
    ["kiro-cli-term", "figterm", "qterm", "cwterm"]
        .into_iter()
        .find(|shim| fg.contains(shim))
}

fn integration_notice_message(wrapper: Option<&str>) -> String {
    match wrapper {
        Some(w) => t_fmt(L10nKey::IntegrationNoticeBlocked, &[("wrapper", w)]),
        None => t(L10nKey::IntegrationNoticeNotEngaged).to_string(),
    }
}

/// The ordinary command's authoritative shell result, never inferred from absence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandResult {
    Succeeded,
    Failed(i32),
    Unknown,
}

impl CommandResult {
    pub fn from_exit_code(code: Option<i32>) -> Self {
        match code {
            Some(0) => Self::Succeeded,
            Some(code) => Self::Failed(code),
            None => Self::Unknown,
        }
    }
}

/// Join whatever context a pane has into a notification title, most specific
/// part first: an agent name if one is running, otherwise the machine the pane
/// lives on, then the workspace it belongs to. Kept to two segments — Windows
/// toast titles are a single line and ellipsize anything longer.
fn compose_notification_title(
    lead: Option<String>,
    host: Option<String>,
    workspace: Option<String>,
) -> String {
    match (lead.or(host), workspace) {
        (Some(lead), Some(workspace)) => format!("{lead} · {workspace}"),
        (Some(only), None) | (None, Some(only)) => only,
        (None, None) => "lyrel".to_string(),
    }
}

impl TerminalView {
    /// Record the ordinary command's result in the shared history and, when
    /// this process has not seen the event before and delivery is open, show
    /// the desktop note. Intake follows the caller's eligibility (the runtime
    /// threshold); `deliver` is the shared delivery timing, ANDed with the
    /// ordinary-command desktop toggle here so the two stay independent.
    pub fn notify_command_finished(
        &self,
        label: &str,
        exit_code: Option<i32>,
        elapsed: std::time::Duration,
        deliver: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let secs = elapsed.as_secs().to_string();
        let command = label.trim();
        let result = CommandResult::from_exit_code(exit_code);
        let body = match (result, command.is_empty()) {
            (CommandResult::Succeeded, true) => {
                t_fmt(L10nKey::NotifyCommandSucceeded, &[("secs", &secs)])
            }
            (CommandResult::Succeeded, false) => t_fmt(
                L10nKey::NotifyCommandSucceededWithCommand,
                &[("command", command), ("secs", &secs)],
            ),
            (CommandResult::Failed(code), true) => t_fmt(
                L10nKey::NotifyCommandFailed,
                &[("code", &code.to_string()), ("secs", &secs)],
            ),
            (CommandResult::Failed(code), false) => t_fmt(
                L10nKey::NotifyCommandFailedWithCommand,
                &[
                    ("command", command),
                    ("code", &code.to_string()),
                    ("secs", &secs),
                ],
            ),
            (CommandResult::Unknown, true) => {
                t_fmt(L10nKey::NotifyCommandFinishedUnknown, &[("secs", &secs)])
            }
            (CommandResult::Unknown, false) => t_fmt(
                L10nKey::NotifyCommandFinishedUnknownWithCommand,
                &[("command", command), ("secs", &secs)],
            ),
        };
        let severity = match result {
            CommandResult::Succeeded => Severity::Success,
            CommandResult::Failed(_) => Severity::Error,
            CommandResult::Unknown => Severity::Warning,
        };
        // The daemon's prompt cycle separates two identical commands in one
        // pane; the label and result make the identity legible in tests.
        let identity = format!(
            "command|{}|{}|{result:?}|{command}",
            self.event_source_prefix(),
            self.terminal.prompt_cycle()
        );
        // Ordinary results have their own desktop toggle, separate from the
        // OSC one and from the activity matrix; history intake is untouched.
        let deliver = deliver && cx.global::<Config>().terminal_notifications.command_desktop;
        if self.record_pane_event(&identity, severity, &body, window, cx) && deliver {
            self.notify_pane(None, &body, cx);
        }
    }

    /// The plain end of a non-rich agent: recorded like a command result,
    /// delivered under the same timing mode.
    pub fn notify_agent_finished(
        &self,
        agent: lyrel_core::core::cli_agent::CLIAgent,
        elapsed: std::time::Duration,
        deliver: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let secs = elapsed.as_secs().to_string();
        let body = t_fmt(L10nKey::NotifyAgentFinished, &[("secs", &secs)]);
        let identity = format!(
            "agent-end|{}|{}|{agent:?}",
            self.event_source_prefix(),
            self.terminal.prompt_cycle()
        );
        // A plain agent ending is an Ended activity event: its desktop and
        // sound channels govern, the shared timing rides in `deliver`.
        let cfg = cx.global::<Config>();
        let channels = cfg
            .program_activity
            .channels(lyrel_core::core::config::ActivityState::Ended);
        let volume = cfg.notification_volume;
        if self.record_pane_event(&identity, Severity::Info, &body, window, cx) {
            if deliver && channels.sound {
                crate::legacy_terminal::desktop_notification::play_activity_sound_with_volume(volume);
            }
            if deliver && channels.desktop {
                self.notify_pane(Some(agent.display_name()), &body, cx);
            }
        }
    }

    /// Notify about this pane, with a title describing where it lives and a
    /// click that reveals it. The id has to be the pane's *gpui entity id*:
    /// that is what `TrayAction::RevealPane` matches leaves on, and it is a
    /// different number from `pane_id`, which the daemon assigns.
    pub fn notify_pane(&self, lead: Option<&str>, body: &str, cx: &mut Context<Self>) {
        let title = self.notification_title(lead, cx);
        crate::legacy_terminal::desktop_notification::notify_desktop_for_pane(
            Some(&title),
            body,
            Some(cx.entity_id()),
        );
    }

    /// Desktop notifications the program wrote (OSC 9, 99, 777), such as
    /// Claude Code's with its Notifications setting on `ghostty`, `kitty` or
    /// `iterm2`. The agent's Waiting mark on the tab is the daemon's doing.
    ///
    /// `Unfocused` holds a note back only while the reader is looking at this
    /// very pane — and only from the desktop: a held-back note still enters
    /// the shared history, since closing desktop delivery must not lose
    /// eligible events. A pane whose agent reports through lyrel's hooks is
    /// different: there the rich session itself is the correlation — lyrel's
    /// hooks are the notification source for that agent's activity, so the
    /// program's own copy of those notices is a duplicate. That holds no
    /// matter whether the desktop timing is open right now: the hook path
    /// records its notice regardless of the timing gate, so letting the OSC
    /// copy through a timing-closed moment would only double the history
    /// entry. The whole batch is therefore dropped before pacing, exactly as
    /// `AgentActivity`'s rich-session gate keeps an ordinary completion from
    /// duplicating a hook outcome.
    ///
    /// At most a few per pane every few seconds reach the history and the
    /// desktop (pane output is untrusted), with one note saying the rest
    /// were not shown.
    pub fn is_tab_muted(&self, window: &Window, cx: &Context<Self>) -> bool {
        lyrel_ui_base::desktop_lookups::pane_muted(window, cx, cx.entity_id())
    }

    pub fn show_program_notes(&self, window: &mut Window, cx: &mut Context<Self>) {
        let notes = self.terminal.take_osc_notes();
        let watched = window.is_window_active() && self.focus_handle.is_focused(window);
        let hooked = self.terminal.agent_session().is_some_and(|s| s.rich);
        let tab_muted = self.is_tab_muted(window, cx);
        let cfg = cx.global::<Config>();
        // Explicit OSC delivery is its own toggle beside the ordinary
        // command one; both still sit under the shared delivery timing.
        let show = !tab_muted
            && cfg.notify_on_command_finish.allows(watched)
            && cfg.terminal_notifications.osc_desktop;
        if hooked {
            if !notes.is_empty() {
                log::debug!(
                    "{} program notification(s) swallowed as hook duplicates",
                    notes.len()
                );
            }
            return;
        }
        if !notes.is_empty() {
            log::debug!(
                "{} program notification(s) {}",
                notes.len(),
                if show { "shown" } else { "held back" }
            );
        }
        // The budget bounds intake into the history exactly as it bounds
        // delivery to the desktop; a poll that starts dropping the remainder
        // says so once, under the same stable identity.
        let (notes, dropped) = self
            .terminal
            .pace_osc_notes(notes, std::time::Instant::now());
        let agent = self.terminal.foreground_agent().map(|a| a.display_name());
        if dropped {
            let body = t(L10nKey::ProgramNotesDropped).to_string();
            let identity = format!("osc-dropped|{}", self.event_source_prefix());
            if self.record_pane_event(&identity, Severity::Warning, &body, window, cx) && show {
                self.notify_pane(agent, &body, cx);
            }
        }
        for lyrel_core::daemon::protocol::ProgramNote { id, title, body } in notes {
            let message = match &title {
                Some(title) => format!("{title} — {body}"),
                None => body.clone(),
            };
            let identity = format!("osc|{id}");
            if self.record_pane_event(&identity, Severity::Info, &message, window, cx) && show {
                match &title {
                    Some(title) => crate::legacy_terminal::desktop_notification::notify_desktop_for_pane(
                        Some(title),
                        &body,
                        Some(cx.entity_id()),
                    ),
                    None => self.notify_pane(agent, &body, cx),
                }
            }
        }
    }

    pub fn notification_title(&self, lead: Option<&str>, cx: &App) -> String {
        let host = self
            .workspace
            .as_ref()
            .map(|w| lyrel_ui_base::desktop_lookups::target_label(cx, &w.target));
        let workspace = self
            .owner_workspace
            .and_then(|id| lyrel_ui_base::desktop_lookups::display_name_for(cx, id));
        compose_notification_title(lead.map(str::to_string), host, workspace)
    }

    /// The stable source half of every pane event identity: which Host's
    /// daemon pane produced the event, with its ownership scope, so a reused
    /// numeric pane id on another owner can never inherit an old event's
    /// identity or its record.
    fn event_source_prefix(&self) -> String {
        let owner = if self.pane_route().is_local() {
            "local"
        } else {
            "workspace"
        };
        format!("{}|{}|{}", self.host_id.0, self.pane_id, owner)
    }

    /// The pane identity the shell's `NotificationSourceResolver` turns into
    /// a record's source — the app owns workspace/Host/pane identity, the
    /// terminal only names its own pane.
    fn event_origin_pane(&self) -> Option<(lyrel_ui_base::session::WorkspaceId, ScopedPane)> {
        let workspace = self.owner_workspace?;
        let pane = if self.pane_route().is_local() {
            ScopedPane::client_local(self.pane_id)
        } else {
            ScopedPane::workspace(self.pane_id)
        };
        Some((workspace, pane))
    }

    /// Record one qualified pane event in the per-installation history.
    /// Returns whether this call is the process-wide first observation — the
    /// same event, replayed or reported by another viewer, lands on the same
    /// stable id and is a no-op, which is also what keeps a duplicate from
    /// becoming a second desktop interruption.
    ///
    /// The record lands without its source: this runs inside the pane's own
    /// update, and asking the app to name the focused pane would read this
    /// very view back through the resolver. The source is resolved in a
    /// window effect once that update has returned — the same deferred
    /// source seam application toasts use.
    fn record_pane_event(
        &self,
        identity: &str,
        severity: Severity,
        message: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        ensure(cx);
        let id = stable_record_id(identity);
        let fresh = history(cx).clone().update(cx, |inbox, cx| {
            let fresh = inbox.append(Record::event(id, severity, message, None));
            if fresh {
                cx.notify();
            }
            fresh
        });
        let resolver = cx
            .try_global::<lyrel_ui_base::notification_history::NotificationSourceResolver>()
            .map(|resolver| resolver.resolver());
        if fresh && let Some(resolve) = resolver {
            let origin = self.event_origin_pane();
            window.defer(cx, move |window, cx| {
                if let Some(source) = resolve(origin, window, cx) {
                    attach_source(cx, id, source);
                }
            });
        }
        fresh
    }

    /// One agent notice: recorded with its stable session identity. Its
    /// activity row's channels decide what may interrupt — the banner needs
    /// `deliver` (the shared timing) and the desktop channel, the sound only
    /// the timing and its own channel — and both fire once per event, on the
    /// same first observation the record takes.
    fn emit_agent_notice(
        &self,
        notice: &crate::legacy_terminal::agent_activity::AgentNotice,
        deliver: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let identity = format!("{}|{}", self.event_source_prefix(), notice.identity);
        let cfg = cx.global::<Config>();
        let channels = cfg.program_activity.channels(notice.activity);
        let volume = cfg.notification_volume;
        let deliver = deliver && !self.is_tab_muted(window, cx);
        if self.record_pane_event(&identity, notice.severity, &notice.body, window, cx) {
            if deliver && channels.sound {
                crate::legacy_terminal::desktop_notification::play_activity_sound_with_volume(volume);
            }
            if deliver && channels.desktop {
                self.notify_pane(Some(notice.agent), &notice.body, cx);
            }
        }
    }
}

/// Ring the platform's alert sound, reporting whether one was actually made —
/// `Audible` falls back to a flash when it wasn't, so a silent `false` is the
/// difference between "you heard the bell" and "you saw it instead".
pub fn ring_system_bell() -> bool {
    #[cfg(target_os = "macos")]
    {
        objc2_app_kit::NSBeep();
        true
    }
    #[cfg(target_os = "windows")]
    {
        // MB_OK is the "Default Beep" scheme entry, so this follows whatever
        // the user picked in Sound Settings — including "None", which is a
        // deliberate silence and still reports success. Deliberately not
        // `Beep()`, which synthesizes a fixed tone straight at the speaker and
        // ignores the scheme. Returns immediately; the sound plays async.
        use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
        use windows_sys::Win32::UI::WindowsAndMessaging::MB_OK;
        unsafe { MessageBeep(MB_OK) != 0 }
    }
}

impl TerminalView {
    /// `name` with the suffix that says how this pane ended.
    pub fn ended_title(&self, name: &str) -> String {
        let key = if self.workspace().is_some() && !self.terminal.child_exited() {
            L10nKey::PaneTitleDisconnected
        } else {
            L10nKey::PaneTitleProcessExited
        };
        t_fmt(key, &[("title", name)])
    }

    /// Takes a title the program set, and gives it to the tab only once it has
    /// stood for `TITLE_SETTLE`.
    ///
    /// Nearly every prompt framework titles the tab with the command it is
    /// about to run and puts the old title back at the next prompt — that is
    /// where a tab's process name comes from. For a command that finishes in a
    /// blink both edges land within a few frames of each other, so the label
    /// flashed the command and snapped back, which reads as a rendering glitch
    /// rather than as information. Holding the change means a command has to
    /// actually still be running to name the tab.
    ///
    /// A title that reverts before it lands never happens at all: the revert
    /// matches what the tab already shows and just drops the pending one. A
    /// program that keeps rewriting its title — a download writing progress
    /// there — still updates, because the wait already in flight adopts
    /// whatever the newest title is when it elapses rather than starting over.
    pub fn set_title_when_settled(&mut self, title: String, cx: &mut Context<Self>) {
        match settle_title(&self.title, self.pending_title.is_some(), &title) {
            TitleSettle::Revert => self.pending_title = None,
            TitleSettle::Queue => self.pending_title = Some(title),
            TitleSettle::QueueAndWait => {
                self.pending_title = Some(title);
                cx.spawn(async move |view, cx| {
                    cx.background_executor().timer(TITLE_SETTLE).await;
                    view.update(cx, |view, cx| {
                        if let Some(title) = view.pending_title.take() {
                            view.title = title;
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            }
        }
    }

    pub fn flash_bell(&mut self, cx: &mut Context<Self>) {
        self.bell_epoch += 1;
        let epoch = self.bell_epoch;
        self.bell_flash = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(150))
                .await;
            let _ = this.update(cx, |view, cx| {
                // A bell rung since this one owns the flash now. Holding
                // Backspace on an empty bash prompt rings at key-repeat rate,
                // and clearing here would blank it every few frames (#874).
                if view.bell_epoch != epoch {
                    return;
                }
                view.bell_flash = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn poll_agent_detection(&mut self, at_prompt: bool, cx: &mut Context<Self>) {
        if let Some(agent) = self
            .agent_activity
            .detect(self.terminal.foreground_agent(), at_prompt)
        {
            cx.emit(AgentDetected(agent));
        }
    }

    pub fn poll_agent_status(
        &mut self,
        notify_allowed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let replayed = self.terminal.take_replayed_agent_status();
        let session = self.terminal.agent_session();
        let update = self.agent_activity.observe(
            (self.host_id, self.pane_id),
            crate::legacy_terminal::agent_activity::AgentObservation {
                agent: self.terminal.foreground_agent(),
                session: session.as_ref(),
                replayed,
            },
            self.focus_handle.is_focused(window),
            cx,
        );
        if update.session_id_changed {
            self.pending_title = None;
            self.title = self.default_title.clone();
        }
        if update.session_changed {
            cx.emit(AgentSessionChanged);
        }
        if update.changed {
            cx.emit(crate::legacy_terminal::view::AgentStatusChanged);
        }
        if let Some(notice) = update.notice {
            // The notice carries its stable identity, not a pre-read source:
            // this poll runs inside the pane's own update, so the source is
            // resolved in a window effect after that update returns. A
            // superseding status still drops the delayed task before anything
            // is recorded or delivered.
            if notice.delayed {
                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(crate::legacy_terminal::agent_activity::DONE_SETTLE)
                        .await;
                    this.update_in(cx, |view, window, cx| {
                        view.agent_activity.notice_delivered();
                        view.emit_agent_notice(&notice, notify_allowed, window, cx);
                    })
                    .ok();
                });
                self.agent_activity.await_notice(task);
            } else {
                self.emit_agent_notice(&notice, notify_allowed, window, cx);
            }
        }
        if update.changed {
            cx.notify();
        }
        update.turn_finished
    }

    pub fn note_integration_gap(&mut self, cx: &mut Context<Self>) {
        if self.integration_notice_shown
            || self.terminal.shell_active()
            || self.on_alt_screen()
            || self.created_at.elapsed() < INTEGRATION_GRACE
        {
            return;
        }
        self.integration_notice_shown = true;
        self.integration_notice = Some(integration_notice_message(None));
        cx.notify();

        let pane_id = self.pane_id;
        let route = self.pane_route();
        cx.spawn(async move |this, cx| {
            let fg = cx
                .background_executor()
                .spawn(async move {
                    RemoteTerminal::list_panes_on(&route)
                        .into_iter()
                        .find(|p| p.pane_id == pane_id)
                        .map(|p| p.title)
                })
                .await;
            if let Some(shim) = fg.as_deref().and_then(known_pty_shim) {
                let _ = this.update(cx, |view, cx| {
                    if view.integration_notice.is_some() {
                        view.integration_notice = Some(integration_notice_message(Some(shim)));
                        cx.notify();
                    }
                });
            }
            cx.background_executor()
                .timer(INTEGRATION_NOTICE_TIMEOUT)
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.integration_notice.take().is_some() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn render_integration_notice(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let text = self.integration_notice.clone()?;
        Some(Self::notice_pill(text, cx))
    }

    /// The one-row pill that floats over the pane's bottom-right corner.
    pub fn notice_pill(text: String, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme();
        div()
            .absolute()
            .bottom(px(GRID_PAD_Y))
            .right(px(GRID_PAD_X))
            .max_w(px(560.))
            .px_3()
            .py_1()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded(px(6.))
            .text_size(px(12.))
            .text_color(theme.muted_foreground)
            .child(text)
    }
}

#[cfg(test)]
mod tests;
