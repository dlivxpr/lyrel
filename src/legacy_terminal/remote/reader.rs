//! 单一有序 pane 消费者：流位置、解析器与 decoder 代次属于同一个 reader。
//! 连接编排只启动或退休它，不能单独推进 replay、文字或图形状态。

use super::resize_reconcile::SizeAction;
use super::{
    EventProxy, GraphicsViewportReporter, LinkSender, PROGRAM_STATUS_PENDING_LIMIT, PaneEvent,
    ReaderSignals, ShellState, TermSize,
};
use std::io::Read as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crate::legacy_terminal::bridge::ParseBridge;
use lyrel_core::core::osc::MAX_PENDING_NOTES;
use lyrel_core::core::program_status::ProgramStatusFrame;
use lyrel_core::core::term_modes::KeyboardStacks;
use lyrel_core::daemon::protocol::{ClientMsg, DaemonMsg, RemoteKind};
use lyrel_core::daemon::transport::Stream;
use parking_lot::FairMutex;
use rio_vt::crosswords::Crosswords;
use rio_vt::crosswords::Mode;
use rio_vt::crosswords::grid::Dimensions as _;
use rio_vt::event::EventListener;

#[cfg(test)]
use super::handshake::attach_reply_prefix;
#[cfg(test)]
use super::{PaneRoute, PtySource, RemoteContext, RemoteTerminal, WinSize, test_term};
use crate::legacy_terminal::command_cursor::{CommandCursorStyle, CommandMark};
use crate::legacy_terminal::parked_cursor::{CursorCut, ParkedCursorRepair, ParkedCursorScanner};
use crate::legacy_terminal::prompt_reflow::{PromptBreak, PromptMark};
use lyrel_core::core::osc::{OscTokenizer, TitleEffect, TitleLifetime};
use lyrel_core::core::term_modes::{COLOR_SCHEME_UPDATES, TerminalModes};
use lyrel_core::core::xtgettcap::MirrorProcessor as Processor;
#[cfg(test)]
use lyrel_core::daemon::protocol::NativeSshSpec;
use rio_vt::performer::handler::Handler as _;

/// One reader lifetime, retired without joining a potentially silent socket.
pub struct ReaderTask {
    quit: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// The pane endpoints a reader thread parses against and answers through for
/// its whole lifetime: the grid it locks and the proxy device queries go via.
pub struct ReaderGrid {
    pub term: Arc<FairMutex<Crosswords<EventProxy>>>,
    pub proxy: EventProxy,
}

/// The daemon-bound handles one link's reader reports through: the writer for
/// `ClientMsg`s and the graphics viewport reporter bound to the same link.
pub struct ReaderReporting {
    pub writer: LinkSender,
    pub viewport_reporter: GraphicsViewportReporter,
}

impl ReaderTask {
    pub fn spawn(
        grid: ReaderGrid,
        read_half: Stream,
        buffered: Vec<u8>,
        quit: Arc<AtomicBool>,
        signals: ReaderSignals,
        reporting: ReaderReporting,
        glyph_generation: u64,
    ) -> Self {
        let ReaderGrid { term, proxy } = grid;
        let ReaderReporting {
            writer,
            viewport_reporter,
        } = reporting;
        let pressure_displayed = viewport_reporter.displayed();
        let pressure_term = Arc::downgrade(&term);
        let pressure_writer = writer.clone();
        signals.images.register_pressure(
            move |store| {
                use lyrel_core::core::kitty_graphics::placeholder_row;
                let term = pressure_term.upgrade()?;
                let term = term.lock();
                let offset = term.display_offset() as i32;
                let rows: Vec<_> = (0..term.screen_lines())
                    .filter_map(|row| {
                        let slices = placeholder_row(
                            &term.grid,
                            rio_vt::crosswords::pos::Line(row as i32 - offset),
                        );
                        (!slices.is_empty()).then_some((row as i32, slices))
                    })
                    .collect();
                let displayed = pressure_displayed.load(Ordering::Relaxed);
                let origin = term.grid.lines_evicted() as i64 + term.grid.history_size() as i64;
                store.oldest_reclaimable(
                    term.screen_lines(),
                    term.columns(),
                    origin,
                    offset as usize,
                    displayed,
                    &rows,
                )
            },
            move |key| pressure_writer.send(ClientMsg::GraphicsPressure { key }),
        );
        // Establish the decoder generation before scheduling the reader. An old
        // thread starting late must not become the successor's image authority.
        let image_decoder = {
            let wake = proxy.clone();
            crate::legacy_terminal::images::DecodeWorker::spawn(signals.images.clone(), move || {
                wake.send(PaneEvent::Wakeup);
            })
        };
        let reader_quit = quit.clone();
        let thread = std::thread::Builder::new()
            .name("lyrel-remote-reader".to_string())
            .spawn(move || {
                lyrel_core::core::threads::promote_to_user_interactive();
                FrameReader::new(buffered, glyph_generation).consume(
                    ReaderGrid { term, proxy },
                    read_half,
                    quit,
                    signals,
                    ReaderReporting {
                        writer,
                        viewport_reporter,
                    },
                    image_decoder,
                );
            })
            .expect("spawn remote reader thread");
        Self {
            quit: reader_quit,
            thread: Some(thread),
        }
    }

    /// Fence shared mutations and old decoder completions before replacing a link.
    /// Socket shutdown remains the writer's responsibility; this never waits.
    pub fn retire(&mut self, images: &crate::legacy_terminal::images::ImageStore) {
        self.quit.store(true, Ordering::SeqCst);
        images.retire_reader();
        drop(self.thread.take());
    }

    #[cfg(all(test, windows))]
    pub fn take_thread(&mut self) -> JoinHandle<()> {
        self.thread
            .take()
            .expect("the reader thread is still owned")
    }
}

/// Maximum bytes requested per background history page. Kept modest so
/// history fill never starves interactive keyboard input or live output.
const HISTORY_PAGE_REQUEST_BYTES: u32 = 64 * 1024;

enum LiveFillEvent {
    Size(lyrel_core::daemon::protocol::WinSize),
    Output(Vec<u8>),
}

/// Active background history fill state held only while older scrollback pages
/// are still in flight after a `DaemonMsg::ViewportCheckpoint`. Dropped as soon
/// as the final page is stitched in original VT order.
struct HistoryFillState {
    checkpoint_segments: Vec<lyrel_core::daemon::protocol::HistorySegment>,
    checkpoint_size: lyrel_core::daemon::protocol::WinSize,
    expected_before_seq: u64,
    pages: Vec<lyrel_core::daemon::protocol::HistoryPage>,
    live_events: Vec<LiveFillEvent>,
}

/// Private stream-position state. Only consume advances it, on one reader thread.
struct FrameReader {
    processor: Processor,
    keyboard: KeyboardStacks,
    pointer_tok: OscTokenizer,
    mode_tok: OscTokenizer,
    zle_tok: OscTokenizer,
    title_tok: OscTokenizer,
    title_life: TitleLifetime,
    replaying_state: bool,
    cursor_scan: ParkedCursorScanner,
    parked_cursor: ParkedCursorRepair,
    command_tok: OscTokenizer,
    command_cursor: CommandCursorStyle,
    prompt_break: PromptBreak,
    modes: TerminalModes,
    report_scheme: bool,
    glyph_generation: u64,
    last_seq: Option<u64>,
    history_fill: Option<HistoryFillState>,
    pending: Vec<u8>,
    scratch: Vec<u8>,
    out_batch: Vec<u8>,
}

impl FrameReader {
    fn new(buffered: Vec<u8>, glyph_generation: u64) -> Self {
        Self {
            processor: Processor::default(),
            keyboard: KeyboardStacks::default(),
            pointer_tok: OscTokenizer::new(&[b"22"]),
            mode_tok: OscTokenizer::new(&[b"133"]),
            zle_tok: OscTokenizer::new(&[b"133"]),
            // Same title retirement rule as the daemon, cut at command boundaries.
            title_tok: OscTokenizer::new(&[b"0", b"2", b"133"]),
            title_life: TitleLifetime::default(),
            // No live Output yet: initial Snapshots and stored state are replay.
            replaying_state: true,
            cursor_scan: ParkedCursorScanner::new(),
            parked_cursor: ParkedCursorRepair::default(),
            command_tok: OscTokenizer::new(&[b"133"]),
            command_cursor: CommandCursorStyle::default(),
            prompt_break: PromptBreak::default(),
            modes: TerminalModes::new(),
            report_scheme: false,
            glyph_generation,
            last_seq: None,
            history_fill: None,
            pending: buffered,
            scratch: vec![0u8; 256 * 1024],
            out_batch: Vec::new(),
        }
    }

