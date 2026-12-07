//! 单个 pane 链接的安装、替换、resize 同步与退休。
//! successor 安装前先退休 reader；任何关闭路径均不 join socket 线程。
use super::reader::{ReaderGrid, ReaderReporting, ReaderTask};
use super::resize_reconcile::ResizeReconciler;
use super::writer::{InputLoss, LinkWriter};
use super::{
    EventProxy, GraphicsViewportReporter, PaneEvent, PaneRoute, ReaderSignals, RelinkLayout,
    ShellState, TermSize, win_size,
};

/// The pane-side state a relink takes over: the grid and proxy it keeps
/// parsing with, the event queue it drains, and the exited flag it clears.
pub struct RelinkState<'a> {
    pub term: &'a Arc<FairMutex<Crosswords<EventProxy>>>,
    pub proxy: &'a EventProxy,
    pub events: &'a smol::channel::Receiver<PaneEvent>,
    pub exited: &'a mut bool,
}
use crate::legacy_terminal::bridge::ParseBridge;
use lyrel_core::core::term_modes::KeyboardStacks;
use lyrel_core::daemon::protocol::{ClientMsg, WinSize};
use lyrel_core::daemon::transport::Stream;
use parking_lot::FairMutex;
use rio_vt::crosswords::grid::Dimensions as _;
use rio_vt::crosswords::{Crosswords, Mode};
use rio_vt::performer::handler::Handler as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// How long a resize the daemon promised to echo is taken to still be on its
/// way. Past this, a grid that has not reached the requested geometry is not
/// waiting on anything: the request or its echo went missing, and the size is
/// sent again. The local daemon echoes in well under a millisecond and a
/// routed one within a round trip; a resend that beats a slow echo costs one
/// `TIOCSWINSZ` of the size the pty already has, which signals nobody.
const RESIZE_ECHO_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

/// Whether `term`'s grid is `size`, as the emulator would size it — it never
/// goes below `MIN_COLUMNS` × `MIN_SCREEN_LINES`, so a sliver of a pane asking
/// for one column is already as narrow as it can get.
fn grid_holds(term: &Crosswords<EventProxy>, size: TermSize) -> bool {
    use crate::legacy_terminal::size::{MIN_COLUMNS, MIN_SCREEN_LINES};
    term.columns() == size.cols.max(MIN_COLUMNS)
        && term.screen_lines() == size.rows.max(MIN_SCREEN_LINES)
}

pub struct PaneConnection {
    link: LinkWriter,
    reader: ReaderTask,
    route: PaneRoute,
    size: TermSize,
    synced_size: bool,
    synced_cell: (u16, u16),
    resize_sent_at: Option<std::time::Instant>,
    spawn_claim: Option<(u64, WinSize)>,
    viewport_reporter: GraphicsViewportReporter,
}

impl PaneConnection {
    pub fn start(
        stream: Stream,
        buffered: Vec<u8>,
        size: TermSize,
        term: &Arc<FairMutex<Crosswords<EventProxy>>>,
        proxy: &EventProxy,
        signals: ReaderSignals,
    ) -> anyhow::Result<Self> {
        let read_half = stream.try_clone()?;
        let quit = Arc::new(AtomicBool::new(false));
        let link = LinkWriter::new(
            stream,
            InputLoss::new(quit.clone(), signals.exited.clone(), proxy.clone()),
        )?;
        let viewport_reporter =
            GraphicsViewportReporter::new(term, signals.images.clone(), link.sender())?;
        let reader = ReaderTask::spawn(
            ReaderGrid {
                term: term.clone(),
                proxy: proxy.clone(),
            },
            read_half,
            buffered,
            quit,
            signals,
            ReaderReporting {
                writer: link.sender(),
                viewport_reporter: viewport_reporter.clone(),
            },
            proxy.parse_state.glyph_generation.load(Ordering::SeqCst),
        );
        Ok(Self {
            link,
            reader,
            viewport_reporter,
            route: PaneRoute::Local,
            size,
            synced_size: false,
            synced_cell: (0, 0),
            resize_sent_at: None,
            spawn_claim: None,
        })
    }

    pub fn finish_spawn(&mut self, route: PaneRoute, claim: Option<(u64, WinSize)>) {
        self.route = route;
        self.spawn_claim = claim;
    }

    pub fn claim_spawn(&mut self) {
        if let Some((pane_id, size)) = self.spawn_claim.take() {
            self.link.send(ClientMsg::Attach {
                pane_id,
                size,
                allow_remote_clipboard_write: self.route.allow_remote_clipboard_write(),
            });
        }
    }

    pub fn send(&self, message: ClientMsg) {
        self.link.send(message);
    }

    pub fn retire(&mut self, images: &crate::legacy_terminal::images::ImageStore) {
        self.reader.retire(images);
        self.link.close();
    }

