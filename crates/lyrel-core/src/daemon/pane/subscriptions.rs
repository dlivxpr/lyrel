//! 同一 PaneState 锁内拥有订阅身份、顺序回放与输出背压；不创建额外锁或消费者。
pub(crate) mod capacity;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use super::GraphicsFrame;
use super::facts::PaneFacts;
use super::graphics_admission::{GraphicsAdmissionBroker, OfferSpec};
use super::replay::{DEFAULT_VIEWPORT_CHECKPOINT_BYTES, RING_CAP, ReplayRing};
use crate::core::glyph_protocol::{GlyphFrame, GlyphSession};
use crate::core::kitty_graphics::{GraphicsEffect, GraphicsState};
use crate::core::term_modes::TerminalModes;
use crate::daemon::protocol::{DaemonMsg, HistoryPage, SshPhase, WinSize};

pub struct GraphicsReplayAdmission {
    endpoint: u64,
    offers: Vec<(u64, u32, u32, usize, usize)>,
    grants: Vec<super::graphics_admission::GraphicsGrant>,
    _work: Option<crate::core::graphics_state::retention::Work>,
}

impl GraphicsReplayAdmission {
    /// Offer waits run after releasing PaneState; the callback only checks currency.
    pub(super) fn prepare(
        endpoint: u64,
        broker: Arc<GraphicsAdmissionBroker>,
        resources: Vec<(u64, u32, u32, usize, usize)>,
        work: Option<crate::core::graphics_state::retention::Work>,
        current: impl Fn(&[(u64, u32, u32, usize, usize)]) -> bool,
    ) -> Result<Option<Self>, String> {
        let mut grants = Vec::with_capacity(resources.len());
        for &(key, width, height, encoded, metadata) in &resources {
            let Some(grant) = broker.request_after_release(
                Some(endpoint),
                OfferSpec {
                    key,
                    width,
                    height,
                    encoded_bytes: encoded,
                    metadata_bytes: metadata,
                },
                || current(&resources),
            ) else {
                if !current(&resources) {
                    return Ok(None);
                }
                return Err("Desktop graphics budget cannot admit retained session content".into());
            };
            grants.push(grant);
        }
        Ok(Some(Self {
            endpoint,
            offers: resources,
            grants,
            _work: work,
        }))
    }

    fn activate(
        &self,
        broker: &GraphicsAdmissionBroker,
        graphics: &Option<GraphicsState>,
    ) -> Result<bool, String> {
        if !graphics
            .as_ref()
            .map_or(self.offers.is_empty(), |graphics| {
                graphics.matches_offers(&self.offers)
            })
            || !self.grants.iter().all(|grant| grant.valid())
        {
            return Ok(false);
        }
        if !broker.activate(self.endpoint) {
            return Err("Graphics replay connection closed during admission".into());
        }
        Ok(true)
    }

    fn commit(self) {
        for grant in self.grants {
            grant.commit();
        }
    }
}

pub struct OutputGate {
    queued: AtomicI64,
    park: Mutex<()>,
    drained: Condvar,
}

impl OutputGate {
    const HIGH_WATER: i64 = 16 * 1024 * 1024;
    const MAX_WAIT: Duration = Duration::from_secs(2);

    pub(crate) fn new() -> Self {
        Self {
            queued: AtomicI64::new(0),
            park: Mutex::new(()),
            drained: Condvar::new(),
        }
    }

    pub(super) fn add(&self, n: usize) {
        self.queued.fetch_add(n as i64, Ordering::Relaxed);
    }

    pub fn sub(&self, n: usize) {
        let prev = self.queued.fetch_sub(n as i64, Ordering::Relaxed);
        if prev >= Self::HIGH_WATER && prev - (n as i64) < Self::HIGH_WATER {
            let _park = self.park.lock().unwrap();
            self.drained.notify_all();
        }
    }

    pub(super) fn reset(&self) {
        self.queued.store(0, Ordering::Relaxed);
        let _park = self.park.lock().unwrap();
        self.drained.notify_all();
    }

    pub(crate) fn queued_bytes(&self) -> i64 {
        self.queued.load(Ordering::Relaxed)
    }

    pub(super) fn wait_below_high_water(&self) {
        if self.queued.load(Ordering::Relaxed) < Self::HIGH_WATER {
            return;
        }
        let deadline = std::time::Instant::now() + Self::MAX_WAIT;
        let mut park = self.park.lock().unwrap();
        while self.queued.load(Ordering::Relaxed) >= Self::HIGH_WATER {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return;
            }
            let (guard, _) = self.drained.wait_timeout(park, left).unwrap();
            park = guard;
        }
    }
}

/// What an observer may have queued and not yet written: the replay it is
/// charged for on subscribing, which can be a whole ring, and as much again
/// of live output. Were it only a ring, a full one would leave no room while
/// its replay is still going out, and the first byte the pane printed in that
/// time would drop the observer.
pub(crate) const OBSERVER_BUDGET: i64 = 2 * RING_CAP as i64;