    fn consume(
        self,
        grid: ReaderGrid,
        mut stream: Stream,
        quit: Arc<AtomicBool>,
        signals: ReaderSignals,
        reporting: ReaderReporting,
        image_decoder: crate::legacy_terminal::images::DecodeWorker,
    ) {
        let ReaderGrid { term, proxy } = grid;
        let ReaderReporting {
            writer,
            viewport_reporter,
        } = reporting;
        let Self {
            mut processor,
            mut keyboard,
            mut pointer_tok,
            mut mode_tok,
            mut zle_tok,
            mut title_tok,
            mut title_life,
            mut replaying_state,
            mut cursor_scan,
            mut parked_cursor,
            mut command_tok,
            mut command_cursor,
            mut prompt_break,
            mut modes,
            mut report_scheme,
            glyph_generation,
            mut last_seq,
            mut history_fill,
            mut pending,
            mut scratch,
            mut out_batch,
        } = self;
        let ReaderSignals {
            cwd,
            shell,
            remote,
            agent,
            agent_session,
            progress,
            awaiting_replay,
            legacy_replay,
            exited: exited_flag,
            child_exited,
            zle_reading,
            shell_vi_mode,
            running_command,
            auth,
            phase,
            images: _,
            clipboard_writes,
            osc_notes,
            clipboard_write_busy,
            local_conpty,
            color_scheme_updates,
            colors,
            program,
            program_updates,
            controlling,
            last_output_seq,
            resize_reconciler,
        } = signals;
        let mut awaiting_replay = awaiting_replay;
        let owns_queries = || legacy_replay.is_none() || controlling.load(Ordering::Acquire);
        let mut have_legacy_size = false;
        let mut legacy_bytes = 0u64;
        proxy.parse_state.presentation.lock().unwrap().cursor = None;
        color_scheme_updates.store(false, Ordering::Relaxed);
        let trace = std::env::var("LYREL_TRACE").is_ok_and(|v| !v.is_empty() && v != "0");
        let mut tr_last = std::time::Instant::now();
        let mut tr_bytes: u64 = 0;
        let mut tr_reads: u32 = 0;
        let mut tr_read_t = std::time::Duration::ZERO;
        let mut tr_lock_t = std::time::Duration::ZERO;
        let mut tr_adv_t = std::time::Duration::ZERO;
        let mut tr_frames: u32 = 0;

        let teardown = |reason: Option<&str>| {
            // A retired reader exits silently: the pane is being
            // relinked or released, not dying — marking it exited
            // would wrongly kill the freshly adopted link.
            if quit.load(Ordering::SeqCst) {
                return;
            }
            // Said out loud because every way a link dies looks the
            // same from the window — a pane suddenly "disconnected" —
            // and this line is the only record of which way it was.
            if let Some(reason) = reason {
                log::warn!("a pane's link died: {reason}");
            }
            {
                let mut term = term.lock();
                if quit.load(Ordering::SeqCst) {
                    return;
                }
                // Release under the same retirement fence as parser writes:
                // a delayed old teardown must not clear a successor's claim.
                proxy
                    .parse_state
                    .presentation
                    .lock()
                    .unwrap()
                    .resize_hold_until = None;
                proxy
                    .parse_state
                    .presentation
                    .lock()
                    .unwrap()
                    .set_pointer(None);
                term.end_sync_update();
                term.exit();
            }
            exited_flag.store(true, Ordering::SeqCst);
            proxy.send(PaneEvent::Wakeup);
            proxy.send(PaneEvent::Exit);
        };

        'main: loop {
            macro_rules! flush_batch {
                () => {
                    if !out_batch.is_empty() {
                        // The scanner reports an offset one past each
                        // sequence it matched, in ascending order, so
                        // the batch splits at each of them: advance the
                        // emulator to the cut, act on the state that
                        // sequence left behind, carry on.
                        let mut cuts: Vec<(usize, ReaderCut)> = Vec::new();
                        if local_conpty.load(Ordering::Relaxed) {
                            cursor_scan
                                .feed(&out_batch, |off, c| cuts.push((off, ReaderCut::Parked(c))));
                        }
                        command_cuts(&mut command_tok, &out_batch, &mut cuts);
                        title_cuts(&mut title_tok, &mut title_life, &out_batch, &mut cuts);
                        pointer_cuts(&mut pointer_tok, &out_batch, &mut cuts);
                        let cursor_at_end = cuts.last().is_some_and(|(off, cut)| {
                            *off == out_batch.len() && matches!(cut, ReaderCut::Parked(_))
                        });
                        let mut cuts_left = cuts.len();
                        if local_conpty.load(Ordering::Relaxed) {
                            proxy.parse_state.presentation.lock().unwrap().cursor = None;
                        }
                        // Pre-confirmation bytes were produced by the PTY at
                        // the last confirmed geometry. If a local speculative
                        // reflow is active, temporarily revert `term` to the
                        // confirmed geometry before parsing this batch so
                        // old-width addressing (e.g. CUP) clamps accurately.
                        if resize_reconciler
                            .lock()
                            .unwrap_or_else(|poison| poison.into_inner())
                            .has_speculative()
                        {
                            let mut term = term.lock();
                            if quit.load(Ordering::SeqCst) {
                                return;
                            }
                            let revert = resize_reconciler
                                .lock()
                                .unwrap_or_else(|poison| poison.into_inner())
                                .take_revert_for_output();
                            if let Some((confirmed, history_at_confirmed)) = revert {
                                if local_conpty.load(Ordering::Relaxed) {
                                    let scrolled = term
                                        .grid
                                        .history_size()
                                        .saturating_sub(history_at_confirmed);
                                    crate::legacy_terminal::prompt_marks::revert_conpty_with_marks(
                                        &mut term,
                                        &proxy.parse_state.prompt_marks,
                                        confirmed,
                                        scrolled,
                                    );
                                } else {
                                    crate::legacy_terminal::prompt_marks::resize_raw_with_marks(
                                        &mut term,
                                        &proxy.parse_state.prompt_marks,
                                        confirmed,
                                    );
                                }
                            }
                        }
                        {
                            let t0 = trace.then(std::time::Instant::now);
                            let Some(waited) = feed_grid(
                                &mut FeedSession {
                                    term: &term,
                                    proxy: &proxy,
                                    processor: &mut processor,
                                    keyboard: &mut keyboard,
                                    history_limit: Some(&proxy.parse_state.history_limit),
                                    presentation: Some(&proxy.parse_state.presentation),
                                    prompt_marks: Some(&proxy.parse_state.prompt_marks),
                                    glyph: Some(crate::legacy_terminal::glyph::GlyphApply {
                                        store: &proxy.parse_state.glyphs,
                                        authority: &proxy.parse_state.glyph_authority,
                                        denied: &proxy.parse_state.glyph_denied,
                                        generation: &proxy.parse_state.glyph_generation,
                                        reader: glyph_generation,
                                    }),
                                    colors: Some(colors.as_ref()),
                                    quit: &quit,
                                },
                                &out_batch,
                                cuts,
                                |term, cut| {
                                    cuts_left -= 1;
                                    match cut {
                                        ReaderCut::Parked(cut) => {
                                            let position = parked_cursor.apply(term, cut);
                                            if cursor_at_end && cuts_left == 0 {
                                                proxy
                                                    .parse_state
                                                    .presentation
                                                    .lock()
                                                    .unwrap()
                                                    .cursor = position;
                                            }
                                        }
                                        ReaderCut::Command(mark) => {
                                            command_cursor.apply(term, mark);
                                            if matches!(mark, CommandMark::Started) {
                                                proxy
                                                    .parse_state
                                                    .prompt_marks
                                                    .lock()
                                                    .unwrap()
                                                    .record_command_start();
                                            }
                                        }
                                        ReaderCut::Prompt(mark) => {
                                            prompt_break.apply(term, mark);
                                            record_prompt_cut(
                                                term,
                                                &proxy.parse_state.prompt_marks,
                                                mark,
                                            );
                                        }
                                        ReaderCut::RetireTitle => term.set_title(None),
                                        ReaderCut::KeyboardBoundary | ReaderCut::PointerReset => {}
                                    }
                                },
                            ) else {
                                return;
                            };
                            if let Some(t0) = t0 {
                                tr_lock_t += waited;
                                tr_adv_t += t0.elapsed() - waited;
                            }
                        }
                        if cursor_at_end && term.lock().synchronized_output() {
                            proxy.parse_state.presentation.lock().unwrap().cursor = None;
                        }
                        mode_tok.feed(&out_batch, |payload| {
                            if let Some(mode) = payload.strip_prefix(b"133;V;") {
                                shell_vi_mode.store(mode.first() == Some(&b'1'), Ordering::Relaxed);
                            }
                        });
                        zle_tok.feed(&out_batch, |payload| {
                            if let Some(mark) = payload.strip_prefix(b"133;") {
                                match mark.first() {
                                    Some(b'B') => {
                                        zle_reading.store(true, Ordering::Relaxed);
                                        // Back at a prompt: whatever
                                        // ran is over, so the name of
                                        // it must not outlive it into
                                        // the next close question.
                                        if let Ok(mut cmd) = running_command.lock() {
                                            cmd.clear();
                                        }
                                    }
                                    Some(b'V') => {
                                        shell_vi_mode.store(
                                            mark.strip_prefix(b"V;")
                                                .is_some_and(|v| v.first() == Some(&b'1')),
                                            Ordering::Relaxed,
                                        );
                                    }
                                    Some(b'C') => {
                                        zle_reading.store(false, Ordering::Relaxed);
                                        // `C` alone is a command start
                                        // with no line to report — the
                                        // PowerShell path sends that —
                                        // and leaves the field empty
                                        // rather than holding a stale
                                        // one.
                                        let line = mark
                                            .strip_suffix(b";aid=lyrel")
                                            .unwrap_or(mark)
                                            .strip_prefix(b"C;")
                                            .map(|c| String::from_utf8_lossy(c).into_owned())
                                            .unwrap_or_default();
                                        if let Ok(mut cmd) = running_command.lock() {
                                            *cmd = line;
                                        }
                                    }
                                    _ => zle_reading.store(false, Ordering::Relaxed),
                                }
                            }
                        });
                        proxy
                            .parse_state
                            .presentation
                            .lock()
                            .unwrap()
                            .resize_hold_until = None;
                        proxy.send(PaneEvent::Wakeup);
                        out_batch.clear();
                        if proxy
                            .parse_state
                            .glyph_denied
                            .swap(false, Ordering::Relaxed)
                            && !proxy
                                .parse_state
                                .glyph_denied_reported
                                .swap(true, Ordering::Relaxed)
                        {
                            // The producer used Glyph Protocol against a
                            // daemon that cannot own the glossary. Nothing was
                            // derived or acknowledged; say so once.
                            proxy.send(PaneEvent::GlyphUnsupported);
                        }
                    }
                };
            }

            loop {
                // Checked per frame, not just per read: a retired
                // reader may still hold complete frames in `pending`,
                // and every arm below writes shared state that
                // outlives a relink (cwd, prompt, agent — and
                // `Exited`, which would close the freshly adopted
                // pane via `child_exited`).
                if quit.load(Ordering::SeqCst) {
                    return;
                }
                let frame = match lyrel_core::daemon::protocol::take_frame(&mut pending) {
                    Ok(Some(frame)) => frame,
                    Ok(None) => break,
                    Err(e) => {
                        teardown(Some(&format!("unframeable bytes on the link: {e}")));
                        break 'main;
                    }
                };
                let msg = match DaemonMsg::from_frame(frame.0, frame.1) {
                    Ok(msg) => msg,
                    Err(e) => {
                        teardown(Some(&format!("undecodable frame on the link: {e}")));
                        break 'main;
                    }
                };
                if let Some(range) = &legacy_replay {
                    match &msg {
                        DaemonMsg::Size(_) => have_legacy_size = true,
                        DaemonMsg::Snapshot(bytes) if have_legacy_size => {
                            legacy_bytes = legacy_bytes.saturating_add(bytes.len() as u64);
                            *range.lock().unwrap() =
                                super::LegacyReplayRange::Relative(legacy_bytes);
                        }
                        DaemonMsg::ViewportCheckpoint(cp) => {
                            *range.lock().unwrap() = super::LegacyReplayRange::Sequence {
                                first: cp.oldest_seq,
                                end: cp.checkpoint_seq,
                            };
                        }
                        DaemonMsg::Agent(_)
                        | DaemonMsg::AgentStatus(_)
                        | DaemonMsg::ProgramNote(_)
                        | DaemonMsg::ClipboardWrite(_)
                        | DaemonMsg::Graphics(_) => continue,
                        _ => (),
                    }
                }
                // Once per replay (a modes Snapshot, then one per
                // ring segment), at the first frame past the ring —
                // not when what was read runs out: an 8 MiB ring
                // takes many reads, and a read that ends between the
                // segment holding a dead program's `?2031h` and the
                // one holding the prompt that ended it would report
                // into the shell. A live Output reports once folded.
                if !matches!(
                    msg,
                    DaemonMsg::Size(_)
                        | DaemonMsg::Snapshot(_)
                        | DaemonMsg::ViewportCheckpoint(_)
                        | DaemonMsg::HistoryPage(_)
                        | DaemonMsg::CatchUp(_)
                        | DaemonMsg::Output(_)
                        | DaemonMsg::OutputSeq { .. }
                ) && std::mem::take(&mut report_scheme)
                    && modes.is_on(COLOR_SCHEME_UPDATES)
                {
                    proxy.send(crate::legacy_terminal::color_scheme::query_reply());
                }
                match msg {
                    // Geometry, applied at this exact stream position.
                    // During replay each ring segment is preceded by
                    // its Size; live, the daemon echoes one when it
                    // applies our Resize (FEATURE_RESIZE_ECHO), which
                    // is the point in the stream where the bytes stop
                    // being old-width — everything still queued before
                    // this frame must be parsed into the old grid.
                    DaemonMsg::Size(ws) => {
                        if let Some(fill) = &mut history_fill {
                            fill.live_events.push(LiveFillEvent::Size(ws));
                        }
                        image_decoder.store_metrics(ws.cell_w, ws.cell_h);
                        flush_batch!();
                        // A live echo lands just before the shell's
                        // SIGWINCH redraw; a replayed Size heads old
                        // bytes that nothing is going to repaint.
                        let shell_redraws = !replaying_state
                            && !local_conpty.load(Ordering::Relaxed)
                            && shell.lock().is_ok_and(|s| s.active && s.at_prompt);
                        let has_agent = agent.lock().is_ok_and(|g| g.is_some())
                            || agent_session.lock().is_ok_and(|g| g.state.is_some());
                        let conpty = local_conpty.load(Ordering::Relaxed);
                        let (hold_redraw, send_wakeup) = {
                            let mut term = term.lock();
                            if quit.load(Ordering::SeqCst) {
                                return;
                            }
                            let new_size = TermSize::new(ws.cols as usize, ws.rows as usize);
                            let action = resize_reconciler
                                .lock()
                                .unwrap_or_else(|poison| poison.into_inner())
                                .on_daemon_size(new_size, replaying_state);
                            let alt_screen = term.mode().contains(Mode::ALT_SCREEN);
                            match action {
                                SizeAction::Replay(sz) | SizeAction::ApplyAuthoritative(sz) => {
                                    let geometry_changed =
                                        (term.columns(), term.screen_lines()) != (sz.cols, sz.rows);
                                    let hold_redraw = !replaying_state
                                        && geometry_changed
                                        && (has_agent || alt_screen);
                                    let delta = crate::legacy_terminal::prompt_marks::resize_with_marks(
                                        &mut term,
                                        &proxy.parse_state.prompt_marks,
                                        sz,
                                        shell_redraws,
                                        conpty,
                                    );
                                    let mut facts = proxy.parse_state.presentation.lock().unwrap();
                                    facts.cursor = None;
                                    facts.record_reflow(delta);
                                    facts.resize_hold_until = hold_redraw
                                        .then(|| std::time::Instant::now() + RESIZE_REDRAW_HOLD);
                                    (hold_redraw, true)
                                }
                                SizeAction::Superseded {
                                    new_size: sz,
                                    grid_is_reverted,
                                } => {
                                    if grid_is_reverted {
                                        crate::legacy_terminal::prompt_marks::resize_with_marks(
                                            &mut term,
                                            &proxy.parse_state.prompt_marks,
                                            sz,
                                            false,
                                            conpty,
                                        );
                                    }
                                    (false, false)
                                }
                                SizeAction::Confirm {
                                    old_confirmed,
                                    new_size: sz,
                                    was_reverted,
                                    prompt_rows_up,
                                } => {
                                    let confirmed_changed = old_confirmed != sz;
                                    let hold_redraw = !replaying_state
                                        && confirmed_changed
                                        && (has_agent || alt_screen);
                                    let grid_matches =
                                        (term.columns(), term.screen_lines()) == (sz.cols, sz.rows);
                                    if was_reverted || !grid_matches {
                                        let delta = crate::legacy_terminal::prompt_marks::resize_with_marks(
                                            &mut term,
                                            &proxy.parse_state.prompt_marks,
                                            sz,
                                            shell_redraws,
                                            conpty,
                                        );
                                        let mut facts =
                                            proxy.parse_state.presentation.lock().unwrap();
                                        facts.cursor = None;
                                        facts.record_reflow(delta);
                                        facts.resize_hold_until = hold_redraw.then(|| {
                                            std::time::Instant::now() + RESIZE_REDRAW_HOLD
                                        });
                                    } else {
                                        if shell_redraws
                                            && old_confirmed.cols != sz.cols
                                            && !conpty
                                            && !alt_screen
                                            && let Some(rows_up) = prompt_rows_up
                                        {
                                            crate::legacy_terminal::prompt_reflow::handback_prompt(
                                                &mut term, rows_up,
                                            );
                                        }
                                        let mut facts =
                                            proxy.parse_state.presentation.lock().unwrap();
                                        facts.cursor = None;
                                        facts.resize_hold_until = hold_redraw.then(|| {
                                            std::time::Instant::now() + RESIZE_REDRAW_HOLD
                                        });
                                    }
                                    (hold_redraw, true)
                                }
                            }
                        };
                        if send_wakeup && !hold_redraw {
                            proxy.send(PaneEvent::Wakeup);
                        }
                    }
                    DaemonMsg::Snapshot(bytes) => {
                        flush_batch!();
                        cursor_scan.reset();
                        parked_cursor.reset();
                        {
                            let mut facts = proxy.parse_state.presentation.lock().unwrap();
                            facts.cursor = None;
                            facts.resize_hold_until = None;
                        }
                        proxy.parse_state.replaying.store(true, Ordering::Relaxed);
                        // The replay carries the command marks too, so
                        // a pane reattached after `nvim` exited in it
                        // comes back with the prompt's cursor.
                        let mut cuts: Vec<(usize, ReaderCut)> = Vec::new();
                        command_cuts(&mut command_tok, &bytes, &mut cuts);
                        title_cuts(&mut title_tok, &mut title_life, &bytes, &mut cuts);
                        pointer_cuts(&mut pointer_tok, &bytes, &mut cuts);
                        let fed = feed_grid(
                            &mut FeedSession {
                                term: &term,
                                proxy: &proxy,
                                processor: &mut processor,
                                keyboard: &mut keyboard,
                                history_limit: Some(&proxy.parse_state.history_limit),
                                presentation: Some(&proxy.parse_state.presentation),
                                prompt_marks: Some(&proxy.parse_state.prompt_marks),
                                // Replayed glyph bodies are not authority: their
                                // original bytes may have been trimmed, rejected,
                                // or written by an older daemon that never owned
                                // the glossary. The projection follows the ring.
                                glyph: None,
                                colors: None,
                                quit: &quit,
                            },
                            &bytes,
                            cuts,
                            |term, cut| match cut {
                                ReaderCut::Command(mark) => {
                                    command_cursor.apply(term, mark);
                                    if matches!(mark, CommandMark::Started) {
                                        proxy
                                            .parse_state
                                            .prompt_marks
                                            .lock()
                                            .unwrap()
                                            .record_command_start();
                                    }
                                }
                                ReaderCut::Prompt(mark) => {
                                    prompt_break.apply(term, mark);
                                    record_prompt_cut(term, &proxy.parse_state.prompt_marks, mark);
                                }
                                ReaderCut::RetireTitle => term.set_title(None),
                                ReaderCut::Parked(_) | ReaderCut::PointerReset => {}
                                ReaderCut::KeyboardBoundary => {}
                            },
                        );
                        if fed.is_none() {
                            return;
                        }
                        {
                            let mut term = term.lock();
                            if quit.load(Ordering::SeqCst) {
                                return;
                            }
                            // Replay establishes a baseline, never a surviving
                            // presentation hold from a historical stream.
                            term.end_sync_update();
                            // Fence every capture made before or during replay,
                            // under the same guard as its completed baseline.
                            proxy
                                .parse_state
                                .presentation
                                .lock()
                                .unwrap()
                                .invalidate_reading();
                        }
                        mode_tok.feed(&bytes, |payload| {
                            if let Some(mode) = payload.strip_prefix(b"133;V;") {
                                shell_vi_mode.store(mode.first() == Some(&b'1'), Ordering::Relaxed);
                            }
                        });
                        proxy.parse_state.replaying.store(false, Ordering::Relaxed);
                        // A replayed `?996n` was answered long ago,
                        // but the theme may have flipped while the pane
                        // was detached, so say what it is now.
                        crate::legacy_terminal::color_scheme::fold(&mut modes, &bytes, &color_scheme_updates);
                        modes.take_color_scheme_queries();
                        report_scheme = legacy_replay.is_none();
                        proxy.send(PaneEvent::Wakeup);
                    }
                    DaemonMsg::ViewportCheckpoint(cp) => {
                        flush_batch!();
                        cursor_scan.reset();
                        parked_cursor.reset();
                        {
                            let mut facts = proxy.parse_state.presentation.lock().unwrap();
                            facts.cursor = None;
                            facts.resize_hold_until = None;
                        }
                        proxy.parse_state.prompt_marks.lock().unwrap().clear();
                        last_seq = Some(cp.checkpoint_seq);
                        last_output_seq.store(cp.checkpoint_seq, Ordering::Release);
                        let conpty = local_conpty.load(Ordering::Relaxed);
                        let apply_replay_size =
                            |ws: lyrel_core::daemon::protocol::WinSize| -> bool {
                                image_decoder.store_metrics(ws.cell_w, ws.cell_h);
                                let mut term = term.lock();
                                if quit.load(Ordering::SeqCst) {
                                    return false;
                                }
                                let new_size = TermSize::new(ws.cols as usize, ws.rows as usize);
                                crate::legacy_terminal::prompt_marks::resize_with_marks(
                                    &mut term,
                                    &proxy.parse_state.prompt_marks,
                                    new_size,
                                    false,
                                    conpty,
                                );
                                let mut facts = proxy.parse_state.presentation.lock().unwrap();
                                facts.cursor = None;
                                facts.resize(term.columns());
                                facts.resize_hold_until = None;
                                true
                            };
                        proxy.parse_state.replaying.store(true, Ordering::Relaxed);
                        let first_size = cp.segments.first().map(|s| s.size).unwrap_or(cp.size);
                        if !apply_replay_size(first_size) {
                            return;
                        }
                        let mut feed_replay_chunk = |bytes: &[u8]| -> bool {
                            if bytes.is_empty() {
                                return true;
                            }
                            let mut cuts: Vec<(usize, ReaderCut)> = Vec::new();
                            command_cuts(&mut command_tok, bytes, &mut cuts);
                            title_cuts(&mut title_tok, &mut title_life, bytes, &mut cuts);
                            pointer_cuts(&mut pointer_tok, bytes, &mut cuts);
                            let fed = feed_grid(
                                &mut FeedSession {
                                    term: &term,
                                    proxy: &proxy,
                                    processor: &mut processor,
                                    keyboard: &mut keyboard,
                                    history_limit: Some(&proxy.parse_state.history_limit),
                                    presentation: Some(&proxy.parse_state.presentation),
                                    prompt_marks: Some(&proxy.parse_state.prompt_marks),
                                    glyph: None,
                                    colors: None,
                                    quit: &quit,
                                },
                                bytes,
                                cuts,
                                |term, cut| match cut {
                                    ReaderCut::Command(mark) => {
                                        command_cursor.apply(term, mark);
                                        if matches!(mark, CommandMark::Started) {
                                            proxy
                                                .parse_state
                                                .prompt_marks
                                                .lock()
                                                .unwrap()
                                                .record_command_start();
                                        }
                                    }
                                    ReaderCut::Prompt(mark) => {
                                        prompt_break.apply(term, mark);
                                        record_prompt_cut(
                                            term,
                                            &proxy.parse_state.prompt_marks,
                                            mark,
                                        );
                                    }
                                    ReaderCut::RetireTitle => term.set_title(None),
                                    ReaderCut::Parked(_)
                                    | ReaderCut::PointerReset
                                    | ReaderCut::KeyboardBoundary => {}
                                },
                            );
                            if fed.is_none() {
                                return false;
                            }
                            mode_tok.feed(bytes, |payload| {
                                if let Some(mode) = payload.strip_prefix(b"133;V;") {
                                    shell_vi_mode
                                        .store(mode.first() == Some(&b'1'), Ordering::Relaxed);
                                }
                            });
                            crate::legacy_terminal::color_scheme::fold(&mut modes, bytes, &color_scheme_updates);
                            modes.take_color_scheme_queries();
                            true
                        };
                        if let Some(prelude) = &cp.prelude
                            && !feed_replay_chunk(prelude)
                        {
                            return;
                        }
                        let mut last_applied_size = first_size;
                        for seg in &cp.segments {
                            if seg.size != last_applied_size {
                                if !apply_replay_size(seg.size) {
                                    return;
                                }
                                last_applied_size = seg.size;
                            }
                            if !feed_replay_chunk(&seg.bytes) {
                                return;
                            }
                        }
                        if cp.size != last_applied_size && !apply_replay_size(cp.size) {
                            return;
                        }
                        {
                            let mut term = term.lock();
                            if quit.load(Ordering::SeqCst) {
                                return;
                            }
                            term.end_sync_update();
                            proxy
                                .parse_state
                                .presentation
                                .lock()
                                .unwrap()
                                .invalidate_reading();
                        }
                        proxy.parse_state.replaying.store(false, Ordering::Relaxed);
                        report_scheme = legacy_replay.is_none();
                        proxy.send(PaneEvent::Wakeup);

                        if cp.has_history && cp.viewport_start_seq > cp.oldest_seq {
                            let before_seq = cp.viewport_start_seq;
                            history_fill = Some(HistoryFillState {
                                checkpoint_segments: cp.segments,
                                checkpoint_size: cp.size,
                                expected_before_seq: before_seq,
                                pages: Vec::new(),
                                live_events: Vec::new(),
                            });
                            writer.send(ClientMsg::HistoryPageRequest {
                                before_seq,
                                max_bytes: HISTORY_PAGE_REQUEST_BYTES,
                            });
                        } else {
                            history_fill = None;
                        }
                    }
                    DaemonMsg::HistoryPage(page) => {
                        flush_batch!();
                        let Some(fill) = &mut history_fill else {
                            continue;
                        };
                        if page.end_seq > fill.expected_before_seq {
                            continue;
                        }
                        let need_more = page.has_more
                            && page.start_seq > page.oldest_seq
                            && !page.segments.is_empty();
                        let next_before_seq = page.start_seq;
                        fill.pages.push(page);
                        if need_more {
                            fill.expected_before_seq = next_before_seq;
                            writer.send(ClientMsg::HistoryPageRequest {
                                before_seq: next_before_seq,
                                max_bytes: HISTORY_PAGE_REQUEST_BYTES,
                            });
                        } else {
                            let fill = history_fill.take().unwrap();
                            let conpty = local_conpty.load(Ordering::Relaxed);
                            let Some((rebuilt, rebuilt_processor, rebuilt_keyboard, rebuilt_marks)) =
                                rebuild_with_history(&term, &proxy, &quit, fill, conpty)
                            else {
                                return;
                            };
                            processor = rebuilt_processor;
                            keyboard = rebuilt_keyboard;
                            {
                                let mut grid = term.lock();
                                if quit.load(Ordering::SeqCst) {
                                    return;
                                }
                                let prev_display_offset = grid.display_offset();
                                let prev_selection = grid.selection.take();
                                let mut rebuilt = rebuilt;
                                rebuilt.selection = prev_selection;
                                if prev_display_offset > 0 {
                                    rebuilt.scroll_display(
                                        rio_vt::crosswords::grid::Scroll::Delta(
                                            prev_display_offset as i32,
                                        ),
                                    );
                                }
                                *grid = rebuilt;
                                *proxy.parse_state.prompt_marks.lock().unwrap() = rebuilt_marks;
                                proxy
                                    .parse_state
                                    .presentation
                                    .lock()
                                    .unwrap()
                                    .invalidate_reading();
                            }
                            proxy.send(PaneEvent::Wakeup);
                        }
                    }
                    DaemonMsg::Colors(frame) => {
                        flush_batch!();
                        match lyrel_core::core::pane_colors::ColorFrame::decode(&frame) {
                            Some(frame) => {
                                frame.apply(
                                    &mut colors.lock().unwrap_or_else(|poison| poison.into_inner()),
                                );
                                proxy.send(PaneEvent::ColorChanged);
                                proxy.send(PaneEvent::Wakeup);
                            }
                            None => log::warn!(
                                "ignoring an undecodable pane colour frame ({} bytes)",
                                frame.len()
                            ),
                        }
                    }
                    DaemonMsg::ProgramStatus(frame) => {
                        flush_batch!();
                        let changed = program
                            .lock()
                            .unwrap_or_else(|poison| poison.into_inner())
                            .apply(&frame);
                        if changed {
                            let mut pending = program_updates
                                .lock()
                                .unwrap_or_else(|poison| poison.into_inner());
                            let wake = pending.is_empty();
                            if pending.len() >= PROGRAM_STATUS_PENDING_LIMIT {
                                // A slow consumer must not lose the final state.
                                // The authoritative projection is complete and
                                // bounded, so replace the stale live tail with
                                // one Baseline. That deliberately gives up live
                                // attention/unread edges: no OS replay is faked.
                                pending.clear();
                                let baseline = ProgramStatusFrame::Baseline(
                                    program
                                        .lock()
                                        .unwrap_or_else(|poison| poison.into_inner())
                                        .snapshot(),
                                );
                                pending.push_back(baseline);
                            } else {
                                pending.push_back(frame);
                            }
                            drop(pending);
                            // Semantics only: a hidden pane is not asked to
                            // repaint, and the window keeps its own ack cursor.
                            if wake {
                                proxy.send(PaneEvent::ProgramStatusChanged);
                            }
                        }
                    }
                    DaemonMsg::GlyphState(frame) => {
                        flush_batch!();
                        if proxy.parse_state.glyph_generation.load(Ordering::Relaxed)
                            != glyph_generation
                            || !proxy.parse_state.glyph_authority.load(Ordering::Relaxed)
                            || !proxy.parse_state.glyph_state.load(Ordering::Relaxed)
                        {
                            continue;
                        }
                        let Some(frame) =
                            lyrel_core::core::glyph_protocol::GlyphFrame::decode(&frame)
                        else {
                            log::warn!("ignoring an undecodable glyph state frame");
                            continue;
                        };
                        let mut entries = Vec::with_capacity(frame.glyphs().len());
                        let mut valid = true;
                        for glyph in frame.glyphs() {
                            match rio_graphics::glyph::glyf_decode::decode(&glyph.glyf) {
                                Ok(outline) => {
                                    entries.push(crate::legacy_terminal::glyph::GlyphReplayEntry {
                                        cp: glyph.cp,
                                        outline,
                                        upm: glyph.upm,
                                        width: glyph.width,
                                        layout: glyph.layout,
                                    });
                                }
                                Err(error) => {
                                    log::warn!(
                                        "ignoring glyph state entry for cp {:x}: {error:?}",
                                        glyph.cp
                                    );
                                    valid = false;
                                    break;
                                }
                            }
                        }
                        if valid
                            && proxy
                                .parse_state
                                .glyphs
                                .apply_snapshot(frame.generation(), entries)
                        {
                            proxy.send(PaneEvent::Wakeup);
                        }
                    }
                    DaemonMsg::ProgramNote(note) => {
                        flush_batch!();
                        if let Ok(mut notes) = osc_notes.lock() {
                            if notes.len() == MAX_PENDING_NOTES {
                                notes.pop_front();
                            }
                            notes.push_back(note);
                        }
                        proxy.send(PaneEvent::Wakeup);
                    }
                    DaemonMsg::Output(bytes) => {
                        // Live output only ever follows the whole
                        // replay (the daemon sends the stored status
                        // last, and the stream keeps that order), so
                        // the first frame here ends the window in which
                        // a status can still be a replayed one. Without
                        // this, a pane that had no agent session to
                        // replay would keep the window open until some
                        // agent it ran *later* reported for the first
                        // time, and that report would be discounted.
                        awaiting_replay = false;
                        replaying_state = false;
                        crate::legacy_terminal::color_scheme::fold(&mut modes, &bytes, &color_scheme_updates);
                        if std::mem::take(&mut report_scheme) && modes.is_on(COLOR_SCHEME_UPDATES) {
                            proxy.send(crate::legacy_terminal::color_scheme::query_reply());
                        }
                        let queries = modes.take_color_scheme_queries();
                        for _ in 0..if owns_queries() { queries } else { 0 } {
                            proxy.send(crate::legacy_terminal::color_scheme::query_reply());
                        }
                        out_batch.extend_from_slice(&bytes);
                        tr_frames += 1;
                    }
                    DaemonMsg::CatchUp(cu) => {
                        flush_batch!();
                        let conpty = local_conpty.load(Ordering::Relaxed);
                        for seg in &cu.segments {
                            if seg.bytes.is_empty() {
                                continue;
                            }
                            {
                                image_decoder.store_metrics(seg.size.cell_w, seg.size.cell_h);
                                let mut term = term.lock();
                                if quit.load(Ordering::SeqCst) {
                                    return;
                                }
                                let new_size =
                                    TermSize::new(seg.size.cols as usize, seg.size.rows as usize);
                                if (term.columns(), term.screen_lines())
                                    != (new_size.cols, new_size.rows)
                                {
                                    crate::legacy_terminal::prompt_marks::resize_with_marks(
                                        &mut term,
                                        &proxy.parse_state.prompt_marks,
                                        new_size,
                                        false,
                                        conpty,
                                    );
                                    let mut facts = proxy.parse_state.presentation.lock().unwrap();
                                    facts.cursor = None;
                                    facts.resize(term.columns());
                                    facts.resize_hold_until = None;
                                }
                            }
                            let mut cuts: Vec<(usize, ReaderCut)> = Vec::new();
                            command_cuts(&mut command_tok, &seg.bytes, &mut cuts);
                            title_cuts(&mut title_tok, &mut title_life, &seg.bytes, &mut cuts);
                            pointer_cuts(&mut pointer_tok, &seg.bytes, &mut cuts);
                            let fed = feed_grid(
                                &mut FeedSession {
                                    term: &term,
                                    proxy: &proxy,
                                    processor: &mut processor,
                                    keyboard: &mut keyboard,
                                    history_limit: Some(&proxy.parse_state.history_limit),
                                    presentation: Some(&proxy.parse_state.presentation),
                                    prompt_marks: Some(&proxy.parse_state.prompt_marks),
                                    glyph: None,
                                    colors: None,
                                    quit: &quit,
                                },
                                &seg.bytes,
                                cuts,
                                |term, cut| match cut {
                                    ReaderCut::Command(mark) => {
                                        command_cursor.apply(term, mark);
                                        if matches!(mark, CommandMark::Started) {
                                            proxy
                                                .parse_state
                                                .prompt_marks
                                                .lock()
                                                .unwrap()
                                                .record_command_start();
                                        }
                                    }
                                    ReaderCut::Prompt(mark) => {
                                        prompt_break.apply(term, mark);
                                        record_prompt_cut(
                                            term,
                                            &proxy.parse_state.prompt_marks,
                                            mark,
                                        );
                                    }
                                    ReaderCut::RetireTitle => term.set_title(None),
                                    ReaderCut::Parked(_)
                                    | ReaderCut::PointerReset
                                    | ReaderCut::KeyboardBoundary => {}
                                },
                            );
                            if fed.is_none() {
                                return;
                            }
                            crate::legacy_terminal::color_scheme::fold(
                                &mut modes,
                                &seg.bytes,
                                &color_scheme_updates,
                            );
                            modes.take_color_scheme_queries();
                        }
                        last_seq = Some(cu.to_seq);
                        last_output_seq.store(cu.to_seq, Ordering::Release);
                        history_fill = None;
                        awaiting_replay = false;
                        replaying_state = false;
                        report_scheme = true;
                        proxy.send(PaneEvent::Wakeup);
                    }
                    DaemonMsg::ControlRole {
                        controlling: is_ctrl,
                        epoch: _,
                    } => {
                        if legacy_replay.is_some() {
                            flush_batch!();
                        }
                        controlling.store(is_ctrl, Ordering::Release);
                        proxy.send(PaneEvent::Wakeup);
                    }
                    DaemonMsg::OutputSeq { seq, mut bytes } => {
                        if let Some(prev) = last_seq {
                            if seq <= prev {
                                continue;
                            }
                            let start_seq = seq.saturating_sub(bytes.len() as u64);
                            if start_seq < prev {
                                let drop_n = (prev - start_seq) as usize;
                                if drop_n >= bytes.len() {
                                    last_seq = Some(seq);
                                    last_output_seq.store(seq, Ordering::Release);
                                    continue;
                                }
                                bytes.drain(..drop_n);
                            }
                        }
                        last_seq = Some(seq);
                        last_output_seq.store(seq, Ordering::Release);
                        if let Some(fill) = &mut history_fill
                            && !bytes.is_empty()
                        {
                            fill.live_events.push(LiveFillEvent::Output(bytes.clone()));
                        }
                        awaiting_replay = false;
                        replaying_state = false;
                        crate::legacy_terminal::color_scheme::fold(&mut modes, &bytes, &color_scheme_updates);
                        if std::mem::take(&mut report_scheme) && modes.is_on(COLOR_SCHEME_UPDATES) {
                            proxy.send(crate::legacy_terminal::color_scheme::query_reply());
                        }
                        let queries = modes.take_color_scheme_queries();
                        for _ in 0..if owns_queries() { queries } else { 0 } {
                            proxy.send(crate::legacy_terminal::color_scheme::query_reply());
                        }
                        out_batch.extend_from_slice(&bytes);
                        tr_frames += 1;
                    }
                    DaemonMsg::Graphics(frame) => {
                        flush_batch!();
                        if let Some(update) =
                            lyrel_core::core::kitty_graphics::GraphicsUpdate::decode_frame_owned(
                                frame.into_vec(),
                            )
                        {
                            if !image_decoder.has_resource_grant(&update) {
                                teardown(Some(
                                    "graphics update arrived without its matching admission grant",
                                ));
                                let _ = stream.shutdown(std::net::Shutdown::Both);
                                return;
                            }
                            let screen = matches!(
                                &update,
                                lyrel_core::core::kitty_graphics::GraphicsUpdate::Screen { .. }
                            );
                            let term = term.lock();
                            if quit.load(Ordering::SeqCst) {
                                return;
                            }
                            let changed = image_decoder.apply(update);
                            let mut layout_completed = false;
                            if screen {
                                image_decoder.sync_local_origin(
                                    term.grid.lines_evicted() as i64
                                        + term.grid.history_size() as i64,
                                );
                                let mut facts = proxy.parse_state.presentation.lock().unwrap();
                                layout_completed =
                                    facts.resize_images_revision != facts.resize_revision;
                                facts.resize_images_revision = facts.resize_revision;
                            }
                            drop(term);
                            if changed || layout_completed {
                                proxy.send(PaneEvent::Wakeup);
                            }
                            if screen {
                                // Retry the desired viewport after its first
                                // authoritative Screen establishes the epoch.
                                viewport_reporter.report();
                            }
                        }
                    }
                    DaemonMsg::GraphicsOffer {
                        token,
                        key,
                        width,
                        height,
                        encoded_bytes,
                        metadata_bytes,
                    } => {
                        flush_batch!();
                        let accepted = image_decoder.offer(
                            token,
                            key,
                            width,
                            height,
                            encoded_bytes,
                            metadata_bytes,
                        );
                        writer.send(ClientMsg::GraphicsGrant { token, accepted });
                    }
                    DaemonMsg::GraphicsCancel { token } => image_decoder.cancel_offer(token),
                    DaemonMsg::GraphicsPressureResult { key, .. } => {
                        image_decoder.complete_pressure(key)
                    }
                    DaemonMsg::ClipboardWrite(frame) => {
                        flush_batch!();
                        if let Some(write) =
                            lyrel_core::core::clipboard::ClipboardWrite::decode_frame(frame)
                        {
                            if clipboard_write_busy
                                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                                .is_ok()
                            {
                                if let Ok(mut pending) = clipboard_writes.lock() {
                                    pending.push_back(write);
                                    proxy.send(PaneEvent::Wakeup);
                                } else {
                                    clipboard_write_busy.store(false, Ordering::Release);
                                }
                            } else {
                                let reply = lyrel_core::core::clipboard::response(
                                    write.id.as_deref(),
                                    "EBUSY",
                                );
                                proxy.send(PaneEvent::PtyWrite(
                                    String::from_utf8(reply).expect("OSC 5522 replies are ASCII"),
                                ));
                            }
                        } else {
                            clipboard_write_busy.store(false, Ordering::Release);
                        }
                    }
                    DaemonMsg::GlyphQuery { token, cp } => {
                        // Only the daemon writes the `q` reply. This reader
                        // hands the request to the UI thread, which measures
                        // the pane's actual font stack and answers the token.
                        flush_batch!();
                        proxy.send(PaneEvent::GlyphQuery { token, cp });
                    }
                    DaemonMsg::Cwd(path) => {
                        flush_batch!();
                        if let Ok(mut guard) = cwd.lock() {
                            *guard = Some(path);
                        }
                    }
                    DaemonMsg::Prompt {
                        active,
                        at_prompt,
                        last_exit,
                    } => {
                        flush_batch!();
                        // The replay says a command owns the pane
                        // right now. If the ring it replayed had
                        // already rolled past that command's `C`, the
                        // title just adopted from it is the command's
                        // and its `D` has to retire it (#889).
                        if replaying_state && active && !at_prompt {
                            title_life.joined_mid_command();
                        }
                        if let Ok(mut guard) = shell.lock() {
                            *guard = ShellState {
                                active,
                                at_prompt,
                                last_exit,
                                seq: guard.seq + 1,
                                cycle: guard.cycle + u64::from(at_prompt && !guard.at_prompt),
                            };
                        }
                        if active && at_prompt {
                            let mut term = term.lock();
                            if quit.load(Ordering::SeqCst) {
                                return;
                            }
                            let released = term.synchronized_output();
                            term.end_sync_update();
                            let resets = stale_mode_resets(term.mode());
                            if !resets.is_empty() {
                                let mut bridge = ParseBridge::new(
                                    &mut term,
                                    proxy.clone(),
                                    &mut keyboard,
                                    Some(proxy.parse_state.history_limit.load(Ordering::Relaxed)),
                                )
                                .with_presentation(Some(&proxy.parse_state.presentation));
                                processor.advance(&mut bridge, &resets);
                                drop(bridge);
                            }
                            ParseBridge::new(&mut term, proxy.clone(), &mut keyboard, None)
                                .with_presentation(Some(&proxy.parse_state.presentation))
                                .clear_keyboard();
                            drop(term);
                            // Back at a prompt, whatever the command asked
                            // for goes with it — including a pointer claim
                            // it never released itself.
                            let (pointer_released, resize_released) = {
                                let mut facts = proxy.parse_state.presentation.lock().unwrap();
                                (
                                    facts.set_pointer(None),
                                    facts.resize_hold_until.take().is_some(),
                                )
                            };
                            if released || resize_released || !resets.is_empty() || pointer_released
                            {
                                proxy.send(PaneEvent::Wakeup);
                            }
                        }
                    }
                    DaemonMsg::RemoteContext(ctx) => {
                        flush_batch!();
                        if let Ok(mut guard) = cwd.lock() {
                            *guard = None;
                        }
                        // A native-SSH pane's pty is the far host's,
                        // however local the daemon that dialled it: the
                        // daemon bridges an ssh channel straight through
                        // and opens no ConPTY of its own. The route
                        // cannot say so — such a pane is spawned and
                        // attached through the local daemon like any
                        // other — so this frame is where a client that
                        // reopened onto an existing one finds out. A
                        // one-way latch: the far end of an ssh channel
                        // never becomes a local pty later, while an
                        // `ssh` *command* (RemoteKind::Ssh) is a program
                        // inside a ConPTY and keeps the repair.
                        if ctx
                            .as_ref()
                            .is_some_and(|c| c.kind == RemoteKind::NativeSsh)
                        {
                            local_conpty.store(false, Ordering::Relaxed);
                        }
                        if let Ok(mut guard) = remote.lock() {
                            *guard = ctx;
                        }
                    }
                    DaemonMsg::AuthPrompt { request_id, prompt } => {
                        flush_batch!();
                        if let Ok(mut guard) = auth.lock() {
                            guard.push_back((request_id, prompt));
                        }
                        proxy.send(PaneEvent::Wakeup);
                    }
                    DaemonMsg::SshStatus { phase: p } => {
                        flush_batch!();
                        if let Ok(mut guard) = phase.lock() {
                            *guard = Some(p);
                        }
                        proxy.send(PaneEvent::Wakeup);
                    }
                    DaemonMsg::Progress(state) => {
                        flush_batch!();
                        let mut current = progress.lock().unwrap();
                        if *current != state {
                            *current = state;
                            proxy.send(PaneEvent::ProgressChanged);
                        }
                    }
                    DaemonMsg::Agent(a) => {
                        flush_batch!();
                        if let Ok(mut guard) = agent.lock() {
                            *guard = a;
                        }
                    }
                    DaemonMsg::AgentStatus(state) => {
                        flush_batch!();
                        if let Ok(mut guard) = agent_session.lock() {
                            guard.state = state.map(|state| *state);
                            // The first such frame on an attached link
                            // is the pane's stored status being
                            // replayed, not a turn changing state now.
                            guard.replayed = std::mem::take(&mut awaiting_replay);
                        }
                        proxy.send(PaneEvent::Wakeup);
                    }
                    DaemonMsg::Exited { .. } => {
                        flush_batch!();
                        child_exited.store(true, Ordering::SeqCst);
                        // Routine — the child ended — so no log line.
                        teardown(None);
                        break 'main;
                    }
                    _ => {}
                }
            }
            flush_batch!();

            // If pre-confirmation output temporarily reverted the grid to the
            // confirmed PTY size and confirmation has not arrived in this read,
            // re-apply the local speculative reflow before parking so the user
            // keeps seeing the dragged geometry.
            if resize_reconciler
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .pending_restore_size()
                .is_some()
            {
                let conpty = local_conpty.load(Ordering::Relaxed);
                let shell_at_prompt =
                    !conpty && shell.lock().is_ok_and(|s| s.active && s.at_prompt);
                let restored = {
                    let mut term = term.lock();
                    if quit.load(Ordering::SeqCst) {
                        return;
                    }
                    let mut rec = resize_reconciler
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner());
                    if let Some(spec_size) = rec.pending_restore_size() {
                        let prompt_rows_up = (shell_at_prompt
                            && !term.mode().contains(Mode::ALT_SCREEN))
                        .then(|| crate::legacy_terminal::prompt_reflow::wrapped_rows_up(&term));
                        let history_at_confirmed = term.grid.history_size();
                        let delta = crate::legacy_terminal::prompt_marks::resize_with_marks(
                            &mut term,
                            &proxy.parse_state.prompt_marks,
                            spec_size,
                            false,
                            conpty,
                        );
                        rec.finish_restore_after_output(prompt_rows_up, history_at_confirmed);
                        let mut facts = proxy.parse_state.presentation.lock().unwrap();
                        facts.cursor = None;
                        facts.record_reflow(delta);
                        true
                    } else {
                        false
                    }
                };
                if restored {
                    proxy.send(PaneEvent::Wakeup);
                }
            }

