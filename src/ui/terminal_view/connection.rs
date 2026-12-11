use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use lyrel_client::{Client, PushClient, PushNotice, TerminalClient};
use lyrel_wire::patch::{PatchApplyRequest, PatchApplyResult};
use lyrel_wire::push::{Change, EventCursor, SurfaceEnvironment, SurfaceFrame};
use lyrel_wire::terminal::{
    ClientRequest, ClientResponse, DrainingConnection, Launch, ManagedSsh, ResourceContent, Row,
    Screen, Size, SshHost, Terminal, WriteOutcome,
};
use smol::channel::{Receiver, Sender};

use super::INITIAL_SIZE;
#[cfg(feature = "test-support")]
use super::document::{Save, SaveOutcome, SaveReceipt};
use super::graphics::Graphics;

#[derive(Clone)]
pub(crate) enum Route {
    Local,
    /// Managed remote host running `lyrel-runtime + lyrel-holder` over SSH.
    Managed(ManagedSsh),
    /// Zero-install bare SSH terminal held by the local `lyrel-runtime`.
    BareSsh(SshHost),
    #[cfg(feature = "test-support")]
    Fixture {
        runtime: PathBuf,
        managed: ManagedSsh,
    },
}

impl Route {
    pub(super) fn local_conpty(&self) -> bool {
        cfg!(windows) && matches!(self, Self::Local)
    }

    pub(crate) fn is_bare_ssh(&self) -> bool {
        matches!(self, Self::BareSsh(_))
    }

    fn connect(&self, after_transfer: bool, terminal: Option<Terminal>) -> Result<TerminalClient> {
        let state = lyrel_foundation::runtime_helpers::runtime_state_dir()
            .context("No configuration directory for the Lyrel terminal Runtime")?;
        match self {
            #[cfg(feature = "test-support")]
            Self::Fixture { runtime, managed } => PushClient::prefer_managed(runtime, managed)?
                .map(TerminalClient::Push)
                .context("Fixture requires a v2 endpoint"),
            Self::Managed(managed) => {
                let (runtime, _) = helpers(&state)?;
                PushClient::prefer_managed_bootstrap(&runtime, managed, None)?
                    .map(TerminalClient::Push)
                    .context("Managed remote runtime did not advertise a Next push endpoint")
            }
            Self::Local | Self::BareSsh(_) => {
                let legacy = connect_local(&state, after_transfer)?;
                let push = match terminal {
                    Some(terminal) => PushClient::prefer_local(&state, terminal)?,
                    None => PushClient::prefer_current(&state)?,
                };
                Ok(push.map_or(TerminalClient::Legacy(legacy), TerminalClient::Push))
            }
        }
    }

    fn open(&self, launch: Launch, disk_history: bool) -> ClientRequest {
        match self {
            Self::BareSsh(host) => ClientRequest::OpenSsh {
                host: host.clone(),
                launch,
            },
            Self::Local | Self::Managed(_) => {
                if disk_history {
                    ClientRequest::OpenWithDiskHistory(launch)
                } else {
                    ClientRequest::Open(launch)
                }
            }
            #[cfg(feature = "test-support")]
            Self::Fixture { .. } => {
                if disk_history {
                    ClientRequest::OpenWithDiskHistory(launch)
                } else {
                    ClientRequest::Open(launch)
                }
            }
        }
    }
}

/// Dials the workspace-authority `PushClient` for a [`Route`]: the local
/// runtime for `Local`/`BareSsh`, the managed remote runtime for `Managed`
/// (never the local authority), and the fixture runtime under test support.
/// Returns `Ok(None)` when the route transiently has no push endpoint (e.g. a
/// draining handover).
pub(crate) fn connect_push(route: &Route, state: &Path) -> Result<Option<PushClient>> {
    match route {
        #[cfg(feature = "test-support")]
        Route::Fixture { runtime, managed } => Ok(PushClient::prefer_managed(runtime, managed)?),
        Route::Managed(managed) => {
            let (runtime, _) = helpers(state)?;
            Ok(PushClient::prefer_managed_bootstrap(
                &runtime, managed, None,
            )?)
        }
        Route::Local | Route::BareSsh(_) => PushClient::prefer_current(state),
    }
}