fn observer_budget() -> i64 {
    std::env::var("LYREL_OBSERVER_BUDGET_BYTES")
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .map(|v| v.clamp(4 * 1024, OBSERVER_BUDGET))
        .unwrap_or(OBSERVER_BUDGET)
}

/// Active role of a pane connection tracked by [`Subscriptions`] (#569).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRole {
    Controller(u64),
    Observer(u64),
}

/// What an observer dropped at its budget is told, last on its stream.
pub(crate) const OBSERVER_BEHIND: &str =
    "fell behind this pane's output; open it again to catch up";

/// The bytes a message counts against its stream's [`OutputGate`]: charged
/// when it is queued, credited back by the writer once it is on the wire. The
/// two sides must use this one measure, or a gate drifts until it throttles a
/// stream or drops an observer that has nothing queued.
pub(crate) fn gated_len(msg: &DaemonMsg) -> usize {
    match msg {
        DaemonMsg::Output(b) | DaemonMsg::Snapshot(b) | DaemonMsg::OutputSeq { bytes: b, .. } => {
            b.len()
        }
        DaemonMsg::ViewportCheckpoint(cp) => cp.byte_len(),
        DaemonMsg::HistoryPage(page) => page.byte_len(),
        DaemonMsg::CatchUp(cu) => cu.byte_len(),
        // Lifted from the same PTY read as the output around them.
        DaemonMsg::Graphics(b) => b.len(),
        DaemonMsg::ClipboardWrite(b) => b.len(),
        DaemonMsg::ProgramNote(note) => {
            // Conservatively account for JSON escapes and fixed envelope fields.
            6 * (note.body.len() + note.title.as_ref().map_or(0, String::len)) + 128
        }
        // Bounded by `ColorFrame`'s own 260-operation ceiling.
        DaemonMsg::Colors(b) => b.len(),
        // One full bounded glossary snapshot.
        DaemonMsg::GlyphState(b) => b.len(),
        _ => 0,
    }
}

struct Observer {
    id: u64,
    conn_id: u64,
    tx: Arc<Sender<DaemonMsg>>,
    gate: Arc<OutputGate>,
    /// This consumer negotiated authoritative colour frames.
    colors: bool,
    /// This consumer negotiated the retained glyph projection.
    glyphs: bool,
    /// This consumer asserted full monochrome glyph rendering (used if it takes control).
    glyph_render: bool,
    /// This consumer opted in to the daemon-owned program-status projection.
    program: bool,
    /// Whether this observer receives retained and live image frames.
    graphics: bool,
    /// This consumer opted in to viewport-first attach and sequenced output.
    viewport_attach: bool,
    /// This consumer opted in to multi-client control-role notifications and live demotion.
    multi_client: bool,
}

pub(super) struct Subscriptions {
    subscriber: Option<Arc<Sender<DaemonMsg>>>,
    subscriber_conn: Option<u64>,
    subscriber_gate: Option<Arc<OutputGate>>,
    subscriber_epoch: u64,
    /// The controller negotiated colour frames before it attached.
    subscriber_colors: bool,
    /// The controller negotiated the retained glyph projection.
    subscriber_glyphs: bool,
    /// The controller asserted it renders the complete monochrome contract;
    /// the only credential that lets the pane answer `s` with `fmt=glyf`.
    subscriber_glyph_render: bool,
    /// The controller opted in to the program-status projection.
    subscriber_program: bool,
    /// The controller opted in to viewport-first attach and sequenced output.
    subscriber_viewport_attach: bool,
    /// The controller opted in to multi-client control-role updates and live demotion.
    subscriber_multi_client: bool,
    observers: Vec<Observer>,
    observer_seq: u64,
    conn_seq: u64,
    allow_remote_clipboard_write: bool,
    // Native SSH keeps its profile permission across controller replacement.
    clipboard_write_from_spec: Option<bool>,
    admission: Arc<GraphicsAdmissionBroker>,
}

/// Borrowed replay inputs, not a second owner of pane or foreground state.
pub(super) struct ReplayState<'a> {
    pub ring: &'a ReplayRing,
    pub modes: &'a TerminalModes,
    /// The pane's accepted glossary, borrowed like the ring and facts.
    pub glyphs: Option<&'a GlyphSession>,
    pub facts: &'a PaneFacts,
    /// Validated program-status authority for the same live session.
    pub program: &'a crate::core::program_status::ProgramStatusStore,
    pub ssh_phase: &'a Option<SshPhase>,
    pub alive: bool,
    pub exit_code: Option<i32>,
}