            // The read always times out within QUIT_POLL so a reader
            // parked on a silent link still notices `quit` promptly —
            // on Windows, `shutdown()` alone would never wake it.
            const QUIT_POLL: std::time::Duration = std::time::Duration::from_millis(500);
            let timeout = {
                let mut term = term.lock();
                if quit.load(Ordering::SeqCst) {
                    return;
                }
                let now = rio_vt::time::Instant::now();
                let wall_now = std::time::Instant::now();
                let resize_expired = {
                    let mut facts = proxy.parse_state.presentation.lock().unwrap();
                    if facts
                        .resize_hold_until
                        .is_some_and(|deadline| deadline <= wall_now)
                    {
                        facts.resize_hold_until = None;
                        true
                    } else {
                        false
                    }
                };
                if expire_presentation(&mut term, now) || resize_expired {
                    drop(term);
                    proxy.send(PaneEvent::Wakeup);
                    continue;
                }
                let sync_wait = presentation_deadline(&term)
                    .map(|deadline| deadline.saturating_duration_since(now).min(QUIT_POLL));
                let resize_wait = proxy
                    .parse_state
                    .presentation
                    .lock()
                    .unwrap()
                    .resize_hold_until
                    .map(|deadline| deadline.saturating_duration_since(wall_now).min(QUIT_POLL));
                match (sync_wait, resize_wait) {
                    (Some(a), Some(b)) => a.min(b),
                    (Some(a), None) | (None, Some(a)) => a,
                    (None, None) => QUIT_POLL,
                }
            };
            let _ = stream.set_read_timeout(Some(timeout));
            if trace && tr_last.elapsed() >= std::time::Duration::from_secs(1) {
                eprintln!(
                    "[trace client] {:.1} MB/s | {} reads ({} B/read) {} frames | read wait {:?} lock wait {:?} advance {:?}",
                    tr_bytes as f64 / tr_last.elapsed().as_secs_f64() / 1e6,
                    tr_reads,
                    if tr_reads > 0 {
                        tr_bytes / tr_reads as u64
                    } else {
                        0
                    },
                    tr_frames,
                    tr_read_t,
                    tr_lock_t,
                    tr_adv_t,
                );
                tr_last = std::time::Instant::now();
                tr_bytes = 0;
                tr_reads = 0;
                tr_frames = 0;
                tr_read_t = std::time::Duration::ZERO;
                tr_lock_t = std::time::Duration::ZERO;
                tr_adv_t = std::time::Duration::ZERO;
            }
            let tr0 = trace.then(std::time::Instant::now);
            match stream.read(&mut scratch) {
                Ok(0) => {
                    teardown(Some("the far end closed it (EOF)"));
                    break;
                }
                Ok(n) => {
                    if let Some(tr0) = tr0 {
                        tr_read_t += tr0.elapsed();
                        tr_reads += 1;
                        tr_bytes += n as u64;
                    }
                    let header = 4usize.saturating_sub(pending.len()).min(n);
                    pending.extend_from_slice(&scratch[..header]);
                    if pending.len() >= 4 {
                        let payload = u32::from_le_bytes(pending[..4].try_into().unwrap()) as usize;
                        if payload <= lyrel_core::daemon::protocol::MAX_FRAME {
                            let target = (5 + payload).max(pending.len() + n - header);
                            pending.reserve_exact(target.saturating_sub(pending.len()));
                        }
                    }
                    pending.extend_from_slice(&scratch[header..n]);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    teardown(Some(&format!("read failed: {e}")));
                    break;
                }
            }
        }
    }
}