fn attach(
    client: &mut TerminalClient,
    terminal: Terminal,
    size: Size,
    resume: &mut Option<EventCursor>,
) -> Result<()> {
    match client {
        TerminalClient::Legacy(client) => client.attach(terminal, size),
        TerminalClient::Push(client) => {
            *resume = Some(client.attach(terminal, size, *resume)?.cursor);
            Ok(())
        }
    }
}

#[derive(Default)]
pub(super) struct Painted {
    revision: AtomicU64,
    surfaces: Mutex<Vec<(String, u64)>>,
}

impl Painted {
    pub(super) fn record(&self, revision: u64) {
        self.revision.fetch_max(revision, Ordering::Release);
    }

    pub(super) fn record_surfaces(&self, seqs: &[(String, u64)]) {
        if seqs.is_empty() {
            return;
        }
        let mut guard = self.surfaces.lock().unwrap();
        for (id, seq) in seqs {
            if let Some((_, existing)) = guard.iter_mut().find(|(s, _)| s == id) {
                *existing = (*existing).max(*seq);
            } else {
                guard.push((id.clone(), *seq));
            }
        }
    }

    fn take(&self) -> u64 {
        self.revision.swap(0, Ordering::AcqRel)
    }

    fn take_surfaces(&self) -> Vec<(String, u64)> {
        std::mem::take(&mut *self.surfaces.lock().unwrap())
    }
}

pub(super) enum Entry {
    Open { launch: Launch, disk_history: bool },
    Attach(Terminal),
}

pub(super) enum Command {
    Input(Vec<u8>),
    PointerInput {
        geometry_rev: u64,
        bytes: Vec<u8>,
    },
    Resize(Size),
    History(u64, u16),
    TakeControl,
    DisconnectDraining(Vec<Terminal>),
    Wake,
    Hibernate(Launch),
    Close,
    #[cfg(feature = "test-support")]
    Save(Save),
    #[cfg(feature = "test-support")]
    FileRequest {
        request: lyrel_wire::file::Request,
        done: Sender<Result<lyrel_wire::file::Reply>>,
    },
    SurfaceEvent {
        surface_id: String,
        event: serde_json::Value,
    },
    ReadBlob {
        blob_id: String,
    },
    SyncEnvironment {
        visible: bool,
        environment: SurfaceEnvironment,
    },
    RespondPtyConfirm {
        confirm_id: uuid::Uuid,
        approved: bool,
    },
    ApplyPatch(PatchApplyRequest),
}

pub(super) enum Event {
    Opened(Terminal),
    Frame(Screen, Arc<[Row]>, Arc<Graphics>, Option<Arc<Painted>>),
    Reliable(Change, Option<uuid::Uuid>),
    Surface(SurfaceFrame),
    SurfaceSnapshot(Vec<u8>),
    Blob {
        blob_id: String,
        result: Result<(Option<String>, Vec<u8>), String>,
    },
    PatchApplied(PatchApplyResult),
    History(Vec<Row>),
    UpdateBlocked(Vec<Terminal>, Vec<DrainingConnection>),
    Error(String),
    Disconnected(String),
    Reconnected,
}

pub(super) fn start(
    route: Route,
    entry: Entry,
    commands: Receiver<Command>,
    updates: Sender<Event>,
) -> Result<()> {
    thread::Builder::new()
        .name("desktop-terminal".into())
        .spawn(move || {
            if let Err(error) = serve(route, entry, commands, &updates) {
                let _ = updates.send_blocking(Event::Disconnected(format!("{error:#}")));
            }
        })
        .context("Starting the terminal connection worker")?;
    Ok(())
}