/// Capability flags a controller or observer negotiated when it attached.
/// Bundled so the subscription entry points stay under the argument limit;
/// stored on the subscriber and threaded into replays.
#[derive(Clone, Copy, Default)]
pub(super) struct SubscriberCaps {
    /// The attaching client runs a foreground command (prompt readouts).
    pub foreground: bool,
    /// The consumer takes authoritative colour frames.
    pub colors: bool,
    /// The consumer takes the retained glyph projection.
    pub glyphs: bool,
    /// The consumer renders the complete monochrome contract.
    pub glyph_render: bool,
    /// The consumer takes the program-status projection.
    pub program: bool,
    /// This text observer explicitly requested `ReplayEnd` without image frames.
    pub replay_end: bool,
    /// The consumer opted in to viewport-first attach, sequenced output, and history paging.
    pub viewport_attach: bool,
    /// The consumer opted in to multi-client control-role notifications and live demotion.
    pub multi_client: bool,
    /// Optional sequence number for bounded incremental catch-up (`ObserveSince`).
    pub since_seq: Option<u64>,
}

/// A controller attach: who subscribes, the gate its output is charged to,
/// and its clipboard permission.
pub(super) struct ControllerAttach<'a> {
    pub subscriber: Arc<Sender<DaemonMsg>>,
    pub gate: &'a OutputGate,
    pub owned_gate: Option<Arc<OutputGate>>,
    pub allow_clipboard: bool,
}

/// An observer attach: who observes and the gate its replay and live share
/// are charged to.
pub(super) struct ObserverAttach {
    pub subscriber: Arc<Sender<DaemonMsg>>,
    pub gate: Arc<OutputGate>,
}

impl Subscriptions {
    pub(super) fn new(allow_clipboard: bool, spec_permission: Option<bool>) -> Self {
        Self {
            subscriber: None,
            subscriber_conn: None,
            subscriber_gate: None,
            subscriber_epoch: 0,
            subscriber_colors: false,
            subscriber_glyphs: false,
            subscriber_glyph_render: false,
            subscriber_program: false,
            subscriber_viewport_attach: false,
            subscriber_multi_client: false,
            observers: Vec::new(),
            observer_seq: 0,
            conn_seq: 0,
            allow_remote_clipboard_write: allow_clipboard,
            clipboard_write_from_spec: spec_permission,
            admission: Arc::new(GraphicsAdmissionBroker::default()),
        }
    }

    pub(super) fn active_controller_gate(&self) -> Option<Arc<OutputGate>> {
        self.subscriber_gate.clone()
    }

    pub(super) fn last_conn_id(&self) -> u64 {
        self.conn_seq
    }

    pub(super) fn role_of_conn(&self, conn_id: u64) -> Option<SessionRole> {
        if self.subscriber.is_some() && self.subscriber_conn == Some(conn_id) {
            return Some(SessionRole::Controller(self.subscriber_epoch));
        }
        self.observers
            .iter()
            .find(|observer| observer.conn_id == conn_id)
            .map(|observer| SessionRole::Observer(observer.id))
    }

    pub(super) fn admission(&self) -> &Arc<GraphicsAdmissionBroker> {
        &self.admission
    }

    pub(super) fn set_graphics_capacity(
        &self,
        graphics: &mut Option<GraphicsState>,
        encoded: u64,
        decoded: u64,
    ) -> bool {
        graphics.as_mut().is_none_or(|graphics| {
            graphics.set_capacity(
                usize::try_from(encoded).unwrap_or(usize::MAX),
                usize::try_from(decoded).unwrap_or(usize::MAX),
            )
        })
    }

    pub(super) fn replay_offers(
        &mut self,
        graphics: &mut Option<GraphicsState>,
        gate: &OutputGate,
    ) -> Result<
        (
            Vec<(u64, u32, u32, usize, usize)>,
            Option<crate::core::graphics_state::retention::Work>,
        ),
        String,
    > {
        self.publish_evictions(graphics, gate);
        match graphics {
            Some(graphics) => {
                let (resources, work) = graphics
                    .offer_resources()
                    .ok_or("Graphics replay metadata work budget exhausted")?;
                Ok((resources, Some(work)))
            }
            None => Ok((Vec::new(), None)),
        }
    }

    fn publish_evictions(&mut self, graphics: &mut Option<GraphicsState>, gate: &OutputGate) {
        let effects = graphics
            .as_mut()
            .map(GraphicsState::drain_evictions)
            .unwrap_or_default();
        self.publish_graphics(effects, gate, graphics);
    }

    pub(super) fn controller_epoch(&self) -> Option<u64> {
        self.subscriber.as_ref().map(|_| self.subscriber_epoch)
    }

    /// The frontend-bound `q` and `s` gates name real capability, not
    /// protocol literacy: the current controller has to both decode the
    /// projection and declare the complete monochrome render contract. A
    /// state-only subscriber can read `GlyphState` but cannot truthfully
    /// answer font coverage — a CLI `run` backend has no font stack to
    /// measure — so the pane never hands it `GlyphQuery` and never
    /// advertises `fmt=glyf` for pixels nothing paints. The producer's
    /// unanswered `q` then sees the protocol's honest silence rather than a
    /// request queued on a peer that drops it.
    pub(super) fn controller_renders_glyphs(&self) -> bool {
        self.subscriber.is_some() && self.subscriber_glyphs && self.subscriber_glyph_render
    }

