use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use lyrel_client::Client;
use lyrel_core::daemon::{protocol::NativeSshSpec, router::RouteHeader};
use lyrel_wire::terminal::{
    ClientRequest, ClientResponse, DrainingConnection, Launch, ManagedSsh, Row, Screen, Size,
    SshHost, Terminal, WriteOutcome,
};
use smol::channel::{Receiver, Sender};

use super::INITIAL_SIZE;
use super::graphics::Graphics;

#[derive(Clone)]
pub(crate) enum Route {
    Local,
    Bare {
        spec: Box<NativeSshSpec>,
        host: SshHost,
    },
    Managed {
        spec: Box<NativeSshSpec>,
        host: SshHost,
    },
}

impl Route {
    pub(super) fn local_conpty(&self) -> bool {
        cfg!(windows) && matches!(self, Self::Local)
    }

    fn connect(&self, after_transfer: bool, managed: &mut Option<ManagedSsh>) -> Result<Client> {
        let state = lyrel_core::core::config::config_dir_path()
            .context("No configuration directory for the Next terminal Runtime")?
            .join("next-terminal");
        match self {
            Self::Local | Self::Bare { .. } => connect_local(&state, after_transfer),
            Self::Managed { spec, host } => {
                if after_transfer || managed.is_none() {
                    crate::daemon::spawn::ensure_running()
                        .context("Starting the local SSH route daemon")?;
                    let mut stream = crate::daemon::transport::connect()
                        .context("Connecting to the local SSH route daemon")?;
                    let header = RouteHeader::ssh((**spec).clone()).ensure_runtime();
                    let ack = crate::daemon::router::negotiate(&mut stream, &header)
                        .context("Preparing the managed terminal Runtime")?;
                    let (runtime, state) = ack.runtime()?;
                    *managed = Some(ManagedSsh {
                        host: host.clone(),
                        runtime,
                        state,
                    });
                }
                let (runtime, _) = helpers(&state)?;
                Client::connect_managed(&runtime, managed.as_ref().unwrap())
                    .context("Connecting to the managed Next terminal Runtime")
            }
        }
    }

    fn open(&self, launch: Launch) -> ClientRequest {
        match self {
            Self::Bare { host, .. } => ClientRequest::OpenSsh {
                host: host.clone(),
                launch,
            },
            Self::Local | Self::Managed { .. } => ClientRequest::Open(launch),
        }
    }
}

pub(super) enum Entry {
    Open(Launch),
    Attach(Terminal),
}

pub(super) enum Command {
    Input(Vec<u8>),
    Run(String),
    Resize(Size),
    History(u64, u16),
    TakeControl,
    Handover,
    DisconnectDraining(Vec<Terminal>),
    Close,
    Hibernate(Launch),
    Wake,
}

