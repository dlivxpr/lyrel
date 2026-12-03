use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(test)]
use std::sync::mpsc;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::core::clipboard::ClipboardSniffer;
use crate::core::glyph_protocol::{GlyphSession, GlyphSniffer, PendingQueries};
use crate::core::kitty_graphics::{GraphicsEffect, GraphicsSniffer, GraphicsState};
use crate::core::term_modes::TerminalModes;
use crate::daemon::protocol::{
    AuthResponse, DaemonMsg, NativeSshSpec, PaneInfo, RemoteContext, RemoteKind, ShellSpec, WinSize,
};
use rio_vt::ansi::glyph_protocol::{QueryStatus, format_query_response};

#[path = "glyph_reader.rs"]
mod glyph_reader;
#[path = "graphics_admission.rs"]
mod graphics_admission;
#[path = "graphics_reader.rs"]
mod graphics_reader;
pub use graphics_admission::GraphicsAdmissionBroker;
pub(crate) mod facts;
pub(crate) mod idle_wake;
mod launch;
mod lifecycle;
use lifecycle::{DeathReporter, PaneBackend, PtyLaunch, PtyParts, join_bounded};
mod replay;
use facts::{FactReader, ForegroundProbes, MetadataRequest, PaneFacts};
pub mod subscriptions;
#[cfg(test)]
mod test_support;
use launch::{build_resume_spawn_config, build_spawn_config};
pub(crate) use lyrel_protocol::daemon::LYREL_PANE_ENV;
#[cfg(test)]
use replay::RING_CAP;
use replay::ReplayRing;
pub(crate) use replay::has_restorable_output;
pub use subscriptions::SessionRole;
use subscriptions::{
    ControllerAttach, GraphicsReplayAdmission, ObserverAttach, OutputGate, ReplayState,
    SubscriberCaps, Subscriptions,
};

struct PaneState {
    id: u64,
    ring: ReplayRing,
    /// Authoritative resources live with the pane, not its current controller.
    /// Taken on exit even if a client keeps the dead pane's text attached.
    graphics: Option<GraphicsState>,
    /// The pane's accepted Glyph Protocol glossary. Lazily allocated on the
    /// first glyph body; survives normal command exit and screen switches and
    /// is cleared by RIS at the same stream position.
    glyphs: Option<GlyphSession>,
    /// Frontend-bound `q` requests awaiting the controller's font answer. The
    /// glossary bit is captured when the request is read, not when the answer
    /// arrives.
    glyph_queries: PendingQueries,
    next_glyph_token: u64,
    glyph_reset_epoch: u64,
    subscriptions: Subscriptions,
    facts: PaneFacts,
    /// Validated OSC 7501 records for this live pane session. Live reports and
    /// prompt/RIS cleanup mutate it under the same lock that orders output and
    /// frames; the Unix transient handoff carries it so a same-session `exec`
    /// keeps the session identity, counters and recency.
    program: crate::core::program_status::ProgramStatusStore,
    /// Prompt marks staged while this read's bytes publish. Each one applies
    /// to `program` only when the post-publish probe says the prompt was the
    /// local shell's: resolving locality may block on a process query, and it
    /// must never hold output hostage.
    pending_prompt_signals: u32,
    /// Per-pane secret token for authenticating OSC 7577 program resume reports.
    /// Kept in memory only; never persisted or broadcast.
    resume_token: Option<crate::core::program_resume::PaneResumeToken>,
    /// Last accepted OSC 7577 report timestamp (Unix seconds) for replay protection.
    last_resume_ts: Option<u64>,
    /// Redacted summary of this pane's resume state, safe for idle queries and diagnostics.
    resume_diagnostic: crate::core::program_resume::ResumeDiagnostic,
    /// Local PTY root shell PID for verifying owning PID on OSC 7577 reports.
    shell_pid: Option<u32>,
    /// A native SSH pane's connection phase, as last sent. Status frames go
    /// only to whoever is attached at the time, so a window reattaching to a
    /// live session learned nothing and drew it as an unknown remote — no
    /// "connected" dot, and no warning before closing it.
    ssh_phase: Option<crate::daemon::protocol::SshPhase>,
    /// The private modes the pane's output has switched on — the alternate
    /// screen and mouse reporting above all. Folded from the same bytes the
    /// ring gets, because the ring cannot be trusted to still hold them: a
    /// full-screen tool sets them once at startup and the ring drops its front
    /// (#774). See [`TerminalModes`].
    modes: TerminalModes,
    alive: bool,
    exit_code: Option<i32>,
    /// When a reattach last made the program on this pane repaint; see
    /// [`redraw_nudge`].
    last_redraw_nudge: Option<std::time::Instant>,
    /// The `ring.appended_mark()` value last successfully persisted to disk by
    /// either the periodic snapshot keeper or idle reclamation.
    last_saved_mark: Option<u64>,
}

fn notify(st: &mut PaneState, msg: DaemonMsg) {
    st.subscriptions.notify(msg, &mut st.graphics);
}

impl PaneState {
    fn with_facts<R>(
        &mut self,
        apply: impl FnOnce(&mut PaneFacts, &mut dyn FnMut(DaemonMsg)) -> R,
    ) -> R {
        let Self {
            facts,
            subscriptions,
            graphics,
            ..
        } = self;
        apply(facts, &mut |msg| subscriptions.notify(msg, graphics))
    }

    /// A full reset clears the glossary at the same stream position that fed
    /// the mode tracker; no later glyph body has to arrive first.
    fn sync_glyph_reset(&mut self) {
        let resets = self.modes.resets();
        if self.glyph_reset_epoch == resets {
            return;
        }
        self.glyph_reset_epoch = resets;
        if let Some(glyphs) = &mut self.glyphs {
            glyphs.clear_all();
        }
    }

    /// Compose the single `q` reply for one controller answer. The pending
    /// entry is removed on the first valid answer; a stale epoch, an old token
    /// or a duplicate answer returns `None` and writes nothing.
    fn take_glyph_query_reply(
        &mut self,
        epoch: u64,
        token: u64,
        cp: u32,
        system: bool,
    ) -> Option<String> {
        if !self.subscriptions.controls(epoch) {
            return None;
        }
        let query = self.glyph_queries.take(token, cp)?;
        if query.epoch != epoch {
            return None;
        }
        let status = match (system, query.glossary) {
            (true, true) => QueryStatus::Both,
            (true, false) => QueryStatus::System,
            (false, true) => QueryStatus::Glossary,
            (false, false) => QueryStatus::Free,
        };
        Some(format_query_response(cp, status))
    }
}

/// Apply a resize to the pane's shared state: seal the replay ring's segment
/// and tell every connected client the new geometry.
///
/// The controller's `Size` echo has to be sent while the state lock is held —
/// output is fanned out under the same lock, so the frame lands in the stream
/// after every byte produced at the old size and before the repaint the PTY
/// emits once it is actually resized (which happens after the lock is
/// released). A client that speaks `FEATURE_RESIZE_ECHO` defers its grid
/// reflow to this marker instead of reflowing the moment its window changed:
/// the channel can hold megabytes of old-width output (the pane gate allows
/// 16 MiB), and reflowing ahead of it parsed old-width bytes into a new-width
/// grid, garbling the pane on maximize during a burst of output.
///
/// The marker is deliberately not airtight. Old-width bytes the reader thread
/// has read but not yet fanned out — and bytes still sitting in the kernel
/// pipe, which conhost keeps producing until it processes the resize — land
/// after the echo and parse at the new width. That residue is bounded by one
/// 64 KiB read plus the pipe, cannot be attributed to a geometry from here
/// (the bytes carry no tags and ConPTY emits no sync marker of its own), and
/// is the same ambiguity every ConPTY terminal accepts on a mid-output
/// resize. The echo exists to close the 16 MiB window, not that one.
fn resize_state(st: &mut PaneState, size: WinSize, gate: &OutputGate) {
    st.subscriptions.admission().cancel();
    st.ring.resize(size);
    let effects = st
        .graphics
        .as_mut()
        .map(|graphics| graphics.resize(size))
        .unwrap_or_default();
    st.subscriptions.resize(size);
    publish_graphics_effects(st, effects, gate);
}

fn publish_graphics_effects(st: &mut PaneState, effects: Vec<GraphicsEffect>, gate: &OutputGate) {
    st.subscriptions
        .publish_graphics(effects, gate, &mut st.graphics);
}

fn fan_out_output(st: &mut PaneState, bytes: &[u8], frames: Vec<GraphicsFrame>, gate: &OutputGate) {
    let end_seq = st.ring.current_seq();
    st.subscriptions
        .output(bytes, frames, end_seq, gate, &mut st.graphics);
}

enum ReaderPhase {
    /// A dedicated `lyrel-daemon-pane-reader` thread is actively running.
    Active(Option<JoinHandle<()>>),
    /// Transitioning to idle park under generation `u64`.
    Parking(u64),
    /// Dedicated reader thread exited; parked on the shared idle wake mechanism.
    Idle(idle_wake::IdleCancelHandle),
    /// Manual wake cancelled the parked wait; waiting for watcher handback.
    Waking,
    /// Pane has exited or been shut down; never respawn reader.
    Dead,
}

struct ReaderControlState {
    phase: ReaderPhase,
    park_gen: u64,
    wake_requested: bool,
}

struct ReaderControl {
    state: Mutex<ReaderControlState>,
    dead_cv: std::sync::Condvar,
}

impl ReaderControl {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(ReaderControlState {
                phase: ReaderPhase::Active(None),
                park_gen: 0,
                wake_requested: false,
            }),
            dead_cv: std::sync::Condvar::new(),
        })
    }
}

pub struct DaemonPane {
    pub id: u64,
    owner: Option<String>,
    backend: PaneBackend,
    /// The input side (keyboard input / pasted text): the PTY writer, or the
    /// native-SSH channel writer. Behind a `Mutex` because writes can arrive from
    /// different connection threads. `Arc`-shared so the reader thread can write
    /// kitty-graphics query replies (`\x1b_G…;OK\x1b\\`) back to the PTY inline
    /// with the sniff, without routing through `write_input`.
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    /// Set during teardown so the reader doesn't emit a spurious exit.
    shutting_down: Arc<AtomicBool>,
    gate: Arc<OutputGate>,
    state: Arc<Mutex<PaneState>>,
    reader_ctrl: Arc<ReaderControl>,
    broker: Option<Arc<crate::daemon::ssh::PromptBroker>>,
}

/// The projection features one subscriber connection negotiates in its
/// hello. Bundled so the attach entry points stay within the argument lint;
/// every flag is still answered independently.
#[derive(Clone, Copy, Debug, Default)]
pub struct AttachFeatures {
    pub allow_remote_clipboard_write: bool,
    pub pane_colors: bool,
    pub glyph_state: bool,
    pub glyph_render: bool,
    pub program_status: bool,
    pub viewport_attach: bool,
    pub multi_client: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ObserveFeatures {
    pub pane_colors: bool,
    pub glyph_state: bool,
    pub glyph_render: bool,
    pub program_status: bool,
    pub replay_end: bool,
    pub viewport_attach: bool,
    pub multi_client: bool,
    pub since_seq: Option<u64>,
}

/// The launch half of [`DaemonPane::spawn`]: working directory, pty size and
/// shell selection. Provenance (`owner`, `workspace`) and replay seeding
/// (`restore`) stay separate spawn parameters.
pub struct PaneSpawnSpec {
    pub cwd: Option<PathBuf>,
    pub size: WinSize,
    pub shell: Option<ShellSpec>,
}

/// The PTY halves one pane reader thread owns: bytes arriving from the pane,
/// and the shared writer query replies go back out on.
#[cfg_attr(not(test), allow(dead_code))]
struct ReaderEnds {
    reader: Box<dyn Read + Send>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
}

/// Out-of-band frames remain interleaved with plain output so placements
/// reach the consumer at the same cursor position as in the PTY stream.
enum GraphicsFrame {
    Output(Vec<u8>),
    Graphics(crate::daemon::protocol::GraphicsPacket),
    TransportFull,
    ClipboardWrite(Vec<u8>),
}

fn append_graphics_effects(
    effects: Vec<GraphicsEffect>,
    pass: &mut Vec<u8>,
    frames: &mut Vec<GraphicsFrame>,
    writer: &Arc<Mutex<Box<dyn Write + Send>>>,
) {
    for effect in effects {
        match effect {
            GraphicsEffect::Update(update) => {
                frames.push(
                    update
                        .encode_packet()
                        .map_or(GraphicsFrame::TransportFull, GraphicsFrame::Graphics),
                );
            }
            GraphicsEffect::Frame(packet) => frames.push(GraphicsFrame::Graphics(packet)),
            GraphicsEffect::Reply(reply) => write_graphics_reply(writer, &reply),
            GraphicsEffect::Output(bytes) => {
                pass.extend_from_slice(&bytes);
                frames.push(GraphicsFrame::Output(bytes));
            }
        }
    }
}

fn write_graphics_reply(writer: &Arc<Mutex<Box<dyn Write + Send>>>, reply: &[u8]) {
    if let Ok(mut writer) = writer.lock() {
        let _ = writer.write_all(reply);
        let _ = writer.flush();
    }
}

/// A live pane, reduced to what survives an `exec` plus what has to be written
/// down because it does not.
///
/// The descriptor number and the child pid are the half the kernel keeps for
/// us. Everything else here was in memory, and memory is exactly what `exec`
/// replaces — so a pane's screen, its cwd, its prompt state and its agent are
/// carried across by hand or not at all. See `daemon::handoff`.
#[cfg(unix)]
pub struct Carried {
    pub id: u64,
    pub owner: Option<String>,
    pub master_fd: std::os::fd::RawFd,
    pub child_pid: u32,
    pub integration_dir: Option<PathBuf>,
    pub size: WinSize,
    pub ring: Vec<crate::daemon::scrollback::Segment>,
    pub cwd: Option<PathBuf>,
    pub osc_title: Option<String>,
    /// What the pane is running. Nothing on the other side of the exec can work
    /// it out again — the command line belongs to a child this image never
    /// spawned — so a handoff that dropped it would leave the tree naming no
    /// shell for a pane that plainly has one.
    pub shell_spec: Option<ShellSpec>,
    pub shell_active: bool,
    pub at_prompt: bool,
    pub last_exit: Option<i32>,
    pub remote: Option<RemoteContext>,
    pub agent: Option<crate::core::cli_agent::CLIAgent>,
    pub agent_argv: Option<Vec<String>>,
    pub agent_session: Option<crate::core::cli_agent::AgentSessionState>,
    pub progress: Option<crate::daemon::protocol::PaneProgress>,
    /// The modes the ring dropped off its front, as bytes that switch them
    /// back on. A program sets them once at startup, so after an `exec` a
    /// long-running TUI would otherwise lose its alternate screen, mouse, 2031
    /// and kitty keyboard flags for good.
    pub head_modes: Option<Vec<u8>>,
    /// Program-selected colours from the same live session. The ring can have
    /// trimmed the OSC that set them, so the new image needs the decoded layer
    /// explicitly; it is never written to disk.
    pub colors: Option<Vec<(u16, [u8; 3])>>,
    /// The accepted Glyph glossary as an encoded `GlyphFrame`. The ring may
    /// have trimmed the registration bodies, and the new image must not claim
    /// state an old handoff format never carried; this is the explicit carry.
    pub glyphs: Option<Vec<u8>>,
    /// The validated program-status store for this same live session. It keeps
    /// the session lifetime id, the monotonic counters, explicit payload and
    /// per-record recency across `exec`; it is never part of the machine tree,
    /// config or on-disk scrollback.
    pub program: Option<crate::core::program_status::ProgramStatusStore>,
}

/// The screen a restored pane opens with.
///
/// `segments` is what some earlier pane — the one this one replaces after a
/// daemon died without handing off — last had on it. `banner` is the sentence
/// that says so, supplied by the client because the daemon has no locale of its
/// own. Both are decoration over a shell that is unambiguously new: nothing
/// here revives a process.
pub struct Restore {
    pub segments: Vec<crate::daemon::scrollback::Segment>,
    pub banner: Option<String>,
    /// The pane's last OSC title, carried beside the bytes rather than in them:
    /// the OSC that set it was usually emitted screens ago and trimmed out of
    /// the capped snapshot, so replaying the segments alone brings the screen
    /// back under the default name.
    pub title: Option<String>,
}

fn initial_screen(
    size: WinSize,
    restore: Option<Restore>,
    scroll_away: bool,
) -> (ReplayRing, Option<String>) {
    let Some(restore) = restore else {
        return (ReplayRing::new(size), None);
    };
    let mut ring = ReplayRing::seeded(restore.segments, size);
    if let Some(title) = restore.title.as_deref() {
        ring.append(&retitle(title));
    }
    ring.append(&restore_preamble_for(
        restore.banner.as_deref(),
        scroll_away,
    ));
    (ring, restore.title)
}

/// The OSC that puts a restored pane's title back.
///
/// BEL-terminated rather than ST so the sequence contains no ESC of its own,
/// and the title is stripped of control bytes — a BEL or ESC inside it would
/// end the sequence early and leak the rest into the terminal as input.
pub fn retitle(title: &str) -> Vec<u8> {
    let mut out = b"\x1b]0;".to_vec();
    out.extend(
        title
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
            .as_bytes(),
    );
    out.push(0x07);
    out
}

/// The bytes that separate restored output from the new shell's own.
///
/// The resets are not cosmetic. A snapshot is trimmed at the front, so it can
/// begin in the middle of anything: an SGR run whose reset was cut, a hidden
/// cursor, a disabled autowrap, an alternate screen whose `?1049h` survived but
/// whose `?1049l` never came because the daemon died while `vim` was open.
/// Replaying that leaves the emulator in a state the incoming shell did not ask
/// for and cannot see. Leaving the alternate screen also does the useful thing
/// in the common case: the primary buffer still holds the pre-`vim` scrollback
/// from earlier in the same snapshot.
///
/// The same argument reaches further than the four resets it started with, and
/// [`INPUT_MODE_RESETS`] is the rest of it: a snapshot that ends inside a
/// full-screen program replays that program's `?1002h` and nothing to undo it,
/// and the emulator then reports every pointer move into a shell that never
/// asked (#850).
///
/// On Windows it ends by scrolling the restored screen out of the viewport
/// ([`SCROLL_RESTORED_AWAY`]), which is a correctness requirement rather than a
/// matter of taste — see that constant.
pub fn restore_preamble(banner: Option<&str>) -> Vec<u8> {
    restore_preamble_for(banner, cfg!(windows))
}

/// Variant of [`restore_preamble`] with explicit `scroll_away` control: local
/// Windows ConPTY panes must push restored output into scrollback so conhost's
/// absolute cursor addressing starts at `(0, 0)`, whereas native SSH panes
/// bridge a remote PTY directly and keep the restored screen visible right
/// above the separator banner.
pub fn restore_preamble_for(banner: Option<&str>, scroll_away: bool) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"\x1b[?1049l\x1b[?25h\x1b[?7h\x1b[0m");
    out.extend_from_slice(INPUT_MODE_RESETS);
    if let Some(banner) = banner.map(str::trim).filter(|b| !b.is_empty()) {
        out.extend_from_slice(b"\r\n\x1b[2m\xe2\x94\x80\xe2\x94\x80 ");
        // A newline inside the banner would be a client writing multiple lines
        // through a one-line hole; the rest of the sequence assumes one line.
        out.extend_from_slice(banner.replace(['\r', '\n'], " ").as_bytes());
        out.extend_from_slice(b" \xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n");
    }
    if scroll_away {
        out.extend_from_slice(SCROLL_RESTORED_AWAY);
    }
    out
}