    // Ownership checks intentionally retain the existing epoch-only semantics.
    pub(super) fn controls(&self, epoch: u64) -> bool {
        self.subscriber_epoch == epoch
    }

    pub(super) fn clipboard_allowed(&self) -> bool {
        self.allow_remote_clipboard_write
    }

    pub(super) fn has_observer(&self, id: u64) -> bool {
        self.observers.iter().any(|observer| observer.id == id)
    }

    pub(super) fn contains(&self, sender: &Arc<Sender<DaemonMsg>>) -> bool {
        self.subscriber
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, sender))
            || self.observers.iter().any(|o| Arc::ptr_eq(&o.tx, sender))
    }

    fn prune_viewports(&self, graphics: &mut Option<GraphicsState>) {
        if let Some(graphics) = graphics {
            graphics.retain_viewports(|owner| {
                self.subscriber
                    .as_ref()
                    .is_some_and(|sender| owner.as_ptr() == Arc::as_ptr(sender))
                    || self
                        .observers
                        .iter()
                        .any(|observer| owner.as_ptr() == Arc::as_ptr(&observer.tx))
            });
        }
    }

    pub(super) fn tell_controller(&self, msg: DaemonMsg) -> bool {
        self.subscriber
            .as_ref()
            .is_some_and(|sub| sub.send(msg).is_ok())
    }

    pub(super) fn tell_observer(&self, id: u64, msg: DaemonMsg) -> bool {
        self.observers
            .iter()
            .find(|observer| observer.id == id)
            .is_some_and(|observer| observer.tx.send(msg).is_ok())
    }

    pub(super) fn notify(&mut self, msg: DaemonMsg, graphics: &mut Option<GraphicsState>) {
        if let Some(sub) = &self.subscriber {
            let _ = sub.send(msg.clone());
        }
        // Status frames retain the existing budget check without a byte charge.
        self.observers
            .retain(|observer| send_to_observer(observer, &msg, 0));
        self.prune_viewports(graphics);
    }

    /// Ordered program-status projection. Only a consumer that negotiated the
    /// machine gate sees it: an old peer never receives a kind its decoder
    /// cannot read. Status frames are state, not replay bytes, so they keep
    /// the existing observer budget check without a byte charge.
    pub(super) fn publish_program_status(
        &mut self,
        frame: crate::core::program_status::ProgramStatusFrame,
        graphics: &mut Option<GraphicsState>,
    ) {
        let msg = DaemonMsg::ProgramStatus(frame);
        if self.subscriber_program
            && let Some(sub) = &self.subscriber
        {
            let _ = sub.send(msg.clone());
        }
        self.observers
            .retain(|observer| !observer.program || send_to_observer(observer, &msg, 0));
        self.prune_viewports(graphics);
    }

    /// Ordered colour projections go only to consumers that negotiated them.
    /// A consumer that did not opt in must never see the frame kind at all:
    /// it predates this protocol addition and would fail to decode the link.
    pub(super) fn publish_colors(
        &mut self,
        frame: Vec<u8>,
        gate: &OutputGate,
        graphics: &mut Option<GraphicsState>,
    ) {
        let msg = DaemonMsg::Colors(frame);
        let len = gated_len(&msg);
        if self.subscriber_colors
            && let Some(sub) = &self.subscriber
            && sub.send(msg.clone()).is_ok()
        {
            self.subscriber_gate.as_deref().unwrap_or(gate).add(len);
        }
        self.observers
            .retain(|observer| !observer.colors || send_to_observer(observer, &msg, len));
        self.prune_viewports(graphics);
    }

    pub(super) fn resize(&mut self, size: WinSize) {
        if let Some(sub) = &self.subscriber {
            let _ = sub.send(DaemonMsg::Size(size));
        }
        self.observers
            .retain(|observer| observer.tx.send(DaemonMsg::Size(size)).is_ok());
    }

    fn transport_failed(&mut self, graphics: &mut Option<GraphicsState>) {
        let error = DaemonMsg::Error(
            "Graphics transport budget exhausted; reconnect to recover retained content".into(),
        );
        if let Some(subscriber) = &self.subscriber {
            let _ = subscriber.send(error.clone());
        }
        self.observers.retain(|observer| {
            if observer.graphics {
                let _ = send_to_observer(observer, &error, 0);
            }
            !observer.graphics
        });
        self.subscriber = None;
        self.subscriber_conn = None;
        self.subscriber_gate = None;
        self.subscriber_colors = false;
        self.subscriber_glyphs = false;
        self.subscriber_glyph_render = false;
        self.subscriber_program = false;
        self.subscriber_viewport_attach = false;
        self.subscriber_multi_client = false;
        self.subscriber_epoch += 1;
        self.prune_viewports(graphics);
    }

    pub(super) fn broadcast(
        &mut self,
        msg: DaemonMsg,
        len: usize,
        gate: &OutputGate,
        graphics: &mut Option<GraphicsState>,
    ) {
        if let Some(sub) = &self.subscriber
            && sub.send(msg.clone()).is_ok()
        {
            self.subscriber_gate.as_deref().unwrap_or(gate).add(len);
        }
        let graphics_frame = matches!(msg, DaemonMsg::Graphics(_));
        self.observers.retain(|observer| {
            (graphics_frame && !observer.graphics) || send_to_observer(observer, &msg, len)
        });
        self.prune_viewports(graphics);
    }

    pub(super) fn publish_graphics(
        &mut self,
        effects: Vec<GraphicsEffect>,
        gate: &OutputGate,
        graphics: &mut Option<GraphicsState>,
    ) {
        for effect in effects {
            let packet = match effect {
                GraphicsEffect::Update(update) => update.encode_packet(),
                GraphicsEffect::Frame(packet) => Some(packet),
                _ => continue,
            };
            let Some(packet) = packet else {
                self.transport_failed(graphics);
                return;
            };
            let len = packet.len();
            self.broadcast(DaemonMsg::Graphics(packet), len, gate, graphics);
        }
    }

    fn broadcast_output(
        &mut self,
        bytes: Vec<u8>,
        end_seq: u64,
        gate: &OutputGate,
        graphics: &mut Option<GraphicsState>,
    ) {
        let len = bytes.len();
        if let Some(sub) = &self.subscriber {
            let msg = if self.subscriber_viewport_attach {
                DaemonMsg::OutputSeq {
                    seq: end_seq,
                    bytes: bytes.clone(),
                }
            } else {
                DaemonMsg::Output(bytes.clone())
            };
            if sub.send(msg).is_ok() {
                self.subscriber_gate.as_deref().unwrap_or(gate).add(len);
            }
        }
        self.observers.retain(|observer| {
            let msg = if observer.viewport_attach {
                DaemonMsg::OutputSeq {
                    seq: end_seq,
                    bytes: bytes.clone(),
                }
            } else {
                DaemonMsg::Output(bytes.clone())
            };
            send_to_observer(observer, &msg, len)
        });
        self.prune_viewports(graphics);
    }

    pub(super) fn send_controller_history_page(
        &self,
        epoch: u64,
        page: HistoryPage,
        gate: &OutputGate,
    ) -> bool {
        if !self.controls(epoch) || !self.subscriber_viewport_attach {
            return false;
        }
        let msg = DaemonMsg::HistoryPage(page);
        let len = gated_len(&msg);
        if self.tell_controller(msg) {
            self.subscriber_gate.as_deref().unwrap_or(gate).add(len);
            true
        } else {
            false
        }
    }

    pub(super) fn send_observer_history_page(
        &mut self,
        id: u64,
        page: HistoryPage,
        graphics: &mut Option<GraphicsState>,
    ) -> bool {
        let msg = DaemonMsg::HistoryPage(page);
        let len = gated_len(&msg);
        let mut sent = false;
        self.observers.retain(|observer| {
            if observer.id != id {
                return true;
            }
            if !observer.viewport_attach {
                return true;
            }
            sent = send_to_observer(observer, &msg, len);
            sent
        });
        self.prune_viewports(graphics);
        sent
    }

    pub(super) fn output(
        &mut self,
        bytes: &[u8],
        frames: Vec<GraphicsFrame>,
        end_seq: u64,
        gate: &OutputGate,
        graphics: &mut Option<GraphicsState>,
    ) {
        if frames.is_empty() {
            if !bytes.is_empty() {
                self.broadcast_output(bytes.to_vec(), end_seq, gate, graphics);
            }
            return;
        }
        let total_out: usize = frames
            .iter()
            .map(|frame| match frame {
                GraphicsFrame::Output(chunk) => chunk.len(),
                _ => 0,
            })
            .sum();
        let mut seq_cursor = end_seq.saturating_sub(total_out as u64);
        for frame in frames {
            match frame {
                GraphicsFrame::Output(bytes) => {
                    if !bytes.is_empty() {
                        seq_cursor = seq_cursor.saturating_add(bytes.len() as u64);
                        self.broadcast_output(bytes, seq_cursor, gate, graphics);
                    }
                }
                GraphicsFrame::Graphics(packet) => {
                    let len = packet.len();
                    self.broadcast(DaemonMsg::Graphics(packet), len, gate, graphics);
                }
                GraphicsFrame::TransportFull => {
                    self.transport_failed(graphics);
                }
                GraphicsFrame::ClipboardWrite(frame) => {
                    let len = frame.len();
                    if self.tell_controller(DaemonMsg::ClipboardWrite(frame)) {
                        self.subscriber_gate.as_deref().unwrap_or(gate).add(len);
                    }
                }
            }
        }
    }

    pub(super) fn attach(
        &mut self,
        replay: ReplayState<'_>,
        graphics: &mut Option<GraphicsState>,
        attach: ControllerAttach<'_>,
        caps: SubscriberCaps,
    ) -> u64 {
        let subscriber = attach.subscriber;
        self.subscriber_epoch += 1;
        self.conn_seq += 1;
        let conn_id = self.conn_seq;
        self.allow_remote_clipboard_write = self
            .clipboard_write_from_spec
            .unwrap_or(attach.allow_clipboard);
        self.subscriber_colors = caps.colors;
        self.subscriber_glyphs = caps.glyphs;
        self.subscriber_glyph_render = caps.glyph_render;
        self.subscriber_program = caps.program;
        self.subscriber_viewport_attach = caps.viewport_attach;
        self.subscriber_multi_client = caps.multi_client;
        let active_gate = attach.owned_gate.as_deref().unwrap_or(attach.gate);
        active_gate.reset();
        let epoch = self.subscriber_epoch;
        let (queued, complete) = replay_state(&replay, graphics.as_ref(), &subscriber, caps);
        active_gate.add(queued);
        if complete {
            if caps.multi_client {
                let _ = subscriber.send(DaemonMsg::ControlRole {
                    controlling: true,
                    epoch,
                });
            }
            self.subscriber = Some(subscriber);
            self.subscriber_conn = Some(conn_id);
            self.subscriber_gate = attach.owned_gate;
        } else {
            self.subscriber = None;
            self.subscriber_conn = None;
            self.subscriber_gate = None;
            self.subscriber_colors = false;
            self.subscriber_glyphs = false;
            self.subscriber_glyph_render = false;
            self.subscriber_program = false;
            self.subscriber_viewport_attach = false;
            self.subscriber_multi_client = false;
            self.subscriber_epoch += 1;
        }
        self.prune_viewports(graphics);
        epoch
    }

    pub(super) fn observe(
        &mut self,
        replay: ReplayState<'_>,
        graphics: &Option<GraphicsState>,
        observer: impl Into<Arc<Sender<DaemonMsg>>>,
        gate: Arc<OutputGate>,
        caps: SubscriberCaps,
    ) -> u64 {
        let observer = observer.into();
        self.observer_seq += 1;
        self.conn_seq += 1;
        let conn_id = self.conn_seq;
        // Charge the entire replay before exposing this observer to live output.
        let (queued, complete) = replay_state(&replay, graphics.as_ref(), &observer, caps);
        gate.add(queued);
        if complete {
            if caps.multi_client {
                let _ = observer.send(DaemonMsg::ControlRole {
                    controlling: false,
                    epoch: self.subscriber_epoch,
                });
            }
            self.observers.push(Observer {
                id: self.observer_seq,
                conn_id,
                tx: observer,
                gate,
                colors: caps.colors,
                glyphs: caps.glyphs,
                glyph_render: caps.glyph_render,
                program: caps.program,
                graphics: !caps.replay_end,
                viewport_attach: caps.viewport_attach,
                multi_client: caps.multi_client,
            });
        }
        self.observer_seq
    }

    /// Explicitly promote the connection `conn_id` to be the pane's sole
    /// controller (#569). Any existing `multi_client` controller is demoted
    /// in-place to a read-only observer and notified via `ControlRole`; a
    /// legacy controller is displaced by dropping its sender.
    pub(super) fn take_control_by_conn(
        &mut self,
        conn_id: u64,
        allow_clipboard: bool,
        default_gate: &OutputGate,
        graphics: &mut Option<GraphicsState>,
    ) -> Option<u64> {
        if self.subscriber.is_some() && self.subscriber_conn == Some(conn_id) {
            self.allow_remote_clipboard_write =
                self.clipboard_write_from_spec.unwrap_or(allow_clipboard);
            if self.subscriber_multi_client
                && let Some(sub) = &self.subscriber
            {
                let _ = sub.send(DaemonMsg::ControlRole {
                    controlling: true,
                    epoch: self.subscriber_epoch,
                });
            }
            return Some(self.subscriber_epoch);
        }
        let pos = self.observers.iter().position(|o| o.conn_id == conn_id)?;
        let promoted = self.observers.remove(pos);
        self.subscriber_epoch += 1;
        let new_epoch = self.subscriber_epoch;

        if let Some(old_sub) = self.subscriber.take() {
            let old_conn = self.subscriber_conn.take();
            let old_gate = self.subscriber_gate.take();
            if self.subscriber_multi_client
                && let Some(old_conn_id) = old_conn
            {
                let _ = old_sub.send(DaemonMsg::ControlRole {
                    controlling: false,
                    epoch: new_epoch,
                });
                self.observer_seq += 1;
                self.observers.push(Observer {
                    id: self.observer_seq,
                    conn_id: old_conn_id,
                    tx: old_sub,
                    gate: old_gate.unwrap_or_else(|| Arc::new(OutputGate::new())),
                    colors: self.subscriber_colors,
                    glyphs: self.subscriber_glyphs,
                    glyph_render: self.subscriber_glyph_render,
                    program: self.subscriber_program,
                    graphics: true,
                    viewport_attach: self.subscriber_viewport_attach,
                    multi_client: true,
                });
            } else {
                default_gate.reset();
            }
        }

        self.allow_remote_clipboard_write =
            self.clipboard_write_from_spec.unwrap_or(allow_clipboard);
        self.subscriber = Some(promoted.tx);
        self.subscriber_conn = Some(promoted.conn_id);
        self.subscriber_gate = Some(promoted.gate);
        self.subscriber_colors = promoted.colors;
        self.subscriber_glyphs = promoted.glyphs;
        self.subscriber_glyph_render = promoted.glyph_render;
        self.subscriber_program = promoted.program;
        self.subscriber_viewport_attach = promoted.viewport_attach;
        self.subscriber_multi_client = promoted.multi_client;
        if self.subscriber_multi_client
            && let Some(sub) = &self.subscriber
        {
            let _ = sub.send(DaemonMsg::ControlRole {
                controlling: true,
                epoch: new_epoch,
            });
        }
        self.prune_viewports(graphics);
        Some(new_epoch)
    }

    pub(super) fn detach_conn(
        &mut self,
        conn_id: u64,
        gate: &OutputGate,
        graphics: &mut Option<GraphicsState>,
    ) {
        if self.subscriber.is_some() && self.subscriber_conn == Some(conn_id) {
            let epoch = self.subscriber_epoch;
            self.detach(epoch, gate, graphics);
            return;
        }
        self.observers
            .retain(|observer| observer.conn_id != conn_id);
        self.prune_viewports(graphics);
    }

    pub(super) fn attach_admitted(
        &mut self,
        replay: ReplayState<'_>,
        graphics: &mut Option<GraphicsState>,
        attach: ControllerAttach<'_>,
        admission: GraphicsReplayAdmission,
        caps: SubscriberCaps,
    ) -> Result<Option<u64>, String> {
        self.publish_evictions(graphics, attach.gate);
        if !admission.activate(&self.admission, graphics)? {
            return Ok(None);
        }
        let epoch = self.attach(replay, graphics, attach, caps);
        if self.controller_epoch() != Some(epoch) {
            return Err("Graphics replay failed".into());
        }
        admission.commit();
        Ok(Some(epoch))
    }

    pub(super) fn observe_admitted(
        &mut self,
        replay: ReplayState<'_>,
        graphics: &mut Option<GraphicsState>,
        observe: ObserverAttach,
        controller_gate: &OutputGate,
        admission: GraphicsReplayAdmission,
        caps: SubscriberCaps,
    ) -> Result<Option<u64>, String> {
        self.publish_evictions(graphics, controller_gate);
        if !admission.activate(&self.admission, graphics)? {
            return Ok(None);
        }
        let id = self.observe(replay, graphics, observe.subscriber, observe.gate, caps);
        if !self.has_observer(id) {
            return Err("Graphics replay failed".into());
        }
        admission.commit();
        Ok(Some(id))
    }

    pub(super) fn detach(
        &mut self,
        epoch: u64,
        gate: &OutputGate,
        graphics: &mut Option<GraphicsState>,
    ) {
        if self.controls(epoch) {
            self.subscriber = None;
            self.subscriber_conn = None;
            if let Some(owned) = self.subscriber_gate.take() {
                owned.reset();
            }
            self.subscriber_colors = false;
            self.subscriber_glyphs = false;
            self.subscriber_glyph_render = false;
            self.subscriber_program = false;
            self.subscriber_viewport_attach = false;
            self.subscriber_multi_client = false;
            self.prune_viewports(graphics);
            self.allow_remote_clipboard_write = self.clipboard_write_from_spec.unwrap_or(false);
            gate.reset();
        }
    }

    pub(super) fn unobserve(&mut self, id: u64, graphics: &mut Option<GraphicsState>) {
        self.observers.retain(|observer| observer.id != id);
        self.prune_viewports(graphics);
    }

    /// Reader-ordered death releases graphics before canceling admission.
    pub(super) fn release_graphics(&self, graphics: &mut Option<GraphicsState>) {
        *graphics = None;
        self.admission.cancel();
    }

    /// Explicit shutdown cancels pending admission before releasing authority.
    pub(super) fn shutdown_graphics(&self, graphics: &mut Option<GraphicsState>) {
        self.admission.cancel();
        *graphics = None;
    }
}