fn serve(
    route: Route,
    entry: Entry,
    commands: Receiver<Command>,
    updates: &Sender<Event>,
) -> Result<()> {
    let requested = match &entry {
        Entry::Attach(terminal) => Some(*terminal),
        Entry::Open { .. } => None,
    };
    let mut client = route.connect(false, requested)?;
    let (mut terminal, fresh) = match entry {
        Entry::Open {
            launch,
            disk_history,
        } => match client.request(route.open(launch, disk_history))? {
            ClientResponse::Opened(terminal) => (terminal, true),
            _ => bail!("The Runtime did not return the new terminal identity"),
        },
        Entry::Attach(terminal) => (terminal, false),
    };
    let mut size = INITIAL_SIZE;
    let mut resume = None;
    attach(&mut client, terminal, size, &mut resume)?;
    if fresh {
        client.request(ClientRequest::TakeControl)?;
    }
    updates.send_blocking(Event::Opened(terminal))?;
    let mut previous = None;
    let mut painted = Arc::<Painted>::default();
    if let TerminalClient::Legacy(client) = &mut client {
        client.update()?;
    }
    publish(&mut client, updates, &mut previous, &painted, None)?;
    let mut next_frame = Instant::now();
    let mut pending = Some(client);
    let mut last_environment: Option<(bool, SurfaceEnvironment)> = None;
    #[cfg(feature = "test-support")]
    let mut save = None;
    loop {
        if commands.is_closed() && commands.is_empty() {
            break;
        }
        let command = loop {
            match commands.try_recv() {
                Ok(command) => break Some(command),
                Err(smol::channel::TryRecvError::Closed) => return Ok(()),
                Err(smol::channel::TryRecvError::Empty) if Instant::now() >= next_frame => {
                    break None;
                }
                Err(smol::channel::TryRecvError::Empty) => thread::sleep(Duration::from_millis(5)),
            }
        };
        if let Some(client) = &mut pending {
            let mut replace = false;
            if let Some(command) = command {
                let disconnecting = matches!(command, Command::DisconnectDraining(_));
                let request = match command {
                    #[cfg(feature = "test-support")]
                    Command::Save(request) => {
                        if let TerminalClient::Push(client) = client {
                            if save.is_some() {
                                request.reject("A file transfer is already active");
                            } else {
                                let Save {
                                    id,
                                    target,
                                    baseline,
                                    candidate,
                                    source,
                                    done,
                                } = request;
                                match client.start_save(id, target, baseline, candidate, source) {
                                    Ok(()) => save = Some((id, done)),
                                    Err(error) => {
                                        let _ = done.try_send(SaveOutcome::Unconfirmed(error));
                                        replace = true;
                                    }
                                }
                            }
                        } else {
                            request.reject("Streamed saves require a Next v2 endpoint");
                        }
                        if !replace {
                            continue;
                        }
                        pending = None;
                        previous = None;
                        updates.send_blocking(Event::Disconnected(
                            "The file transfer connection was lost".into(),
                        ))?;
                        continue;
                    }
                    #[cfg(feature = "test-support")]
                    Command::FileRequest { request, done } => {
                        let reply =
                            client
                                .request(ClientRequest::File(request))
                                .and_then(|response| match response {
                                    ClientResponse::File(reply) => Ok(reply),
                                    _ => {
                                        bail!("The Runtime did not return a file operation receipt")
                                    }
                                });
                        let _ = done.try_send(reply);
                        continue;
                    }
                    Command::SurfaceEvent { surface_id, event } => {
                        if let TerminalClient::Push(client) = client {
                            let _ = client.send_surface_event(surface_id, event);
                        }
                        continue;
                    }
                    Command::ReadBlob { blob_id } => {
                        let result = if let TerminalClient::Push(client) = client {
                            client
                                .read_blob(blob_id.clone())
                                .map_err(|error| format!("{error:#}"))
                        } else {
                            Err("TSP blob images require a Next Push v4 runtime".into())
                        };
                        updates.send_blocking(Event::Blob { blob_id, result })?;
                        continue;
                    }
                    Command::SyncEnvironment {
                        visible,
                        environment,
                    } => {
                        last_environment = Some((visible, environment));
                        if let TerminalClient::Push(client) = client {
                            let _ = client.set_surface_environment(visible, environment);
                        }
                        continue;
                    }
                    Command::RespondPtyConfirm {
                        confirm_id,
                        approved,
                    } => {
                        if let TerminalClient::Push(client) = client
                            && let Err(error) = client.respond_pty_confirm(confirm_id, approved)
                        {
                            updates.send_blocking(Event::Error(format!("{error:#}")))?;
                        }
                        continue;
                    }
                    Command::ApplyPatch(mut request) => {
                        if request.terminal.is_none() {
                            request.terminal = Some(terminal);
                        }
                        if let TerminalClient::Push(client) = client {
                            match client.apply_patch(request) {
                                Ok(result) => {
                                    updates.send_blocking(Event::PatchApplied(result))?;
                                }
                                Err(error) => {
                                    updates.send_blocking(Event::Error(format!("{error:#}")))?;
                                }
                            }
                        } else {
                            updates.send_blocking(Event::Error(
                                "Patch approval requires a Next Push v4 runtime".into(),
                            ))?;
                        }
                        continue;
                    }
                    Command::Input(bytes) => ClientRequest::Input(bytes),
                    Command::PointerInput {
                        geometry_rev,
                        bytes,
                    } => ClientRequest::PointerInput {
                        geometry_rev,
                        bytes,
                    },
                    Command::Resize(next) => {
                        size = next;
                        ClientRequest::Resize(next)
                    }
                    Command::History(before, limit) => ClientRequest::History { before, limit },
                    Command::TakeControl => {
                        if let Err(error) = client.request(ClientRequest::TakeControl) {
                            updates.send_blocking(Event::Error(format!("{error:#}")))?;
                            continue;
                        }
                        ClientRequest::Resize(size)
                    }
                    Command::DisconnectDraining(terminals) => {
                        ClientRequest::DisconnectDraining { terminals }
                    }
                    Command::Wake => ClientRequest::Wake {
                        terminal: client
                            .screen()
                            .context("attach the hibernated terminal first")?
                            .terminal,
                    },
                    Command::Hibernate(launch) => ClientRequest::Hibernate(launch),
                    Command::Close => {
                        let _ = client.request(ClientRequest::TakeControl);
                        let _ = client.request(ClientRequest::Close);
                        return Ok(());
                    }
                };
                let response = if matches!(
                    request,
                    ClientRequest::Handover | ClientRequest::DisconnectDraining { .. }
                ) {
                    // This view can be attached directly to the draining Runtime.
                    // Handover and disconnection decisions belong to the current one.
                    route.connect(false, None).and_then(|mut current| {
                        let response = current.request(request)?;
                        if disconnecting && response == ClientResponse::Done {
                            current.request(ClientRequest::Handover)
                        } else {
                            Ok(response)
                        }
                    })
                } else {
                    match (request, &mut *client) {
                        (ClientRequest::Input(bytes), TerminalClient::Push(push)) => {
                            if let Err(error) = push.send_input(bytes) {
                                updates.send_blocking(Event::Error(format!("{error:#}")))?;
                            }
                            continue;
                        }
                        (request, client) => client.request(request),
                    }
                };
                match response {
                    Ok(ClientResponse::Opened(replacement)) => {
                        terminal = replacement;
                        *client = route.connect(false, Some(terminal))?;
                        painted = Arc::default();
                        resume = None;
                        attach(client, terminal, size, &mut resume)?;
                        client.request(ClientRequest::TakeControl)?;
                        client.request(ClientRequest::Resize(size))?;
                        if let (TerminalClient::Push(push), Some((visible, environment))) =
                            (&mut *client, last_environment)
                        {
                            let _ = push.set_surface_environment(visible, environment);
                        }
                        let _ = updates.send_blocking(Event::Opened(terminal));
                        previous = None;
                        publish(client, updates, &mut previous, &painted, None)?;
                    }
                    Ok(ClientResponse::History { rows, .. }) => {
                        updates.send_blocking(Event::History(rows))?
                    }
                    Ok(ClientResponse::Written(WriteOutcome::OutcomeUnknown)) => updates
                        .send_blocking(Event::Error(
                            "The result of the terminal write is unknown. It was not retried."
                                .into(),
                        ))?,
                    Ok(ClientResponse::Transferred { .. }) => replace = true,
                    Ok(ClientResponse::UpdateBlocked {
                        terminals,
                        connections,
                    }) => {
                        updates.send_blocking(Event::UpdateBlocked(terminals, connections))?;
                    }
                    Ok(ClientResponse::HandoverBlocked { blockers }) => updates.send_blocking(
                        Event::Error(format!("Runtime handover blocked: {blockers:?}")),
                    )?,
                    Ok(ClientResponse::Done) => {
                        publish(client, updates, &mut previous, &painted, None)?;
                    }
                    Err(error) => updates.send_blocking(Event::Error(format!("{error:#}")))?,
                    _ => {}
                }
            }
            if replace {
                #[cfg(feature = "test-support")]
                {
                    save = None;
                }
                pending = None;
                previous = None;
                updates.send_blocking(Event::Disconnected("Switching terminal Runtime…".into()))?;
                if let Err(error) = route.connect(true, None) {
                    updates.send_blocking(Event::Error(format!("{error:#}")))?;
                }
            } else if matches!(client, TerminalClient::Push(_)) || Instant::now() >= next_frame {
                match update(
                    client,
                    updates,
                    &mut resume,
                    &painted,
                    #[cfg(feature = "test-support")]
                    &mut save,
                ) {
                    Ok(image) => publish(client, updates, &mut previous, &painted, image)?,
                    Err(error) => {
                        #[cfg(feature = "test-support")]
                        {
                            save = None;
                        }
                        pending = None;
                        previous = None;
                        updates.send_blocking(Event::Disconnected(format!("{error:#}")))?;
                    }
                }
            }
            next_frame = Instant::now()
                + if matches!(pending, Some(TerminalClient::Push(_))) {
                    Duration::ZERO
                } else {
                    Duration::from_millis(33)
                };
        } else {
            match command {
                Some(Command::Resize(next)) => size = next,
                Some(Command::Close) => {
                    if let Ok(mut client) = route.connect(false, Some(terminal)) {
                        let _ = attach(&mut client, terminal, size, &mut resume);
                        let _ = client.request(ClientRequest::TakeControl);
                        let _ = client.request(ClientRequest::Close);
                    }
                    return Ok(());
                }
                #[cfg(feature = "test-support")]
                Some(Command::Save(request)) => {
                    request.reject("Reconnect the managed terminal before saving")
                }
                Some(Command::ReadBlob { blob_id }) => {
                    updates.send_blocking(Event::Blob {
                        blob_id,
                        result: Err("Terminal is reconnecting".into()),
                    })?;
                }
                _ => {}
            }
            if let Ok(mut client) = route.connect(false, Some(terminal)).and_then(|mut client| {
                attach(&mut client, terminal, size, &mut resume)?;
                if let (TerminalClient::Push(push), Some((visible, environment))) =
                    (&mut client, last_environment)
                {
                    let _ = push.set_surface_environment(visible, environment);
                }
                Ok(client)
            }) {
                updates.send_blocking(Event::Reconnected)?;
                painted = Arc::default();
                publish(&mut client, updates, &mut previous, &painted, None)?;
                pending = Some(client);
            }
            next_frame = Instant::now() + Duration::from_millis(300);
        }
    }
    Ok(())
}

