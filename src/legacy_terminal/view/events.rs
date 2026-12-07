//! The single ordered TerminalLifecycle callback and foreground coordination.
//! Keep pre-match side effects and capability calls ordered; output notification
//! gating and batched wakeups remain owned by TerminalLifecycle.

use super::notices::ring_system_bell;
use super::*;
use gpui_kit::component::ActiveTheme as _;

impl TerminalView {
    pub fn handle_event(&mut self, ev: PaneEvent, cx: &mut Context<Self>) {
        self.terminal.poll_exited();
        self.sync_typeahead_owner();
        self.poll_remote_clipboard_write(cx);
        if self.terminal.has_pending_auth() {
            cx.emit(AuthPromptReady);
        }
        match ev {
            PaneEvent::Wakeup => {
                if !self.lifecycle.is_displayed()
                    && let Some(mut term) = self.terminal.term.try_lock()
                {
                    if term.synchronized_output() {
                        self.selection_scroll
                            .invalidate_reading(&mut term, &self.terminal);
                    } else {
                        // Hidden output still parses and reconciles identity /
                        // eviction, but never asks an unrelated surface to paint.
                        self.selection_scroll.clear_presented();
                        self.selection_scroll
                            .sync_reading(&mut term, &self.terminal);
                        self.grid_snap = None;
                        self.grid_buf.clear();
                        if let Some(reading) = self.selection_scroll.reading.as_mut() {
                            reading.release_images();
                        }
                    }
                }
                // The grid moved under whatever the search bar last measured.
                self.note_output_under_search(cx);
                self.lifecycle.notify_output(cx);
            }
            PaneEvent::ProgressChanged => cx.emit(ProgressChanged),
            PaneEvent::ProgramStatusChanged => {
                let frames = self.terminal.take_program_status_updates();
                if !frames.is_empty() {
                    cx.emit(ProgramStatusChanged(frames));
                }
            }
            PaneEvent::Title(title) => {
                self.set_title_when_settled(title, cx);
                self.note_title_contract(cx);
            }
            PaneEvent::ResetTitle => self.set_title_when_settled(self.default_title.clone(), cx),
            PaneEvent::PtyWrite(text) => self.terminal.write(text.into_bytes()),
            PaneEvent::Exit => {
                self.input.forget_keys();
                self.terminal.exited = true;
                // Nothing is left to settle, and a title still waiting its turn
                // would land on top of the state below a moment from now.
                self.pending_title = None;
                // The pane keeps answering to its own name (an SSH pane's
                // host, #438) — only the state suffix is localized (#602).
                self.title = self.ended_title(&self.default_title);
                if self.terminal.child_exited() {
                    cx.emit(ChildExited);
                }
                cx.notify();
            }
            PaneEvent::ClipboardStore(_, text) => {
                if super::clipboard::allows_remote_clipboard_write(
                    self.workspace.as_ref(),
                    self.ssh_spec.as_deref(),
                ) && text.len() <= lyrel_core::core::clipboard::MAX_CLIPBOARD_BYTES
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            PaneEvent::ClipboardLoad(_, fmt) => {
                let allow_remote_read = cx.global::<Config>().allow_remote_clipboard_read;
                if super::clipboard::allows_remote_clipboard_read(
                    self.workspace.as_ref(),
                    self.ssh_spec.as_deref(),
                    allow_remote_read,
                ) && let Some(text) = cx.read_from_clipboard().and_then(|c| c.text())
                    && text.len() <= lyrel_core::core::clipboard::MAX_CLIPBOARD_BYTES
                {
                    self.terminal.write(fmt(&text).into_bytes());
                }
            }
            PaneEvent::ColorRequest(idx, fmt) => {
                use crate::legacy_terminal::palette::{ActivePalette, effective, hsla_to_rgb, query_color};
                let overrides = *self
                    .terminal
                    .color_overrides
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                let table = effective(
                    &self.terminal.palette,
                    cx.try_global::<ActivePalette>(),
                    &overrides,
                );
                let theme = cx.theme();
                let rgb = query_color(
                    idx,
                    &table,
                    &overrides,
                    hsla_to_rgb(theme.foreground),
                    hsla_to_rgb(theme.background),
                    hsla_to_rgb(theme.caret),
                );
                self.terminal.write(fmt(rgb).into_bytes());
            }
            PaneEvent::ColorChanged => {
                self.report_color_scheme_if_changed(cx);
            }
            PaneEvent::Bell => match cx.global::<Config>().bell {
                BellMode::None => {}
                BellMode::Visual => self.flash_bell(cx),
                BellMode::Audible => {
                    if !ring_system_bell() {
                        self.flash_bell(cx);
                    }
                }
                BellMode::Both => {
                    ring_system_bell();
                    self.flash_bell(cx);
                }
            },
            PaneEvent::TextAreaSizeRequest(fmt) => {
                let size = self.terminal.size();
                let reply = fmt(rio_vt::event::WindowSize {
                    cols: size.cols as u16,
                    rows: size.rows as u16,
                    width: (size.cols as f32 * self.cell_width.as_f32()).round() as u16,
                    height: (size.rows as f32 * self.line_height.as_f32()).round() as u16,
                });
                self.terminal.write(reply.into_bytes());
            }
            PaneEvent::GlyphQuery { token, cp } => {
                // The system bit is this pane's real shaping/fallback answer,
                // measured on the UI thread. The daemon owns the reply and the
                // glossary bit it captured when the query was read.
                let system = crate::legacy_terminal::glyph::font_covers(cx, &self.font, self.font_size, cp);
                self.terminal.answer_glyph_query(token, cp, system);
            }
            PaneEvent::GlyphUnsupported => cx.emit(GlyphUnsupported),
        }
    }

    /// Say once, when a title first arrives, that the pane's endpoint predates
    /// the validated-title contract. An unknown (never negotiated) stream
    /// makes no claim either way; only an actual older endpoint is reported,
    /// and its session is left running exactly as it was.
    fn note_title_contract(&mut self, cx: &mut Context<Self>) {
        if self.title_contract_reported {
            return;
        }
        if self.terminal.endpoint_validated_titles() != Some(false) {
            return;
        }
        self.title_contract_reported = true;
        cx.emit(TitleContractUnsupported);
    }

    pub fn poll_foreground(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.completion.has_work() {
            let context = self.completion_context();
            if self.completion.observe_context(context) {
                cx.notify();
            }
        }
        let notify_allowed = !self.is_tab_muted(window, cx)
            && cx
                .global::<Config>()
                .notify_on_command_finish
                .allows(window.is_window_active());
        // Ahead of the exit check: what a program said just before its shell
        // exited is still shown. The hook-duplicate suppression inside is a
        // property of the rich session itself, not of this timing gate.
        self.show_program_notes(window, cx);
        if self.terminal.exited {
            return;
        }
        let at_prompt = self.terminal.at_prompt();

        if self.history.poll_prompt(self.history_prompt()) {
            cx.notify();
        }
        if let Some(cwd) = self.cwd() {
            self.history.rank_for_cwd(Some(&cwd));
        }

        if self.integration_notice.is_some() && self.terminal.shell_active() {
            self.integration_notice = None;
            cx.notify();
        }

        if at_prompt != self.last_at_prompt {
            self.last_at_prompt = at_prompt;
            cx.notify();
        }

        let running = !at_prompt;
        if running && self.running_agent.is_none() {
            self.running_agent = self.terminal.foreground_agent();
        }
        let cmd_finished = self.running_since.is_some() && !running;
        match (self.running_since, running) {
            (None, true) => {
                self.running_since = Some(std::time::Instant::now());
                self.running_title = self.title.clone();
                self.running_agent = self.terminal.foreground_agent();
            }
            (Some(start), false) => {
                let elapsed = start.elapsed();
                let title = std::mem::take(&mut self.running_title);
                let agent = self.running_agent.take();
                self.running_since = None;
                // Eligibility (threshold, rich hooks) decides what enters the
                // history; the timing mode only decides the desktop banner.
                match agent {
                    Some(_) if self.agent_activity.was_rich() => {}
                    Some(agent) => {
                        self.notify_agent_finished(agent, elapsed, notify_allowed, window, cx)
                    }
                    None => {
                        let threshold = std::time::Duration::from_secs(
                            cx.global::<Config>().notify_threshold_secs,
                        );
                        if elapsed >= threshold {
                            self.notify_command_finished(
                                &title,
                                self.terminal.last_exit_code(),
                                elapsed,
                                notify_allowed,
                                window,
                                cx,
                            );
                        }
                    }
                }
            }
            _ => {}
        }

        self.poll_agent_detection(at_prompt, cx);

        let turn_finished = self.poll_agent_status(notify_allowed, window, cx);

        let session = self.terminal.agent_session();
        let tool_activity = self.agent_activity.tool_activity_changed(session.as_ref());
        let cwd_now = self
            .cwd_is_on_host()
            .then(|| {
                session
                    .as_ref()
                    .and_then(|s| s.cwd.clone())
                    .or_else(|| self.cwd())
            })
            .flatten();
        let prompt_cycle = self.terminal.prompt_cycle();
        let command_finished = std::mem::replace(&mut self.git_prompt_cycle, prompt_cycle)
            != prompt_cycle
            || cmd_finished;
        if cwd_now.as_ref() != self.git_status_cwd.as_ref() || command_finished || turn_finished {
            if command_finished || turn_finished {
                self.mark_repo_changed(cwd_now.as_deref(), cx);
            }
            self.refresh_git_status(cwd_now, GitRefresh::Edge, cx);
        } else if tool_activity {
            self.refresh_git_status(cwd_now, GitRefresh::Opportunistic, cx);
        } else if self.git_retry_due(cx) {
            self.refresh_git_status(cwd_now, GitRefresh::Retry, cx);
        } else {
            self.recheck_git_root(cx);
        }

        self.follow_history_scope(cx);
    }
}

#[cfg(test)]
mod consumer_tests;