fn send_to_observer(observer: &Observer, msg: &DaemonMsg, len: usize) -> bool {
    if observer.gate.queued_bytes() + len as i64 > observer_budget() {
        let _ = observer
            .tx
            .send(DaemonMsg::Error(OBSERVER_BEHIND.to_string()));
        return false;
    }
    if observer.tx.send(msg.clone()).is_err() {
        return false;
    }
    observer.gate.add(len);
    true
}

fn replay_state(
    st: &ReplayState<'_>,
    graphics: Option<&GraphicsState>,
    subscriber: &Sender<DaemonMsg>,
    caps: SubscriberCaps,
) -> (usize, bool) {
    // What the replay queues is charged to the stream's gate like live output,
    // by the same measure its writer credits back (`gated_len`).
    let mut queued = 0;
    let mut send = |msg: DaemonMsg| {
        let len = gated_len(&msg);
        if subscriber.send(msg).is_ok() {
            queued += len;
        }
    };
    // Ahead of the ring, not after it: a client that is put into the alternate
    // screen first paints the replayed frames into the buffer they belong to.
    //
    // Only the modes the ring cannot switch on itself, though. Re-entering an
    // alternate screen the ring still carries is not a harmless duplicate —
    // the emulator makes `?1049h` a no-op when the mode is already on, so the
    // ring's own copy stops clearing the alternate screen, and everything the
    // ring holds from *before* that sequence (the shell scrollback the user
    // had behind the program) is painted into the alternate buffer, which has
    // no history to keep it and is left behind when the program exits. What
    // the ring carries always wins on its own terms.
    if caps.viewport_attach {
        if let Some(since_seq) = caps.since_seq
            && let Some(catch_up) = st.ring.catch_up(since_seq)
        {
            send(DaemonMsg::CatchUp(catch_up));
        } else {
            send(DaemonMsg::ViewportCheckpoint(st.ring.viewport_checkpoint(
                DEFAULT_VIEWPORT_CHECKPOINT_BYTES,
                st.modes,
            )));
        }
    } else {
        if let Some(modes) = st.ring.replay_prelude(st.modes) {
            send(DaemonMsg::Snapshot(modes));
        }
        st.ring.replay(&mut send);
    }
    if !caps.replay_end
        && let Some(graphics) = graphics
    {
        let Some((effects, _snapshot_work)) = graphics.replay() else {
            send(DaemonMsg::Error(
                "Graphics replay metadata work budget exhausted".into(),
            ));
            return (queued, false);
        };
        for effect in effects {
            let packet = match effect {
                GraphicsEffect::Frame(packet) => Some(packet),
                GraphicsEffect::Update(update) => update.encode_packet(),
                _ => continue,
            };
            let Some(packet) = packet else {
                send(DaemonMsg::Error("Graphics replay transport budget exhausted; reconnect when capacity is available".into()));
                return (queued, false);
            };
            send(DaemonMsg::Graphics(packet));
        }
    }
    // After the ring, before live output: replayed bytes may have had their
    // original OSC trimmed, so the decoded layer is the authority. Replay
    // itself is parsed with live colour tracking disabled on the consumer, so
    // an older set inside the ring cannot resurrect a slot that was reset
    // later. The frame is sent even when empty — a reattached consumer may
    // still hold the previous link's overrides.
    if caps.colors {
        let colors = graphics
            .map(GraphicsState::colors)
            .copied()
            .unwrap_or_default();
        send(DaemonMsg::Colors(
            crate::core::pane_colors::ColorFrame::snapshot(&colors).encode(),
        ));
    }
    // The glossary is session state, not text. Replayed glyph bodies are not
    // applied by this build's consumer; this full snapshot follows every
    // replayed mutation and precedes live output. It is sent even when empty,
    // so a reattached consumer cannot keep a stale registry.
    if caps.glyphs {
        let frame = st
            .glyphs
            .map(GlyphSession::frame)
            .unwrap_or_else(|| GlyphFrame::snapshot(0, Vec::new()));
        send(DaemonMsg::GlyphState(frame.encode()));
    }
    // One ordered baseline before any live delta, even when the store is
    // empty: a reattached/reconnected consumer must replace whatever records
    // it held for the previous link, never mistake a baseline for live news,
    // and never ask the daemon to replay query answers.
    if caps.program {
        send(DaemonMsg::ProgramStatus(
            crate::core::program_status::ProgramStatusFrame::Baseline(st.program.snapshot()),
        ));
    }
    if let Some(prompt) = st.facts.prompt(caps.foreground) {
        send(prompt);
    }
    st.facts.replay_context(&mut send);
    if let Some(phase) = &st.ssh_phase {
        send(DaemonMsg::SshStatus {
            phase: phase.clone(),
        });
    }
    st.facts.replay_agent(&mut send);
    if !st.alive {
        send(DaemonMsg::Exited { code: st.exit_code });
    }
    if caps.replay_end {
        send(DaemonMsg::ReplayEnd);
    }
    (queued, true)
}

#[cfg(test)]
mod tests;