fn stale_mode_resets(mode: Mode) -> Vec<u8> {
    let mut seq = Vec::new();
    if mode.contains(Mode::ALT_SCREEN) {
        seq.extend_from_slice(b"\x1b[?1049l");
    }
    if !mode.contains(Mode::SHOW_CURSOR) {
        seq.extend_from_slice(b"\x1b[?25h");
    }
    if mode.intersects(Mode::MOUSE_MODE) {
        seq.extend_from_slice(b"\x1b[?1000l\x1b[?1002l\x1b[?1003l");
    }
    if mode.contains(Mode::SGR_MOUSE) {
        seq.extend_from_slice(b"\x1b[?1006l");
    }
    if mode.contains(Mode::UTF8_MOUSE) {
        seq.extend_from_slice(b"\x1b[?1005l");
    }
    if mode.contains(Mode::FOCUS_IN_OUT) {
        seq.extend_from_slice(b"\x1b[?1004l");
    }
    seq
}

/// A point in a batch of pty output where the reader stops advancing the
/// emulator to act on the state the bytes before it left behind.
enum ReaderCut {
    Parked(CursorCut),
    Command(CommandMark),
    Prompt(PromptMark),
    RetireTitle,
    KeyboardBoundary,
    /// `OSC 22 ;` — the empty payload upstream's `Handler` never dispatches,
    /// which is the application's own release of its pointer claim.
    PointerReset,
}