fn publish(
    client: &mut TerminalClient,
    updates: &Sender<Event>,
    previous: &mut Option<(u64, Arc<Graphics>)>,
    painted: &Arc<Painted>,
    image: Option<(lyrel_wire::terminal::ImageRef, ResourceContent)>,
) -> Result<()> {
    let Some(screen) = client
        .screen()
        .filter(|screen| {
            image.is_some() || previous.as_ref().is_none_or(|(rev, _)| *rev != screen.rev)
        })
        .cloned()
    else {
        return Ok(());
    };
    let graphics = Graphics::read(
        client,
        previous.as_ref().map(|(_, graphics)| graphics),
        image,
    );
    *previous = Some((screen.rev, graphics.clone()));
    let painted = matches!(client, TerminalClient::Push(_)).then(|| painted.clone());
    updates.send_blocking(Event::Frame(
        screen,
        Arc::from(client.rows()),
        graphics,
        painted,
    ))?;
    Ok(())
}

fn update(
    client: &mut TerminalClient,
    updates: &Sender<Event>,
    resume: &mut Option<EventCursor>,
    painted: &Painted,
    #[cfg(feature = "test-support")] save: &mut Option<(uuid::Uuid, Sender<SaveOutcome>)>,
) -> Result<Option<(lyrel_wire::terminal::ImageRef, ResourceContent)>> {
    let client = match client {
        TerminalClient::Legacy(client) => {
            client.update()?;
            return Ok(None);
        }
        TerminalClient::Push(client) => client,
    };
    let revision = painted.take();
    if revision != 0 {
        client.acknowledge_painted(revision)?;
    }
    for (surface_id, seq) in painted.take_surfaces() {
        let _ = client.send_surface_paint_ack(surface_id, seq);
    }
    match client.next(Duration::from_millis(2))? {
        Some(PushNotice::Surface(SurfaceFrame::SnapshotAvailable { surface_id, .. })) => {
            if let Ok((_, bytes)) = client.read_surface_snapshot(surface_id) {
                updates.send_blocking(Event::SurfaceSnapshot(bytes))?;
            }
        }
        Some(PushNotice::Surface(frame)) => {
            updates.send_blocking(Event::Surface(frame))?;
        }
        Some(PushNotice::Event(event)) => {
            updates.send_blocking(Event::Reliable(event.change, client.attachment_id()))?;
            client.acknowledge_event(event.cursor)?;
            *resume = Some(event.cursor);
        }
        Some(PushNotice::Input(ClientResponse::Written(WriteOutcome::Applied))) => {}
        Some(PushNotice::Input(response)) => {
            updates.send_blocking(Event::Error(match response {
                ClientResponse::Error { message, .. } => message,
                _ => "The result of the terminal write is unknown. It was not retried.".into(),
            }))?
        }
        Some(PushNotice::Image {
            image,
            outcome: Ok(content),
        }) => return Ok(Some((image, content))),
        #[cfg(feature = "test-support")]
        Some(PushNotice::Save {
            id,
            outcome,
            peak_in_flight,
        }) => {
            let (expected, done) = save.take().context("No tracked file transfer")?;
            if expected != id {
                bail!("The Runtime returned the wrong file operation ID");
            }
            let outcome = match outcome {
                Ok(reply) => SaveOutcome::Finished(SaveReceipt {
                    reply,
                    peak_in_flight,
                }),
                Err(error) => SaveOutcome::Unconfirmed(error),
            };
            let _ = done.try_send(outcome);
        }
        _ => {}
    }
    Ok(None)
}