pub(super) enum Event {
    Frame(Screen, Arc<[Row]>, Arc<Graphics>),
    History(Vec<Row>),
    Closed,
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
        .name("desktop-next-terminal".into())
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
    let mut managed = None;
    let mut client = route.connect(false, &mut managed)?;
    let (terminal, fresh) = match entry {
        Entry::Open(launch) => match client.request(route.open(launch))? {
            ClientResponse::Opened(terminal) => (terminal, true),
            _ => bail!("The Runtime did not return the new terminal identity"),
        },
        Entry::Attach(terminal) => (terminal, false),
    };
    let mut size = INITIAL_SIZE;
    client.attach(terminal, size)?;
    if fresh {
        client.request(ClientRequest::TakeControl)?;
        client.update()?;
    }
    let mut previous = None;
    publish(&mut client, updates, &mut previous)?;
    let mut next_frame = Instant::now();
    let mut pending = Some(client);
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
                let closing = matches!(command, Command::Close);
                let disconnecting = matches!(command, Command::DisconnectDraining(_));
                let request = match command {
                    Command::Input(bytes) => ClientRequest::Input(bytes),
                    Command::Run(mut line) => {
                        line.push('\r');
                        ClientRequest::Input(line.into_bytes())
                    }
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
                    Command::Handover => ClientRequest::Handover,
                    Command::DisconnectDraining(terminals) => {
                        ClientRequest::DisconnectDraining { terminals }
                    }
                    Command::Close => ClientRequest::Close,
                    Command::Hibernate(launch) => ClientRequest::Hibernate(launch),
                    Command::Wake => ClientRequest::Wake {
                        terminal: client
                            .screen()
                            .context("attach the hibernated terminal first")?
                            .terminal,
                    },
                };
                let response = if matches!(
                    request,
                    ClientRequest::Handover | ClientRequest::DisconnectDraining { .. }
                ) && !matches!(route, Route::Managed { .. })
                {
                    // This view can be attached directly to the draining Runtime.
                    // Handover and disconnection decisions belong to the current one.
                    route.connect(false, &mut managed).and_then(|mut current| {
                        let response = current.request(request)?;
                        if disconnecting && response == ClientResponse::Done {
                            current.request(ClientRequest::Handover)
                        } else {
                            Ok(response)
                        }
                    })
                } else {
                    client.request(request)
                };
                match response {
                    Ok(ClientResponse::Done) if closing => {
                        updates.send_blocking(Event::Closed)?;
                        return Ok(());
                    }
                    Ok(ClientResponse::Opened(replacement)) => {
                        client.attach(replacement, size)?;
                        client.request(ClientRequest::TakeControl)?;
                        client.request(ClientRequest::Resize(size))?;
                        client.update()?;
                        previous = None;
                        publish(client, updates, &mut previous)?;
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
                    Err(error) => updates.send_blocking(Event::Error(format!("{error:#}")))?,
                    _ => {}
                }
            }
            if replace {
                pending = None;
                previous = None;
                updates.send_blocking(Event::Disconnected("Switching terminal Runtime…".into()))?;
                if let Err(error) = route.connect(true, &mut managed) {
                    updates.send_blocking(Event::Error(format!("{error:#}")))?;
                }
            } else if Instant::now() >= next_frame {
                match client.update() {
                    Ok(()) => publish(client, updates, &mut previous)?,
                    Err(error) => {
                        pending = None;
                        previous = None;
                        updates.send_blocking(Event::Disconnected(format!("{error:#}")))?;
                    }
                }
            }
            next_frame = Instant::now() + Duration::from_millis(33);
        } else {
            if let Some(Command::Resize(next)) = command {
                size = next;
            }
            match route
                .connect(false, &mut managed)
                .or_else(|error| {
                    if matches!(route, Route::Managed { .. }) {
                        route.connect(true, &mut managed)
                    } else {
                        Err(error)
                    }
                })
                .and_then(|mut client| {
                    client.attach(terminal, size)?;
                    Ok(client)
                }) {
                Ok(mut client) => {
                    updates.send_blocking(Event::Reconnected)?;
                    publish(&mut client, updates, &mut previous)?;
                    pending = Some(client);
                }
                Err(_) => {}
            }
            next_frame = Instant::now() + Duration::from_millis(300);
        }
    }
    Ok(())
}

fn publish(
    client: &mut Client,
    updates: &Sender<Event>,
    previous: &mut Option<(u64, Arc<Graphics>)>,
) -> Result<()> {
    let Some(screen) = client
        .screen()
        .filter(|screen| previous.as_ref().is_none_or(|(rev, _)| *rev != screen.rev))
        .cloned()
    else {
        return Ok(());
    };
    let graphics = Graphics::read(client, previous.as_ref().map(|(_, graphics)| graphics));
    *previous = Some((screen.rev, graphics.clone()));
    updates.send_blocking(Event::Frame(screen, Arc::from(client.rows()), graphics))?;
    Ok(())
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
        while state.join(lyrel_transport::ENDPOINT).exists() {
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
    let names = ["lyrel-runtime", "lyrel-holder"]
        .map(|name| format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let package = install.join("server").join("next");
    let packaged = package.is_dir();
    let source = if packaged { &package } else { install };
    let [runtime, holder] = names.map(|name| source.join(name));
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