/// Adds the batch's command marks to `cuts`, keeping them in stream order
/// alongside whatever cuts are already there.
fn command_cuts(tok: &mut OscTokenizer, bytes: &[u8], cuts: &mut Vec<(usize, ReaderCut)>) {
    let before = cuts.len();
    tok.feed_at(bytes, |off, payload| {
        if lyrel_core::core::term_modes::shell_keyboard_boundary(payload) {
            cuts.push((off, ReaderCut::KeyboardBoundary));
        }
        if let Some(mark) = CommandMark::parse(payload) {
            cuts.push((off, ReaderCut::Command(mark)));
        } else if let Some(mark) = PromptMark::parse(payload) {
            cuts.push((off, ReaderCut::Prompt(mark)));
        }
    });
    if before > 0 && cuts.len() > before {
        // Stable, so a mark that ends where a cursor show does keeps its place
        // after it.
        cuts.sort_by_key(|(off, _)| *off);
    }
}

/// Retire at the command's end, before a later OSC 0/2 in the same socket
/// batch reaches Rio's title deduplication. A shell's post-command title then
/// remains the last word instead of being reset at the end of the batch.
fn title_cuts(
    tok: &mut OscTokenizer,
    lifetime: &mut TitleLifetime,
    bytes: &[u8],
    cuts: &mut Vec<(usize, ReaderCut)>,
) {
    let before = cuts.len();
    tok.feed_at(bytes, |off, payload| {
        if matches!(lifetime.saw(payload), TitleEffect::Retire) {
            cuts.push((off, ReaderCut::RetireTitle));
        }
    });
    if cuts.len() > before {
        cuts.sort_by_key(|(off, _)| *off);
    }
}