pub(in crate::ui) fn connect_local(state: &Path, after_transfer: bool) -> Result<Client> {
    static START: Mutex<()> = Mutex::new(());
    let _guard = START.lock().unwrap();
    if !after_transfer && let Ok(client) = Client::connect(state) {
        return Ok(client);
    }
    if after_transfer {
        // The retiring Runtime removes its endpoint on exit before a new one publishes.
        let deadline = Instant::now() + Duration::from_secs(3);
        while state.join(lyrel_transport::PUSH_ENDPOINT).exists() {
            if Instant::now() >= deadline {
                bail!("The old Runtime has not released its endpoint");
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
    let (runtime, holder) = helpers(state)?;
    let mut command = ProcessCommand::new(runtime);
    command
        .arg(state)
        .arg(holder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .context("Starting the bundled terminal Runtime")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(client) = Client::connect(state) {
            thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(client);
        }
        if let Some(status) = child.try_wait()? {
            bail!("The bundled terminal Runtime exited: {status}");
        }
        if Instant::now() >= deadline {
            bail!("The bundled terminal Runtime did not publish its endpoint");
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn helpers(state: &Path) -> Result<(PathBuf, PathBuf)> {
    let app = std::env::current_exe()?;
    let install = app
        .parent()
        .context("The application directory is unavailable")?;
    #[cfg(windows)]
    {
        let _ = lyrel_foundation::runtime_helpers::reclaim_retired_dirs(
            install,
            env!("CARGO_PKG_VERSION"),
        );
    }
    let names = ["lyrel-runtime", "lyrel-holder"]
        .map(|name| format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let (packaged, runtime, holder) = if let Some((runtime, holder)) =
        lyrel_foundation::runtime_helpers::resolve_helpers(install, Some(env!("CARGO_PKG_VERSION")))
    {
        (true, runtime, holder)
    } else {
        let [runtime, holder] = names.map(|name| install.join(name));
        (false, runtime, holder)
    };
    for binary in [&runtime, &holder] {
        anyhow::ensure!(
            binary.is_file(),
            "The bundled terminal helper is missing: {}",
            binary.display()
        );
    }
    #[cfg(windows)]
    if packaged {
        return stage_windows(state, install, [runtime, holder]);
    }
    #[cfg(not(windows))]
    let _ = (state, packaged);
    #[cfg(windows)]
    let _ = state;
    Ok((runtime, holder))
}

#[cfg(windows)]
fn stage_windows(
    state: &Path,
    install: &Path,
    binaries: [PathBuf; 2],
) -> Result<(PathBuf, PathBuf)> {
    use sha2::{Digest as _, Sha256};
    // Live Runtime and Holder images must not pin the portable updater's server directory.
    let cache = state.with_extension("helpers");
    use std::fmt::Write as _;
    use std::io::Read as _;
    std::fs::create_dir_all(&cache)?;
    let staged = tempfile::tempdir_in(&cache)?;
    let mut identity = Sha256::new();
    for source in &binaries {
        let destination = staged.path().join(source.file_name().unwrap());
        std::fs::copy(source, &destination)?;
        let mut file = std::fs::File::open(&destination)?;
        let mut buffer = [0; 32 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            identity.update(&buffer[..count]);
        }
    }
    let conpty = lyrel_conpty::runtime_directory(install);
    let destination = lyrel_conpty::runtime_directory(staged.path());
    std::fs::create_dir_all(&destination)?;
    for name in ["conpty.dll", "OpenConsole.exe", "LICENSE-ConPTY.txt"] {
        let bytes = std::fs::read(conpty.join(name))?;
        identity.update(&bytes);
        std::fs::write(destination.join(name), bytes)?;
    }
    let mut stamp = String::with_capacity(64);
    for byte in identity.finalize() {
        write!(&mut stamp, "{byte:02x}")?;
    }
    let target = cache.join(stamp);
    match std::fs::rename(staged.path(), &target) {
        Ok(()) => {}
        Err(_) if target.is_dir() => {}
        Err(error) => return Err(error).context("Staging the terminal Runtime and Holder"),
    }
    let [runtime, holder] = binaries.map(|path| target.join(path.file_name().unwrap()));
    Ok((runtime, holder))
}