/// Turn off every mode that makes a terminal *send* bytes on its own, or encode
/// keys in a way the incoming shell cannot read.
///
/// A restored pane is a snapshot of a dead process replayed at a brand-new
/// shell. The process that switched these on was killed by a hangup with no
/// grace period, so it never emitted its own `l` counterparts, and the snapshot
/// was photographed before it could have anyway. What is left is a byte stream
/// whose last word on mouse reporting is "on", replayed verbatim into an
/// emulator that obeys it: the pointer crossing the pane types SGR reports into
/// the shell's line, and the line grows for as long as the pointer is there
/// (#850).
///
/// Unconditional on purpose. The state to land in is not "whatever the dead
/// program had" but a constant — the new shell asked for none of these, and it
/// is not running yet, so there is nothing here to preserve. Switching off a
/// mode that is already off is a no-op in every emulator, which makes the blunt
/// version the one that cannot fail: a fold over the snapshot's bytes that
/// misreads one sequence leaves the mode on and the bug exactly as it is today.
///
/// - `9`/`1000`/`1002`/`1003` are the mouse reporting level, `1005`/`1006`/
///   `1015`/`1016` its encodings. Our own emulator knows `1000`, `1002`, `1003`,
///   `1005` and `1006` and ignores the rest; `9`, `1015` and `1016` are here for
///   the terminals downstream of a CLI consumer replaying the same ring, which
///   do know them.
/// - `1004` is focus reporting — the other mode that makes the terminal write
///   into the pty unprompted, on every window activation. `2031` is the same
///   for a theme change.
/// - `2004` is bracketed paste: a paste into a shell that does not know the
///   protocol arrives with `ESC[200~` typed around it.
/// - `1` is DECCKM, which sends the arrow keys as `ESC O A` instead of `ESC[A`.
/// - `CSI = 0 ; 1 u` clears only effective kitty keyboard flags. Both retained
///   stacks are retired by the new shell's owned completion/prompt boundary;
///   the reader and shared `TerminalModes` perform that reset without an
///   emulator dependency patch.
///
/// Deliberately absent: `1007` (alternate scroll), which this emulator has *on*
/// by default, so clearing it would walk away from the default rather than back
/// to it; and `2026` (synchronised update), which the client's processor closes
/// out itself the moment a replayed frame ends inside one.
pub const INPUT_MODE_RESETS: &[u8] = b"\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\
\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?1016l\x1b[?1004l\x1b[?2031l\x1b[?2004l\x1b[?1l\x1b[=0;1u";

/// Push the restored screen into the client's scrollback and put the cursor
/// back at the top-left, so the incoming shell starts on a blank viewport.
///
/// A pty on unix hands the terminal a stream; a ConPTY hands it a *rendering of
/// a screen buffer it owns*. That buffer starts blank with its cursor at the
/// top-left, and conhost addresses it absolutely: PSReadLine redrawing the line
/// being typed emits `ESC[6;20H`, meaning row 6 of conhost's buffer, and every
/// frame conhost paints is positioned the same way. Those row numbers are only
/// correct if the client's viewport is conhost's buffer, row for row.
///
/// Restored output breaks exactly that. It is output conhost never produced and
/// knows nothing about, so leaving it on screen puts the shell's first prompt
/// some rows below where conhost believes it is, and the first keystroke
/// repaints the input line *over the restored text* — the prompt stops
/// responding and the old screen fills with fragments of what is being typed.
/// Nothing the client can do fixes that after the fact: the offset is not a
/// constant (the screen scrolls) and it would have to be unpicked from every
/// absolute address in the stream.
///
/// So the restored screen goes where it can be kept without claiming a row:
/// `ESC[2J` on the primary screen scrolls the viewport into history rather than
/// erasing it, so it is a scroll away, and `ESC[H` leaves the cursor where a
/// fresh ConPTY expects to find it.
///
/// Not done on unix, where the shell positions itself relatively and the
/// restored screen can simply stay where the user can see it.
pub const SCROLL_RESTORED_AWAY: &[u8] = b"\x1b[2J\x1b[H";

impl DaemonPane {
    /// Desktop source/decoded reservations constrain future admission. A
    /// smaller consumer must not attach by silently losing accepted content.
    pub fn set_graphics_capacity(&self, encoded: u64, decoded: u64) -> bool {
        let mut state = self.state.lock().unwrap();
        let PaneState {
            subscriptions,
            graphics,
            ..
        } = &mut *state;
        subscriptions.set_graphics_capacity(graphics, encoded, decoded)
    }

    pub fn graphics_admission_broker(&self) -> Arc<GraphicsAdmissionBroker> {
        self.state.lock().unwrap().subscriptions.admission().clone()
    }

    pub(crate) fn graphics_viewport(
        &self,
        endpoint: u64,
        owner: &std::sync::Weak<Sender<DaemonMsg>>,
        viewport: super::protocol::GraphicsViewport,
    ) {
        let mut state = self.state.lock().unwrap();
        let Some(sender) = owner.upgrade() else {
            return;
        };
        let attached = state.subscriptions.contains(&sender);
        if attached && let Some(graphics) = &mut state.graphics {
            graphics.set_viewport(endpoint, owner.clone(), viewport);
        }
    }

    pub(crate) fn remove_graphics_viewport(&self, endpoint: u64) {
        if let Some(graphics) = &mut self.state.lock().unwrap().graphics {
            graphics.remove_viewport(endpoint);
        }
    }

    pub(crate) fn pressure_graphics(&self, key: u64) -> bool {
        let mut state = self.state.lock().unwrap();
        let (reclaimed, effects) = state
            .graphics
            .as_mut()
            .map(|graphics| graphics.pressure_resource(key))
            .unwrap_or_default();
        publish_graphics_effects(&mut state, effects, &self.gate);
        reclaimed
    }

    pub fn prepare_graphics_replay(
        &self,
        endpoint: u64,
    ) -> Result<Option<GraphicsReplayAdmission>, String> {
        let (broker, resources, work) = {
            let mut state = self.state.lock().unwrap();
            let PaneState {
                subscriptions,
                graphics,
                ..
            } = &mut *state;
            let (resources, work) = subscriptions.replay_offers(graphics, &self.gate)?;
            (subscriptions.admission().clone(), resources, work)
        };
        GraphicsReplayAdmission::prepare(endpoint, broker, resources, work, |resources| {
            self.state
                .lock()
                .unwrap()
                .graphics
                .as_ref()
                .map_or(resources.is_empty(), |graphics| {
                    graphics.matches_offers(resources)
                })
        })
    }

    pub fn attach_admitted_with_colors_and_glyphs(
        &self,
        subscriber: Arc<Sender<DaemonMsg>>,
        allow_clipboard: bool,
        admission: GraphicsReplayAdmission,
        pane_colors: bool,
        glyph_state: bool,
        glyph_render: bool,
    ) -> Result<Option<u64>, String> {
        self.attach_admitted_with_colors_glyphs_and_program(
            subscriber,
            admission,
            AttachFeatures {
                allow_remote_clipboard_write: allow_clipboard,
                pane_colors,
                glyph_state,
                glyph_render,
                program_status: false,
                viewport_attach: false,
                multi_client: false,
            },
        )
    }

    pub fn attach_admitted_with_colors_glyphs_and_program(
        &self,
        subscriber: Arc<Sender<DaemonMsg>>,
        admission: GraphicsReplayAdmission,
        features: AttachFeatures,
    ) -> Result<Option<u64>, String> {
        self.attach_admitted_with_conn(subscriber, None, admission, features)
            .map(|res| res.map(|(epoch, _)| epoch))
    }

    pub fn attach_admitted_with_conn(
        &self,
        subscriber: Arc<Sender<DaemonMsg>>,
        owned_gate: Option<Arc<OutputGate>>,
        admission: GraphicsReplayAdmission,
        features: AttachFeatures,
    ) -> Result<Option<(u64, u64)>, String> {
        hydrate_reclaimed_ring(&self.state);
        let foreground = self.backend.foreground_command_running();
        let mut state = self.state.lock().unwrap();
        // A query is bound to the controller that received it; a replacement
        // controller starts with no answers owed to the previous one.
        state.glyph_queries.clear();
        let (subscriptions, graphics, replay) = state.subscription_parts();
        let epoch = subscriptions.attach_admitted(
            replay,
            graphics,
            ControllerAttach {
                subscriber,
                gate: &self.gate,
                owned_gate,
                allow_clipboard: features.allow_remote_clipboard_write,
            },
            admission,
            SubscriberCaps {
                foreground,
                colors: features.pane_colors,
                glyphs: features.glyph_state,
                glyph_render: features.glyph_render,
                program: features.program_status,
                replay_end: false,
                viewport_attach: features.viewport_attach,
                multi_client: features.multi_client,
                since_seq: None,
            },
        )?;
        Ok(epoch.map(|e| (e, subscriptions.last_conn_id())))
    }

    /// Attach a read-only observer whose retained-content replay was already
    /// admitted; it shares the controller's projection credentials but never
    /// becomes a coverage answerer.
    pub fn observe_admitted_with_colors_and_glyphs(
        &self,
        subscriber: Arc<Sender<DaemonMsg>>,
        gate: Arc<OutputGate>,
        admission: GraphicsReplayAdmission,
        pane_colors: bool,
        glyph_state: bool,
    ) -> Result<Option<u64>, String> {
        self.observe_admitted_with_features(
            subscriber,
            gate,
            admission,
            ObserveFeatures {
                pane_colors,
                glyph_state,
                ..ObserveFeatures::default()
            },
        )
    }

    pub fn observe_admitted_with_features(
        &self,
        subscriber: Arc<Sender<DaemonMsg>>,
        gate: Arc<OutputGate>,
        admission: GraphicsReplayAdmission,
        features: ObserveFeatures,
    ) -> Result<Option<u64>, String> {
        self.observe_admitted_with_conn(subscriber, gate, admission, features)
            .map(|res| res.map(|(id, _)| id))
    }

    pub fn observe_admitted_with_conn(
        &self,
        subscriber: Arc<Sender<DaemonMsg>>,
        gate: Arc<OutputGate>,
        admission: GraphicsReplayAdmission,
        features: ObserveFeatures,
    ) -> Result<Option<(u64, u64)>, String> {
        hydrate_reclaimed_ring(&self.state);
        let foreground = self.backend.foreground_command_running();
        let mut state = self.state.lock().unwrap();
        let (subscriptions, graphics, replay) = state.subscription_parts();
        let id = subscriptions.observe_admitted(
            replay,
            graphics,
            ObserverAttach { subscriber, gate },
            &self.gate,
            admission,
            SubscriberCaps {
                foreground,
                colors: features.pane_colors,
                glyphs: features.glyph_state,
                glyph_render: features.glyph_render,
                program: features.program_status,
                replay_end: features.replay_end,
                viewport_attach: features.viewport_attach,
                multi_client: features.multi_client,
                since_seq: features.since_seq,
            },
        )?;
        Ok(id.map(|id| (id, subscriptions.last_conn_id())))
    }