    pub fn detach(&mut self, images: &crate::legacy_terminal::images::ImageStore) {
        self.link.send(ClientMsg::Detach);
        self.retire(images);
    }

    pub fn size(&self) -> TermSize {
        self.size
    }

    pub fn viewport_reporter(&self) -> GraphicsViewportReporter {
        self.viewport_reporter.clone()
    }

    /// The owner retires the old reader before resetting shared projections.
    pub fn adopt_relink(
        &mut self,
        stream: Stream,
        buffered: Vec<u8>,
        route: &PaneRoute,
        state: RelinkState<'_>,
        signals: ReaderSignals,
    ) -> anyhow::Result<()> {
        let RelinkState {
            term,
            proxy,
            events,
            exited,
        } = state;
        while events.try_recv().is_ok() {}
        if let Ok(mut pending) = signals.clipboard_writes.lock() {
            pending.clear();
        }
        signals.clipboard_write_busy.store(false, Ordering::Release);

        let read_half = stream.try_clone()?;

        // A relink keeps the view, and the view keeps the status it last saw
        // before the link dropped. That is already a baseline, and the better
        // one: if the agent finished its turn while the link was down, the
        // daemon's replayed `Done` against the view's `Working` is exactly the
        // edge the reader must be told about. So the relink's replay is read
        // as a live report, and a cold-attach mark nobody took yet is dropped
        // rather than left to swallow that edge.
        if let Ok(mut guard) = signals.agent_session.lock() {
            guard.replayed = false;
        }

        // The event drain above can eat the only wakeup the queued program
        // frames had: the reader only sends `ProgramStatusChanged` when the
        // pending queue goes empty -> non-empty. Re-arm it or program
        // attention stays stale until the pane is reopened.
        if !signals
            .program_updates
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty()
        {
            proxy.send(PaneEvent::ProgramStatusChanged);
        }

        signals.exited.store(false, Ordering::SeqCst);
        *exited = false;
        {
            let mut term = term.lock();
            ParseBridge::new(
                &mut term,
                proxy.clone(),
                &mut KeyboardStacks::default(),
                Some(proxy.parse_state.history_limit.load(Ordering::Relaxed)),
            )
            .with_presentation(Some(&proxy.parse_state.presentation))
            .with_prompt_marks(Some(&proxy.parse_state.prompt_marks))
            .reset_state();
            signals
                .resize_reconciler
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .reset(TermSize::new(term.columns(), term.screen_lines()));
        }
        // The grid was just reset, so every image anchor now points nowhere.
        // Drop them; the daemon does not replay out-of-band image frames, so a
        // browser redraws on its next transmit (see issue #213's reattach note).
        signals.images.clear_for_relink();

        let quit = Arc::new(AtomicBool::new(false));
        let link = LinkWriter::new(
            stream,
            InputLoss::new(quit.clone(), signals.exited.clone(), proxy.clone()),
        )?;
        let reader = ReaderTask::spawn(
            ReaderGrid {
                term: term.clone(),
                proxy: proxy.clone(),
            },
            read_half,
            buffered,
            quit.clone(),
            signals,
            ReaderReporting {
                writer: link.sender(),
                viewport_reporter: self.viewport_reporter.clone(),
            },
            proxy.parse_state.glyph_generation.load(Ordering::SeqCst),
        );
        self.reader = reader;
        // Installed after the reader, so the sender reports a refusal
        // against the reader this link actually has. Assigning retires the old
        // `LinkWriter` through its `Drop`, which is what closes the old socket.
        self.link = link;
        self.viewport_reporter.relink(self.link.sender());
        self.route = route.clone();
        self.synced_size = false;
        Ok(())
    }

    /// Whether the daemon behind this pane echoes a `DaemonMsg::Size` into the
    /// output stream when it applies our `ClientMsg::Resize`. When it does, the
    /// local grid reflow is deferred to that echo on the reader thread: any
    /// backlog still queued between daemon and client was produced at the old
    /// geometry, and reflowing before it drains parses old-width bytes into a
    /// new-width grid (maximize during a burst of output garbled the pane).
    ///
    /// The local daemon is probed directly. A routed pane consults the answer
    /// its route carries, read off the host's control hello when the route was
    /// built — the daemon serves one `ClientMsg` per connection, so asking
    /// `Version` per pane would cost a whole routed connection each time. The
    /// remaining cases never defer: an older server does not advertise the
    /// echo, an unroutable route reaches no daemon at all, and deferral must
    /// not hang the grid on an echo nobody promised.
    fn resize_echoed(&self) -> bool {
        match &self.route {
            PaneRoute::Local => lyrel_core::daemon::spawn::local_daemon_supports(
                lyrel_core::daemon::protocol::FEATURE_RESIZE_ECHO,
            ),
            PaneRoute::Remote { resize_echo, .. } => *resize_echo,
            PaneRoute::Unroutable(_) => false,
        }
    }