/// `OSC 22 ;` is the application's own release: upstream's parser needs a
/// second param before it calls `set_mouse_cursor_icon`, so the empty reset
/// is seen only here, cut at stream position like the command marks. A bare
/// `OSC 22` (no `;`) is malformed for upstream too and stays a no-op.
fn pointer_cuts(tok: &mut OscTokenizer, bytes: &[u8], cuts: &mut Vec<(usize, ReaderCut)>) {
    let before = cuts.len();
    tok.feed_at(bytes, |off, payload| {
        if payload == b"22;" {
            cuts.push((off, ReaderCut::PointerReset));
        }
    });
    if cuts.len() > before {
        cuts.sort_by_key(|(off, _)| *off);
    }
}

const PRESENTATION_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(150);
const RESIZE_REDRAW_HOLD: std::time::Duration = std::time::Duration::from_millis(120);

/// Rio's terminal owns BSU/ESU/restart state. Its default deadline is 1000 ms;
/// the embedding reader retains lyrel's established 150 ms fail-safe instead.
fn presentation_deadline<T: EventListener>(term: &Crosswords<T>) -> Option<rio_vt::time::Instant> {
    term.synchronized_output()
        .then_some(term.sync_update_started)
        .flatten()
        .map(|started| started + PRESENTATION_TIMEOUT)
}

