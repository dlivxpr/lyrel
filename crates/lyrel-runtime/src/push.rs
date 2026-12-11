use std::collections::{HashMap, HashSet, VecDeque};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use lyrel_transport::{Endpoint, Mux};
use lyrel_wire::frame::{HEADER_LEN, decode_payload};
use lyrel_wire::methods::PermissionScope;
use lyrel_wire::push::{
    Attachment, BULK, BULK_WINDOW, BlobHeader, CONTROL, Change, Command, Control, DISPLAY, Display,
    DisplayAck, EVENTS, Event, EventCursor, FRAGMENT_BYTES, Gap, RuntimeStatusInfo, SURFACE,
    SURFACE_MAX_BYTES, SurfaceFrame, SurfaceSnapshotHeader, WORKSPACE_EVENTS, WorkspaceEvent,
};
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Frame, ImageRef, Size};
use lyrel_wire::workspace::{ReceiptOutcome, WorkspaceId, WorkspaceResponse};
use uuid::Uuid;

use crate::image_transfer::Download;
use crate::streamed_save::Upload;
use crate::{Runtime, View, continuity::FrameSource};

const RETAINED_BYTES: u64 = 16 * 1024;
/// Bounded `SubscribeAppEvents` backpressure capacity (#652).
const APP_EVENT_CHANNEL_CAPACITY: usize = 256;
/// Active polling stays at 1 ms; an idle connection backs off exponentially to
/// this ceiling and resets to 1 ms on any frame/event activity (#652).
const ACTIVE_POLL: Duration = Duration::from_millis(1);
const MAX_IDLE_POLL: Duration = Duration::from_millis(25);

struct Entry {
    sequence: u64,
    end: u64,
    payload: Vec<u8>,
}

impl Entry {
    fn start(&self) -> u64 {
        self.end - (self.payload.len() + HEADER_LEN) as u64
    }
}

pub(crate) struct Journal {
    head: EventCursor,
    bytes: u64,
    entries: VecDeque<Entry>,
}

impl Journal {
    pub(crate) fn new() -> Self {
        Self {
            head: EventCursor {
                stream: Uuid::new_v4(),
                sequence: 0,
            },
            bytes: 0,
            entries: VecDeque::new(),
        }
    }

    pub(crate) fn push(&mut self, change: Change) {
        self.head.sequence += 1;
        let payload = serde_json::to_vec(&Event {
            cursor: self.head,
            change,
        })
        .expect("terminal state events serialize");
        self.bytes += (payload.len() + HEADER_LEN) as u64;
        self.entries.push_back(Entry {
            sequence: self.head.sequence,
            end: self.bytes,
            payload,
        });
        while self
            .entries
            .front()
            .is_some_and(|first| self.bytes - first.start() > RETAINED_BYTES)
        {
            self.entries.pop_front();
        }
    }

    fn entry(&self, sequence: u64) -> Option<&Entry> {
        let first = self.entries.front()?;
        let offset = usize::try_from(sequence.checked_sub(first.sequence)?).ok()?;
        self.entries.get(offset)
    }

    fn position(&self, cursor: EventCursor) -> Option<u64> {
        if cursor.stream != self.head.stream {
            return None;
        }
        if cursor == self.head {
            return Some(self.bytes);
        }
        if let Some(first) = self.entries.front()
            && first.sequence - 1 == cursor.sequence
        {
            return Some(first.start());
        }
        self.entry(cursor.sequence).map(|entry| entry.end)
    }
}

struct Delivery {
    confirmed: EventCursor,
    confirmed_bytes: u64,
    sent: u64,
    sent_bytes: u64,
    replay_end: u64,
    limit: u64,
}

impl Delivery {
    fn acknowledge(&mut self, cursor: EventCursor, journal: &Journal) -> Result<()> {
        if cursor == self.confirmed {
            return Ok(());
        }
        if cursor.stream != self.confirmed.stream
            || cursor.sequence != self.confirmed.sequence + 1
            || cursor.sequence > self.sent
        {
            bail!("noncontinuous reliable event acknowledgement");
        }
        self.confirmed_bytes = journal
            .position(cursor)
            .context("reliable event cursor expired")?;
        self.confirmed = cursor;
        Ok(())
    }

    fn pending_bytes(&self, live_end: u64, sent_end: u64) -> u64 {
        // Pre-existing replay is pulled from the shared journal as credit permits.
        // Live arrivals count from the cut even when the socket has stopped writing.
        let live = live_end - self.confirmed_bytes.max(self.replay_end);
        let replay = sent_end
            .min(self.replay_end)
            .saturating_sub(self.confirmed_bytes);
        live + replay
    }

    fn check(&self, journal: &Journal) -> Result<()> {
        if self.pending_bytes(journal.bytes, self.sent_bytes) >= self.limit
            || journal.position(self.confirmed).is_none()
        {
            bail!("terminal reliable event subscription exhausted its byte limit");
        }
        Ok(())
    }

    fn send_next(&mut self, journal: &Journal, wire: &mut Mux) -> Result<bool> {
        if let Some(event) = journal.entry(self.sent + 1)
            && self.pending_bytes(journal.bytes, event.end) < self.limit
        {
            wire.queue_bytes(EVENTS, &event.payload)?;
            self.sent = event.sequence;
            self.sent_bytes = event.end;
            return Ok(true);
        }
        Ok(false)
    }
}

#[derive(Default)]
struct Displays {
    in_flight: VecDeque<u64>,
    credits: Option<usize>,
    geometry: Option<(u64, Size)>,
    last_acked: u64,
    images: Vec<ImageRef>,
}

impl Displays {
    fn observe_rtt(&mut self, elapsed: Duration) {
        self.credits = Some(match elapsed.as_millis() {
            0..=24 => 1,
            25..=49 => 2,
            50..=74 => 3,
            _ => 4,
        });
    }