    /// Whether steady-state reconciliation needs another frame after this call.
    #[allow(clippy::too_many_arguments)]
    pub fn resize(
        &mut self,
        term: &Arc<FairMutex<Crosswords<EventProxy>>>,
        proxy: &EventProxy,
        layout: RelinkLayout,
        local_conpty: &AtomicBool,
        shell: &Mutex<ShellState>,
        images: &crate::legacy_terminal::images::ImageStore,
        reconciler: &Mutex<ResizeReconciler>,
    ) -> bool {
        let RelinkLayout {
            size,
            cell_w,
            cell_h,
        } = layout;
        images.set_cell_metrics(cell_w, cell_h);
        let echoed = self.resize_echoed();
        // The cell size has to be part of the early-out, not just cols/rows: it
        // is reported in *device* pixels, so moving the window between a 2x and
        // a 1x display changes `ws_xpixel`/`ws_ypixel` while the grid stays
        // exactly the same. Comparing only `size` there would skip the resize
        // and leave a pixel-aware child rendering for the old framebuffer.
        let cell = (cell_w, cell_h);
        let same_request = self.synced_size && size == self.size && cell == self.synced_cell;
        if same_request {
            // Already asked for, so check whether both the local grid and (on
            // an echoing route) the daemon's confirmed geometry reached `size`.
            // An echo may still be on its way; this check needs no grid lock.
            if echoed
                && self
                    .resize_sent_at
                    .is_some_and(|at| at.elapsed() < RESIZE_ECHO_GRACE)
            {
                return false;
            }
            // Both routes retry a busy reader on a later frame.
            match term.try_lock() {
                Some(term) => {
                    let needs_resync = !grid_holds(&term, size)
                        || (echoed
                            && reconciler
                                .lock()
                                .unwrap_or_else(|poison| poison.into_inner())
                                .needs_confirmation(size));
                    if !needs_resync {
                        return false;
                    }
                }
                None => return true,
            }
        }
        self.synced_size = true;
        self.size = size;
        self.synced_cell = cell;
        let is_conpty = local_conpty.load(Ordering::Relaxed);
        let shell_redraws = !is_conpty
            && shell
                .lock()
                .map(|s| s.active && s.at_prompt)
                .unwrap_or(false);
        {
            let mut term = term.lock();
            let mut rec = reconciler
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if echoed {
                // Reflow locally right away so dragging a window over a
                // high-latency remote session shows reflowed content before
                // `DaemonMsg::Size` returns (#553). Prompt handback is
                // deferred until the confirmed `Size` arrives so the prompt
                // stays visible while dragging instead of blanking out.
                //
                // Never mutate the grid while DEC Mode 2026 synchronized
                // output (BSU..ESU) is active: doing so would tear an
                // unfinished frame and discard the held committed picture.
                if !term.synchronized_output() {
                    let prompt_rows_up = (!rec.has_speculative()
                        && shell_redraws
                        && !term.mode().contains(Mode::ALT_SCREEN))
                    .then(|| crate::legacy_terminal::prompt_reflow::wrapped_rows_up(&term));
                    let history_at_confirmed = term.grid.history_size();
                    if !grid_holds(&term, size) {
                        let delta = crate::legacy_terminal::prompt_marks::resize_with_marks(
                            &mut term,
                            &proxy.parse_state.prompt_marks,
                            size,
                            false,
                            is_conpty,
                        );
                        let mut facts = proxy.parse_state.presentation.lock().unwrap();
                        facts.cursor = None;
                        facts.record_reflow(delta);
                    } else {
                        proxy.parse_state.presentation.lock().unwrap().cursor = None;
                    }
                    rec.begin_local_reflow(
                        size,
                        prompt_rows_up,
                        history_at_confirmed,
                        same_request,
                    );
                }
            } else {
                let delta = crate::legacy_terminal::prompt_marks::resize_with_marks(
                    &mut term,
                    &proxy.parse_state.prompt_marks,
                    size,
                    shell_redraws,
                    is_conpty,
                );
                let mut facts = proxy.parse_state.presentation.lock().unwrap();
                facts.cursor = None;
                facts.record_reflow(delta);
                rec.mark_immediate(size);
            }
        }

        let win = win_size(size, cell_w, cell_h);
        self.link.send(ClientMsg::Resize(win));
        self.resize_sent_at = Some(std::time::Instant::now());
        same_request
    }
}

#[cfg(test)]
mod local_reflow_tests;
#[cfg(all(test, unix))]
mod resize_tests;
#[cfg(all(test, windows))]
mod windows_tests;