fn expire_presentation<T: EventListener>(
    term: &mut Crosswords<T>,
    now: rio_vt::time::Instant,
) -> bool {
    if presentation_deadline(term).is_some_and(|deadline| deadline <= now) {
        term.end_sync_update();
        true
    } else {
        false
    }
}

/// How much output the reader parses per hold of the grid lock. Every UI-thread
/// handler that touches the grid — a scroll, a selection drag, a keystroke —
/// queues on this lock, and one UI thread serves every window, so a hold is how
/// long all of them can stall. Alacritty's own reader lets go at the same size
/// (`MAX_LOCKED_READ`).
const MAX_LOCKED_FEED: usize = 64 * 1024;

/// The parse-side state one feed borrows for the whole batch: the grid lock,
/// the processor and keyboard stacks, the bridge options, and the retirement
/// flag that cancels the feed. Grouped so `feed_grid` stops threading nine
/// positional arguments through every slice.
fn record_prompt_cut(
    term: &Crosswords<EventProxy>,
    prompt_marks: &Mutex<crate::legacy_terminal::prompt_marks::PromptMarkIndex>,
    mark: PromptMark,
) {
    let mut marks = prompt_marks.lock().unwrap();
    match mark {
        PromptMark::Opened => marks.record_prompt_open(term),
        PromptMark::Ready => marks.record_prompt_ready(term),
    }
}

struct FeedSession<'a, T: EventListener + Clone> {
    term: &'a FairMutex<Crosswords<T>>,
    proxy: &'a T,
    processor: &'a mut Processor,
    keyboard: &'a mut KeyboardStacks,
    history_limit: Option<&'a AtomicUsize>,
    presentation: Option<&'a Mutex<crate::legacy_terminal::presentation::ParsePresentation>>,
    prompt_marks: Option<&'a Mutex<crate::legacy_terminal::prompt_marks::PromptMarkIndex>>,
    glyph: Option<crate::legacy_terminal::glyph::GlyphApply<'a>>,
    colors: Option<&'a Mutex<lyrel_core::core::pane_colors::PaneColors>>,
    quit: &'a AtomicBool,
}