    pub fn spawn(
        id: u64,
        spec: PaneSpawnSpec,
        owner: Option<String>,
        workspace: Option<String>,
        restore: Option<Restore>,
        allow_remote_clipboard_write: bool,
        on_dead: impl FnOnce() + Send + 'static,
    ) -> anyhow::Result<Arc<Self>> {
        Self::spawn_with_resume(
            id,
            spec,
            owner,
            workspace,
            restore,
            crate::daemon::resume::RestoreResumePlan::NormalShell,
            allow_remote_clipboard_write,
            on_dead,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_with_resume(
        id: u64,
        spec: PaneSpawnSpec,
        owner: Option<String>,
        workspace: Option<String>,
        mut restore: Option<Restore>,
        resume_plan: crate::daemon::resume::RestoreResumePlan,
        allow_remote_clipboard_write: bool,
        on_dead: impl FnOnce() + Send + 'static,
    ) -> anyhow::Result<Arc<Self>> {
        let resume_token = crate::core::program_resume::PaneResumeToken::new_random();
        let mut fallback_notice: Option<String> = None;

        let (parts, spawn) = match resume_plan {
            crate::daemon::resume::RestoreResumePlan::Execute(exec) => {
                let resume_cfg = build_resume_spawn_config(
                    id,
                    &exec,
                    workspace.as_deref(),
                    resume_token.as_str(),
                );
                let launched = resume_cfg.and_then(|cfg| {
                    let pty = PtyLaunch::open(spec.size)?;
                    let parts = pty.spawn(id, cfg.cmd, None)?;
                    Ok((
                        parts,
                        launch::SpawnConfig {
                            cmd: portable_pty::CommandBuilder::new(&exec.program),
                            initial_cwd: cfg.initial_cwd,
                            integration_dir: None,
                            remote: None,
                            shell: None,
                        },
                    ))
                });
                match launched {
                    Ok(ok) => ok,
                    Err(err) => {
                        let reason = crate::core::program_resume::ResumeRefusal::LaunchFailed {
                            program: exec.program.clone(),
                            reason: err.to_string(),
                        }
                        .to_string();
                        log::warn!("pane {id} {reason}; falling back to shell");
                        fallback_notice =
                            Some(format!("Program resume failed: {reason} — starting shell"));
                        let pty = PtyLaunch::open(spec.size)?;
                        let spawn = build_spawn_config(
                            id,
                            spec.cwd,
                            spec.shell,
                            workspace.as_deref(),
                            Some(resume_token.as_str()),
                        )?;
                        let parts = pty.spawn(id, spawn.cmd, spawn.integration_dir)?;
                        (
                            parts,
                            launch::SpawnConfig {
                                cmd: portable_pty::CommandBuilder::new(""),
                                initial_cwd: spawn.initial_cwd,
                                integration_dir: None,
                                remote: spawn.remote,
                                shell: spawn.shell,
                            },
                        )
                    }
                }
            }
            crate::daemon::resume::RestoreResumePlan::FallbackWithReason(reason) => {
                fallback_notice =
                    Some(format!("Program resume skipped: {reason} — starting shell"));
                let pty = PtyLaunch::open(spec.size)?;
                let spawn = build_spawn_config(
                    id,
                    spec.cwd,
                    spec.shell,
                    workspace.as_deref(),
                    Some(resume_token.as_str()),
                )?;
                let parts = pty.spawn(id, spawn.cmd, spawn.integration_dir)?;
                (
                    parts,
                    launch::SpawnConfig {
                        cmd: portable_pty::CommandBuilder::new(""),
                        initial_cwd: spawn.initial_cwd,
                        integration_dir: None,
                        remote: spawn.remote,
                        shell: spawn.shell,
                    },
                )
            }
            crate::daemon::resume::RestoreResumePlan::NormalShell => {
                let pty = PtyLaunch::open(spec.size)?;
                let spawn = build_spawn_config(
                    id,
                    spec.cwd,
                    spec.shell,
                    workspace.as_deref(),
                    Some(resume_token.as_str()),
                )?;
                let parts = pty.spawn(id, spawn.cmd, spawn.integration_dir)?;
                (
                    parts,
                    launch::SpawnConfig {
                        cmd: portable_pty::CommandBuilder::new(""),
                        initial_cwd: spawn.initial_cwd,
                        integration_dir: None,
                        remote: spawn.remote,
                        shell: spawn.shell,
                    },
                )
            }
        };

        if let Some(notice) = fallback_notice {
            match &mut restore {
                Some(existing) => {
                    existing.banner = Some(match existing.banner.take() {
                        Some(prev) if !prev.trim().is_empty() => format!("{prev} · {notice}"),
                        _ => notice,
                    });
                }
                None => {
                    restore = Some(Restore {
                        segments: Vec::new(),
                        banner: Some(notice),
                        title: None,
                    });
                }
            }
        }

        let shell_pid = parts.shell_pid();
        let (ring, restored_title) = initial_screen(spec.size, restore, cfg!(windows));

        Ok(Self::over_pty(
            parts,
            PaneState {
                id,
                ring,
                graphics: Some(
                    GraphicsState::with_resize_mode(
                        spec.size,
                        if cfg!(windows) {
                            crate::core::terminal_resize::ResizeMode::LocalConpty
                        } else {
                            crate::core::terminal_resize::ResizeMode::Raw
                        },
                    )
                    .with_program_status(),
                ),
                glyphs: None,
                glyph_queries: PendingQueries::default(),
                next_glyph_token: 0,
                glyph_reset_epoch: 0,
                subscriptions: Subscriptions::new(allow_remote_clipboard_write, None),
                facts: PaneFacts::new(
                    spawn.initial_cwd,
                    restored_title,
                    spawn.shell.clone(),
                    spawn.remote.clone(),
                ),
                program: crate::core::program_status::ProgramStatusStore::new(),
                pending_prompt_signals: 0,
                resume_token: Some(resume_token),
                last_resume_ts: None,
                resume_diagnostic: crate::core::program_resume::ResumeDiagnostic::default(),
                shell_pid,
                ssh_phase: None,
                modes: TerminalModes::default(),
                alive: true,
                exit_code: None,
                last_redraw_nudge: None,
                last_saved_mark: None,
            },
            owner,
            on_dead,
        ))
    }

    /// Wire a pty, a child and a starting state into a running pane.
    ///
    /// Shared by the two ways a pty-backed pane comes to exist — one that opens
    /// a pty and starts a shell in it, and one that inherits both from the
    /// image it replaced. Everything below this line is identical for them, and
    /// it is the part where getting it subtly wrong shows up as a pane that
    /// never reports its death or never sees its own output.
    fn over_pty(
        parts: PtyParts,
        state: PaneState,
        owner: Option<String>,
        on_dead: impl FnOnce() + Send + 'static,
    ) -> Arc<Self> {
        let (backend, reader_handle, writer) = parts.connect();

        let id = state.id;
        let state = Arc::new(Mutex::new(state));
        let shutting_down = Arc::new(AtomicBool::new(false));
        let gate = Arc::new(OutputGate::new());

        let reader_ctrl = ReaderControl::new();
        let pane = Arc::new(Self {
            id,
            owner,
            backend,
            writer: writer.clone(),
            shutting_down: shutting_down.clone(),
            gate: gate.clone(),
            state: state.clone(),
            reader_ctrl: reader_ctrl.clone(),
            broker: None,
        });

        let death = Arc::new(DeathReporter::new(on_dead));
        pane.backend.monitor_exit(&state, &shutting_down, &death);
        let (foreground_running, probes) = pane.backend.reader_probes();
        let reader = Self::spawn_managed_reader(
            state,
            shutting_down,
            gate,
            reader_handle,
            writer.clone(),
            foreground_running,
            probes,
            death,
            Some(reader_ctrl.clone()),
        );
        reader_ctrl.state.lock().unwrap().phase = ReaderPhase::Active(Some(reader));

        pane
    }

    /// Reduce a live pane to what can be handed to another program image.
    ///
    /// Nothing is taken: the descriptor number is copied out, not the
    /// descriptor, and the pane keeps serving exactly as before. That is what
    /// lets the caller stage a whole handoff and then abandon it — an `exec`
    /// that fails costs a log line, not a machine's worth of shells.
    ///
    /// `None` for a native-SSH pane. Its session lives in this process's
    /// memory, not in a descriptor, and no amount of copying descriptor numbers
    /// would let the new image speak on the wire the old one had encrypted.
    #[cfg(unix)]
    pub fn carry(&self) -> Option<crate::daemon::pane::Carried> {
        let (master_fd, child_pid, integration_dir) = self.backend.carry()?;
        hydrate_reclaimed_ring(&self.state);
        let st = self.state.lock().unwrap();
        Some(
            st.facts.write_carried(Carried {
                id: self.id,
                owner: self.owner.clone(),
                master_fd,
                child_pid,
                integration_dir,
                size: st.ring.tail_size(),
                ring: st.ring.snapshot(),
                cwd: None,
                osc_title: None,
                shell_spec: None,
                shell_active: false,
                at_prompt: false,
                last_exit: None,
                remote: None,
                agent: None,
                agent_argv: None,
                agent_session: None,
                progress: None,
                head_modes: st.ring.head_restore_bytes(),
                colors: st
                    .graphics
                    .as_ref()
                    .map(|graphics| graphics.colors().sparse()),
                glyphs: st.glyphs.as_ref().map(|glyphs| glyphs.frame().encode()),
                program: Some(st.program.clone()),
            }),
        )
    }

    /// Rebuild a pane around a pty this process already holds.
    ///
    /// The descriptor and the child pid came through an `exec`, so both are
    /// still ours in the only sense that matters: the kernel still has us down
    /// as the pty's owner and the shell's parent. What is gone is everything
    /// that was in memory, which is why the ring and the pane's status come
    /// back from the handoff blob rather than from the shell.
    #[cfg(unix)]
    pub fn adopt(
        mut carried: crate::daemon::pane::Carried,
        on_dead: impl FnOnce() + Send + 'static,
    ) -> anyhow::Result<Arc<Self>> {
        let (parts, size) = PtyParts::adopt(&mut carried)?;
        let shell_pid = parts.shell_pid();
        let facts = PaneFacts::from_carried(&mut carried);

        let (mut ring, modes) =
            ReplayRing::adopted(carried.ring, size, carried.head_modes.as_deref());
        // Not a restore banner: nothing was lost, so there is nothing to
        // announce and nothing to reset. The shell below these bytes is the
        // same shell that wrote them.
        ring.resize(size);

        let mut graphics = GraphicsState::new(size).with_program_status();
        if let Some(colors) = carried.colors.as_deref() {
            graphics.restore_colors(crate::core::pane_colors::PaneColors::from_sparse(
                colors.iter().copied(),
            ));
        }
        let glyph_reset_epoch = modes.resets();
        let carried_glyphs = carried.glyphs.is_some();
        let carried_program = carried.program.take();
        if let Some(program) = carried_program.as_ref() {
            graphics.restore_program_status_gate(program);
        }
        let glyphs = carried.glyphs.take().and_then(|bytes| {
            let frame = crate::core::glyph_protocol::GlyphFrame::decode(&bytes)?;
            GlyphSession::from_frame(frame)
        });
        if carried_glyphs && glyphs.is_none() {
            log::warn!(
                "pane {}: the handoff glyph glossary was unreadable; keeping its text only",
                carried.id
            );
        }

        Ok(Self::over_pty(
            parts,
            PaneState {
                id: carried.id,
                ring,
                graphics: Some(graphics),
                glyphs,
                glyph_queries: PendingQueries::default(),
                next_glyph_token: 0,
                glyph_reset_epoch,
                subscriptions: Subscriptions::new(false, None),
                facts,
                program: carried_program.unwrap_or_default(),
                pending_prompt_signals: 0,
                resume_token: None,
                last_resume_ts: None,
                resume_diagnostic: crate::core::program_resume::ResumeDiagnostic::default(),
                shell_pid,
                ssh_phase: None,
                modes,
                alive: true,
                exit_code: None,
                last_redraw_nudge: None,
                last_saved_mark: None,
            },
            carried.owner,
            on_dead,
        ))
    }

    /// A pane bridged to a shell channel on `spec`'s host.
    ///
    /// `remote_start_dir` is a directory on that host for the shell to start
    /// in. The pane's own `cwd` is deliberately left unknown until the far
    /// shell reports one: the `cd` that takes it there can quietly fail, and a
    /// guess recorded now would be persisted as fact.
    pub fn spawn_native_ssh(
        id: u64,
        size: WinSize,
        spec: Box<NativeSshSpec>,
        remote_start_dir: Option<String>,
        restore: Option<Restore>,
        on_dead: impl FnOnce() + Send + 'static,
    ) -> anyhow::Result<Arc<Self>> {
        let allow_remote_clipboard_write = spec.remote_clipboard_write;
        let bridge = crate::daemon::ssh::session::make_bridge();
        let reader_handle = idle_wake::PaneStream::Ssh(bridge.reader);
        let writer: Arc<Mutex<Box<dyn Write + Send>>> =
            Arc::new(Mutex::new(Box::new(bridge.writer)));
        // The connect task fills this once authenticated; the pane exposes it to
        // WS4/WS5 via `ssh_connection()`.
        let connection: crate::daemon::ssh::SharedConnection = Arc::new(Mutex::new(Weak::new()));

        let target = spec
            .display_name
            .clone()
            .unwrap_or_else(|| format!("{}@{}", spec.user, spec.host));
        let remote = RemoteContext {
            kind: RemoteKind::NativeSsh,
            argv: Vec::new(),
            target,
        };
        let (ring, restored_title) = initial_screen(size, restore, false);

        let state = Arc::new(Mutex::new(PaneState {
            id,
            ring,
            graphics: Some(GraphicsState::new(size).with_program_status()),
            glyphs: None,
            glyph_queries: PendingQueries::default(),
            next_glyph_token: 0,
            glyph_reset_epoch: 0,
            subscriptions: Subscriptions::new(
                allow_remote_clipboard_write,
                Some(allow_remote_clipboard_write),
            ),
            facts: PaneFacts::new(None, restored_title, None, Some(remote)),
            program: crate::core::program_status::ProgramStatusStore::new(),
            pending_prompt_signals: 0,
            resume_token: None,
            last_resume_ts: None,
            resume_diagnostic: crate::core::program_resume::ResumeDiagnostic::default(),
            shell_pid: None,
            ssh_phase: None,
            modes: TerminalModes::default(),
            alive: true,
            exit_code: None,
            last_redraw_nudge: None,
            last_saved_mark: None,
        }));
        let shutting_down = Arc::new(AtomicBool::new(false));
        let gate = Arc::new(OutputGate::new());

        let broker = {
            let state = state.clone();
            crate::daemon::ssh::PromptBroker::new(Box::new(move |msg: DaemonMsg| {
                let mut st = state.lock().unwrap();
                if let DaemonMsg::SshStatus { phase } = &msg {
                    st.ssh_phase = Some(phase.clone());
                }
                st.subscriptions.tell_controller(msg)
            }))
        };

        let reader_ctrl = ReaderControl::new();
        let pane = Arc::new(Self {
            id,
            owner: None,
            backend: PaneBackend::native_ssh(bridge.handle, connection.clone()),
            writer: writer.clone(),
            shutting_down: shutting_down.clone(),
            gate: gate.clone(),
            state: state.clone(),
            reader_ctrl: reader_ctrl.clone(),
            broker: Some(broker.clone()),
        });

        let exit_code = bridge.exit_code.clone();
        let death = Arc::new(DeathReporter::new(on_dead));
        death.probe_exit_code(move || *exit_code.lock().unwrap());

        let reader = Self::spawn_managed_reader(
            state,
            shutting_down,
            gate,
            reader_handle,
            writer.clone(),
            || false,
            ForegroundProbes {
                group: Box::new(|| None),
                remote: Box::new(|| None),
                agent: Box::new(|| facts::AgentProbe::Unavailable),
                cwd: Box::new(|| None),
                local_group: crate::daemon::procinfo::foreground_group_is_local,
            },
            death,
            Some(reader_ctrl.clone()),
        );
        reader_ctrl.state.lock().unwrap().phase = ReaderPhase::Active(Some(reader));

        crate::daemon::ssh::SshManager::global().spawn_native_session(
            id,
            spec,
            remote_start_dir,
            size,
            broker,
            bridge.data_tx,
            bridge.cmd_rx,
            bridge.exit_code,
            connection,
        );

        Ok(pane)
    }

    pub fn deliver_auth_response(&self, request_id: u64, response: AuthResponse) {
        if let Some(broker) = &self.broker {
            broker.deliver(request_id, response);
        }
    }

    pub fn ssh_connection(&self) -> Option<Arc<crate::daemon::ssh::SshConnection>> {
        self.backend.ssh_connection()
    }
}

/// Single shared daemon-wide graphics timeline & eviction publisher.
/// Replaces the previous one-thread-per-pane `lyrel-graphics-timeline` worker so
/// idle panes hold zero dedicated timeline threads.
struct GraphicsTimelineHub {
    panes: Arc<Mutex<std::collections::HashMap<u64, (Weak<Mutex<PaneState>>, Arc<OutputGate>)>>>,
    tx: Sender<u64>,
}

impl GraphicsTimelineHub {
    fn global() -> &'static Self {
        static HUB: std::sync::OnceLock<GraphicsTimelineHub> = std::sync::OnceLock::new();
        HUB.get_or_init(|| {
            let panes: Arc<
                Mutex<std::collections::HashMap<u64, (Weak<Mutex<PaneState>>, Arc<OutputGate>)>>,
            > = Arc::new(Mutex::new(std::collections::HashMap::new()));
            let (tx, rx) = std::sync::mpsc::channel::<u64>();
            let worker_panes = panes.clone();
            std::thread::Builder::new()
                .name("lyrel-graphics-timeline".into())
                .spawn(move || {
                    let mut deadlines: std::collections::HashMap<u64, std::time::Instant> =
                        std::collections::HashMap::new();
                    let process_pane = |pane_id: u64,
                                        deadlines: &mut std::collections::HashMap<
                        u64,
                        std::time::Instant,
                    >| {
                        let entry = worker_panes.lock().unwrap().get(&pane_id).cloned();
                        let Some((weak_state, gate)) = entry else {
                            deadlines.remove(&pane_id);
                            return;
                        };
                        let Some(state) = weak_state.upgrade() else {
                            worker_panes.lock().unwrap().remove(&pane_id);
                            deadlines.remove(&pane_id);
                            return;
                        };
                        let mut st = state.lock().unwrap();
                        let effects = st
                            .graphics
                            .as_mut()
                            .map(|graphics| {
                                let mut effects = graphics.drain_evictions();
                                effects.extend(graphics.advance_playback());
                                effects
                            })
                            .unwrap_or_default();
                        publish_graphics_effects(&mut st, effects, &gate);
                        match st.graphics.as_ref().and_then(GraphicsState::playback_delay) {
                            Some(delay) => {
                                deadlines.insert(pane_id, std::time::Instant::now() + delay);
                            }
                            None => {
                                deadlines.remove(&pane_id);
                            }
                        }
                    };

                    loop {
                        let now = std::time::Instant::now();
                        let next_deadline = deadlines.values().copied().min();
                        let received = match next_deadline {
                            Some(deadline) => {
                                rx.recv_timeout(deadline.saturating_duration_since(now))
                            }
                            None => rx
                                .recv()
                                .map_err(|_| std::sync::mpsc::RecvTimeoutError::Disconnected),
                        };
                        match received {
                            Ok(pane_id) => {
                                process_pane(pane_id, &mut deadlines);
                                while let Ok(more_id) = rx.try_recv() {
                                    process_pane(more_id, &mut deadlines);
                                }
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                let now = std::time::Instant::now();
                                let due: Vec<u64> = deadlines
                                    .iter()
                                    .filter_map(|(&id, &at)| (at <= now).then_some(id))
                                    .collect();
                                for pane_id in due {
                                    process_pane(pane_id, &mut deadlines);
                                }
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                })
                .expect("spawn shared graphics timeline publisher");
            GraphicsTimelineHub { panes, tx }
        })
    }

    fn register(
        &self,
        pane_id: u64,
        state: Weak<Mutex<PaneState>>,
        gate: Arc<OutputGate>,
    ) -> crate::core::graphics_state::GraphicsWake {
        let mut map = self.panes.lock().unwrap();
        map.retain(|_, (weak, _)| weak.strong_count() > 0);
        map.insert(pane_id, (state, gate));
        crate::core::graphics_state::GraphicsWake::new(pane_id, self.tx.clone())
    }
}

impl DaemonPane {
    fn register_graphics_timeline(
        pane_id: u64,
        state: &Arc<Mutex<PaneState>>,
        gate: &Arc<OutputGate>,
    ) -> Option<u64> {
        let wake =
            GraphicsTimelineHub::global().register(pane_id, Arc::downgrade(state), gate.clone());
        let mut st = state.lock().unwrap();
        st.graphics.as_mut().map(|graphics| {
            graphics.set_wake(wake);
            graphics.work_owner()
        })
    }
}

struct ReaderSession {
    state: Arc<Mutex<PaneState>>,
    shutting_down: Arc<AtomicBool>,
    gate: Arc<OutputGate>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    foreground_running: Box<dyn Fn() -> bool + Send>,
    death: Arc<DeathReporter>,
    facts_reader: FactReader,
    clipboard: ClipboardSniffer,
    glyph: GlyphSniffer,
    graphics: GraphicsSniffer,
    discovery: crate::core::xtgettcap::Sniffer,
    resume: crate::daemon::resume::ResumeSniffer,
    ctrl: Option<Arc<ReaderControl>>,
}

fn respawn_from_idle(stream: idle_wake::PaneStream, session: ReaderSession) {
    let Some(ctrl) = session.ctrl.clone() else {
        return;
    };
    let mut guard = ctrl.state.lock().unwrap();
    let shutting_down = session.shutting_down.load(Ordering::SeqCst);
    let alive = session.state.lock().unwrap().alive;
    if shutting_down || !alive {
        guard.phase = ReaderPhase::Dead;
        ctrl.dead_cv.notify_all();
        drop(guard);
        session.death.report(&session.state, &session.shutting_down);
        return;
    }
    guard.wake_requested = false;
    match std::thread::Builder::new()
        .name("lyrel-daemon-pane-reader".to_string())
        .spawn(move || run_reader_session(stream, session))
    {
        Ok(handle) => {
            guard.phase = ReaderPhase::Active(Some(handle));
        }
        Err(err) => {
            log::error!("failed to respawn daemon pane reader thread: {err}");
            guard.phase = ReaderPhase::Dead;
            ctrl.dead_cv.notify_all();
        }
    }
}

fn run_reader_session(mut stream: idle_wake::PaneStream, mut session: ReaderSession) {
    crate::core::threads::promote_to_user_interactive();
    let mut buf = [0u8; 65536];

    let trace = std::env::var("LYREL_TRACE").is_ok_and(|v| !v.is_empty() && v != "0");
    let mut tr_last = std::time::Instant::now();
    let mut tr_bytes: u64 = 0;
    let mut tr_reads: u32 = 0;
    let mut tr_read_t = std::time::Duration::ZERO;
    let mut tr_disp_t = std::time::Duration::ZERO;

    loop {
        if trace && tr_last.elapsed() >= std::time::Duration::from_secs(1) {
            let _ = writeln!(
                std::io::stderr(),
                "[trace daemon] {:.1} MB/s | {} reads ({} B/read) | pty wait {:?} dispatch {:?}",
                tr_bytes as f64 / tr_last.elapsed().as_secs_f64() / 1e6,
                tr_reads,
                if tr_reads > 0 {
                    tr_bytes / tr_reads as u64
                } else {
                    0
                },
                tr_read_t,
                tr_disp_t,
            );
            tr_last = std::time::Instant::now();
            tr_bytes = 0;
            tr_reads = 0;
            tr_read_t = std::time::Duration::ZERO;
            tr_disp_t = std::time::Duration::ZERO;
        }
        let active_gate = session
            .state
            .lock()
            .unwrap()
            .subscriptions
            .active_controller_gate()
            .unwrap_or_else(|| session.gate.clone());
        active_gate.wait_below_high_water();
        let timeout = if stream.can_idle_reclaim() && session.ctrl.is_some() {
            idle_wake::idle_reclaim_timeout()
        } else {
            None
        };
        let tr0 = trace.then(std::time::Instant::now);
        match stream.read_or_idle(&mut buf, timeout) {
            Ok(idle_wake::ReadOrIdle::Eof) => break,
            Ok(idle_wake::ReadOrIdle::Idle) => {
                if session.shutting_down.load(Ordering::SeqCst)
                    || !session.state.lock().unwrap().alive
                {
                    break;
                }
                if let Err(err) = reclaim_idle_terminal_state_with(
                    &session.state,
                    crate::daemon::scrollback::save,
                ) {
                    log::warn!(
                        "pane {} idle scrollback save failed (retaining dirty state in memory): {err}",
                        session.state.lock().unwrap().id
                    );
                }
                let Some(ctrl) = session.ctrl.clone() else {
                    continue;
                };
                let park_gen = {
                    let mut guard = ctrl.state.lock().unwrap();
                    if guard.wake_requested || session.shutting_down.load(Ordering::SeqCst) {
                        guard.wake_requested = false;
                        continue;
                    }
                    guard.park_gen = guard.park_gen.wrapping_add(1);
                    let g = guard.park_gen;
                    guard.phase = ReaderPhase::Parking(g);
                    g
                };
                let pane_id = session.state.lock().unwrap().id;
                let shutting_down = session.shutting_down.clone();
                match idle_wake::park_idle(pane_id, stream, session, |s, sess| {
                    respawn_from_idle(s, sess);
                }) {
                    Ok(cancel_handle) => {
                        let cancel_now = {
                            let mut guard = ctrl.state.lock().unwrap();
                            match guard.phase {
                                ReaderPhase::Parking(g) if g == park_gen => {
                                    if guard.wake_requested || shutting_down.load(Ordering::SeqCst)
                                    {
                                        guard.phase = ReaderPhase::Waking;
                                        Some(cancel_handle)
                                    } else {
                                        guard.phase = ReaderPhase::Idle(cancel_handle);
                                        None
                                    }
                                }
                                _ => {
                                    // `on_wake` already ran and transitioned `phase`.
                                    None
                                }
                            }
                        };
                        if let Some(cancel) = cancel_now {
                            cancel.cancel();
                        }
                        // Dedicated OS reader thread exits cleanly until woken.
                        return;
                    }
                    Err((returned_stream, returned_session)) => {
                        stream = returned_stream;
                        session = returned_session;
                        let mut guard = ctrl.state.lock().unwrap();
                        if matches!(guard.phase, ReaderPhase::Parking(g) if g == park_gen) {
                            guard.phase = ReaderPhase::Active(None);
                        }
                        continue;
                    }
                }
            }
            Ok(idle_wake::ReadOrIdle::Bytes(n)) => {
                hydrate_reclaimed_ring(&session.state);
                if let Some(tr0) = tr0 {
                    tr_read_t += tr0.elapsed();
                    tr_reads += 1;
                    tr_bytes += n as u64;
                }
                let raw = &buf[..n];
                let locality = session.state.lock().unwrap().facts.locality();
                let before = session.facts_reader.before_read(locality);
                session.graphics.set_locality(before.media_locality_hint());
                let controller = {
                    let st = session.state.lock().unwrap();
                    let controller = st.subscriptions.controller_epoch();
                    session
                        .clipboard
                        .set_controller(controller, st.subscriptions.clipboard_allowed());
                    controller
                };
                let extracted = {
                    let mut media_locality =
                        || session.facts_reader.indirect_media_locality(&before);
                    graphics_reader::extract(
                        raw,
                        &mut session.resume,
                        &mut session.clipboard,
                        &mut session.glyph,
                        &mut session.graphics,
                        &mut media_locality,
                        &mut session.discovery,
                    )
                };
                let mut observation = session.facts_reader.parse(extracted.output());
                let has_mark = observation.has_prompt_mark();
                let prompt_foreground = {
                    let probe = std::cell::OnceCell::new();
                    let foreground_running = &session.foreground_running;
                    move || *probe.get_or_init(|| has_mark && foreground_running())
                };

                let tr1 = trace.then(std::time::Instant::now);
                let metadata_change = observation.take_metadata().map(|metadata| {
                    let mut st = session.state.lock().unwrap();
                    let change = st.with_facts(|facts, emit| facts.apply_output(metadata, emit));
                    (change, st.id, st.alive)
                });
                if let Some(tr1) = tr1 {
                    tr_disp_t += tr1.elapsed();
                }
                graphics_reader::consume(
                    extracted,
                    &session.state,
                    &session.gate,
                    &session.writer,
                    controller,
                    &mut session.graphics,
                );
                graphics_reader::finish_program_output(&session.state, &prompt_foreground);
                if let Some((change, pane, alive)) = metadata_change {
                    change.publish(pane, alive, session.shutting_down.load(Ordering::SeqCst));
                }
                let observation =
                    session
                        .facts_reader
                        .observe(observation, &prompt_foreground, before);
                let mut st = session.state.lock().unwrap();
                let PaneState {
                    facts,
                    subscriptions,
                    graphics: graphics_state,
                    ..
                } = &mut *st;
                let change = facts.apply_output(observation, &mut |msg| {
                    if matches!(msg, DaemonMsg::ProgramNote(_)) {
                        let len = subscriptions::gated_len(&msg);
                        subscriptions.broadcast(msg, len, &session.gate, graphics_state);
                    } else {
                        subscriptions.notify(msg, graphics_state);
                    }
                });
                session.graphics.set_local(st.facts.remote().is_none());
                let pane = st.id;
                let alive = st.alive;
                drop(st);
                change.publish(pane, alive, session.shutting_down.load(Ordering::SeqCst));
                let da1_owed =
                    detached_device_attribute_queries(&mut session.state.lock().unwrap());
                answer_device_attributes(&session.writer, da1_owed);
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    session.death.report(&session.state, &session.shutting_down);
    if let Some(ctrl) = &session.ctrl {
        let mut guard = ctrl.state.lock().unwrap();
        guard.phase = ReaderPhase::Dead;
        ctrl.dead_cv.notify_all();
    }
}

impl DaemonPane {
    #[cfg_attr(not(test), allow(dead_code))]
    fn spawn_reader(
        state: Arc<Mutex<PaneState>>,
        shutting_down: Arc<AtomicBool>,
        gate: Arc<OutputGate>,
        ends: ReaderEnds,
        foreground_running: impl Fn() -> bool + Send + 'static,
        probes: ForegroundProbes,
        death: Arc<DeathReporter>,
    ) -> JoinHandle<()> {
        let ReaderEnds { reader, writer } = ends;
        Self::spawn_managed_reader(
            state,
            shutting_down,
            gate,
            idle_wake::PaneStream::Generic(reader),
            writer,
            foreground_running,
            probes,
            death,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_managed_reader(
        state: Arc<Mutex<PaneState>>,
        shutting_down: Arc<AtomicBool>,
        gate: Arc<OutputGate>,
        stream: idle_wake::PaneStream,
        writer: Arc<Mutex<Box<dyn Write + Send>>>,
        foreground_running: impl Fn() -> bool + Send + 'static,
        probes: ForegroundProbes,
        death: Arc<DeathReporter>,
        ctrl: Option<Arc<ReaderControl>>,
    ) -> JoinHandle<()> {
        let pane_id = state.lock().unwrap().id;
        let owner = Self::register_graphics_timeline(pane_id, &state, &gate);
        let starts_local = state.lock().unwrap().facts.remote().is_none();
        let graphics = owner.map_or_else(
            || GraphicsSniffer::new_local(starts_local),
            |owner| GraphicsSniffer::new_budgeted(starts_local, owner),
        );
        let session = ReaderSession {
            state,
            shutting_down,
            gate,
            writer,
            foreground_running: Box::new(foreground_running),
            death,
            facts_reader: FactReader::new(probes),
            clipboard: ClipboardSniffer::default(),
            glyph: GlyphSniffer::new(),
            graphics,
            discovery: crate::core::xtgettcap::Sniffer::default(),
            resume: crate::daemon::resume::ResumeSniffer::new(),
            ctrl,
        };
        std::thread::Builder::new()
            .name("lyrel-daemon-pane-reader".to_string())
            .spawn(move || run_reader_session(stream, session))
            .expect("spawn daemon pane reader thread")
    }

    /// Whether this pane has released its dedicated reader thread to the shared
    /// idle wake mechanism. Answering this never wakes the pane.
    pub fn is_idle_reclaimed(&self) -> bool {
        matches!(
            self.reader_ctrl.state.lock().unwrap().phase,
            ReaderPhase::Idle(_)
        )
    }

    /// Wake an idle-reclaimed pane so its dedicated reader thread resumes.
    pub(crate) fn wake_idle(&self) {
        let cancel = {
            let mut guard = self.reader_ctrl.state.lock().unwrap();
            match std::mem::replace(&mut guard.phase, ReaderPhase::Waking) {
                ReaderPhase::Idle(cancel) => {
                    guard.wake_requested = true;
                    Some(cancel)
                }
                ReaderPhase::Parking(g) => {
                    guard.wake_requested = true;
                    guard.phase = ReaderPhase::Parking(g);
                    None
                }
                other => {
                    guard.phase = other;
                    None
                }
            }
        };
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
    }

    pub fn attach(&self, subscriber: Sender<DaemonMsg>) -> u64 {
        self.attach_with_permissions(subscriber, false)
    }

    pub fn attach_with_permissions(
        &self,
        subscriber: Sender<DaemonMsg>,
        allow_remote_clipboard_write: bool,
    ) -> u64 {
        self.attach_with_permissions_and_colors(subscriber, allow_remote_clipboard_write, false)
    }

    pub fn attach_with_permissions_and_colors(
        &self,
        subscriber: Sender<DaemonMsg>,
        allow_remote_clipboard_write: bool,
        pane_colors: bool,
    ) -> u64 {
        self.attach_with_permissions_colors_and_glyphs(
            subscriber,
            allow_remote_clipboard_write,
            pane_colors,
            false,
            false,
        )
    }

    pub fn attach_with_permissions_colors_and_glyphs(
        &self,
        subscriber: Sender<DaemonMsg>,
        allow_remote_clipboard_write: bool,
        pane_colors: bool,
        glyph_state: bool,
        glyph_render: bool,
    ) -> u64 {
        self.attach_with_permissions_colors_glyphs_and_program(
            subscriber,
            allow_remote_clipboard_write,
            pane_colors,
            glyph_state,
            glyph_render,
            false,
        )
    }

    pub fn attach_with_permissions_colors_glyphs_and_program(
        &self,
        subscriber: Sender<DaemonMsg>,
        allow_remote_clipboard_write: bool,
        pane_colors: bool,
        glyph_state: bool,
        glyph_render: bool,
        program_status: bool,
    ) -> u64 {
        self.attach_with_features(
            subscriber,
            AttachFeatures {
                allow_remote_clipboard_write,
                pane_colors,
                glyph_state,
                glyph_render,
                program_status,
                viewport_attach: false,
                multi_client: false,
            },
        )
    }

    pub fn attach_with_features(
        &self,
        subscriber: Sender<DaemonMsg>,
        features: AttachFeatures,
    ) -> u64 {
        self.attach_with_conn(subscriber, None, features).0
    }

    pub fn attach_with_conn(
        &self,
        subscriber: Sender<DaemonMsg>,
        owned_gate: Option<Arc<OutputGate>>,
        features: AttachFeatures,
    ) -> (u64, u64) {
        hydrate_reclaimed_ring(&self.state);
        // Asked before the state lock, not under it: the probe takes the pty
        // master's lock, and every other caller that holds both takes them in
        // this order.
        let foreground_command = self.backend.foreground_command_running();
        let mut st = self.state.lock().unwrap();
        let epoch = attach_subscriber_with_features_and_gate(
            &mut st,
            subscriber,
            &self.gate,
            owned_gate,
            foreground_command,
            features,
        );
        let conn_id = st.subscriptions.last_conn_id();
        st.glyph_queries.clear();
        let nudge = redraw_nudge(
            &mut st,
            self.runs_foreground_program(foreground_command),
            std::time::Instant::now(),
        );
        drop(st);
        if let Some(transient) = nudge {
            self.nudge_redraw(transient);
        }
        (epoch, conn_id)
    }

    /// Serve one newest-first history page to the active controller if it
    /// controls `epoch` and opted into viewport-first attach.
    pub fn send_history_page(&self, epoch: u64, before_seq: u64, max_bytes: u32) -> bool {
        hydrate_reclaimed_ring(&self.state);
        let st = self.state.lock().unwrap();
        if !st.subscriptions.controls(epoch) {
            return false;
        }
        let page = st
            .ring
            .history_page(before_seq, max_bytes as usize, &st.modes);
        st.subscriptions
            .send_controller_history_page(epoch, page, &self.gate)
    }

    /// Serve one newest-first history page to an observer that opted into
    /// viewport-first attach.
    pub fn send_observer_history_page(
        &self,
        observer_id: u64,
        before_seq: u64,
        max_bytes: u32,
    ) -> bool {
        hydrate_reclaimed_ring(&self.state);
        let mut st = self.state.lock().unwrap();
        let page = st
            .ring
            .history_page(before_seq, max_bytes as usize, &st.modes);
        let PaneState {
            subscriptions,
            graphics,
            ..
        } = &mut *st;
        subscriptions.send_observer_history_page(observer_id, page, graphics)
    }

    /// Whether a program other than the shell is in the foreground, for
    /// [`redraw_nudge`]. A native ssh pane has no local pty to ask, and its
    /// alternate screen can only be the far program's.
    fn runs_foreground_program(&self, foreground_command: bool) -> bool {
        !self.backend.is_local_pty() || foreground_command
    }

    /// Puts the pty at `transient` now and back at the pane's size a moment
    /// later, which the program in the foreground hears as two `SIGWINCH`es
    /// and answers with a full repaint. See [`redraw_nudge`].
    ///
    /// Only the pty moves: the ring keeps its segment and no client is told a
    /// new size, so nothing a client holds changes. The size put
    /// back is read when it is put back, so a real resize that lands in
    /// between is what the pane ends up at.
    fn nudge_redraw(&self, transient: WinSize) {
        let resize = self.backend.redraw_resizer();
        let state = Arc::clone(&self.state);
        let _ = run_redraw_nudge(transient, REDRAW_NUDGE_SETTLE, resize, move || {
            let st = state.lock().unwrap();
            st.alive.then(|| st.ring.size())
        });
    }

    pub fn detach(&self, epoch: u64) -> bool {
        let mut st = self.state.lock().unwrap();
        st.glyph_queries.clear();
        let PaneState {
            subscriptions,
            graphics,
            alive,
            ..
        } = &mut *st;
        subscriptions.detach(epoch, &self.gate, graphics);
        !*alive && subscriptions.controller_epoch().is_none()
    }

    pub fn observe(&self, observer: Sender<DaemonMsg>, gate: Arc<OutputGate>) -> u64 {
        self.observe_with_colors(observer, gate, false)
    }

    pub fn observe_with_colors(
        &self,
        observer: Sender<DaemonMsg>,
        gate: Arc<OutputGate>,
        pane_colors: bool,
    ) -> u64 {
        self.observe_with_colors_and_glyphs(observer, gate, pane_colors, false)
    }

    pub fn observe_with_colors_and_glyphs(
        &self,
        observer: Sender<DaemonMsg>,
        gate: Arc<OutputGate>,
        pane_colors: bool,
        glyph_state: bool,
    ) -> u64 {
        self.observe_with_features(
            observer,
            gate,
            ObserveFeatures {
                pane_colors,
                glyph_state,
                ..ObserveFeatures::default()
            },
        )
    }

    pub fn observe_with_features(
        &self,
        observer: Sender<DaemonMsg>,
        gate: Arc<OutputGate>,
        features: ObserveFeatures,
    ) -> u64 {
        self.observe_with_conn(observer, gate, features).0
    }

    pub fn observe_with_conn(
        &self,
        observer: Sender<DaemonMsg>,
        gate: Arc<OutputGate>,
        features: ObserveFeatures,
    ) -> (u64, u64) {
        hydrate_reclaimed_ring(&self.state);
        let foreground_command = self.backend.foreground_command_running();
        let mut st = self.state.lock().unwrap();
        let id =
            observe_subscriber_with_features(&mut st, observer, gate, foreground_command, features);
        let conn_id = st.subscriptions.last_conn_id();
        let nudge = redraw_nudge(
            &mut st,
            self.runs_foreground_program(foreground_command),
            std::time::Instant::now(),
        );
        drop(st);
        if let Some(transient) = nudge {
            self.nudge_redraw(transient);
        }
        (id, conn_id)
    }

    /// Snapshot of sequence bounds, control status, and current PTY size for
    /// issuing batched attach tickets (#569).
    pub fn attach_ticket_info(&self) -> (u64, u64, bool, WinSize) {
        let st = self.state.lock().unwrap();
        (
            st.ring.current_seq(),
            st.ring.oldest_seq(),
            st.subscriptions.controller_epoch().is_some(),
            st.ring.size(),
        )
    }

    pub fn role_of_conn(&self, conn_id: u64) -> Option<SessionRole> {
        self.state
            .lock()
            .unwrap()
            .subscriptions
            .role_of_conn(conn_id)
    }

    pub fn take_control_by_conn(&self, conn_id: u64, allow_clipboard: bool) -> Option<u64> {
        let mut st = self.state.lock().unwrap();
        st.glyph_queries.clear();
        let PaneState {
            subscriptions,
            graphics,
            ..
        } = &mut *st;
        subscriptions.take_control_by_conn(conn_id, allow_clipboard, &self.gate, graphics)
    }

    pub fn detach_conn(&self, conn_id: u64) -> bool {
        let mut st = self.state.lock().unwrap();
        let was_controller = matches!(
            st.subscriptions.role_of_conn(conn_id),
            Some(SessionRole::Controller(_))
        );
        if was_controller {
            st.glyph_queries.clear();
        }
        let PaneState {
            subscriptions,
            graphics,
            alive,
            ..
        } = &mut *st;
        subscriptions.detach_conn(conn_id, &self.gate, graphics);
        !*alive && subscriptions.controller_epoch().is_none()
    }

    /// A message for one observer alone, such as a refusal of what it sent.
    /// False once the pane has let it go.
    pub fn tell_observer(&self, observer_id: u64, msg: DaemonMsg) -> bool {
        self.state
            .lock()
            .unwrap()
            .subscriptions
            .tell_observer(observer_id, msg)
    }

    pub fn unobserve(&self, observer_id: u64) {
        let mut state = self.state.lock().unwrap();
        let PaneState {
            subscriptions,
            graphics,
            ..
        } = &mut *state;
        subscriptions.unobserve(observer_id, graphics);
    }

    pub fn controls(&self, epoch: u64) -> bool {
        self.state.lock().unwrap().subscriptions.controls(epoch)
    }

    pub fn agent_state(&self) -> Option<crate::daemon::control::PaneAgentState> {
        self.state.lock().unwrap().facts.agent_state(self.id)
    }

    /// Poll only authoritative durable events; silence never finishes a turn.
    pub fn poll_agent_events(&self) {
        let observer = {
            let mut state = self.state.lock().unwrap();
            if !state.alive {
                return;
            }
            state.facts.take_durable_observer()
        };
        let Some(mut observer) = observer else {
            return;
        };
        let events = observer.poll();
        let mut state = self.state.lock().unwrap();
        if !state.alive {
            return;
        }
        let change = state
            .with_facts(|facts, emit| facts.accept_durable_observation(observer, events, emit));
        drop(state);
        change.publish(self.id, true, self.shutting_down.load(Ordering::SeqCst));
    }

    /// Apply an agent hook's report that came over the socket rather than
    /// through the pane's output (`ClientMsg::AgentEvent`), exactly as if the
    /// reader had found it there — once `pid`, the hook, is shown to run
    /// under this pane's shell. The pane id the hook named came from its
    /// environment, and a detached `tmux` server or the like carries that
    /// into processes this pane does not own.
    pub fn report_agent_event(&self, pid: u32, body: &str) -> Result<(), String> {
        let shell = self
            .backend
            .local_shell_pid()
            .ok_or_else(|| format!("pane {} runs no local process", self.id))?;
        let event = crate::core::cli_agent::parse_agent_event_body(body.as_bytes())
            .ok_or_else(|| "not an agent event".to_string())?;
        if !crate::daemon::procinfo::descends_from(pid, shell) {
            return Err(format!("process {pid} does not run in pane {}", self.id));
        }
        self.apply_reported_agent_event(event)
    }

    /// The scope ending `pid` would cover, verified on this daemon — the
    /// Activity Monitor's confirmation dialog builds on this and never on its
    /// own capped snapshot. Refused with a reason when the identity cannot be
    /// vouched for: a native-SSH pane has no local tree, and any other miss
    /// means the row the client clicked is already stale.
    pub fn end_process_plan(
        &self,
        pid: u32,
        started: Option<u64>,
    ) -> Result<crate::daemon::protocol::EndProcessPlan, String> {
        let shell = self
            .backend
            .local_shell_pid()
            .ok_or_else(|| format!("pane {} runs no local process", self.id))?;
        crate::daemon::procctl::plan(shell, pid, started)
            .map_err(|refusal| refusal.message(pid, self.id))
    }

    /// Terminate exactly the confirmed identities in `scope`, each re-checked
    /// against the live process and this pane's tree immediately before its
    /// signal, and report one outcome per identity.
    pub fn end_process(
        &self,
        scope: &[crate::daemon::protocol::ProcIdentity],
    ) -> Vec<crate::daemon::protocol::EndProcessOutcome> {
        let Some(shell) = self.backend.local_shell_pid() else {
            return Vec::new();
        };
        crate::daemon::procctl::execute(shell, scope)
    }

    /// Apply an authenticated hook report to this pane.
    pub fn apply_reported_agent_event(
        &self,
        event: crate::core::cli_agent::AgentEvent,
    ) -> Result<(), String> {
        let mut st = self.state.lock().unwrap();
        if !st.alive {
            return Err(format!("pane {} is not running", self.id));
        }
        let change = st.with_facts(|facts, emit| facts.apply_events(vec![event], emit));
        drop(st);
        change.publish(self.id, true, self.shutting_down.load(Ordering::SeqCst));
        Ok(())
    }

    pub fn gate(&self) -> Arc<OutputGate> {
        self.gate.clone()
    }

    pub fn write_input(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.wake_idle();
        if let Ok(mut writer) = self.writer.lock() {
            let _ = writer.write_all(bytes);
            let _ = writer.flush();
        }
        let change = {
            let mut st = self.state.lock().unwrap();
            st.with_facts(|facts, emit| facts.note_user_input(bytes, emit))
        };
        change.publish(self.id, true, self.shutting_down.load(Ordering::SeqCst));
    }

    /// Complete one frontend-bound `q` with the controller's font answer. The
    /// glossary bit comes from the pending entry captured at the request's
    /// stream position; the daemon remains the only writer of the reply.
    pub fn answer_glyph_query(&self, epoch: u64, token: u64, cp: u32, system: bool) {
        let reply = self
            .state
            .lock()
            .unwrap()
            .take_glyph_query_reply(epoch, token, cp, system);
        if let Some(reply) = reply {
            write_graphics_reply(&self.writer, reply.as_bytes());
        }
    }

    pub fn procs(&self) -> crate::daemon::protocol::PaneProcs {
        // Read the far shell before the probe and release the lock: a remote
        // `ps`/PowerShell round trip must not hold up output parsing.
        let shell = {
            let st = self.state.lock().unwrap();
            st.facts.shell_program().map(str::to_owned)
        };
        let mut out = self.backend.procs(shell.as_deref());
        out.context = Some(self.context());
        out
    }

    /// What the pane knows about itself beyond its process list.
    ///
    /// Always filled, including on the branches above that have no tree to
    /// walk — a native-SSH pane's empty `procs` is exactly the answer this has
    /// to qualify, and returning `Default::default()` there would have said
    /// "nothing is running" in the same shape as "we could not look".
    fn context(&self) -> crate::daemon::protocol::PaneContext {
        let st = self.state.lock().unwrap();
        st.facts.context(
            self.backend.is_local_pty(),
            st.modes.is_on(crate::core::term_modes::BRACKETED_PASTE),
        )
    }

    /// Resize the shared pane state before applying the new PTY geometry.
    pub fn resize(&self, size: WinSize) {
        self.wake_idle();
        resize_state(&mut self.state.lock().unwrap(), size, &self.gate);
        self.backend.resize(size);
    }

    /// A controller command, not PTY input. All consumers see the same clear
    /// and graphics removals under the output lock; the shell redraw follows.
    pub fn clear_presentation(&self, history: bool) {
        self.wake_idle();
        hydrate_reclaimed_ring(&self.state);
        let mut st = self.state.lock().unwrap();
        st.subscriptions.admission().cancel();
        let Some(graphics) = st.graphics.as_mut() else {
            return;
        };
        let effects = graphics.clear_presentation(history);
        let mut frames = Vec::new();
        let mut pass = Vec::new();
        append_graphics_effects(effects, &mut pass, &mut frames, &self.writer);
        record_output(&mut st, &pass);
        fan_out_output(&mut st, &pass, frames, &self.gate);
    }

    pub fn alive(&self) -> bool {
        self.state.lock().unwrap().alive
    }

    pub fn info(&self) -> PaneInfo {
        self.info_for_request(&MetadataRequest::default())
    }

    pub(crate) fn info_for_request(&self, request: &MetadataRequest) -> PaneInfo {
        let (cwd, osc_title, alive) = {
            let st = self.state.lock().unwrap();
            (
                st.facts.cwd().map(PathBuf::from),
                st.facts.osc_title().map(str::to_owned),
                st.alive,
            )
        };
        PaneInfo {
            pane_id: self.id,
            cwd: cwd.or_else(|| self.backend.foreground_cwd()),
            title: self.backend.foreground_title(request),
            osc_title,
            alive,
            owner: self.owner.clone(),
        }
    }

    pub(crate) fn remote_context(&self) -> Option<RemoteContext> {
        let cached = self.state.lock().unwrap().facts.remote().cloned();
        cached.or_else(|| self.backend.foreground_remote_context())
    }

    /// The pane's screen, capped for storage, with the mark that says how much
    /// output it had produced when the copy was taken.
    ///
    /// Both come from one acquisition of the state lock. Reading them apart
    /// would let output land in between, and the writer would then record a
    /// mark that claims to cover bytes its snapshot does not have — a pane
    /// that stopped producing at that moment would keep the stale copy for
    /// good, because its mark would never move again.
    /// The mark alone, for deciding whether a snapshot is worth taking:
    /// [`scrollback_snapshot`](Self::scrollback_snapshot) copies the bounded
    /// storage suffix under the state lock, which is still unnecessary every
    /// tick for the answer "nothing changed". A pane that moves between this read and the
    /// snapshot is fine — the snapshot returns its own mark, and that pair is
    /// what gets recorded.
    pub fn scrollback_mark(&self) -> u64 {
        self.state.lock().unwrap().ring.appended_mark()
    }

    pub(crate) fn note_scrollback_saved(&self, mark: u64) {
        let mut st = self.state.lock().unwrap();
        if st.last_saved_mark.is_none_or(|prev| mark >= prev) {
            st.last_saved_mark = Some(mark);
        }
    }

    pub(crate) fn is_cleanly_reclaimed(&self) -> bool {
        let st = self.state.lock().unwrap();
        st.ring.is_reclaimed() && st.last_saved_mark == Some(st.ring.appended_mark())
    }

    pub fn scrollback_snapshot(
        &self,
    ) -> (Vec<crate::daemon::scrollback::Segment>, Option<String>, u64) {
        let (reclaimed, id, title, mark, mut segments) = {
            let st = self.state.lock().unwrap();
            let reclaimed = st.ring.is_reclaimed();
            let segments = if reclaimed {
                Vec::new()
            } else {
                st.ring.persistence_snapshot()
            };
            (
                reclaimed,
                st.id,
                st.facts.osc_title().map(str::to_owned),
                st.ring.appended_mark(),
                segments,
            )
        };
        if reclaimed {
            if let Some((loaded, _)) = crate::daemon::scrollback::load(id) {
                segments = loaded;
            }
        } else if !has_restorable_output(&segments) {
            segments.clear();
        }
        (segments, title, mark)
    }

    pub fn kill(&self) {
        self.hangup();
    }

    fn hangup(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        self.wake_idle();
        {
            let mut state = self.state.lock().unwrap();
            let PaneState {
                subscriptions,
                graphics,
                ..
            } = &mut *state;
            subscriptions.shutdown_graphics(graphics);
        }
        self.backend.hangup();
    }
}

impl Drop for DaemonPane {
    fn drop(&mut self) {
        if !self.backend.is_local_pty() {
            crate::daemon::ssh::SshManager::global().teardown_pane_forwards(self.id);
        }
        self.hangup();
        self.backend.reap(self.id);
        let handle = {
            let mut guard = self.reader_ctrl.state.lock().unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                match &mut guard.phase {
                    ReaderPhase::Active(slot) => break slot.take(),
                    ReaderPhase::Dead => break None,
                    ReaderPhase::Idle(_) | ReaderPhase::Parking(_) | ReaderPhase::Waking => {
                        let rem = deadline.saturating_duration_since(std::time::Instant::now());
                        if rem.is_zero() {
                            break None;
                        }
                        let (next, _) = self.reader_ctrl.dead_cv.wait_timeout(guard, rem).unwrap();
                        guard = next;
                    }
                }
            }
        };
        if let Some(handle) = handle {
            join_bounded(handle, Duration::from_secs(2));
        }
        self.backend.remove_integration();
        // The pane is over — by a kill, by the shell exiting, or by the daemon
        // shutting down — so whatever it typed goes back to the history file it
        // was seeded from. A handoff does not come through here: nothing is
        // dropped across an `exec`, which is exactly right, because the pane on
        // the other side is the same pane and still owns its file.
        crate::daemon::history::retire(self.id);
    }
}

/// Reclaim releasable terminal state for an idle pane without losing dirty
/// output or violating the image disk-persistence boundary.
///
/// Disk I/O (`save_fn`) always runs outside the `PaneState` mutex. If saving
/// fails (e.g. disk full), dirty ring bytes stay resident in memory and
/// `last_saved_mark` is not advanced. Live images in `GraphicsState` are never
/// discarded or persisted to disk.
fn reclaim_idle_terminal_state_with<F>(
    state: &Mutex<PaneState>,
    mut save_fn: F,
) -> std::io::Result<usize>
where
    F: FnMut(u64, &[crate::daemon::scrollback::Segment], Option<&str>) -> std::io::Result<()>,
{
    let pending_save = {
        let mut st = state.lock().unwrap();
        if !st.alive {
            return Ok(0);
        }
        if let Some(graphics) = st.graphics.as_mut() {
            graphics.reclaim_idle();
        }
        if st.ring.is_reclaimed() {
            return Ok(0);
        }
        let mark = st.ring.appended_mark();
        let dirty = st.ring.resident_bytes() > 0 && st.last_saved_mark != Some(mark);
        if dirty {
            let mut segments = st.ring.persistence_snapshot();
            if !has_restorable_output(&segments) {
                segments.clear();
            }
            Some((
                st.id,
                segments,
                st.facts.osc_title().map(str::to_owned),
                mark,
            ))
        } else {
            let freed = st.ring.reclaim_to_disk();
            return Ok(freed);
        }
    };

    if let Some((pane_id, segments, title, mark)) = pending_save {
        save_fn(pane_id, &segments, title.as_deref())?;
        let mut st = state.lock().unwrap();
        if st.last_saved_mark.is_none_or(|prev| mark >= prev) {
            st.last_saved_mark = Some(mark);
        }
        // Only reclaim if no new output arrived while the save was in flight.
        if st.alive && !st.ring.is_reclaimed() && st.ring.appended_mark() == mark {
            return Ok(st.ring.reclaim_to_disk());
        }
    }
    Ok(0)
}

/// Rehydrate a reclaimed ring from disk before replaying or appending new output.
fn hydrate_reclaimed_ring_with<L>(state: &Mutex<PaneState>, mut load_fn: L)
where
    L: FnMut(u64) -> Option<(Vec<crate::daemon::scrollback::Segment>, Option<String>)>,
{
    let pane_id = {
        let st = state.lock().unwrap();
        if !st.ring.is_reclaimed() {
            return;
        }
        st.id
    };
    let loaded = load_fn(pane_id).map(|(segs, _)| segs).unwrap_or_default();
    let mut st = state.lock().unwrap();
    if st.ring.is_reclaimed() {
        st.ring.restore_from_disk(loaded);
    }
}

fn hydrate_reclaimed_ring(state: &Mutex<PaneState>) {
    hydrate_reclaimed_ring_with(state, crate::daemon::scrollback::load);
}

/// Everything the pane remembers about a chunk of output: the bytes
/// themselves, and the modes they switched on. One function so the two can
/// never drift apart — the modes are only worth anything if they were folded
/// from exactly the bytes the ring was given.
fn record_output(st: &mut PaneState, bytes: &[u8]) {
    st.ring.append(bytes);
    st.modes.feed(bytes);
    st.sync_glyph_reset();
}

/// The primary device attributes a client's emulator answers with. Attribute 4
/// is Sixel: this pane's build admits static inline Sixel into the bounded
/// graphics authority, and the attached client answers the same bytes only when
/// its pane connection actually negotiated the `static-sixel` feature. A routed
/// remote endpoint that lacks the feature answers without it from its own build.
const DA1_REPLY: &[u8] = b"\x1b[?4;6c";

/// A pane with no client attached has nobody to answer its queries, and a
/// replay drops replies, so one asked then is never answered. Programs that
/// end a batch of queries with DA1 wait on that answer: Claude Code's OSC 11
/// theme check hangs on it and then skips every later check, so the theme
/// flips lyrel reports never reach it. Answering DA1 here lets the batch end;
/// the colour report a client sends on attach then asks again, and is answered.
///
/// Returns how many DA1 queries the daemon owes an answer to. With a client
/// attached the client answers, so none are owed. Read under the state lock;
/// the answers are written by [`answer_device_attributes`] after it is
/// released, because a pty whose program is not reading its input blocks the
/// write, and nothing else that needs this pane's state should wait on that.
fn detached_device_attribute_queries(st: &mut PaneState) -> usize {
    let asked = st.modes.take_device_attribute_queries();
    if st.subscriptions.controller_epoch().is_some() {
        0
    } else {
        asked
    }
}

fn answer_device_attributes(writer: &Mutex<Box<dyn Write + Send>>, owed: usize) {
    if owed == 0 {
        return;
    }
    if let Ok(mut writer) = writer.lock() {
        for _ in 0..owed {
            let _ = writer.write_all(DA1_REPLY);
        }
        let _ = writer.flush();
    }
}

/// Drain every live query while holding the same lock that publishes its
/// output. An attaching client replays without replies; an attached client
/// owns the live answer, even if it disconnects before the PTY write happens.
fn detached_color_scheme_queries(st: &mut PaneState) -> usize {
    let asked = st.modes.take_color_scheme_queries();
    if st.subscriptions.controller_epoch().is_some() {
        0
    } else {
        asked
    }
}

fn answer_color_scheme_queries(writer: &Mutex<Box<dyn Write + Send>>, owed: usize) {
    if owed == 0 {
        return;
    }
    // This is the GUI's established appearance hint, including its light
    // fallback. Read it only for an owed reply, outside the pane state lock.
    let reply: &[u8] = if crate::core::machine::appearance().dark {
        b"\x1b[?997;1n"
    } else {
        b"\x1b[?997;2n"
    };
    if let Ok(mut writer) = writer.lock() {
        for _ in 0..owed {
            let _ = writer.write_all(reply);
        }
        let _ = writer.flush();
    }
}

/// How long the pty stays at the transient size of a [`redraw_nudge`]. Two
/// size changes in one breath reach a program as one `SIGWINCH` (the kernel
/// does not queue them), and a program that reads the size only once it gets
/// around to the signal finds it unchanged and skips the repaint. Long enough
/// for it to see the first size, short enough that nobody looks at it.
const REDRAW_NUDGE_SETTLE: Duration = Duration::from_millis(50);

/// A pane reattached again this soon after a nudge is not nudged again: the
/// repaint the last one asked for is already in the ring, or on its way.
const REDRAW_NUDGE_COOLDOWN: Duration = Duration::from_secs(2);

/// Whether a client that was just handed the replay needs the program on the
/// pane to repaint, and if so the size to put the pty at for a moment to make
/// it (#1122). Records the nudge, so a burst of reattaches makes one.
///
/// A full-screen program paints its whole screen once, after `?1049h`, and
/// from then on only what changed. The ring keeps the last 8 MiB, so a program
/// that has run long enough has had that first paint, and its `?1049h`, pushed
/// out of the front. The replay prelude still puts the client into the
/// alternate screen, but what follows is a stream of differences from a screen
/// the client never saw, painted onto an empty one. The client has nothing to
/// rebuild it from, and neither has the daemon, which keeps no screen; only
/// the program can draw it again, and the one request every full-screen
/// program answers with a full repaint is a change of size. Asking for the
/// size it already has does nothing — the kernel sends no `SIGWINCH` for it —
/// so the pty steps one row away and back.
///
/// Only when all of it holds: the pane is in the alternate screen and the ring
/// no longer carries the switch into it (which is to say the ring has dropped
/// its front, and with it the first paint), a program owns the pane, and the
/// pane is alive. Anything else — a shell, a program whose start is still in
/// the ring — replays whole, and is left alone.
fn redraw_nudge(
    st: &mut PaneState,
    foreground_program: bool,
    now: std::time::Instant,
) -> Option<WinSize> {
    use crate::core::term_modes::ALT_SCREEN;
    if !st.alive || !foreground_program || !st.modes.is_on(ALT_SCREEN) {
        return None;
    }
    if st
        .last_redraw_nudge
        .is_some_and(|at| now.saturating_duration_since(at) < REDRAW_NUDGE_COOLDOWN)
    {
        return None;
    }
    // Last, for it folds the whole ring.
    if st.ring.modes().is_on(ALT_SCREEN) {
        return None;
    }
    st.last_redraw_nudge = Some(now);
    let size = st.ring.size();
    let rows = if size.rows > 1 {
        size.rows - 1
    } else {
        size.rows + 1
    };
    Some(WinSize { rows, ..size })
}

/// The two steps of a nudge: `transient` now, and after `settle` whatever
/// `settled` says the pane's size is by then (`None`: leave it, the pane is
/// gone). The second step runs on its own thread so the attach that asked for
/// it is not held up.
fn run_redraw_nudge(
    transient: WinSize,
    settle: Duration,
    resize: Box<dyn Fn(WinSize) + Send>,
    settled: impl FnOnce() -> Option<WinSize> + Send + 'static,
) -> std::io::Result<JoinHandle<()>> {
    resize(transient);
    std::thread::Builder::new()
        .name("lyrel-redraw-nudge".into())
        .spawn(move || {
            std::thread::sleep(settle);
            if let Some(size) = settled() {
                resize(size);
            }
        })
}

#[cfg(test)]
fn attach_subscriber(st: &mut PaneState, subscriber: Sender<DaemonMsg>) -> u64 {
    attach_subscriber_with_permissions(st, subscriber, &OutputGate::new(), false, false, false)
}

/// Composition only: replay inputs are borrowed under the existing pane lock.
impl PaneState {
    fn subscription_parts(
        &mut self,
    ) -> (
        &mut Subscriptions,
        &mut Option<GraphicsState>,
        ReplayState<'_>,
    ) {
        let replay = ReplayState {
            ring: &self.ring,
            modes: &self.modes,
            glyphs: self.glyphs.as_ref(),
            facts: &self.facts,
            program: &self.program,
            ssh_phase: &self.ssh_phase,
            alive: self.alive,
            exit_code: self.exit_code,
        };
        (&mut self.subscriptions, &mut self.graphics, replay)
    }
}

#[cfg(test)]
fn attach_subscriber_with_permissions(
    st: &mut PaneState,
    subscriber: impl Into<Arc<Sender<DaemonMsg>>>,
    gate: &OutputGate,
    allow_remote_clipboard_write: bool,
    foreground_command: bool,
    pane_colors: bool,
) -> u64 {
    attach_subscriber_with_features(
        st,
        subscriber,
        gate,
        foreground_command,
        AttachFeatures {
            allow_remote_clipboard_write,
            pane_colors,
            glyph_state: false,
            glyph_render: false,
            program_status: false,
            viewport_attach: false,
            multi_client: false,
        },
    )
}

#[cfg(test)]
fn attach_subscriber_with_features(
    st: &mut PaneState,
    subscriber: impl Into<Arc<Sender<DaemonMsg>>>,
    gate: &OutputGate,
    foreground_command: bool,
    features: AttachFeatures,
) -> u64 {
    attach_subscriber_with_features_and_gate(
        st,
        subscriber,
        gate,
        None,
        foreground_command,
        features,
    )
}

fn attach_subscriber_with_features_and_gate(
    st: &mut PaneState,
    subscriber: impl Into<Arc<Sender<DaemonMsg>>>,
    gate: &OutputGate,
    owned_gate: Option<Arc<OutputGate>>,
    foreground_command: bool,
    features: AttachFeatures,
) -> u64 {
    let (subscriptions, graphics, replay) = st.subscription_parts();
    subscriptions.attach(
        replay,
        graphics,
        ControllerAttach {
            subscriber: subscriber.into(),
            gate,
            owned_gate,
            allow_clipboard: features.allow_remote_clipboard_write,
        },
        SubscriberCaps {
            foreground: foreground_command,
            colors: features.pane_colors,
            glyphs: features.glyph_state,
            glyph_render: features.glyph_render,
            program: features.program_status,
            replay_end: false,
            viewport_attach: features.viewport_attach,
            multi_client: features.multi_client,
            since_seq: None,
        },
    )
}

#[cfg(test)]
fn observe_subscriber(
    st: &mut PaneState,
    observer: impl Into<Arc<Sender<DaemonMsg>>>,
    gate: Arc<OutputGate>,
    foreground_command: bool,
    pane_colors: bool,
) -> u64 {
    observe_subscriber_with_features(
        st,
        observer,
        gate,
        foreground_command,
        ObserveFeatures {
            pane_colors,
            ..ObserveFeatures::default()
        },
    )
}

fn observe_subscriber_with_features(
    st: &mut PaneState,
    observer: impl Into<Arc<Sender<DaemonMsg>>>,
    gate: Arc<OutputGate>,
    foreground_command: bool,
    features: ObserveFeatures,
) -> u64 {
    let (subscriptions, graphics, replay) = st.subscription_parts();
    subscriptions.observe(
        replay,
        graphics,
        observer,
        gate,
        SubscriberCaps {
            foreground: foreground_command,
            colors: features.pane_colors,
            glyphs: features.glyph_state,
            glyph_render: features.glyph_render,
            program: features.program_status,
            replay_end: features.replay_end,
            viewport_attach: features.viewport_attach,
            multi_client: features.multi_client,
            since_seq: features.since_seq,
        },
    )
}

#[cfg(test)]
mod tests {

    use super::test_support::{drain, null_writer, test_state, ws};
    use super::*;

    /// Issue #857: the two sniffers that rewrite the stream before the ring
    /// and the client see it must hand every byte that is not theirs on
    /// unchanged, wherever a read splits it — a Pi frame (synchronized update,
    /// line marks, CJK text, cursor-up rewrite) at every split point, and a
    /// byte at a time. Both what the ring records and what the client is sent.
    #[test]
    fn out_of_band_stripping_passes_a_streamed_frame_through_every_split() {
        let frame = "\x1b[?2026h\x1b[2A\r\x1b[2K## 资源\r\n\x1b[2K\
                     \x1b]133;B\x07\x1b]133;C\x07下一步。\x1b[?2026l"
            .as_bytes();
        let writer: Arc<Mutex<Box<dyn Write + Send>>> =
            Arc::new(Mutex::new(Box::new(std::io::sink())));
        let run = |chunks: &[&[u8]]| {
            let mut resume = crate::daemon::resume::ResumeSniffer::new();
            let mut clipboard = ClipboardSniffer::default();
            clipboard.set_controller(Some(1), true);
            let mut glyph = GlyphSniffer::new();
            let mut graphics = GraphicsSniffer::new_local(true);
            let mut discovery = crate::core::xtgettcap::Sniffer::default();
            let mut pane = test_state(true);
            let (sender, receiver) = mpsc::channel();
            attach_subscriber(&mut pane, sender);
            drain(&receiver);
            let state = Arc::new(Mutex::new(pane));
            let gate = OutputGate::new();
            let mut passthrough = Vec::new();
            for chunk in chunks {
                let extracted = graphics_reader::extract(
                    chunk,
                    &mut resume,
                    &mut clipboard,
                    &mut glyph,
                    &mut graphics,
                    &mut || panic!("plain output must not probe host-media locality"),
                    &mut discovery,
                );
                for bytes in extracted.output() {
                    passthrough.extend_from_slice(bytes);
                }
                graphics_reader::consume(extracted, &state, &gate, &writer, Some(1), &mut graphics);
            }
            let recorded = state.lock().unwrap().ring.flatten();
            assert_eq!(
                passthrough, recorded,
                "the signals parser sees the recorded stream"
            );
            let mut sent = Vec::new();
            for message in receiver.try_iter() {
                match message {
                    DaemonMsg::Output(bytes) => sent.extend(bytes),
                    _ => panic!("no out-of-band frame in a plain stream"),
                }
            }
            (recorded, sent)
        };
        for cut in 0..=frame.len() {
            let (recorded, sent) = run(&[&frame[..cut], &frame[cut..]]);
            assert_eq!(recorded, frame, "ring, split at byte {cut}");
            assert_eq!(sent, frame, "client, split at byte {cut}");
        }
        let bytewise: Vec<&[u8]> = frame.chunks(1).collect();
        assert_eq!(run(&bytewise), (frame.to_vec(), frame.to_vec()));
    }

    #[test]
    fn the_restore_preamble_hands_the_new_shell_a_terminal_it_can_use() {
        let bytes = restore_preamble(Some("this shell is new"));
        let text = String::from_utf8(bytes).expect("the preamble is text");
        // A snapshot is cut at the front, so it can begin inside anything: an
        // unterminated SGR run, a hidden cursor, an alternate screen whose exit
        // never came because the daemon died while a full-screen app was up.
        assert!(text.contains("\x1b[?1049l"), "leave any alternate screen");
        assert!(text.contains("\x1b[?25h"), "give the cursor back");
        assert!(text.contains("\x1b[?7h"), "put autowrap back");
        assert!(text.contains("\x1b[0m"), "drop any colour left mid-run");
        assert!(text.contains("this shell is new"));

        // #850: the same argument, for the modes that make the terminal talk
        // back. The snapshot ends inside a program that enabled mouse
        // reporting and was killed before it could disable it, so replaying it
        // leaves the emulator reporting every pointer move into a shell that
        // never asked — the line fills with SGR reports as long as the pointer
        // is over the pane. Focus reporting writes unprompted for the same
        // reason; bracketed paste and DECCKM mangle what the user types.
        for (seq, what) in [
            ("\x1b[?9l", "X10 mouse reporting"),
            ("\x1b[?1000l", "click reporting"),
            ("\x1b[?1002l", "cell-motion reporting"),
            ("\x1b[?1003l", "all-motion reporting"),
            ("\x1b[?1005l", "the UTF-8 mouse encoding"),
            ("\x1b[?1006l", "the SGR mouse encoding"),
            ("\x1b[?1015l", "the urxvt mouse encoding"),
            ("\x1b[?1016l", "the SGR-pixel mouse encoding"),
            ("\x1b[?1004l", "focus reporting"),
            ("\x1b[?2004l", "bracketed paste"),
            ("\x1b[?1l", "application cursor keys"),
            ("\x1b[=0;1u", "the kitty keyboard flags"),
        ] {
            assert!(
                text.contains(seq),
                "the preamble has to turn {what} off: the process that turned it \
                 on was killed by a hangup with no grace period and never sent \
                 its own reset, so the replay's last word on it is `on`"
            );
        }

        // Not reset: alternate scroll is on in a default terminal, so clearing
        // it would leave the pane further from the default than it started.
        assert!(
            !text.contains("\x1b[?1007l"),
            "?1007 defaults to on; resetting it walks away from the default"
        );
    }

    /// Whether the stream's last word on a private mode is `h`, `l`, or
    /// nothing — which is all a client's emulator ends up remembering of it.
    fn last_mode_switch(stream: &[u8], mode: &str) -> Option<u8> {
        let last = |needle: Vec<u8>| {
            stream
                .windows(needle.len())
                .rposition(|w| w == needle.as_slice())
        };
        let on = last(format!("\x1b[?{mode}h").into_bytes());
        let off = last(format!("\x1b[?{mode}l").into_bytes());
        match (on, off) {
            (Some(h), Some(l)) => Some(if h > l { b'h' } else { b'l' }),
            (Some(_), None) => Some(b'h'),
            (None, Some(_)) => Some(b'l'),
            (None, None) => None,
        }
    }

    /// Issue #850, along the whole chain rather than at the preamble alone: a
    /// snapshot is a raw byte stream, it seeds the restored pane's ring
    /// verbatim, and the client feeds it straight to its parser. So a snapshot
    /// whose last word on mouse reporting is `h` puts the *client* into mouse
    /// reporting, against a shell that never asked, and every pointer move
    /// over the pane is typed into its line as an SGR report.
    #[test]
    fn a_ring_restored_from_a_full_screen_snapshot_ends_with_reporting_off() {
        let size = ws(80, 24);
        // What the photograph of a pane running `claude`, `vim` or `btop`
        // actually holds. There is no epilogue: `DaemonPane::kill` is a hangup
        // with no grace period, so the program never sent its own `?1002l`,
        // and the snapshot was taken before it could have anyway.
        let snapshot = crate::daemon::scrollback::Segment {
            size,
            bytes: b"\x1b[?1049h\x1b[?1002h\x1b[?1003h\x1b[?1006h\x1b[?1004h\
\x1b[?2004hframe one\x1b[Hframe two"
                .to_vec(),
        };
        let mut ring = ReplayRing::seeded(vec![snapshot], size);
        ring.append(&restore_preamble(Some("the shell below is new")));
        let replayed = ring.flatten();

        for mode in [
            "1000", "1002", "1003", "1005", "1006", "1004", "2004", "1049",
        ] {
            assert_eq!(
                last_mode_switch(&replayed, mode),
                Some(b'l'),
                "a client replaying this ring ends with ?{mode} still on, which is \
                 what types SGR reports into the restored shell (#850)"
            );
        }
    }

    /// The ConPTY constraint, from the daemon's side. A pane whose shell runs
    /// on a ConPTY must open with an empty viewport and the cursor at the
    /// top-left, because that is the state conhost's own screen buffer starts
    /// in and every row it names afterwards is counted from there. Restored
    /// output left on screen shifts all of them, and the shell's first repaint
    /// of the line being typed lands on the old text — see
    /// [`SCROLL_RESTORED_AWAY`].
    #[test]
    fn the_preamble_clears_the_way_for_conpty_and_only_for_conpty() {
        let text = String::from_utf8(restore_preamble(Some("this shell is new"))).unwrap();
        if cfg!(windows) {
            assert!(
                text.ends_with("\x1b[2J\x1b[H"),
                "the restored screen has to be scrolled into history and the cursor \
                 homed *last*, after the banner: anything printed afterwards would \
                 take back the row conhost counts from. The preamble ends {:?}",
                &text[text.len().saturating_sub(16)..]
            );
        } else {
            assert!(
                !text.contains("\x1b[2J"),
                "on a real pty the shell positions itself relatively, so the screen \
                 the user asked to have back stays where they can see it"
            );
        }
    }

    #[test]
    fn native_ssh_restore_preamble_keeps_visual_separator_without_conpty_scroll_away() {
        let raw =
            String::from_utf8(restore_preamble_for(Some("this shell is new"), false)).unwrap();
        assert!(
            raw.contains("\x1b[2m── this shell is new ──\x1b[0m"),
            "restored history must be visually separated from the new shell: {raw:?}"
        );
        assert!(
            !raw.contains("\x1b[2J"),
            "native SSH reaches a remote PTY rather than local ConPTY, so it must not scroll the restored screen away: {raw:?}"
        );

        let conpty =
            String::from_utf8(restore_preamble_for(Some("this shell is new"), true)).unwrap();
        assert!(
            conpty.contains("\x1b[2m── this shell is new ──\x1b[0m"),
            "ConPTY restore still renders the visual separator: {conpty:?}"
        );
        assert!(
            conpty.ends_with("\x1b[2J\x1b[H"),
            "ConPTY restore still scrolls the viewport into history after the separator: {conpty:?}"
        );
    }

    #[test]
    fn a_restored_pane_reannounces_its_title() {
        let bytes = retitle("✳ fixing the switcher");
        assert_eq!(
            bytes, b"\x1b]0;\xe2\x9c\xb3 fixing the switcher\x07",
            "the OSC that set the title was trimmed out of the snapshot long ago; \
             the restore has to say it again or the tab comes back as the default name"
        );
    }

    #[test]
    fn a_stored_title_cannot_smuggle_control_bytes_into_the_stream() {
        let bytes = retitle("evil\x07\x1b]0;title\x1b\\rest");
        assert_eq!(
            bytes, b"\x1b]0;evil]0;title\\rest\x07",
            "a BEL or ESC inside the title would terminate the OSC early and leak \
             the rest as input to the terminal"
        );
    }

    #[test]
    fn a_banner_cannot_smuggle_extra_lines_into_the_pane() {
        let text = String::from_utf8(restore_preamble(Some("first\r\nsecond"))).unwrap();
        assert!(
            text.contains("first  second"),
            "the rule is drawn as one line, so the words placed in it stay on one line"
        );
        assert_eq!(
            text.matches("\r\n").count(),
            2,
            "one break before the rule and one after it, and no others"
        );
    }

    #[test]
    fn a_pane_with_nothing_to_say_still_gets_the_resets() {
        for banner in [None, Some(""), Some("   ")] {
            let text = String::from_utf8(restore_preamble(banner)).unwrap();
            assert!(
                text.starts_with("\x1b[?1049l"),
                "the terminal still has to be handed back in a usable state"
            );
            assert!(
                !text.contains('\n'),
                "with no words there is no rule to draw, so no line is spent on one"
            );
        }
    }

    #[test]
    fn a_window_reattaching_to_an_ssh_pane_learns_it_is_connected() {
        use crate::daemon::protocol::SshPhase;
        let mut st = test_state(true);
        st.ssh_phase = Some(SshPhase::Connected);
        let (tx, rx) = std::sync::mpsc::channel();
        attach_subscriber(&mut st, tx);
        st.subscriptions
            .detach(1, &OutputGate::new(), &mut st.graphics);
        assert!(
            rx.iter().any(|m| matches!(
                m,
                DaemonMsg::SshStatus {
                    phase: SshPhase::Connected
                }
            )),
            "the replay must carry the connection phase"
        );
    }

    /// Claude Code ends its OSC 11 theme query with DA1 and waits for both.
    /// Started in a pane no window shows (an agent woken at launch), it got
    /// neither and never checked the theme again.
    #[test]
    fn a_detached_pane_answers_device_attributes_and_an_attached_one_leaves_it_to_the_client() {
        #[derive(Clone, Default)]
        struct Sink(Arc<Mutex<Vec<u8>>>);
        impl Write for Sink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let sink = Sink::default();
        let writer: Mutex<Box<dyn Write + Send>> = Mutex::new(Box::new(sink.clone()));
        let mut st = test_state(true);

        record_output(&mut st, b"\x1b]11;?\x07\x1b[c");
        answer_device_attributes(&writer, detached_device_attribute_queries(&mut st));
        assert_eq!(sink.0.lock().unwrap().as_slice(), DA1_REPLY);

        let (tx, _rx) = mpsc::channel();
        attach_subscriber(&mut st, tx);
        record_output(&mut st, b"\x1b[c");
        answer_device_attributes(&writer, detached_device_attribute_queries(&mut st));
        assert_eq!(
            sink.0.lock().unwrap().as_slice(),
            DA1_REPLY,
            "the client answers"
        );
    }

    /// A window that reopens onto a native ssh pane it outlived attaches by
    /// pane id: it never sees the profile that dialled the host, so it sends
    /// `allow_remote_clipboard_write: false` because that is all it has. The
    /// spec's answer has to survive that, or the permission the user granted
    /// is revoked on the first re-attach and every later copy comes back
    /// `EPERM` with the switch still showing "on".
    #[test]
    fn a_spec_granted_clipboard_permission_survives_a_re_attach() {
        let mut st = test_state(true);
        st.subscriptions = Subscriptions::new(true, Some(true));
        let (tx, _rx) = mpsc::channel();
        attach_subscriber_with_permissions(&mut st, tx, &OutputGate::new(), false, false, false);
        assert!(st.subscriptions.clipboard_allowed());

        // And a profile that says no is not something an attaching client can
        // talk its way past either.
        let mut st = test_state(true);
        st.subscriptions = Subscriptions::new(false, Some(false));
        let (tx, _rx) = mpsc::channel();
        attach_subscriber_with_permissions(&mut st, tx, &OutputGate::new(), true, false, false);
        assert!(!st.subscriptions.clipboard_allowed());

        // A pane with no spec of its own — everything on a remote
        // `lyrel-server` — is exactly as permitted as its controller says.
        let mut st = test_state(true);
        let (tx, _rx) = mpsc::channel();
        attach_subscriber_with_permissions(&mut st, tx, &OutputGate::new(), true, false, false);
        assert!(st.subscriptions.clipboard_allowed());
        let (tx, _rx) = mpsc::channel();
        attach_subscriber_with_permissions(&mut st, tx, &OutputGate::new(), false, false, false);
        assert!(!st.subscriptions.clipboard_allowed());
    }

    #[test]
    fn reader_strips_allowed_clipboard_images_and_only_notifies_the_controller() {
        use base64::Engine as _;

        let state = Arc::new(Mutex::new(test_state(true)));
        let (controller_tx, controller_rx) = mpsc::channel();
        let (observer_tx, observer_rx) = mpsc::channel();
        {
            let mut st = state.lock().unwrap();
            attach_subscriber_with_permissions(
                &mut st,
                controller_tx,
                &OutputGate::new(),
                true,
                false,
                false,
            );
            observe_subscriber(
                &mut st,
                observer_tx,
                Arc::new(OutputGate::new()),
                false,
                false,
            );
        }
        drain(&controller_rx);
        drain(&observer_rx);

        let mime = base64::engine::general_purpose::STANDARD.encode("image/png");
        let data = base64::engine::general_purpose::STANDARD.encode(b"png-data");
        let stream = format!(
            "before\x1b]5522;type=write:id=req-1\x1b\\\
             \x1b]5522;type=wdata:mime={mime};{data}\x1b\\\
             \x1b]5522;type=wdata\x1b\\after"
        );
        DaemonPane::spawn_reader(
            state.clone(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(OutputGate::new()),
            ReaderEnds {
                reader: Box::new(std::io::Cursor::new(stream.into_bytes())),
                writer: null_writer(),
            },
            || false,
            ForegroundProbes {
                group: Box::new(|| None),
                remote: Box::new(|| None),
                agent: Box::new(|| facts::AgentProbe::Unavailable),
                cwd: Box::new(|| None),
                local_group: |_| Some(true),
            },
            Arc::new(DeathReporter::new(|| {})),
        )
        .join()
        .unwrap();

        assert_eq!(state.lock().unwrap().ring.flatten(), b"beforeafter");
        assert!(matches!(
            controller_rx.try_recv(),
            Ok(DaemonMsg::Output(bytes)) if bytes == b"before"
        ));
        let frame = match controller_rx.try_recv().unwrap() {
            DaemonMsg::ClipboardWrite(frame) => frame,
            other => panic!("expected ClipboardWrite, got {other:?}"),
        };
        let write = crate::core::clipboard::ClipboardWrite::decode_frame(frame).unwrap();
        assert_eq!(write.mime, "image/png");
        assert_eq!(write.data, b"png-data");
        assert_eq!(write.id.as_deref(), Some("req-1"));
        assert!(matches!(
            controller_rx.try_recv(),
            Ok(DaemonMsg::Output(bytes)) if bytes == b"after"
        ));

        assert!(matches!(
            observer_rx.try_recv(),
            Ok(DaemonMsg::Output(bytes)) if bytes == b"before"
        ));
        assert!(matches!(
            observer_rx.try_recv(),
            Ok(DaemonMsg::Output(bytes)) if bytes == b"after"
        ));
        assert!(
            !observer_rx
                .try_iter()
                .any(|msg| matches!(msg, DaemonMsg::ClipboardWrite(_))),
            "an observer must never receive a clipboard side effect"
        );
    }

    #[test]
    fn reader_rejects_clipboard_images_when_permission_is_off() {
        use base64::Engine as _;

        let state = Arc::new(Mutex::new(test_state(true)));
        let (controller_tx, controller_rx) = mpsc::channel();
        attach_subscriber(&mut state.lock().unwrap(), controller_tx);
        drain(&controller_rx);

        #[derive(Clone)]
        struct SharedBuf(Arc<Mutex<Vec<u8>>>);
        impl Write for SharedBuf {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let sink = Arc::new(Mutex::new(Vec::new()));
        let writer: Arc<Mutex<Box<dyn Write + Send>>> =
            Arc::new(Mutex::new(Box::new(SharedBuf(sink.clone()))));
        let mime = base64::engine::general_purpose::STANDARD.encode("image/png");
        let data = base64::engine::general_purpose::STANDARD.encode(b"png-data");
        let stream = format!(
            "\x1b]5522;type=write:id=nope\x1b\\\
             \x1b]5522;type=wdata:mime={mime};{data}\x1b\\\
             \x1b]5522;type=wdata\x1b\\"
        );
        DaemonPane::spawn_reader(
            state.clone(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(OutputGate::new()),
            ReaderEnds {
                reader: Box::new(std::io::Cursor::new(stream.into_bytes())),
                writer,
            },
            || false,
            ForegroundProbes {
                group: Box::new(|| None),
                remote: Box::new(|| None),
                agent: Box::new(|| facts::AgentProbe::Unavailable),
                cwd: Box::new(|| None),
                local_group: |_| Some(true),
            },
            Arc::new(DeathReporter::new(|| {})),
        )
        .join()
        .unwrap();

        assert!(state.lock().unwrap().ring.flatten().is_empty());
        assert!(
            !controller_rx
                .try_iter()
                .any(|msg| matches!(msg, DaemonMsg::ClipboardWrite(_)))
        );
        assert_eq!(
            *sink.lock().unwrap(),
            crate::core::clipboard::response(Some("nope"), "EPERM")
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_two_endpoints_are_siblings_derived_from_one_config_dir() {
        // The bug this pins: the control socket used to ignore the config dir
        // and sit in ~/.local/share/lyrel as `daemon.sock`, the same basename the
        // pane socket uses. A `--config-dir` server therefore published someone
        // else's control endpoint, and anything deriving one path from the other
        // by filename got the wrong socket. Both must come from the config dir,
        // and they must not collide.
        let dir = std::path::Path::new("/tmp/lyrel-endpoint-test");
        let pane = crate::daemon::transport::socket_path_for(dir);
        let control = crate::host::server::socket_path_in(dir, &[]).expect("short enough path");

        assert_eq!(pane.parent(), control.parent(), "one directory, two files");
        assert_ne!(
            pane.file_name(),
            control.file_name(),
            "same basename is what made them indistinguishable"
        );
        assert_eq!(pane, dir.join("daemon.sock"));
        assert_eq!(control, dir.join("control.sock"));
    }

    /// A quick launch types the agent's command the moment the shell is up, so
    /// the agent's whole first screen can land inside the poll interval of the
    /// prompt it was typed at — and then it waits for a key, printing nothing
    /// more. Probing only on the interval, the pane never found out an agent
    /// was running. A change of foreground process group now probes at once.
    #[test]
    fn a_new_foreground_group_is_probed_inside_the_poll_interval() {
        struct Chunks(std::collections::VecDeque<Vec<u8>>);

        impl Read for Chunks {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                match self.0.pop_front() {
                    Some(chunk) => {
                        buf[..chunk.len()].copy_from_slice(&chunk);
                        Ok(chunk.len())
                    }
                    None => Ok(0),
                }
            }
        }

        let probes_for = |groups: Vec<crate::daemon::procinfo::MediaProcessRoot>| {
            let state = Arc::new(Mutex::new(test_state(true)));
            let probes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let counted = probes.clone();
            let groups = Mutex::new(groups.into_iter());
            let handle = DaemonPane::spawn_reader(
                state,
                Arc::new(AtomicBool::new(false)),
                Arc::new(OutputGate::new()),
                ReaderEnds {
                    // Plain output, no prompt marks: only the interval or the
                    // group can trigger a probe.
                    reader: Box::new(Chunks(
                        [b"$ ".to_vec(), b"agent screen".to_vec()]
                            .into_iter()
                            .collect(),
                    )),
                    writer: null_writer(),
                },
                || false,
                ForegroundProbes {
                    group: Box::new(move || groups.lock().unwrap().next()),
                    remote: Box::new(|| None),
                    agent: Box::new(move || {
                        counted.fetch_add(1, Ordering::SeqCst);
                        facts::AgentProbe::Unavailable
                    }),
                    cwd: Box::new(|| None),
                    local_group: |_| Some(true),
                },
                Arc::new(DeathReporter::new(|| {})),
            );
            handle.join().unwrap();
            probes.load(Ordering::SeqCst)
        };

        assert_eq!(
            probes_for(vec![10, 10]),
            1,
            "same program: the interval rules"
        );
        assert_eq!(
            probes_for(vec![10, 11]),
            2,
            "a new program is probed at once"
        );
    }

    /// A full-screen program that has run long enough to push its `?1049h`
    /// and its first full paint out of the ring: what is left is differences.
    fn state_running_a_long_lived_program() -> PaneState {
        let mut st = test_state(true);
        record_output(&mut st, b"\x1b[?1049h\x1b[2Jthe first full paint");
        record_output(&mut st, &vec![b'x'; RING_CAP]);
        st
    }

    /// The resizes a nudge makes, in order.
    fn run_recorded_nudge(
        transient: WinSize,
        settled: impl FnOnce() -> Option<WinSize> + Send + 'static,
    ) -> Vec<WinSize> {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&calls);
        run_redraw_nudge(
            transient,
            Duration::from_millis(1),
            Box::new(move |size| record.lock().unwrap().push(size)),
            settled,
        )
        .expect("spawn the nudge thread")
        .join()
        .unwrap();
        calls.lock().unwrap().clone()
    }

    /// #1122: a client reattaching to such a program gets the alternate screen
    /// and a stream of differences from a screen it never saw. The pty steps
    /// a row away and back, so the program hears a size change and repaints.
    #[test]
    fn a_reattach_after_the_first_paint_left_the_ring_makes_the_program_repaint() {
        let mut st = state_running_a_long_lived_program();
        let (tx, _rx) = mpsc::channel();
        attach_subscriber_with_permissions(&mut st, tx, &OutputGate::new(), false, true, false);

        let transient = redraw_nudge(&mut st, true, std::time::Instant::now())
            .expect("the screen the program painted is gone from the ring");
        assert_eq!(transient, ws(80, 23), "one row off the pane's own size");

        let st = Arc::new(Mutex::new(st));
        let settled = Arc::clone(&st);
        let calls = run_recorded_nudge(transient, move || {
            let st = settled.lock().unwrap();
            st.alive.then(|| st.ring.size())
        });
        assert_eq!(
            calls,
            vec![ws(80, 23), ws(80, 24)],
            "away and back to where the pane was"
        );
        // Only the pty moved: the ring is still at the pane's size, so no
        // client saw a change.
        assert_eq!(st.lock().unwrap().ring.size(), ws(80, 24));
    }

    #[test]
    fn a_reattach_that_replays_whole_leaves_the_program_alone() {
        let now = std::time::Instant::now();

        // The program's start is still in the ring: the replay rebuilds it.
        let mut st = test_state(true);
        record_output(&mut st, b"\x1b[?1049h\x1b[2Jthe first full paint");
        record_output(&mut st, &vec![b'x'; 4096]);
        assert_eq!(redraw_nudge(&mut st, true, now), None, "nothing was lost");

        // The ring dropped its front, but nothing is in the alternate screen:
        // a shell's scrollback replays as what it is.
        let mut st = test_state(true);
        record_output(&mut st, b"$ cat big.log\r\n");
        record_output(&mut st, &vec![b'x'; RING_CAP]);
        assert_eq!(redraw_nudge(&mut st, true, now), None, "primary screen");

        // Left the alternate screen, and the ring cut through both switches.
        let mut st = state_running_a_long_lived_program();
        record_output(&mut st, b"\x1b[?1049l$ ");
        record_output(&mut st, &vec![b'x'; RING_CAP]);
        assert_eq!(redraw_nudge(&mut st, true, now), None, "program left");

        let mut st = state_running_a_long_lived_program();
        assert_eq!(
            redraw_nudge(&mut st, false, now),
            None,
            "no program owns the pane to repaint"
        );

        let mut st = state_running_a_long_lived_program();
        st.alive = false;
        assert_eq!(redraw_nudge(&mut st, true, now), None, "pane is dead");
    }

    #[test]
    fn a_burst_of_reattaches_makes_one_nudge() {
        let mut st = state_running_a_long_lived_program();
        let now = std::time::Instant::now();
        assert!(redraw_nudge(&mut st, true, now).is_some());
        assert_eq!(
            redraw_nudge(&mut st, true, now + Duration::from_millis(500)),
            None,
            "the repaint the first one asked for is on its way"
        );
        assert!(
            redraw_nudge(&mut st, true, now + REDRAW_NUDGE_COOLDOWN).is_some(),
            "a reattach well after it is nudged again"
        );
    }

    /// The size put back is the pane's size when it is put back: a resize that
    /// landed in between is what the pty ends at.
    #[test]
    fn a_nudge_puts_back_the_size_the_pane_has_by_then() {
        let calls = run_recorded_nudge(ws(80, 23), || Some(ws(100, 30)));
        assert_eq!(calls, vec![ws(80, 23), ws(100, 30)]);

        let calls = run_recorded_nudge(ws(80, 23), || None);
        assert_eq!(calls, vec![ws(80, 23)], "a pane that died is left alone");
    }

    #[test]
    fn a_one_row_pane_is_nudged_a_row_taller() {
        let mut st = state_running_a_long_lived_program();
        st.ring.resize(ws(80, 1));
        assert_eq!(
            redraw_nudge(&mut st, true, std::time::Instant::now()),
            Some(ws(80, 2))
        );
    }

    #[cfg(windows)]
    #[test]
    fn real_conpty_pip_shrink_and_restore_reflows_wrapped_lines() {
        let (tx, rx) = std::sync::mpsc::channel();
        let pane = DaemonPane::spawn(
            1,
            PaneSpawnSpec {
                cwd: None,
                size: ws(120, 35),
                shell: Some(ShellSpec {
                    program: "pwsh.exe".into(),
                    args: vec!["-NoLogo".into(), "-NoProfile".into()],
                    args_are_lyrel_defaults: false,
                }),
            },
            None,
            None,
            None,
            false,
            || {},
        )
        .expect("spawn real conpty pane");
        pane.attach(tx);
        let mut graphics = crate::core::graphics_state::GraphicsState::with_resize_mode(
            ws(120, 35),
            crate::core::terminal_resize::ResizeMode::LocalConpty,
        );
        std::thread::sleep(Duration::from_millis(800));
        while let Ok(msg) = rx.try_recv() {
            match msg {
                DaemonMsg::Size(sz) => {
                    graphics.resize(sz);
                }
                DaemonMsg::Output(bytes) => {
                    graphics.output(&bytes);
                }
                _ => {}
            }
        }
        let before_pip = format!("BEFORE_PIP_{}\r\n", "B".repeat(75));
        pane.write_input(format!("Write-Output '{}'\r\n", before_pip.trim()).as_bytes());
        let deadline_pre = std::time::Instant::now() + Duration::from_secs(15);
        let mut seen_pre = Vec::new();
        while std::time::Instant::now() < deadline_pre {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(DaemonMsg::Size(sz)) => {
                    graphics.resize(sz);
                }
                Ok(DaemonMsg::Output(bytes)) => {
                    graphics.output(&bytes);
                    seen_pre.extend_from_slice(&bytes);
                    if seen_pre.windows(10).any(|w| w == b"BBBBBBBBBB") {
                        std::thread::sleep(Duration::from_millis(300));
                        while let Ok(msg) = rx.try_recv() {
                            match msg {
                                DaemonMsg::Size(sz) => {
                                    graphics.resize(sz);
                                }
                                DaemonMsg::Output(more) => {
                                    graphics.output(&more);
                                }
                                _ => {}
                            }
                        }
                        break;
                    }
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }
        pane.resize(ws(35, 15));
        std::thread::sleep(Duration::from_millis(300));
        while let Ok(msg) = rx.try_recv() {
            match msg {
                DaemonMsg::Size(sz) => {
                    graphics.resize(sz);
                }
                DaemonMsg::Output(bytes) => {
                    graphics.output(&bytes);
                }
                _ => {}
            }
        }
        let cmd = "1..18 | ForEach-Object { \"LINE_${_}: \" + ('X' * 65) }\r\n";
        pane.write_input(cmd.as_bytes());
        let mut seen_during_pip = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while std::time::Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(DaemonMsg::Size(sz)) => {
                    graphics.resize(sz);
                }
                Ok(DaemonMsg::Output(bytes)) => {
                    graphics.output(&bytes);
                    seen_during_pip.extend_from_slice(&bytes);
                    if seen_during_pip.windows(7).any(|w| w == b"LINE_18") {
                        std::thread::sleep(Duration::from_millis(400));
                        while let Ok(msg) = rx.recv_timeout(Duration::from_millis(50)) {
                            match msg {
                                DaemonMsg::Size(sz) => {
                                    graphics.resize(sz);
                                }
                                DaemonMsg::Output(more) => {
                                    graphics.output(&more);
                                    seen_during_pip.extend_from_slice(&more);
                                }
                                _ => {}
                            }
                        }
                        break;
                    }
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }
        let expected_before = format!("BEFORE_PIP_{}", "B".repeat(75));
        let expected = format!("LINE_18: {}", "X".repeat(65));
        let mut seen_after_restore = Vec::new();
        pane.resize(ws(120, 35));
        let restore_deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < restore_deadline {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(DaemonMsg::Size(sz)) => {
                    graphics.resize(sz);
                }
                Ok(DaemonMsg::Output(bytes)) => {
                    graphics.output(&bytes);
                    seen_after_restore.extend_from_slice(&bytes);
                }
                Ok(_) => {}
                Err(_) => {
                    let rows = graphics.screen_rows();
                    if rows.iter().any(|r| r.contains(&expected_before))
                        && rows.iter().any(|r| r.contains(&expected))
                    {
                        break;
                    }
                }
            }
        }
        pane.kill();
        let rows = graphics.screen_rows();
        assert!(
            rows.iter().any(|r| r.contains(&expected_before)),
            "real ConPTY line printed before PiP must reflow back onto one line after 120x35 -> 35x15 -> 120x35! rows={rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.contains(&expected)),
            "real ConPTY scrolled output after resize 35x15 -> 120x35 must reflow onto one line! seen_after_restore={:?}, rows={rows:?}",
            String::from_utf8_lossy(&seen_after_restore)
        );
        let _ = (seen_during_pip,);
    }

    #[test]
    fn idle_reclamation_disk_full_retains_dirty_ring_cleanly() {
        let state = Mutex::new(test_state(true));
        {
            let mut st = state.lock().unwrap();
            st.id = 42;
            record_output(&mut st, b"important unsaved output\r\n");
        }
        let err = reclaim_idle_terminal_state_with(&state, |_, _, _| {
            Err(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                "simulated ENOSPC",
            ))
        })
        .expect_err("disk-full save must surface error");
        assert_eq!(err.kind(), std::io::ErrorKind::StorageFull);

        let st = state.lock().unwrap();
        assert!(
            !st.ring.is_reclaimed(),
            "failed save must not mark ring reclaimed"
        );
        assert_eq!(
            st.ring.resident_bytes(),
            b"important unsaved output\r\n".len(),
            "dirty ring bytes must remain resident in memory"
        );
        assert_eq!(
            st.last_saved_mark, None,
            "last_saved_mark must not advance on failed save"
        );
    }

    #[test]
    fn idle_reclamation_saves_frees_and_rehydrates_seamlessly() {
        let state = Mutex::new(test_state(true));
        {
            let mut st = state.lock().unwrap();
            st.id = 77;
            record_output(&mut st, b"before idle\r\n");
        }
        let saved: Mutex<Option<Vec<crate::daemon::scrollback::Segment>>> = Mutex::new(None);
        let freed = reclaim_idle_terminal_state_with(&state, |_id, segs, _title| {
            *saved.lock().unwrap() = Some(segs.to_vec());
            Ok(())
        })
        .expect("save should succeed");
        assert_eq!(freed, b"before idle\r\n".len());
        {
            let st = state.lock().unwrap();
            assert!(st.ring.is_reclaimed());
            assert_eq!(st.ring.resident_bytes(), 0);
            assert_eq!(st.last_saved_mark, Some(b"before idle\r\n".len() as u64));
        }

        // Rehydrate on wake and verify full continuity.
        hydrate_reclaimed_ring_with(&state, |_| {
            saved.lock().unwrap().clone().map(|segs| (segs, None))
        });
        {
            let mut st = state.lock().unwrap();
            assert!(!st.ring.is_reclaimed());
            assert_eq!(st.ring.resident_bytes(), b"before idle\r\n".len());
            record_output(&mut st, b"after wake\r\n");
            let snap = st.ring.persistence_snapshot();
            let combined: Vec<u8> = snap.into_iter().flat_map(|s| s.bytes).collect();
            assert_eq!(combined, b"before idle\r\nafter wake\r\n");
        }
    }

    #[test]
    fn idle_reclamation_preserves_live_images_without_disk_persistence() {
        let state = Arc::new(Mutex::new(test_state(true)));
        state.lock().unwrap().id = 99;
        let gate = OutputGate::new();
        let writer = null_writer();
        let mut resume = crate::daemon::resume::ResumeSniffer::new();
        let mut clipboard = ClipboardSniffer::default();
        let mut glyph = GlyphSniffer::new();
        let mut graphics = GraphicsSniffer::new_local(true);
        let mut discovery = crate::core::xtgettcap::Sniffer::default();
        // 1x1 RGBA Kitty direct transmit + placement (`a=T`) followed by text.
        let chunk = b"\x1b_Ga=T,i=9,p=1,f=32,s=1,v=1,q=2;/wAA/w==\x1b\\text beside image\r\n";
        let extracted = graphics_reader::extract(
            chunk,
            &mut resume,
            &mut clipboard,
            &mut glyph,
            &mut graphics,
            &mut || crate::core::kitty_graphics::MediaLocality::Verified,
            &mut discovery,
        );
        graphics_reader::consume(extracted, &state, &gate, &writer, None, &mut graphics);
        assert!(
            state
                .lock()
                .unwrap()
                .graphics
                .as_ref()
                .unwrap()
                .has_live_images(),
            "pane should have a live Kitty image before idle reclamation"
        );

        let persisted_bytes: Mutex<Vec<u8>> = Mutex::new(Vec::new());
        reclaim_idle_terminal_state_with(&state, |_id, segs, _title| {
            let mut buf = persisted_bytes.lock().unwrap();
            for seg in segs {
                buf.extend_from_slice(&seg.bytes);
            }
            Ok(())
        })
        .expect("idle reclamation should succeed");

        // Live images remain in memory and are NEVER written to disk.
        let st = state.lock().unwrap();
        let graphics_state = st.graphics.as_ref().unwrap();
        assert!(
            graphics_state.has_live_images(),
            "live images must remain resident after idle reclamation"
        );
        let replay = graphics_state.replay();
        assert!(
            replay.iter().any(|(effects, _)| {
                effects
                    .iter()
                    .any(|e| matches!(e, GraphicsEffect::Frame(_) | GraphicsEffect::Update(_)))
            }),
            "live image resource must still be replayable"
        );
        assert!(
            !persisted_bytes
                .lock()
                .unwrap()
                .windows(3)
                .any(|w| w == b"\x1b_G"),
            "persisted scrollback must never contain Kitty image payloads"
        );
        assert!(
            persisted_bytes
                .lock()
                .unwrap()
                .ends_with(b"text beside image\r\n"),
            "normal text scrollback must still be persisted"
        );
    }

    static IDLE_ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn real_pty_idle_reclamation_preserves_pid_answers_metadata_and_wakes_gap_free() {
        let _env_guard = IDLE_ENV_LOCK.lock().unwrap();
        let _dir = tempfile::tempdir().expect("isolated working dir");
        struct ForgetScrollback(u64);
        impl Drop for ForgetScrollback {
            fn drop(&mut self) {
                crate::daemon::scrollback::forget(self.0);
            }
        }
        let _forget = ForgetScrollback(56801);
        // Use a short idle timeout so the real PTY enters idle reclamation quickly.
        let prev = std::env::var_os("LYREL_IDLE_RECLAIM_MS");
        unsafe {
            std::env::set_var("LYREL_IDLE_RECLAIM_MS", "150");
        }
        struct RestoreEnv(Option<std::ffi::OsString>);
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => unsafe { std::env::set_var("LYREL_IDLE_RECLAIM_MS", v) },
                    None => unsafe { std::env::remove_var("LYREL_IDLE_RECLAIM_MS") },
                }
            }
        }
        let _restore = RestoreEnv(prev);

        let shell = if cfg!(windows) {
            ShellSpec {
                program: "cmd.exe".into(),
                args: vec!["/Q".into()],
                args_are_lyrel_defaults: false,
            }
        } else {
            ShellSpec {
                program: "/bin/sh".into(),
                args: Vec::new(),
                args_are_lyrel_defaults: false,
            }
        };
        let pane = DaemonPane::spawn(
            56801,
            PaneSpawnSpec {
                cwd: Some(_dir.path().to_path_buf()),
                size: ws(80, 24),
                shell: Some(shell),
            },
            None,
            None,
            None,
            false,
            || {},
        )
        .expect("spawn real PTY pane");

        let pid_before = pane.backend.local_shell_pid().expect("shell pid");
        let (tx, rx) = mpsc::channel();
        let _epoch = pane.attach(tx);
        pane.write_input(b"echo BEFORE_IDLE_568\r\n");

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut seen = Vec::new();
        while std::time::Instant::now() < deadline {
            if let Ok(DaemonMsg::Output(bytes)) = rx.recv_timeout(Duration::from_millis(50)) {
                seen.extend_from_slice(&bytes);
                if seen.windows(15).any(|w| w == b"BEFORE_IDLE_568") {
                    break;
                }
            }
        }
        assert!(
            seen.windows(15).any(|w| w == b"BEFORE_IDLE_568"),
            "initial output should arrive before idle; saw {:?}",
            String::from_utf8_lossy(&seen)
        );

        // Wait for the pane to release its dedicated reader thread to the shared wake mechanism.
        let idle_deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !pane.is_idle_reclaimed() && std::time::Instant::now() < idle_deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            pane.is_idle_reclaimed(),
            "idle pane must release its dedicated reader thread"
        );
        assert!(pane.alive(), "idle reclamation must keep the process alive");
        assert_eq!(
            pane.backend.local_shell_pid(),
            Some(pid_before),
            "process identity must remain unchanged while idle"
        );

        // Polling status, ports, title, cwd, program/agent metadata must NEVER wake the idle pane.
        let info = pane.info();
        assert!(info.alive);
        let procs = pane.procs();
        assert!(procs.context.is_some());
        let _ = pane.agent_state();
        let _ = pane.remote_context();
        let _ = pane.scrollback_mark();
        assert!(
            pane.is_idle_reclaimed(),
            "metadata polling must NEVER wake an idle pane"
        );

        // User input wakes the pane with the exact same PID and continuous output.
        pane.write_input(b"echo AFTER_WAKE_568\r\n");
        let wake_deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut after_seen = Vec::new();
        while std::time::Instant::now() < wake_deadline {
            if let Ok(DaemonMsg::Output(bytes)) = rx.recv_timeout(Duration::from_millis(50)) {
                after_seen.extend_from_slice(&bytes);
                if after_seen.windows(14).any(|w| w == b"AFTER_WAKE_568") {
                    break;
                }
            }
        }
        assert!(
            after_seen.windows(14).any(|w| w == b"AFTER_WAKE_568"),
            "input must wake reclaimed pane with continuous output; saw {:?}",
            String::from_utf8_lossy(&after_seen)
        );
        assert_eq!(
            pane.backend.local_shell_pid(),
            Some(pid_before),
            "woken pane must retain the exact same process identity"
        );

        // Now verify spontaneous OUTPUT wake (no user input after going idle):
        // start a delayed echo so the pane goes idle first, then wakes on output alone.
        let delayed_cmd: &[u8] = if cfg!(windows) {
            b"ping -n 2 127.0.0.1 >nul && echo OUTPUT_WAKE_568\r\n"
        } else {
            b"(sleep 0.4; echo OUTPUT_WAKE_568) &\r\n"
        };
        pane.write_input(delayed_cmd);
        let idle_again_deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !pane.is_idle_reclaimed() && std::time::Instant::now() < idle_again_deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            pane.is_idle_reclaimed(),
            "pane should re-enter idle reclamation before delayed output arrives"
        );

        let output_wake_deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut output_wake_seen = Vec::new();
        while std::time::Instant::now() < output_wake_deadline {
            if let Ok(DaemonMsg::Output(bytes)) = rx.recv_timeout(Duration::from_millis(50)) {
                output_wake_seen.extend_from_slice(&bytes);
                if output_wake_seen
                    .windows(15)
                    .any(|w| w == b"OUTPUT_WAKE_568")
                {
                    break;
                }
            }
        }
        assert!(
            output_wake_seen
                .windows(15)
                .any(|w| w == b"OUTPUT_WAKE_568"),
            "new output must wake reclaimed pane automatically; saw {:?}",
            String::from_utf8_lossy(&output_wake_seen)
        );
        assert_eq!(
            pane.backend.local_shell_pid(),
            Some(pid_before),
            "output-woken pane must retain the exact same process identity"
        );
        pane.kill();
    }

    #[test]
    fn ssh_stream_idle_reclamation_wakes_on_output_without_dropping_bytes() {
        let _env_guard = IDLE_ENV_LOCK.lock().unwrap();
        let prev = std::env::var_os("LYREL_IDLE_RECLAIM_MS");
        unsafe {
            std::env::set_var("LYREL_IDLE_RECLAIM_MS", "80");
        }
        struct RestoreEnv(Option<std::ffi::OsString>);
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => unsafe { std::env::set_var("LYREL_IDLE_RECLAIM_MS", v) },
                    None => unsafe { std::env::remove_var("LYREL_IDLE_RECLAIM_MS") },
                }
            }
        }
        let _restore = RestoreEnv(prev);

        let bridge = crate::daemon::ssh::session::make_bridge();
        let state = Arc::new(Mutex::new(test_state(true)));
        state.lock().unwrap().id = 56802;
        let shutting_down = Arc::new(AtomicBool::new(false));
        let gate = Arc::new(OutputGate::new());
        let ctrl = ReaderControl::new();
        let (tx, rx) = mpsc::channel();
        attach_subscriber(&mut state.lock().unwrap(), tx);
        drain(&rx);

        let handle = DaemonPane::spawn_managed_reader(
            state.clone(),
            shutting_down.clone(),
            gate,
            idle_wake::PaneStream::Ssh(bridge.reader),
            null_writer(),
            || false,
            ForegroundProbes {
                group: Box::new(|| None),
                remote: Box::new(|| None),
                agent: Box::new(|| facts::AgentProbe::Unavailable),
                cwd: Box::new(|| None),
                local_group: crate::daemon::procinfo::foreground_group_is_local,
            },
            Arc::new(DeathReporter::new(|| {})),
            Some(ctrl.clone()),
        );
        ctrl.state.lock().unwrap().phase = ReaderPhase::Active(Some(handle));

        // Wait for the SSH stream reader to park on the shared Tokio runtime.
        let idle_deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !matches!(ctrl.state.lock().unwrap().phase, ReaderPhase::Idle(_))
            && std::time::Instant::now() < idle_deadline
        {
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(
            matches!(ctrl.state.lock().unwrap().phase, ReaderPhase::Idle(_)),
            "idle SSH pane must park on shared Tokio wake task"
        );

        // Send output over the SSH channel — must wake and deliver every byte gap-free.
        bridge
            .data_tx
            .blocking_send(b"SSH_WAKE_CHUNK_1|".to_vec())
            .expect("send chunk 1");
        bridge
            .data_tx
            .blocking_send(b"SSH_WAKE_CHUNK_2".to_vec())
            .expect("send chunk 2");
        drop(bridge.data_tx);

        let mut received = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(DaemonMsg::Output(bytes)) => received.extend_from_slice(&bytes),
                Ok(DaemonMsg::Exited { .. }) => break,
                _ => {}
            }
        }
        assert_eq!(
            received, b"SSH_WAKE_CHUNK_1|SSH_WAKE_CHUNK_2",
            "SSH output wake must deliver every byte in order with zero gaps"
        );
        shutting_down.store(true, Ordering::SeqCst);
    }

    #[cfg(windows)]
    fn current_process_thread_count() -> usize {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        };
        let pid = std::process::id();
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snap == INVALID_HANDLE_VALUE {
            return 0;
        }
        let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut count = 0usize;
        if unsafe { Thread32First(snap, &mut entry) } != 0 {
            loop {
                if entry.th32OwnerProcessID == pid {
                    count += 1;
                }
                if unsafe { Thread32Next(snap, &mut entry) } == 0 {
                    break;
                }
            }
        }
        unsafe {
            CloseHandle(snap);
        }
        count
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "recorded benchmark for #568; run explicitly with --ignored --nocapture"]
    fn benchmark_idle_reclamation_threads_memory_and_wake_latency() {
        let _env_guard = IDLE_ENV_LOCK.lock().unwrap();
        let _dir = tempfile::tempdir().expect("isolated working dir");
        let prev = std::env::var_os("LYREL_IDLE_RECLAIM_MS");
        unsafe {
            std::env::set_var("LYREL_IDLE_RECLAIM_MS", "200");
        }
        struct RestoreEnv(Option<std::ffi::OsString>);
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => unsafe { std::env::set_var("LYREL_IDLE_RECLAIM_MS", v) },
                    None => unsafe { std::env::remove_var("LYREL_IDLE_RECLAIM_MS") },
                }
            }
        }
        let _restore = RestoreEnv(prev);

        const PANE_COUNT: usize = 8;
        let mut panes = Vec::with_capacity(PANE_COUNT);
        let mut rxs = Vec::with_capacity(PANE_COUNT);
        for i in 0..PANE_COUNT {
            let id = 56900 + i as u64;
            let pane = DaemonPane::spawn(
                id,
                PaneSpawnSpec {
                    cwd: Some(_dir.path().to_path_buf()),
                    size: ws(80, 24),
                    shell: Some(ShellSpec {
                        program: "cmd.exe".into(),
                        args: vec!["/Q".into()],
                        args_are_lyrel_defaults: false,
                    }),
                },
                None,
                None,
                None,
                false,
                || {},
            )
            .expect("spawn benchmark pane");
            let (tx, rx) = mpsc::channel();
            let _ = pane.attach(tx);
            // Emit ~16 KiB of output per pane so ring reclamation is measurable.
            pane.write_input(b"for /L %i in (1,1,200) do @echo BENCH_LINE_%i_01234567890123456789012345678901234567890123456789\r\n");
            panes.push(pane);
            rxs.push(rx);
        }

        // Wait for output to finish on all panes while active.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        for (idx, rx) in rxs.iter().enumerate() {
            let mut seen = Vec::new();
            while std::time::Instant::now() < deadline {
                if let Ok(DaemonMsg::Output(b)) = rx.recv_timeout(Duration::from_millis(50)) {
                    seen.extend_from_slice(&b);
                    if seen.windows(14).any(|w| w == b"BENCH_LINE_200") {
                        break;
                    }
                }
            }
            assert!(
                seen.windows(14).any(|w| w == b"BENCH_LINE_200"),
                "pane {idx} did not finish active output"
            );
        }

        let threads_active = current_process_thread_count();
        let ring_bytes_active: usize = panes
            .iter()
            .map(|p| p.state.lock().unwrap().ring.resident_bytes())
            .sum();

        // Wait for all panes to enter idle reclamation.
        let idle_deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !panes.iter().all(|p| p.is_idle_reclaimed())
            && std::time::Instant::now() < idle_deadline
        {
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            panes.iter().all(|p| p.is_idle_reclaimed()),
            "all benchmark panes must enter idle reclamation"
        );
        // Allow OS thread teardown to settle.
        std::thread::sleep(Duration::from_millis(100));

        let threads_idle = current_process_thread_count();
        let ring_bytes_idle: usize = panes
            .iter()
            .map(|p| p.state.lock().unwrap().ring.resident_bytes())
            .sum();

        // Measure input-wake latency across all 8 panes.
        let mut wake_latencies_ms = Vec::with_capacity(PANE_COUNT);
        for (pane, rx) in panes.iter().zip(rxs.iter()) {
            let t0 = std::time::Instant::now();
            pane.write_input(b"echo WAKE_PING\r\n");
            let mut seen = Vec::new();
            let wdl = std::time::Instant::now() + Duration::from_secs(5);
            while std::time::Instant::now() < wdl {
                if let Ok(DaemonMsg::Output(b)) = rx.recv_timeout(Duration::from_millis(10)) {
                    seen.extend_from_slice(&b);
                    if seen.windows(9).any(|w| w == b"WAKE_PING") {
                        break;
                    }
                }
            }
            wake_latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }

        for pane in &panes {
            let id = pane.id;
            pane.kill();
            crate::daemon::scrollback::forget(id);
        }

        let avg_wake_ms = wake_latencies_ms.iter().sum::<f64>() / wake_latencies_ms.len() as f64;
        eprintln!(
            "[bench #568 Windows x86_64 ConPTY, {PANE_COUNT} panes] \
             threads: active={threads_active} -> idle={threads_idle} (delta=-{}); \
             resident_ring_bytes: active={ring_bytes_active} -> idle={ring_bytes_idle}; \
             wake_latency_ms: avg={avg_wake_ms:.2}ms samples={wake_latencies_ms:.2?}",
            threads_active.saturating_sub(threads_idle),
        );
        assert!(
            threads_idle < threads_active,
            "idle reclamation must reduce OS thread count ({threads_active} -> {threads_idle})"
        );
        assert_eq!(ring_bytes_idle, 0, "idle panes must reclaim ring bytes");
    }
}