    fn acknowledge(&mut self, revision: u64) -> Result<()> {
        if revision <= self.last_acked {
            return Ok(());
        }
        let index = self
            .in_flight
            .iter()
            .position(|rev| *rev == revision)
            .context("unknown display revision")?;
        self.in_flight.drain(..=index);
        self.last_acked = revision;
        Ok(())
    }

    fn project(&self, view: &mut View, source: FrameSource<'_>) -> Option<Frame> {
        if self.in_flight.len() >= self.credits.unwrap_or(1) {
            return None;
        }
        let geometry = (source.geometry, source.grid.size);
        let base = view
            .previous
            .as_ref()
            .and_then(|(revision, source_rev, _)| {
                (self.geometry == Some(geometry)).then_some((*revision, *source_rev))
            });
        if base.is_some_and(|(_, source_rev)| source_rev == source.revision) {
            return None;
        }
        Some(view.frame_from(source, base.map_or(0, |(revision, _)| revision)))
    }

    fn send(&mut self, mut frame: Frame, wire: &mut Mux) -> Result<()> {
        self.geometry = Some((frame.screen.geometry_rev, frame.screen.size));
        self.in_flight.push_back(frame.screen.rev);
        if let Some(resources) = &mut frame.resources {
            self.images.clone_from(&resources.images);
        }
        wire.queue(DISPLAY, &Display::from(frame))?;
        Ok(())
    }
}