/// Parses `bytes` into the emulator, stopping at each of `cuts` for `on_cut` to
/// act on the state the bytes before it left behind — and letting go of the
/// grid every [`MAX_LOCKED_FEED`] bytes, so a waiting handler gets its turn
/// between slices rather than after the whole batch. A relink replays up to
/// 8 MB in one frame; parsed in one hold, that froze every window for as long
/// as it took.
///
/// The lock is fair, so re-taking it queues behind whoever arrived meanwhile.
/// The parser keeps its own state across `advance` calls, so where a slice
/// ends — mid escape sequence, mid UTF-8 — makes no difference to what is
/// parsed. `proxy` is the listener the parse bridge answers device queries
/// through; `Crosswords` keeps its own private.
///
/// Returns how long it spent waiting for the lock, or `None` if `quit` was
/// raised while it waited: a retired reader must not write into a grid its
/// successor now owns.
fn feed_grid<T: EventListener + Clone>(
    session: &mut FeedSession<'_, T>,
    bytes: &[u8],
    cuts: Vec<(usize, ReaderCut)>,
    mut on_cut: impl FnMut(&mut Crosswords<T>, ReaderCut),
) -> Option<std::time::Duration> {
    let FeedSession {
        term,
        proxy,
        processor,
        keyboard,
        history_limit,
        presentation,
        prompt_marks,
        glyph,
        colors,
        quit,
    } = &mut *session;
    let mut waited = std::time::Duration::ZERO;
    let mut lock = || {
        let t = std::time::Instant::now();
        let grid = term.lock();
        waited += t.elapsed();
        (!quit.load(Ordering::SeqCst)).then_some(grid)
    };
    let mut grid = lock()?;
    let mut held = 0usize;
    let mut at = 0usize;
    let mut cuts = cuts.into_iter();
    let mut next = cuts.next();
    loop {
        let stop = next.as_ref().map_or(bytes.len(), |(off, _)| *off);
        while at < stop {
            if held == MAX_LOCKED_FEED {
                drop(grid);
                grid = lock()?;
                held = 0;
            }
            let end = stop.min(at + MAX_LOCKED_FEED - held);
            {
                let mut bridge = ParseBridge::new(
                    &mut grid,
                    (*proxy).clone(),
                    keyboard,
                    (*history_limit).map(|limit| limit.load(Ordering::Relaxed)),
                )
                .with_presentation(*presentation)
                .with_prompt_marks(*prompt_marks)
                .with_glyph(*glyph)
                .with_colors(*colors);
                processor.advance(&mut bridge, &bytes[at..end]);
            }
            held += end - at;
            at = end;
        }
        let Some((_, cut)) = next else { break };
        if matches!(cut, ReaderCut::KeyboardBoundary) {
            ParseBridge::new(&mut grid, (*proxy).clone(), keyboard, None)
                .with_presentation(*presentation)
                .clear_keyboard();
        }
        if matches!(
            cut,
            ReaderCut::RetireTitle | ReaderCut::Command(CommandMark::Finished)
        ) {
            // A completed command must not leave its last picture held until
            // another command produces output. All bytes are already parsed.
            grid.end_sync_update();
        }
        if matches!(
            cut,
            ReaderCut::PointerReset | ReaderCut::Command(CommandMark::Finished)
        ) && let Some(presentation) = *presentation
        {
            // The application's release and the shell's command-finished
            // mark both end its claim on the pointer, at stream position —
            // a set earlier in this same batch already landed.
            presentation.lock().unwrap().set_pointer(None);
        }
        on_cut(&mut grid, cut);
        next = cuts.next();
    }
    drop(grid);
    Some(waited)
}

/// Reconstruct a fresh `Crosswords` off-lock by parsing `[oldest prelude] +
/// [history pages oldest..newest] + [checkpoint segments] + [concurrent live
/// events]` in exact original VT byte order. Returns `None` if the reader was
/// retired before completion.
fn rebuild_with_history(
    live_term: &FairMutex<Crosswords<EventProxy>>,
    proxy: &EventProxy,
    quit: &AtomicBool,
    fill: HistoryFillState,
    conpty: bool,
) -> Option<(
    Crosswords<EventProxy>,
    Processor,
    KeyboardStacks,
    crate::legacy_terminal::prompt_marks::PromptMarkIndex,
)> {
    let (default_cursor_shape, history_limit) = {
        let grid = live_term.lock();
        if quit.load(Ordering::SeqCst) {
            return None;
        }
        (
            grid.default_cursor_shape,
            proxy.parse_state.history_limit.load(Ordering::Relaxed),
        )
    };
    let start_ws = fill
        .pages
        .iter()
        .rev()
        .flat_map(|page| page.segments.iter())
        .next()
        .or_else(|| fill.checkpoint_segments.first())
        .map(|seg| seg.size)
        .unwrap_or(fill.checkpoint_size);
    let mut rebuilt = Crosswords::new(
        TermSize::new(start_ws.cols as usize, start_ws.rows as usize),
        default_cursor_shape,
        proxy.clone(),
        rio_vt::event::WindowId::from(0),
        0,
        history_limit,
    );
    let mut processor = Processor::default();
    let mut keyboard = KeyboardStacks::default();
    let mut command_tok = OscTokenizer::new(&[b"133"]);
    let mut command_cursor = CommandCursorStyle::default();
    let mut prompt_break = PromptBreak::default();
    let prompt_marks = Mutex::new(crate::legacy_terminal::prompt_marks::PromptMarkIndex::default());
    let mut title_tok = OscTokenizer::new(&[b"0", b"2", b"133"]);
    let mut title_life = TitleLifetime::default();
    let mut current_size = start_ws;

    let mut feed_bytes = |rebuilt: &mut Crosswords<EventProxy>, bytes: &[u8]| {
        if bytes.is_empty() {
            return;
        }
        let mut cuts: Vec<(usize, ReaderCut)> = Vec::new();
        command_cuts(&mut command_tok, bytes, &mut cuts);
        title_cuts(&mut title_tok, &mut title_life, bytes, &mut cuts);
        let mut at = 0usize;
        for (off, cut) in cuts {
            if at < off {
                let mut bridge =
                    ParseBridge::new(rebuilt, proxy.clone(), &mut keyboard, Some(history_limit))
                        .with_prompt_marks(Some(&prompt_marks));
                processor.advance(&mut bridge, &bytes[at..off]);
                at = off;
            }
            match cut {
                ReaderCut::Command(mark) => {
                    if matches!(mark, CommandMark::Finished) {
                        rebuilt.end_sync_update();
                    }
                    command_cursor.apply(rebuilt, mark);
                    if matches!(mark, CommandMark::Started) {
                        prompt_marks.lock().unwrap().record_command_start();
                    }
                }
                ReaderCut::Prompt(mark) => {
                    prompt_break.apply(rebuilt, mark);
                    record_prompt_cut(rebuilt, &prompt_marks, mark);
                }
                ReaderCut::RetireTitle => {
                    rebuilt.end_sync_update();
                    rebuilt.set_title(None);
                }
                ReaderCut::KeyboardBoundary => {
                    ParseBridge::new(rebuilt, proxy.clone(), &mut keyboard, None).clear_keyboard();
                }
                ReaderCut::Parked(_) | ReaderCut::PointerReset => {}
            }
        }
        if at < bytes.len() {
            let mut bridge =
                ParseBridge::new(rebuilt, proxy.clone(), &mut keyboard, Some(history_limit))
                    .with_prompt_marks(Some(&prompt_marks));
            processor.advance(&mut bridge, &bytes[at..]);
        }
    };

    proxy.parse_state.replaying.store(true, Ordering::Relaxed);
    if let Some(oldest_prelude) = fill.pages.last().and_then(|page| page.prelude.as_deref()) {
        feed_bytes(&mut rebuilt, oldest_prelude);
    }
    for page in fill.pages.iter().rev() {
        if quit.load(Ordering::SeqCst) {
            proxy.parse_state.replaying.store(false, Ordering::Relaxed);
            return None;
        }
        for seg in &page.segments {
            if seg.size != current_size {
                crate::legacy_terminal::prompt_marks::resize_with_marks(
                    &mut rebuilt,
                    &prompt_marks,
                    TermSize::new(seg.size.cols as usize, seg.size.rows as usize),
                    false,
                    conpty,
                );
                current_size = seg.size;
            }
            feed_bytes(&mut rebuilt, &seg.bytes);
        }
    }
    for seg in &fill.checkpoint_segments {
        if quit.load(Ordering::SeqCst) {
            proxy.parse_state.replaying.store(false, Ordering::Relaxed);
            return None;
        }
        if seg.size != current_size {
            crate::legacy_terminal::prompt_marks::resize_with_marks(
                &mut rebuilt,
                &prompt_marks,
                TermSize::new(seg.size.cols as usize, seg.size.rows as usize),
                false,
                conpty,
            );
            current_size = seg.size;
        }
        feed_bytes(&mut rebuilt, &seg.bytes);
    }
    if fill.checkpoint_size != current_size {
        crate::legacy_terminal::prompt_marks::resize_with_marks(
            &mut rebuilt,
            &prompt_marks,
            TermSize::new(
                fill.checkpoint_size.cols as usize,
                fill.checkpoint_size.rows as usize,
            ),
            false,
            conpty,
        );
        current_size = fill.checkpoint_size;
    }
    for event in &fill.live_events {
        if quit.load(Ordering::SeqCst) {
            proxy.parse_state.replaying.store(false, Ordering::Relaxed);
            return None;
        }
        match event {
            LiveFillEvent::Size(ws) => {
                if *ws != current_size {
                    crate::legacy_terminal::prompt_marks::resize_with_marks(
                        &mut rebuilt,
                        &prompt_marks,
                        TermSize::new(ws.cols as usize, ws.rows as usize),
                        false,
                        conpty,
                    );
                    current_size = *ws;
                }
            }
            LiveFillEvent::Output(bytes) => {
                feed_bytes(&mut rebuilt, bytes);
            }
        }
    }
    rebuilt.end_sync_update();
    proxy.parse_state.replaying.store(false, Ordering::Relaxed);
    Some((
        rebuilt,
        processor,
        keyboard,
        prompt_marks.into_inner().unwrap(),
    ))
}

#[cfg(test)]
mod chunking_tests;
#[cfg(test)]
mod live_history_config_tests;
#[cfg(test)]
mod osc_tests;
#[cfg(test)]
mod parked_cursor_tests;
#[cfg(test)]
mod pointer_tests;
#[cfg(test)]
mod prompt_jump_tests;
#[cfg(all(test, unix))]
mod query_tests;
#[cfg(test)]
mod replay_tests;
#[cfg(test)]
mod replayed_mode_tests;
#[cfg(all(test, unix))]
mod stale_mode_tests;
#[cfg(all(test, windows))]
mod windows_tests;