fn with_source<T>(
    runtime: &Runtime,
    terminal: lyrel_wire::terminal::Terminal,
    id: Uuid,
    read: impl FnOnce(FrameSource<'_>, &Journal, Option<Uuid>) -> Result<T>,
) -> Result<T> {
    if let Some(bare) = runtime.bare_terminal(terminal) {
        let controller = bare.controller.lock().unwrap();
        let state = bare.state.lock().unwrap();
        return read(
            state.frame_source(*controller == Some(id)),
            &state.journal,
            *controller,
        );
    }
    let handle = runtime.terminal(terminal)?;
    let local = handle.lock().unwrap();
    read(local.frame_source(id), &local.journal, local.controller)
}

/// Owns a push connection's terminal view and runs the three-step
/// per-connection cleanup — shared-memory mapping retirement, terminal
/// view/control release, and client-slot decrement — unconditionally on drop,
/// so a panic inside the connection handler can never leak client slots or
/// terminal control ownership.
struct ConnectionGuard {
    runtime: Arc<Runtime>,
    id: Uuid,
    view: Option<View>,
}

impl ConnectionGuard {
    fn new(runtime: Arc<Runtime>, id: Uuid) -> Self {
        Self {
            runtime,
            id,
            view: None,
        }
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        #[cfg(any(target_os = "linux", windows))]
        self.runtime.mappings.lock().unwrap().retire(self.id);
        self.runtime.release(self.id, self.view.as_ref());
        self.runtime.clients.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) fn connection(runtime: Arc<Runtime>, endpoint: Endpoint, stream: TcpStream) {
    let id = Uuid::new_v4();
    let mut guard = ConnectionGuard::new(Arc::clone(&runtime), id);
    let _ = endpoint
        .accept_push(stream)
        .map_err(Into::into)
        .and_then(|mut wire| {
            wire.track_queues(runtime.transport_peak.clone());
            let result = serve(&runtime, id, &mut guard.view, &mut wire);
            if std::env::var_os(lyrel_foundation::runtime_helpers::ENV_RUNTIME_TRANSFER_TRACE)
                .is_some()
            {
                let connection_peak = wire.queue_peak();
                let runtime_peak = runtime.transport_peak.peak();
                eprintln!(
                    "wire_connection_peak={connection_peak} wire_runtime_peak={runtime_peak}"
                );
            }
            result
        });
}

struct BytesDownload {
    data: Vec<u8>,
    sent: usize,
    received: usize,
}

impl BytesDownload {
    fn new(data: Vec<u8>) -> Self {
        Self {
            data,
            sent: 0,
            received: 0,
        }
    }

    fn acknowledge(&mut self, received: usize) -> Result<bool> {
        anyhow::ensure!(
            received > self.received && received <= self.sent,
            "invalid bulk delivery credit"
        );
        self.received = received;
        Ok(received == self.data.len())
    }

    fn queue(&mut self, wire: &mut Mux) -> Result<bool> {
        let end = (self.sent + FRAGMENT_BYTES)
            .min(self.data.len())
            .min(self.received + BULK_WINDOW);
        if end == self.sent {
            return Ok(false);
        }
        wire.queue_bytes(BULK, &self.data[self.sent..end])?;
        self.sent = end;
        Ok(true)
    }
}

fn broadcast_app_event(runtime: &Arc<Runtime>, event: WorkspaceEvent) -> bool {
    let mut subs = runtime.app_event_subscribers.lock().unwrap();
    let mut delivered = 0usize;
    subs.retain(|_, tx| {
        // Bounded backpressure (#652): a stalled subscriber is disconnected on
        // overflow instead of letting its channel grow without limit.
        match tx.try_send(event.clone()) {
            Ok(()) => {
                delivered += 1;
                true
            }
            Err(std::sync::mpsc::TrySendError::Full(_)) => false,
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => false,
        }
    });
    delivered > 0
}

fn serve(runtime: &Arc<Runtime>, id: Uuid, view: &mut Option<View>, wire: &mut Mux) -> Result<()> {
    let protocol_version = wire.version();
    let mut allowed_scopes: HashSet<PermissionScope> = PermissionScope::ALL.into_iter().collect();
    let mut delivery = None::<Delivery>;
    let mut displays = Displays::default();
    let mut initial = None;
    let mut reply = None;
    let mut operation = None;
    let mut probe = None;
    let mut display_first = false;
    let mut upload = None::<Upload>;
    let mut committing = None::<(Uuid, Receiver<ClientResponse>)>;
    let mut download = None::<Download<'_>>;
    let mut bytes_download = None::<BytesDownload>;
    let mut bulk_due = false;
    let mut surface_cursor: u64 = 0;
    // Surface IDs this connection has told the client about. On a journal
    // wrap-around gap, surfaces absent from the authoritative engine are
    // explicitly closed so no ghosts survive resynchronization (#650).
    let mut known_surfaces: HashSet<String> = HashSet::new();
    let mut pending_surface_frames: VecDeque<SurfaceFrame> = VecDeque::new();
    let mut workspace_subs: HashMap<WorkspaceId, u64> = HashMap::new();
    let mut workspace_seq: u64 = 0;
    let mut pending_workspace_events: VecDeque<WorkspaceEvent> = VecDeque::new();
    let mut app_events_rx: Option<Receiver<WorkspaceEvent>> = None;
    let mut idle_poll = ACTIVE_POLL;
    struct AppEventGuard<'a> {
        runtime: &'a Arc<Runtime>,
        id: Uuid,
    }
    impl Drop for AppEventGuard<'_> {
        fn drop(&mut self) {
            self.runtime
                .app_event_subscribers
                .lock()
                .unwrap()
                .remove(&self.id);
        }
    }
    let _app_event_guard = AppEventGuard { runtime, id };
    // SQLite read views this connection opened and still owns (#653). Every
    // request below that names a view checks membership, and the guard retires
    // whatever remains when the connection ends — a disconnect releases views
    // immediately instead of waiting for the process-wide idle sweeper, and a
    // panic in the loop cannot leak them.
    struct SqliteViewGuard<'a> {
        runtime: &'a Arc<Runtime>,
        views: HashSet<u64>,
    }
    impl Drop for SqliteViewGuard<'_> {
        fn drop(&mut self) {
            for view in self.views.drain() {
                self.runtime.host_rpc.close_sqlite_view(view);
            }
        }
    }
    let mut sqlite_guard = SqliteViewGuard {
        runtime,
        views: HashSet::new(),
    };
    let sqlite_views = &mut sqlite_guard.views;
    #[cfg(any(target_os = "linux", windows))]
    let mut next_lease_check = Instant::now();
    loop {
        let mut progressed = false;
        if reply.is_none()
            && operation.is_none()
            && let Some((channel, payload)) = wire.receive()?
        {
            progressed = true;
            match channel {
                CONTROL => {
                    let command: Command = match decode_payload(payload) {
                        Ok(command) => command,
                        Err(error) => {
                            reply = Some(Control::Error {
                                code: "UnknownCommand".into(),
                                message: format!(
                                    "unrecognized or invalid control command: {error}"
                                ),
                            });
                            continue;
                        }
                    };
                    if let Some(scope) = lyrel_wire::methods::required_scope_for_command(&command)
                        && !allowed_scopes.contains(&scope)
                    {
                        reply = Some(if let Command::Host(ref req) = command {
                            Control::Host {
                                result: Err(lyrel_wire::push::HostRpcError {
                                    kind: lyrel_wire::push::HostRpcErrorKind::PermissionDenied,
                                    message: format!(
                                        "host op `{}` requires '{}' scope",
                                        req.op_name(),
                                        scope.as_str()
                                    ),
                                }),
                                bulk_bytes: None,
                            }
                        } else if let Command::StartSave { id, .. } | Command::FinishSave(id) =
                            command
                        {
                            Control::SaveFinished {
                                id,
                                response: Runtime::error(
                                    "PermissionDenied",
                                    format!(
                                        "connection does not hold required permission scope '{}'",
                                        scope.as_str()
                                    ),
                                ),
                            }
                        } else {
                            Control::Reply(Runtime::error(
                                "PermissionDenied",
                                format!(
                                    "connection does not hold required permission scope '{}'",
                                    scope.as_str()
                                ),
                            ))
                        });
                        continue;
                    }
                    match command {
                        Command::Hello { capabilities: _ } => {
                            reply = Some(Control::Hello {
                                protocol_version,
                                capabilities: lyrel_wire::methods::default_capabilities(),
                            });
                        }
                        Command::SubscribeWorkspace { workspace_id } => {
                            let (seq, layout) =
                                runtime.workspaces.lock().unwrap().subscribe(workspace_id);
                            if workspace_subs.is_empty() {
                                workspace_seq = seq;
                            }
                            workspace_subs.insert(workspace_id, layout.layout_rev);
                            reply = Some(Control::WorkspaceSubscribed {
                                workspace_id,
                                layout,
                            });
                        }
                        Command::UnsubscribeWorkspace { workspace_id } => {
                            workspace_subs.remove(&workspace_id);
                            reply = Some(Control::WorkspaceUnsubscribed { workspace_id });
                        }
                        Command::SubscribeAppEvents => {
                            let (tx, rx) =
                                std::sync::mpsc::sync_channel(APP_EVENT_CHANNEL_CAPACITY);
                            runtime.app_event_subscribers.lock().unwrap().insert(id, tx);
                            app_events_rx = Some(rx);
                            reply = Some(Control::AppEventsSubscribed);
                        }
                        Command::UnsubscribeAppEvents => {
                            runtime.app_event_subscribers.lock().unwrap().remove(&id);
                            app_events_rx = None;
                            reply = Some(Control::AppEventsUnsubscribed);
                        }
                        Command::GuiOpen {
                            path,
                            workspace,
                            machine,
                        } => {
                            let delivered = broadcast_app_event(
                                runtime,
                                WorkspaceEvent::GuiOpen {
                                    path,
                                    workspace,
                                    machine,
                                },
                            );
                            reply = Some(Control::AppEventDelivered { delivered });
                        }
                        Command::BrowserOpen {
                            workspace,
                            block,
                            url,
                        } => {
                            let delivered = broadcast_app_event(
                                runtime,
                                WorkspaceEvent::BrowserOpen {
                                    workspace,
                                    block,
                                    url,
                                },
                            );
                            reply = Some(Control::AppEventDelivered { delivered });
                        }
                        Command::Preview {
                            workspace,
                            block,
                            url,
                            file,
                        } => {
                            let delivered = broadcast_app_event(
                                runtime,
                                WorkspaceEvent::Preview {
                                    workspace,
                                    block,
                                    url,
                                    file,
                                },
                            );
                            reply = Some(Control::AppEventDelivered { delivered });
                        }
                        Command::RuntimeStatus => {
                            let terminals = runtime.terminals.lock().unwrap().len()
                                + runtime.bare.lock().unwrap().len();
                            let workspaces = runtime.workspaces.lock().unwrap().list().len();
                            let app_subscribers =
                                runtime.app_event_subscribers.lock().unwrap().len();
                            reply = Some(Control::RuntimeStatus(RuntimeStatusInfo {
                                pid: std::process::id(),
                                uptime_secs: runtime.started_at.elapsed().as_secs(),
                                build: env!("CARGO_PKG_VERSION").to_owned(),
                                os: std::env::consts::OS.to_owned(),
                                separator: std::path::MAIN_SEPARATOR,
                                state_dir: runtime.root.to_string_lossy().into_owned(),
                                host_id: runtime.host_id.clone(),
                                terminals,
                                workspaces,
                                app_subscribers,
                            }));
                        }
                        Command::RestrictScopes { scopes } => {
                            let requested: HashSet<PermissionScope> = scopes.into_iter().collect();
                            allowed_scopes.retain(|scope| requested.contains(scope));
                            let active: Vec<PermissionScope> = PermissionScope::ALL
                                .into_iter()
                                .filter(|scope| allowed_scopes.contains(scope))
                                .collect();
                            reply = Some(Control::ScopesRestricted { scopes: active });
                        }
                        Command::Attach {
                            terminal,
                            viewport,
                            resume,
                        } if view.is_none() => {
                            let (response, active) = Operation::run(
                                runtime,
                                id,
                                view,
                                ClientRequest::Attach { terminal, viewport },
                            );
                            operation = Some(active);
                            if let ClientResponse::Frame(frame) = response {
                                let attached = view.as_mut().unwrap();
                                let (info, confirmed_bytes, replay_end, frame) = with_source(
                                    runtime,
                                    attached.terminal,
                                    id,
                                    |source, journal, controller| {
                                        let resumed = resume.and_then(|cursor| {
                                            journal.position(cursor).map(|offset| (cursor, offset))
                                        });
                                        let (cursor, confirmed_bytes) =
                                            resumed.unwrap_or((journal.head, journal.bytes));
                                        let gap =
                                            resume.filter(|_| resumed.is_none()).map(|requested| {
                                                Gap {
                                                    requested,
                                                    process: source.process.clone(),
                                                    controller,
                                                }
                                            });
                                        let frame = if attached.previous.as_ref().is_some_and(
                                            |(_, revision, _)| *revision == source.revision,
                                        ) {
                                            frame
                                        } else {
                                            attached.frame_from(source, 0)
                                        };
                                        Ok((
                                            Attachment {
                                                client: id,
                                                cursor,
                                                gap,
                                                reliable_bytes: runtime.reliable_bytes,
                                                logical_history: true,
                                            },
                                            confirmed_bytes,
                                            journal.bytes,
                                            frame,
                                        ))
                                    },
                                )?;
                                delivery = Some(Delivery {
                                    confirmed: info.cursor,
                                    confirmed_bytes,
                                    sent: info.cursor.sequence,
                                    sent_bytes: confirmed_bytes,
                                    replay_end,
                                    limit: info.reliable_bytes as u64,
                                });
                                initial = Some(frame);
                                if let Ok(handle) = runtime.terminal(attached.terminal) {
                                    let mut local = handle.lock().unwrap();
                                    for ev in local.tsp.set_window_visibility(id, true) {
                                        let _ = local.write_pty_bytes(&ev);
                                    }
                                    surface_cursor = local.surface_seq;
                                    for snapshot in local.tsp.all_snapshots() {
                                        known_surfaces.insert(snapshot.id.clone());
                                        let bytes = serde_json::to_vec(&snapshot)
                                            .map(|v| v.len())
                                            .unwrap_or(0);
                                        pending_surface_frames.push_back(
                                            SurfaceFrame::SnapshotAvailable {
                                                surface_id: snapshot.id,
                                                seq: snapshot.seq,
                                                bytes,
                                            },
                                        );
                                    }
                                }
                                let nonce = Uuid::new_v4();
                                probe = Some((nonce, None));
                                reply = Some(Control::Attached(info));
                            } else {
                                reply = Some(Control::Reply(response));
                            }
                        }
                        Command::Pong(nonce) => {
                            if let Some((expected, Some(started))) = probe.take()
                                && nonce == expected
                            {
                                displays.observe_rtt(Instant::now().duration_since(started));
                            }
                        }
                        Command::StartSave {
                            id,
                            target,
                            baseline,
                            candidate,
                        } if upload.is_none() && committing.is_none() => {
                            reply = Some(
                                match Upload::start(runtime, id, target, baseline, candidate) {
                                    Ok(started) => {
                                        upload = Some(started);
                                        Control::SaveProgress { id, received: 0 }
                                    }
                                    Err(error) => Control::SaveFinished {
                                        id,
                                        response: Runtime::error(
                                            "StreamedSaveFailed",
                                            format!("{error:#}"),
                                        ),
                                    },
                                },
                            );
                        }
                        Command::FinishSave(id)
                            if upload.as_ref().is_some_and(|upload| upload.id == id) =>
                        {
                            match upload.take().unwrap().finish() {
                                Ok(completion) => committing = Some((id, completion)),
                                Err(error) => {
                                    reply = Some(Control::SaveFinished {
                                        id,
                                        response: Runtime::error(
                                            "StreamedSaveFailed",
                                            format!("{error:#}"),
                                        ),
                                    })
                                }
                            }
                        }
                        Command::ReadImage(image) => {
                            let requested = (|| {
                                let view = view
                                    .as_ref()
                                    .context("attach to a terminal before reading images")?;
                                anyhow::ensure!(
                                    download.is_none(),
                                    "an image transfer is already active"
                                );
                                anyhow::ensure!(
                                    displays.images.contains(&image),
                                    "image is outside the attached viewport"
                                );
                                let data =
                                    with_source(runtime, view.terminal, id, |source, _, _| {
                                        source
                                            .grid
                                            .image(image)
                                            .context("image generation is no longer available")
                                    })?;
                                let transfer = Download::new(runtime, data)?;
                                let header = transfer.header();
                                download = Some(transfer);
                                Ok::<_, anyhow::Error>(header)
                            })();
                            reply = Some(Control::Image {
                                image,
                                result: requested.map_err(|error| error.to_string()),
                            });
                        }
                        Command::ImageCredit { received } => {
                            if download
                                .as_mut()
                                .context("no image transfer")?
                                .acknowledge(received)?
                            {
                                download = None;
                            }
                        }
                        Command::OfferMapping { image, proof } => {
                            #[cfg(any(target_os = "linux", windows))]
                            let offer = (|| {
                                let view = view.as_ref()?;
                                if !displays.images.contains(&image) {
                                    return None;
                                }
                                let (local, remote) = wire.socket_addresses().ok()?;
                                let data =
                                    with_source(runtime, view.terminal, id, |source, _, _| {
                                        source
                                            .grid
                                            .image(image)
                                            .context("image generation is no longer available")
                                    })
                                    .ok()?;
                                runtime
                                    .mappings
                                    .lock()
                                    .unwrap()
                                    .offer(id, local, remote, proof, image, &data)
                            })();
                            #[cfg(not(any(target_os = "linux", windows)))]
                            let offer = {
                                let _ = (image, proof);
                                None
                            };
                            reply = Some(Control::Mapping(offer));
                        }
                        Command::AcceptMapping(lease) => {
                            #[cfg(any(target_os = "linux", windows))]
                            let file = runtime.mappings.lock().unwrap().accept(id, lease);
                            #[cfg(not(any(target_os = "linux", windows)))]
                            let file = None;
                            reply = Some(Control::MappingAccepted { id: lease, file });
                        }
                        Command::Unmap(lease) => {
                            #[cfg(any(target_os = "linux", windows))]
                            runtime.mappings.lock().unwrap().release(id, lease);
                            #[cfg(not(any(target_os = "linux", windows)))]
                            let _ = lease;
                        }
                        Command::ApiList => {
                            reply = Some(Control::ApiList(lyrel_wire::methods::ApiCatalog {
                                protocol_version,
                                capabilities: lyrel_wire::methods::default_capabilities(),
                                methods: lyrel_wire::methods::list(),
                            }));
                        }
                        Command::ApiDescribe { method } => {
                            reply =
                                Some(Control::ApiDescribe(lyrel_wire::methods::describe(&method)));
                        }
                        Command::ListHostBlocks => {
                            reply = Some(Control::HostBlocks(runtime.host_blocks()));
                        }
                        Command::Workspace(request) => {
                            if runtime.stopping.load(Ordering::Acquire)
                                || runtime.transferred.load(Ordering::Acquire)
                            {
                                reply = Some(Control::Reply(Runtime::error(
                                    "DrainingRuntime",
                                    "Only its original bare SSH terminals are available on this Runtime",
                                )));
                            } else {
                                reply = Some(
                                    match runtime
                                        .workspaces
                                        .lock()
                                        .unwrap()
                                        .handle(request, &runtime.agent)
                                    {
                                        Ok(response) => {
                                            if matches!(
                                                &response,
                                                WorkspaceResponse::Receipt { receipt }
                                                    if receipt.outcome == ReceiptOutcome::Applied
                                            ) {
                                                runtime
                                                    .workspace_seq
                                                    .fetch_add(1, Ordering::Release);
                                            }
                                            Control::Workspace(response)
                                        }
                                        Err(error) => Control::Reply(Runtime::error(
                                            "WorkspaceOperationFailed",
                                            format!("{error:#}"),
                                        )),
                                    },
                                );
                            }
                        }
                        Command::Agent(request) => {
                            if runtime.stopping.load(Ordering::Acquire)
                                || runtime.transferred.load(Ordering::Acquire)
                            {
                                reply = Some(Control::Reply(Runtime::error(
                                    "DrainingRuntime",
                                    "Only its original bare SSH terminals are available on this Runtime",
                                )));
                            } else {
                                reply = Some(
                                    match crate::agent::handle_agent_request(
                                        runtime,
                                        id,
                                        view.as_ref(),
                                        request,
                                    ) {
                                        Ok(response) => Control::Agent(response),
                                        Err((code, message)) => {
                                            Control::Reply(Runtime::error(code, message))
                                        }
                                    },
                                );
                            }
                        }
                        Command::ReadSurfaceSnapshot { surface_id } => {
                            let requested = (|| {
                                let view = view.as_ref().context(
                                    "attach to a terminal before reading surface snapshots",
                                )?;
                                anyhow::ensure!(
                                    download.is_none() && bytes_download.is_none(),
                                    "a bulk transfer is already active"
                                );
                                let handle = runtime.terminal(view.terminal)?;
                                let local = handle.lock().unwrap();
                                let snapshot = local
                                    .tsp
                                    .surface_snapshot(&surface_id)
                                    .context("unknown surface")?;
                                let data = serde_json::to_vec(&snapshot)?;
                                let header = SurfaceSnapshotHeader {
                                    seq: snapshot.seq,
                                    bytes: data.len(),
                                };
                                if !data.is_empty() {
                                    bytes_download = Some(BytesDownload::new(data));
                                }
                                Ok::<_, anyhow::Error>(header)
                            })();
                            reply = Some(Control::SurfaceSnapshot {
                                surface_id,
                                result: requested.map_err(|error| error.to_string()),
                            });
                        }
                        Command::ReadBlob { blob_id } => {
                            let requested = (|| {
                                let view = view
                                    .as_ref()
                                    .context("attach to a terminal before reading blobs")?;
                                anyhow::ensure!(
                                    download.is_none() && bytes_download.is_none(),
                                    "a bulk transfer is already active"
                                );
                                let handle = runtime.terminal(view.terminal)?;
                                let local = handle.lock().unwrap();
                                let blob = local.tsp.blob(&blob_id).context("unknown blob")?;
                                let header = BlobHeader {
                                    mime: blob.mime.clone(),
                                    bytes: blob.data.len(),
                                };
                                if !blob.data.is_empty() {
                                    bytes_download = Some(BytesDownload::new(blob.data.clone()));
                                }
                                Ok::<_, anyhow::Error>(header)
                            })();
                            reply = Some(Control::Blob {
                                blob_id,
                                result: requested.map_err(|error| error.to_string()),
                            });
                        }
                        Command::ApplyPatch(request) => {
                            if runtime.stopping.load(Ordering::Acquire)
                                || runtime.transferred.load(Ordering::Acquire)
                            {
                                reply = Some(Control::Reply(Runtime::error(
                                    "DrainingRuntime",
                                    "Only its original bare SSH terminals are available on this Runtime",
                                )));
                            } else {
                                let attached = view.as_ref().map(|v| v.terminal);
                                reply = Some(match runtime.apply_patch(id, attached, request) {
                                    Ok(result) => Control::PatchApplied(result),
                                    Err(error) => Control::Reply(Runtime::error(
                                        "PatchApplyFailed",
                                        format!("{error:#}"),
                                    )),
                                });
                            }
                        }
                        Command::BulkCredit { received } => {
                            if bytes_download
                                .as_mut()
                                .context("no bulk transfer active")?
                                .acknowledge(received)?
                            {
                                bytes_download = None;
                            }
                        }
                        Command::Host(req) => {
                            if download.is_some() || bytes_download.is_some() {
                                reply = Some(Control::Host {
                                    result: Err(lyrel_wire::push::HostRpcError {
                                        kind: lyrel_wire::push::HostRpcErrorKind::Other,
                                        message: "a bulk transfer is already active".into(),
                                    }),
                                    bulk_bytes: None,
                                });
                            } else if matches!(req, lyrel_wire::host::HostRequest::TerminalListInfo)
                            {
                                let handles: Vec<_> = runtime
                                    .terminals
                                    .lock()
                                    .unwrap()
                                    .values()
                                    .cloned()
                                    .collect();
                                let mut infos = Vec::with_capacity(handles.len());
                                for handle in handles {
                                    let local = handle.lock().unwrap();
                                    let alive = !local.closed
                                        && matches!(
                                            local.process,
                                            lyrel_wire::terminal::Process::Running { .. }
                                        );
                                    infos.push(lyrel_wire::host::TerminalListInfo {
                                        id: local.entry.terminal.id,
                                        generation: local.entry.terminal.generation,
                                        cwd: local.entry.cwd.clone(),
                                        disk_history: local.entry.disk_history,
                                        alive,
                                    });
                                }
                                reply = Some(Control::Host {
                                    result: Ok(lyrel_wire::host::HostResponse::TerminalListInfo(
                                        infos,
                                    )),
                                    bulk_bytes: None,
                                });
                            } else {
                                // SQLite read views are owned per connection
                                // (#653): a connection may only use or close a
                                // view it opened itself.
                                let sqlite_view_op = req.sqlite_view();
                                if let Some(view) = sqlite_view_op
                                    && !sqlite_views.contains(&view)
                                {
                                    let error = lyrel_foundation::host::sqlite::stale_view(view);
                                    reply = Some(Control::Host {
                                        result: Err(lyrel_wire::push::HostRpcError::from_io(
                                            &error,
                                        )),
                                        bulk_bytes: None,
                                    });
                                } else {
                                    let was_close = matches!(
                                        req,
                                        lyrel_wire::host::HostRequest::SqliteClose { .. }
                                    );
                                    let (result, bulk) =
                                        runtime.host_rpc.dispatch(req, &allowed_scopes);
                                    if let Ok(lyrel_wire::host::HostResponse::SqliteOpened(
                                        opened,
                                    )) = &result
                                    {
                                        sqlite_views.insert(opened.view);
                                    }
                                    if was_close
                                        && result.is_ok()
                                        && let Some(view) = sqlite_view_op
                                    {
                                        sqlite_views.remove(&view);
                                    }
                                    let bulk_bytes = bulk.as_ref().map(Vec::len);
                                    if let Some(data) = bulk
                                        && !data.is_empty()
                                    {
                                        bytes_download = Some(BytesDownload::new(data));
                                    }
                                    reply = Some(Control::Host { result, bulk_bytes });
                                }
                            }
                        }
                        Command::Request(request)
                            if delivery.is_none()
                                || !matches!(
                                    request,
                                    ClientRequest::Attach { .. } | ClientRequest::Update { .. }
                                ) =>
                        {
                            let (response, active) = Operation::run(runtime, id, view, request);
                            operation = Some(active);
                            reply = Some(Control::Reply(response));
                        }
                        Command::History(request) => {
                            let page = (|| {
                                let view = view.as_ref().context("attach to a terminal first")?;
                                if view.terminal != request.terminal {
                                    bail!(
                                        "history cursor belongs to a different terminal generation"
                                    );
                                }
                                with_source(runtime, view.terminal, id, |source, _, _| {
                                    source.grid.logical_history(request)
                                })
                            })();
                            reply = Some(match page {
                                Ok(page) => Control::History(page),
                                Err(error) => Control::Reply(Runtime::error(
                                    "HistoryUnavailable",
                                    format!("{error:#}"),
                                )),
                            });
                        }
                        _ => {
                            reply = Some(Control::Error {
                                code: "InvalidCommand".into(),
                                message: "invalid terminal control request".into(),
                            });
                        }
                    }
                }
                DISPLAY if view.is_some() => match decode_payload(payload)? {
                    DisplayAck::Applied(revision) => displays.acknowledge(revision)?,
                    DisplayAck::Resync(revision) => {
                        if let Some(revision) = revision {
                            displays.acknowledge(revision)?;
                        }
                        if initial.is_none() {
                            view.as_mut().unwrap().previous = None;
                        }
                    }
                },
                EVENTS if let Some((view, delivery)) = view.as_ref().zip(delivery.as_mut()) => {
                    let cursor = decode_payload(payload)?;
                    with_source(runtime, view.terminal, id, |_, journal, _| {
                        delivery.acknowledge(cursor, journal)
                    })?;
                }
                BULK if upload.is_some() => {
                    let upload = upload.as_mut().unwrap();
                    if let Some(received) = upload.receive(payload)? {
                        reply = Some(Control::SaveProgress {
                            id: upload.id,
                            received,
                        });
                    }
                }
                SURFACE => {
                    let surface: SurfaceFrame = decode_payload(payload)?;
                    if let Some(view) = view.as_ref()
                        && let Ok(handle) = runtime.terminal(view.terminal)
                    {
                        let mut local = handle.lock().unwrap();
                        match surface {
                            SurfaceFrame::PaintAck { surface_id, seq } => {
                                let controller = local.controller;
                                if let Some(ack_bytes) =
                                    local.tsp.record_paint(id, controller, &surface_id, seq)
                                {
                                    let _ = local.write_pty_bytes(&ack_bytes);
                                }
                            }
                            SurfaceFrame::Event { surface_id, event } => {
                                if allowed_scopes.contains(&PermissionScope::InjectPty) {
                                    let is_controller = local.controller == Some(id);
                                    if let Ok(ev_bytes) = local.tsp.encode_interaction_event(
                                        is_controller,
                                        &surface_id,
                                        event,
                                    ) {
                                        let _ = local.write_pty_bytes(&ev_bytes);
                                    }
                                }
                            }
                            SurfaceFrame::Visibility {
                                visible,
                                environment,
                            } => {
                                let is_controller = local.controller == Some(id);
                                let cols = u32::from(local.grid.size.cols);
                                let events = local.tsp.set_window_environment(
                                    id,
                                    is_controller,
                                    visible,
                                    environment.cell.map(|cell| (cell.w, cell.h)),
                                    environment.dark,
                                    environment.hour12,
                                    cols,
                                );
                                for ev in events {
                                    let _ = local.write_pty_bytes(&ev);
                                }
                            }
                            SurfaceFrame::Ops { .. } | SurfaceFrame::SnapshotAvailable { .. } => {}
                        }
                    }
                }
                _ => bail!("invalid terminal push channel"),
            }
        }
        if !runtime.transferred.load(Ordering::Acquire)
            && !operation.as_ref().is_some_and(|active| active.shutdown)
            && let Some((view, delivery)) = view.as_ref().zip(delivery.as_ref())
        {
            with_source(runtime, view.terminal, id, |_, journal, _| {
                delivery.check(journal)
            })?;
        }
        if wire.flush()? {
            if let Some((nonce, started @ None)) = probe.as_mut() {
                wire.queue(CONTROL, &Control::Probe(*nonce))?;
                *started = Some(Instant::now());
                continue;
            }
            if let Some(response) = reply.take() {
                wire.queue(CONTROL, &response)?;
                continue;
            }
            drop(operation.take());
            #[cfg(any(target_os = "linux", windows))]
            if Instant::now() >= next_lease_check {
                next_lease_check = Instant::now() + Duration::from_millis(25);
                if let Some(lease) = runtime.mappings.lock().unwrap().reap(id) {
                    if let Some(view) = view.as_mut() {
                        view.previous = None;
                    }
                    wire.queue(CONTROL, &Control::MappingWithdrawn(lease))?;
                    continue;
                }
            }
            if let Some((id, completion)) = &committing {
                let response = match completion.try_recv() {
                    Ok(response) => Some(response),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => Some(Runtime::error(
                        "StreamedSaveFailed",
                        "Save worker stopped before recording its result",
                    )),
                };
                if let Some(response) = response {
                    wire.queue(CONTROL, &Control::SaveFinished { id: *id, response })?;
                    committing = None;
                    continue;
                }
            }
            if let Some(frame) = initial.take() {
                displays.send(frame, wire)?;
                continue;
            }
            if runtime.stopping.load(Ordering::Acquire) {
                return Ok(());
            }
            if bulk_due
                && let Some(download) = download.as_mut()
                && download.queue(wire)?
            {
                bulk_due = false;
                continue;
            }
            if bulk_due
                && let Some(download) = bytes_download.as_mut()
                && download.queue(wire)?
            {
                bulk_due = false;
                continue;
            }
            if let Some(rx) = app_events_rx.as_ref() {
                while let Ok(event) = rx.try_recv() {
                    pending_workspace_events.push_back(event);
                }
            }
            if !workspace_subs.is_empty()
                && pending_workspace_events.is_empty()
                && runtime.workspace_seq.load(Ordering::Acquire) > workspace_seq
            {
                let (next_seq, updates) = runtime
                    .workspaces
                    .lock()
                    .unwrap()
                    .changes_since(&workspace_subs, workspace_seq);
                workspace_seq = next_seq;
                for layout in updates {
                    if let Some(last_rev) = workspace_subs.get_mut(&layout.workspace_id)
                        && layout.layout_rev > *last_rev
                    {
                        *last_rev = layout.layout_rev;
                        pending_workspace_events
                            .push_back(WorkspaceEvent::LayoutUpdated { layout });
                    }
                }
            }
            if let Some(event) = pending_workspace_events.pop_front() {
                wire.queue(WORKSPACE_EVENTS, &event)?;
                bulk_due = true;
                continue;
            }
            if delivery.is_some()
                && let Some(view) = view.as_ref()
            {
                if pending_surface_frames.is_empty()
                    && let Ok(handle) = runtime.terminal(view.terminal)
                {
                    let local = handle.lock().unwrap();
                    if local.surface_seq > surface_cursor {
                        // Journal wrap-around detection (#650): when entries
                        // were evicted before this connection queued them, the
                        // oldest retained sequence exceeds the client's next
                        // expected one. Streaming the remaining deltas would
                        // silently corrupt the client's surface tree, so
                        // fast-forward to the latest sequence, close every
                        // known surface that disappeared inside the evicted
                        // window, and fall back to authoritative snapshots for
                        // the still-active surfaces (clients pull them over
                        // BULK per ADR-0009).
                        let gap = match local.surface_journal.front() {
                            Some((oldest, _)) => *oldest > surface_cursor + 1,
                            None => true,
                        };
                        if gap {
                            surface_cursor = local.surface_seq;
                            for surface_id in &known_surfaces {
                                if !local.tsp.surfaces().contains_key(surface_id) {
                                    pending_surface_frames.push_back(SurfaceFrame::Ops {
                                        surface_id: surface_id.clone(),
                                        seq: local.surface_seq,
                                        payload: serde_json::json!({
                                            "op": "close",
                                            "keep": false,
                                        }),
                                    });
                                }
                            }
                            let active: Vec<String> =
                                local.tsp.surfaces().keys().cloned().collect();
                            for snapshot in local.tsp.all_snapshots() {
                                let bytes =
                                    serde_json::to_vec(&snapshot).map(|v| v.len()).unwrap_or(0);
                                pending_surface_frames.push_back(SurfaceFrame::SnapshotAvailable {
                                    surface_id: snapshot.id,
                                    seq: snapshot.seq,
                                    bytes,
                                });
                            }
                            known_surfaces = active.into_iter().collect();
                        } else {
                            for (seq_id, update) in &local.surface_journal {
                                if *seq_id <= surface_cursor {
                                    continue;
                                }
                                surface_cursor = *seq_id;
                                // A close delivered here is final for this
                                // connection: prune it so a later wrap-around
                                // only re-closes surfaces that disappeared
                                // inside the evicted window (#652 review).
                                if update.payload.get("op").and_then(serde_json::Value::as_str)
                                    == Some("close")
                                {
                                    known_surfaces.remove(&update.surface_id);
                                } else {
                                    known_surfaces.insert(update.surface_id.clone());
                                }
                                let frame = SurfaceFrame::Ops {
                                    surface_id: update.surface_id.clone(),
                                    seq: update.seq,
                                    payload: update.payload.clone(),
                                };
                                let encoded_len = serde_json::to_vec(&frame)
                                    .map(|v| v.len())
                                    .unwrap_or(usize::MAX);
                                if encoded_len <= SURFACE_MAX_BYTES {
                                    pending_surface_frames.push_back(frame);
                                } else if let Some(snapshot) =
                                    local.tsp.surface_snapshot(&update.surface_id)
                                {
                                    let bytes =
                                        serde_json::to_vec(&snapshot).map(|v| v.len()).unwrap_or(0);
                                    pending_surface_frames.push_back(
                                        SurfaceFrame::SnapshotAvailable {
                                            surface_id: snapshot.id,
                                            seq: snapshot.seq,
                                            bytes,
                                        },
                                    );
                                }
                            }
                        }
                    }
                }
                if let Some(frame) = pending_surface_frames.pop_front() {
                    wire.queue(SURFACE, &frame)?;
                    bulk_due = true;
                    continue;
                }
            }
            if let Some((view, delivery)) = view.as_mut().zip(delivery.as_mut()) {
                let (frame, event) =
                    with_source(runtime, view.terminal, id, |source, journal, _| {
                        if display_first {
                            let frame = displays.project(view, source);
                            let event = frame.is_none() && delivery.send_next(journal, wire)?;
                            Ok((frame, event))
                        } else if delivery.send_next(journal, wire)? {
                            Ok((None, true))
                        } else {
                            Ok((displays.project(view, source), false))
                        }
                    })?;
                if let Some(frame) = frame {
                    displays.send(frame, wire)?;
                    display_first = false;
                    bulk_due = true;
                    continue;
                }
                if event {
                    display_first = true;
                    bulk_due = true;
                    continue;
                }
            }
            if let Some(download) = download.as_mut()
                && download.queue(wire)?
            {
                continue;
            }
            if let Some(download) = bytes_download.as_mut()
                && download.queue(wire)?
            {
                continue;
            }
        }
        if !progressed {
            std::thread::sleep(idle_poll);
            idle_poll = (idle_poll + idle_poll).min(MAX_IDLE_POLL);
        } else {
            idle_poll = ACTIVE_POLL;
        }
    }
}

struct Operation<'a> {
    runtime: &'a Runtime,
    shutdown: bool,
}

impl<'a> Operation<'a> {
    fn run(
        runtime: &'a Runtime,
        id: Uuid,
        view: &mut Option<View>,
        request: ClientRequest,
    ) -> (ClientResponse, Self) {
        runtime.operations.fetch_add(1, Ordering::AcqRel);
        let shutdown = matches!(request, ClientRequest::Shutdown);
        let response = runtime.handle(id, view, request).unwrap_or_else(|error| {
            Runtime::error("TerminalOperationFailed", format!("{error:#}"))
        });
        let shutdown = shutdown && matches!(response, ClientResponse::Done);
        (response, Self { runtime, shutdown })
    }
}

impl Drop for Operation<'_> {
    fn drop(&mut self) {
        if self.shutdown {
            self.runtime.stopping.store(true, Ordering::Release);
        }
        self.runtime.operations.fetch_sub(1, Ordering::AcqRel);
    }
}
