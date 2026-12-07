mod agent;
mod bare;
mod cold;
mod continuity;
mod grid;
mod group;
mod host_rpc;
#[cfg(any(target_os = "linux", windows))]
mod image_mapping;
mod image_transfer;
mod lens;
mod local;
mod patch;
mod program_status;
mod push;
mod resources;
mod resume;
mod saves;
mod splitter;
mod sqlite;
mod ssh;
mod store;
mod streamed_save;
mod workspace;

use std::collections::HashMap;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use bare::Bare;
use local::Local;
use lyrel_transport::{ENDPOINT, Endpoint, PUBLIC, PUSH_ENDPOINT, PublicEndpoints};
use lyrel_wire::holder::{Decision, Request, Response, TRANSFER_FILE};
use lyrel_wire::terminal::{
    CLIENT_VERSION, ClientRequest, ClientResponse, Frame, Launch, Process, RecoveryIssue, Row,
    STATE_VERSION, Screen, Size, Terminal,
};
use store::{CATALOG, Catalog};
use uuid::Uuid;

const MAX_CLIENTS: usize = 32;

struct Runtime {
    root: PathBuf,
    holder: PathBuf,
    limit: usize,
    retained_bytes: usize,
    reliable_bytes: usize,
    catalog: Mutex<Catalog>,
    endpoint: Endpoint,
    bare: Mutex<HashMap<Terminal, Arc<Bare>>>,
    saves: Mutex<saves::Saves>,
    patches: Mutex<patch::PatchHistory>,
    workspaces: Mutex<workspace::Workspaces>,
    workspace_seq: std::sync::atomic::AtomicU64,
    started_at: std::time::Instant,
    app_event_subscribers: Mutex<HashMap<Uuid, std::sync::mpsc::Sender<lyrel_wire::push::WorkspaceEvent>>>,
    agent: Arc<agent::AgentHub>,
    host_id: String,
    staged_bytes: AtomicUsize,
    staged_peak: AtomicUsize,
    transport_peak: Arc<lyrel_transport::QueuePeak>,
    image_bytes: AtomicUsize,
    tsp_budget: Arc<lyrel_tsp::GlobalBudget>,
    lens_registry: Arc<RwLock<lens::CommandLensRegistry>>,
    host_plugins: Arc<lyrel_luau::host::HostPluginPool>,
    host_rpc: host_rpc::HostRpcService,
    #[cfg(any(target_os = "linux", windows))]
    mappings: Mutex<image_mapping::Mappings>,
    terminals: Mutex<HashMap<Terminal, Arc<Mutex<Local>>>>,
    stopping: AtomicBool,
    clients: AtomicUsize,
    operations: AtomicUsize,
    transferred: AtomicBool,
    // A transfer is exclusive. Regular terminal operations can share this gate.
    preparing: RwLock<()>,
    cancelled: AtomicBool,
    disclosed: Mutex<Vec<RecoveryIssue>>,
}

struct View {
    terminal: Terminal,
    viewport: Size,
    rev: u64,
    previous: Option<(u64, u64, Vec<Row>)>,
}

impl Runtime {
    pub(crate) fn host_blocks(&self) -> Vec<lyrel_wire::push::HostBlockInfo> {
        self.host_plugins
            .host_blocks()
            .into_iter()
            .map(|b| lyrel_wire::push::HostBlockInfo {
                plugin_id: b.plugin_id,
                kind: b.kind,
                title: b.title,
                payload: b.payload,
            })
            .collect()
    }

    fn error(code: &str, message: impl Into<String>) -> ClientResponse {
        ClientResponse::Error {
            code: code.into(),
            message: message.into(),
        }
    }

    fn open(
        &self,
        launch: Option<Launch>,
        disk_history: bool,
        history: Option<Terminal>,
    ) -> Result<Terminal> {
        // Match the transfer's lock order. Concurrent opens serialize on the
        // catalog without being mistaken for a transfer in progress.
        let mut catalog = self.catalog.lock().unwrap();
        let _preparation = self
            .preparing
            .try_read()
            .map_err(|_| anyhow::anyhow!("Runtime is preparing a transfer"))?;
        if self.transferred.load(Ordering::Acquire) || self.stopping.load(Ordering::Acquire) {
            bail!("Runtime is transferring ownership")
        }
        let hibernated = if let Some(source) = history {
            let handle = self.terminal(source)?;
            if !handle.lock().unwrap().hibernated {
                bail!("terminal is not hibernated");
            }
            let record = load_hibernation(&self.root, source)?
                .context("hibernated terminal history is missing")?;
            if let Some(next) = catalog
                .entries
                .iter()
                .find(|entry| entry.hibernated_from == Some(source))
            {
                return Ok(next.terminal);
            }
            Some((source, record))
        } else {
            None
        };
        let launch = match (&hibernated, launch) {
            (Some((_, record)), None) => record.launch.clone(),
            (None, Some(launch)) => launch,
            _ => unreachable!("new or hibernated terminal"),
        };
        validate_launch(&launch)?;
        let active = self
            .terminals
            .lock()
            .unwrap()
            .values()
            .filter(|terminal| matches!(terminal.lock().unwrap().process, Process::Running { .. }))
            .count();
        if active >= self.limit {
            bail!(
                "Holder quota exhausted. Close a terminal or increase LYREL_NEXT_HOLDER_LIMIT before restarting the Runtime."
            )
        }
        let mut terminal = Local::spawn(
            &self.root,
            self.holder.clone(),
            catalog.owner,
            launch,
            self.retained_bytes,
            disk_history,
            self.tsp_budget.clone(),
            self.lens_registry.clone(),
            self.host_id.clone(),
            self.agent.clone(),
        )?;
        let id = terminal.entry.terminal;
        if let Some((source, record)) = hibernated {
            terminal.entry.hibernated_from = Some(source);
            terminal.grid.restore_history(record.rows);
        }
        let terminal = Arc::new(Mutex::new(terminal));
        if let Err(error) = track(&terminal) {
            let _ = terminal.lock().unwrap().close();
            return Err(error);
        }
        catalog.entries.push(terminal.lock().unwrap().entry.clone());
        if let Err(error) = store::write(&self.root, CATALOG, &*catalog) {
            catalog.entries.pop();
            let _ = terminal.lock().unwrap().close();
            return Err(error);
        }
        self.terminals.lock().unwrap().insert(id, terminal);
        Ok(id)
    }

    fn terminal(&self, terminal: Terminal) -> Result<Arc<Mutex<Local>>> {
        self.terminals
            .lock()
            .unwrap()
            .get(&terminal)
            .cloned()
            .context("unknown terminal instance or generation")
    }

    fn handle(
        &self,
        id: Uuid,
        view: &mut Option<View>,
        request: ClientRequest,
    ) -> Result<ClientResponse> {
        if self.stopping.load(Ordering::Acquire) {
            bail!("Runtime unavailable while transferring ownership")
        }
        let draining = self.transferred.load(Ordering::Acquire);
        if let ClientRequest::Attach { terminal, viewport } = request
            && let Some(connection) = self.bare_terminal(terminal)
        {
            self.release(id, view.as_ref());
            let (attached, frame) = self.attach_bare(id, &connection, viewport)?;
            *view = Some(attached);
            return Ok(ClientResponse::Frame(frame));
        }
        match request {
            ClientRequest::DrainingTerminals if draining => {
                return Ok(ClientResponse::Listed(self.active_bare()));
            }
            ClientRequest::DrainingTerminals => {
                return Ok(ClientResponse::Listed(self.draining_terminals()?));
            }
            ClientRequest::DisconnectDraining { terminals } if draining => {
                return self.disconnect_bare(terminals);
            }
            ClientRequest::DisconnectDraining { terminals } => {
                return self.disconnect_draining(terminals);
            }
            _ => {}
        }
        if let Some(attached) = view.as_mut()
            && let Some(connection) = self.bare_terminal(attached.terminal)
            && matches!(
                request,
                ClientRequest::Update { .. }
                    | ClientRequest::History { .. }
                    | ClientRequest::ReadResource { .. }
                    | ClientRequest::TakeControl
                    | ClientRequest::Resize(_)
                    | ClientRequest::Input(_)
                    | ClientRequest::Interrupt
                    | ClientRequest::Close
            )
        {
            return self.handle_bare(id, attached, &connection, request);
        }
        if draining {
            return Ok(Self::error(
                "DrainingRuntime",
                "Only its original bare SSH terminals are available on this Runtime",
            ));
        }
        let disk_history = matches!(request, ClientRequest::OpenWithDiskHistory(_));
        match request {
            ClientRequest::List => {
                let mut terminals = self
                    .terminals
                    .lock()
                    .unwrap()
                    .keys()
                    .copied()
                    .collect::<Vec<_>>();
                terminals.extend(self.bare.lock().unwrap().keys().copied());
                terminals.extend(self.draining_terminals()?);
                return Ok(ClientResponse::Listed(terminals));
            }
            ClientRequest::Open(launch) | ClientRequest::OpenWithDiskHistory(launch) => {
                return Ok(match self.open(Some(launch), disk_history, None) {
                    Ok(id) => ClientResponse::Opened(id),
                    Err(error) => Self::error("TerminalCreationFailed", format!("{error:#}")),
                });
            }
            ClientRequest::Wake { terminal } => {
                if view
                    .as_ref()
                    .is_none_or(|attached| attached.terminal != terminal)
                {
                    bail!("attach the hibernated terminal first");
                }
                return self
                    .open(None, false, Some(terminal))
                    .map(ClientResponse::Opened);
            }
            ClientRequest::OpenSsh { host, launch } => {
                return Ok(match self.open_bare(host, launch) {
                    Ok(id) => ClientResponse::Opened(id),
                    Err(error) => Self::error("TerminalCreationFailed", format!("{error:#}")),
                });
            }
            ClientRequest::File(request) => return self.file(request),
            ClientRequest::Handover => return self.handover(Vec::new()),
            ClientRequest::HandoverWithExceptions { accept } => return self.handover(accept),
            ClientRequest::CancelHandover => {
                let _catalog = self.catalog.lock().unwrap();
                if self.transferred.load(Ordering::Acquire) {
                    bail!("Runtime transfer is already committed");
                }
                if self.preparing.try_read().is_ok() {
                    return Ok(Self::error(
                        "NotPreparing",
                        "no terminal transfer is being prepared",
                    ));
                }
                self.cancelled.store(true, Ordering::Release);
                return Ok(ClientResponse::Done);
            }
            ClientRequest::Shutdown => {
                let _saves = self.saves.lock().unwrap();
                let _catalog = self.catalog.lock().unwrap();
                if self.transferred.load(Ordering::Acquire) {
                    bail!("Runtime transfer is already committed");
                }
                self.cancelled.store(true, Ordering::Release);
                for connection in self.bare.lock().unwrap().values() {
                    connection.close()?;
                }
                let terminals = self
                    .terminals
                    .lock()
                    .unwrap()
                    .values()
                    .cloned()
                    .collect::<Vec<_>>();
                for handle in terminals {
                    let mut terminal = handle.lock().unwrap();
                    if !matches!(terminal.process, Process::HolderLost { .. }) {
                        let _ = terminal.close();
                    }
                }
                return Ok(ClientResponse::Done);
            }
            ClientRequest::Attach { terminal, viewport } => {
                if !viewport.valid() {
                    bail!("invalid observer viewport size")
                }
                // A workspace attachment names the original terminal. Each explicit
                // wake adds a fresh generation without changing that layout block.
                let terminal =
                    self.catalog
                        .lock()
                        .unwrap()
                        .entries
                        .iter()
                        .fold(terminal, |current, entry| {
                            if entry.hibernated_from == Some(current) {
                                entry.terminal
                            } else {
                                current
                            }
                        });
                let new = self.terminal(terminal)?;
                self.release(id, view.as_ref());
                let mut attached = View {
                    terminal,
                    viewport,
                    rev: 0,
                    previous: None,
                };
                let frame = attached.frame(&new.lock().unwrap(), id, 0);
                *view = Some(attached);
                return Ok(ClientResponse::Frame(frame));
            }
            _ => {}
        }
        let attached = view.as_mut().context("attach to a terminal first")?;
        let handle = self.terminal(attached.terminal)?;
        let mut terminal = handle.lock().unwrap();
        let writer = terminal.writer;
        let controller = terminal.controller == Some(id);
        match request {
            ClientRequest::Update { base_rev } => Ok(ClientResponse::Frame(
                attached.frame(&terminal, id, base_rev),
            )),
            ClientRequest::History { before, limit } => Ok(ClientResponse::History {
                available: terminal.grid.history(),
                rows: terminal.grid.page(before, limit),
            }),
            ClientRequest::ReadResource {
                resource,
                screen_rev,
            } => {
                if !attached
                    .previous
                    .as_ref()
                    .is_some_and(|(rev, source, _)| *rev == screen_rev && *source == terminal.rev)
                {
                    return Ok(Self::error(
                        "StaleViewport",
                        "update the viewport before reading terminal resources",
                    ));
                }
                Ok(terminal.grid.resource(resource).map_or_else(
                    || Self::error("MissingResource", "the terminal resource is unavailable"),
                    ClientResponse::Resource,
                ))
            }
            ClientRequest::TakeControl => {
                if !matches!(terminal.process, Process::Running { .. }) {
                    bail!("original foreground process is unavailable")
                }
                terminal.take_control(id);
                Ok(ClientResponse::Done)
            }
            ClientRequest::Resize(size) => {
                if !size.valid() {
                    bail!("invalid terminal viewport size")
                }
                if controller {
                    terminal.rpc(Request::Resize { writer, size })?;
                    terminal.sync()?;
                }
                attached.viewport = size;
                attached.previous = None;
                Ok(ClientResponse::Done)
            }
            ClientRequest::Input(bytes) if controller => {
                written(terminal.rpc(Request::Input { writer, bytes })?)
            }
            ClientRequest::PointerInput {
                geometry_rev,
                bytes,
            } if controller => {
                if geometry_rev != terminal.geometry_rev() {
                    Ok(ClientResponse::Written(
                        lyrel_wire::terminal::WriteOutcome::Applied,
                    ))
                } else {
                    written(terminal.rpc(Request::Input { writer, bytes })?)
                }
            }
            ClientRequest::Interrupt if controller => {
                written(terminal.rpc(Request::Interrupt { writer })?)
            }
            ClientRequest::Hibernate(launch)
                if controller && matches!(terminal.process, Process::Running { .. }) =>
            {
                validate_launch(&launch)?;
                let _preparation = self.preparing.try_read().map_err(|_| {
                    anyhow::anyhow!("cancel the group transfer before hibernating a participant")
                })?;
                if !terminal.entry.disk_history {
                    return Ok(Self::error(
                        "MemoryOnlyHistory",
                        "hibernation requires disk history",
                    ));
                }
                terminal.sync()?;
                let record = HibernateRecord {
                    launch,
                    rows: terminal.grid.hibernation_rows(),
                };
                store::write(&self.root, &hibernate_file(attached.terminal), &record)?;
                terminal.finish_hibernation()?;
                Ok(ClientResponse::Done)
            }
            ClientRequest::Close if controller => {
                let _preparation = self.preparing.try_read().map_err(|_| {
                    anyhow::anyhow!("cancel the group transfer before closing a participant")
                })?;
                terminal.close()?;
                terminal.lost();
                Ok(ClientResponse::Done)
            }
            ClientRequest::Input(_)
            | ClientRequest::PointerInput { .. }
            | ClientRequest::Interrupt
            | ClientRequest::Close
            | ClientRequest::Hibernate(_) => Ok(Self::error(
                "ReadOnly",
                "take control before sending terminal input, signals, or closing the terminal",
            )),
            _ => unreachable!("handled connection requests"),
        }
    }

    fn release(&self, client: Uuid, view: Option<&View>) {
        if let Some(connection) = view.and_then(|view| self.bare_terminal(view.terminal)) {
            let mut controller = connection.controller.lock().unwrap();
            if *controller == Some(client) {
                connection.set_controller(&mut controller, None);
            }
            return;
        }
        if let Some(view) = view
            && let Ok(handle) = self.terminal(view.terminal)
        {
            let mut terminal = handle.lock().unwrap();
            terminal.tsp.detach_window(client);
            if terminal.controller == Some(client) {
                terminal.set_controller(None);
            }
        }
    }
}

impl View {
    fn frame(&mut self, terminal: &Local, id: Uuid, requested: u64) -> Frame {
        self.frame_from(terminal.frame_source(id), requested)
    }

    fn frame_from(&mut self, terminal: continuity::FrameSource<'_>, requested: u64) -> Frame {
        let prior = self.previous.as_ref();
        let base_rev =
            prior.and_then(|(frame_rev, _, _)| (*frame_rev == requested).then_some(requested));
        let unchanged =
            base_rev.is_some() && prior.is_some_and(|(_, source, _)| *source == terminal.revision);
        if !unchanged {
            self.rev += 1;
        }
        let frame_rev = self.rev;
        let screen = Screen {
            terminal: self.terminal,
            process: terminal.process.clone(),
            precision: terminal.precision.clone(),
            history: terminal.grid.history(),
            retained_output: terminal.retained_output,
            holder_memory_lost: terminal.holder_memory_lost,
            hibernated: terminal.hibernated,
            controlling: terminal.controlling,
            rev: frame_rev,
            geometry_rev: terminal.geometry,
            size: terminal.grid.size,
            viewport: self.viewport,
            cursor: terminal.grid.cursor(self.viewport),
            modes: terminal.grid.modes(),
            resume_verified: terminal.resume_verified,
        };
        if unchanged {
            return Frame {
                screen,
                base_rev,
                rows: Vec::new(),
                resources: None,
            };
        }
        let viewport = terminal.grid.rows(self.viewport);
        let rows = if let (Some(_), Some((_, _, previous))) = (base_rev, prior) {
            viewport
                .iter()
                .filter(|row| previous.get(usize::from(row.index)) != Some(row))
                .cloned()
                .collect()
        } else {
            viewport.clone()
        };
        // A smaller authoritative geometry needs a full reset to discard old rows.
        let (base_rev, rows) = if base_rev.is_some()
            && prior.is_some_and(|(_, _, previous)| previous.len() != viewport.len())
        {
            (None, viewport.clone())
        } else {
            (base_rev, rows)
        };
        let resources = Some(terminal.grid.viewport_resources(self.viewport, &viewport));
        self.previous = Some((frame_rev, terminal.revision, viewport));
        Frame {
            screen,
            base_rev,
            rows,
            resources,
        }
    }
}

impl Local {
    fn frame_source(&self, id: Uuid) -> continuity::FrameSource<'_> {
        continuity::FrameSource {
            grid: &self.grid,
            process: &self.process,
            precision: &self.precision,
            retained_output: self.retained_output,
            holder_memory_lost: self.holder_memory_lost,
            hibernated: self.hibernated,
            controlling: self.controller == Some(id),
            revision: self.rev,
            geometry: self.geometry_rev(),
            resume_verified: self.resume.as_ref().is_some_and(|resume| resume.verified),
        }
    }
}

fn written(response: Response) -> Result<ClientResponse> {
    let Response::Written(outcome) = response else {
        bail!("invalid Holder write result")
    };
    Ok(ClientResponse::Written(outcome))
}

fn connection(runtime: Arc<Runtime>, endpoint: Endpoint, stream: TcpStream) {
    let id = Uuid::new_v4();
    let mut view = None;
    let serve = || -> Result<()> {
        let mut wire = endpoint.accept(stream, CLIENT_VERSION, PUBLIC)?;
        wire.idle_read()?;
        loop {
            let request = wire.recv::<ClientRequest>()?;
            let shutdown = matches!(request, ClientRequest::Shutdown);
            runtime.operations.fetch_add(1, Ordering::AcqRel);
            let response = runtime
                .handle(id, &mut view, request)
                .unwrap_or_else(|error| {
                    Runtime::error("TerminalOperationFailed", format!("{error:#}"))
                });
            let stop = shutdown && matches!(response, ClientResponse::Done);
            let result = wire.send(&response);
            runtime.operations.fetch_sub(1, Ordering::AcqRel);
            if stop {
                runtime.stopping.store(true, Ordering::Release);
            }
            result?;
            if stop {
                return Ok(());
            }
        }
    };
    let _ = (serve)();
    runtime.release(id, view.as_ref());
    runtime.clients.fetch_sub(1, Ordering::AcqRel);
}

fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let root = PathBuf::from(
        args.next()
            .context("usage: lyrel-runtime STATE_DIR [HOLDER_BINARY]")?,
    );
    if root == std::path::Path::new("--help") {
        println!("Usage: lyrel-runtime STATE_DIR [HOLDER_BINARY]");
        return Ok(());
    }
    if root == std::path::Path::new("--managed-ssh") {
        return ssh::managed(serde_json::from_reader(std::io::stdin().lock())?);
    }
    let mode = args.next();
    if mode.as_deref() == Some(std::ffi::OsStr::new("--endpoint")) {
        return ssh::endpoint(&root);
    }
    if mode.as_deref() == Some(std::ffi::OsStr::new("--managed-probe")) {
        return ssh::probe(&root);
    }
    let holder = mode.map(PathBuf::from).unwrap_or(
        std::env::current_exe()?
            .with_file_name(format!("lyrel-holder{}", std::env::consts::EXE_SUFFIX)),
    );
    let mut lock = Some(store::lock(&root)?);
    let root = root.canonicalize()?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let endpoint = Endpoint::new(listener.local_addr()?);
    let push_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    push_listener.set_nonblocking(true)?;
    let push_endpoint = Endpoint::new(push_listener.local_addr()?);
    let mut catalog = Catalog::load(&root)?;
    let decision = store::read::<Decision>(&root, TRANSFER_FILE)?;
    if let Some(decision) = &decision
        && (decision.version != STATE_VERSION
            || catalog.owner != decision.source && catalog.owner != decision.target)
    {
        bail!("terminal transfer decision does not match the catalog owner")
    }
    let owner = decision
        .as_ref()
        .map_or(catalog.owner, |decision| decision.target);
    let mut terminals = HashMap::new();
    let mut pending_claim = false;
    let mut claimed = Vec::new();
    let tsp_budget = lyrel_tsp::GlobalBudget::default_shared();
    let host_plugins = Arc::new(load_host_plugins(&root));
    let mut initial_lenses = lens::CommandLensRegistry::with_builtins();
    initial_lenses.register(Arc::new(lens::LuauCommandLens::new(Arc::clone(
        &host_plugins,
    ))));
    let lens_registry = Arc::new(RwLock::new(initial_lenses));
    maybe_write_runtime_api();
    let workspaces = workspace::Workspaces::load(&root)?;
    let host_id = workspaces.host_id().to_owned();
    let agent = Arc::new(agent::AgentHub::new());
    workspaces.sync_bindings(&agent);
    for entry in &catalog.entries {
        let mut terminal = Local::new(
            entry.clone(),
            &root,
            owner,
            tsp_budget.clone(),
            lens_registry.clone(),
            host_id.clone(),
            agent.clone(),
        );
        if let Some(source) = entry.hibernated_from
            && let Some(record) = load_hibernation(&root, source)?
        {
            terminal.grid.restore_history(record.rows);
        }
        // A persisted hibernation is a decision to stop the original session.
        // The Holder can still authenticate while its native console drains.
        if let Some(record) = load_hibernation(&root, entry.terminal)? {
            terminal.finish_hibernation()?;
            terminal.grid.restore_history(record.rows);
            terminals.insert(entry.terminal, Arc::new(Mutex::new(terminal)));
            continue;
        }
        let claim = decision
            .as_ref()
            .filter(|decision| decision.terminals.contains(&entry.terminal));
        if let Some(decision) = claim {
            let exception = decision
                .exceptions
                .iter()
                .find(|issue| issue.terminal == entry.terminal);
            let recovered = terminal
                .adopt(Request::Claim {
                    source: decision.source,
                    target: decision.target,
                })
                .and_then(|()| {
                    let history = decision
                        .history
                        .iter()
                        .find(|pin| pin.terminal == entry.terminal);
                    terminal.recover(false, exception, history.copied())
                });
            match recovered {
                Ok(()) => claimed.push(entry.terminal),
                Err(error) => {
                    terminal.lost();
                    pending_claim |= !report_unavailable(entry.terminal, &error);
                }
            }
        } else if terminal
            .adopt(Request::Owner {
                owner: catalog.owner,
            })
            .is_ok()
        {
            let recovered = terminal.recover(true, None, None).and_then(|()| {
                terminal
                    .rpc(Request::CaughtUp {
                        writer: terminal.writer,
                    })
                    .map(drop)
            });
            if let Err(error) = recovered {
                terminal.lost();
                report_unavailable(entry.terminal, &error);
            }
        }
        if let Some(mut stored) = resume::load_stored(&root, entry.terminal) {
            if matches!(terminal.process, Process::Running { .. }) {
                // Strictly skip resume execution whenever lyrel-holder has adopted the live process.
                terminal.resume_decision = lyrel_wire::agent::ResumeDecision::SkippedLiveHolder;
                terminal.cold_stored_resume = Some(stored);
            } else if matches!(terminal.process, Process::HolderLost { .. }) {
                match resume::evaluate_cold_resume(&root, entry.terminal, &host_id, &mut stored) {
                    Ok(exec) => {
                        let spawn_res = std::process::Command::new(&exec.argv[0])
                            .args(&exec.argv[1..])
                            .current_dir(&exec.cwd)
                            .stdin(std::process::Stdio::null())
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .spawn();
                        match spawn_res {
                            Ok(mut child) => {
                                let _ = std::thread::Builder::new()
                                    .name("resume-reaper".into())
                                    .spawn(move || {
                                        let _ = child.wait();
                                    });
                                terminal.resume_decision =
                                    lyrel_wire::agent::ResumeDecision::Executed {
                                        argv: exec.argv,
                                        cwd: exec.cwd.to_string_lossy().into_owned(),
                                    };
                            }
                            Err(err) => {
                                terminal.resume_decision =
                                    lyrel_wire::agent::ResumeDecision::Refused {
                                        reason: format!("launch failed: {err}"),
                                    };
                            }
                        }
                    }
                    Err(refusal) => {
                        terminal.resume_decision = lyrel_wire::agent::ResumeDecision::Refused {
                            reason: refusal.to_string(),
                        };
                    }
                }
                terminal.cold_stored_resume = Some(stored);
            }
        }
        terminals.insert(entry.terminal, Arc::new(Mutex::new(terminal)));
    }
    catalog.owner = owner;
    store::write(&root, CATALOG, &catalog)?;
    for id in claimed {
        let mut terminal = terminals[&id].lock().unwrap();
        let writer = terminal.writer;
        if let Err(error) = terminal.rpc(Request::CaughtUp { writer }) {
            terminal.lost();
            pending_claim |= !report_unavailable(id, &error);
        }
    }
    if decision.is_some() && !pending_claim {
        std::fs::remove_file(root.join(TRANSFER_FILE))?;
    }
    // The state lock excludes another cold writer. If a surviving Holder could
    // still reference pages we could not enumerate, leave all files alone.
    if !root.join(lyrel_transport::DRAINING_ENDPOINT).exists()
        && terminals.values().all(|handle| {
            let terminal = handle.lock().unwrap();
            !terminal.entry.disk_history || (!terminal.holder_memory_lost && !terminal.hibernated)
        })
    {
        let mut committed = std::collections::HashSet::new();
        for handle in terminals.values() {
            if let Some(history) = &handle.lock().unwrap().grid.cold {
                committed.extend(history.filenames());
            }
        }
        for file in std::fs::read_dir(&root)?.flatten() {
            let name = file.file_name();
            if let Some(name) = name.to_str()
                && name
                    .strip_prefix("terminal-cold-")
                    .and_then(|name| name.strip_suffix("-v1.page"))
                    .is_some_and(|id| Uuid::parse_str(id).is_ok())
                && !committed.contains(name)
            {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }
    let limit = env_limit("LYREL_NEXT_HOLDER_LIMIT", 32, 1..=128)?;
    let retained_bytes = env_limit(
        "LYREL_NEXT_EVENT_BYTES",
        16 * 1024 * 1024,
        8192..=64 * 1024 * 1024,
    )?;
    let saves = saves::Saves::load(&root)?;
    let patches = patch::PatchHistory::load(&root)?;
    let runtime = Arc::new(Runtime {
        root,
        holder,
        limit,
        retained_bytes,
        reliable_bytes: env_limit("LYREL_NEXT_RELIABLE_BYTES", 4096, 512..=8192)?,
        endpoint: endpoint.clone(),
        bare: Mutex::new(HashMap::new()),
        saves: Mutex::new(saves),
        patches: Mutex::new(patches),
        workspaces: Mutex::new(workspaces),
        workspace_seq: std::sync::atomic::AtomicU64::new(0),
        started_at: std::time::Instant::now(),
        app_event_subscribers: Mutex::new(HashMap::new()),
        agent,
        host_id,
        staged_bytes: AtomicUsize::new(0),
        staged_peak: AtomicUsize::new(0),
        transport_peak: Arc::default(),
        image_bytes: AtomicUsize::new(0),
        tsp_budget,
        lens_registry,
        host_plugins,
        #[cfg(any(target_os = "linux", windows))]
        mappings: Mutex::default(),
        catalog: Mutex::new(catalog),
        terminals: Mutex::new(terminals),
        stopping: AtomicBool::new(false),
        transferred: AtomicBool::new(false),
        preparing: RwLock::new(()),
        cancelled: AtomicBool::new(false),
        disclosed: Mutex::new(Vec::new()),
        clients: AtomicUsize::new(0),
        operations: AtomicUsize::new(0),
        host_rpc: host_rpc::HostRpcService::new(),
    });
    for terminal in runtime.terminals.lock().unwrap().values() {
        if !matches!(terminal.lock().unwrap().process, Process::HolderLost { .. }) {
            track(terminal)?;
        }
    }
    store::write(&runtime.root, PUSH_ENDPOINT, &push_endpoint)?;
    store::write(
        &runtime.root,
        ENDPOINT,
        &PublicEndpoints {
            legacy: endpoint.clone(),
            push: Some(push_endpoint.clone()),
        },
    )?;
    while !runtime.stopping.load(Ordering::Acquire) {
        if runtime.transferred.load(Ordering::Acquire) {
            if lock.is_some() {
                std::fs::remove_file(runtime.root.join(ENDPOINT))?;
                std::fs::remove_file(runtime.root.join(PUSH_ENDPOINT))?;
                drop(lock.take());
                runtime.terminals.lock().unwrap().clear();
            }
            if runtime.operations.load(Ordering::Acquire) == 0 && runtime.active_bare().is_empty() {
                break;
            }
        }
        let legacy = accept(&runtime, &listener, &endpoint, connection)?;
        let push = accept(&runtime, &push_listener, &push_endpoint, push::connection)?;
        if !legacy && !push {
            thread::sleep(Duration::from_millis(5));
        }
    }
    if lock.is_some() {
        std::fs::remove_file(runtime.root.join(ENDPOINT))?;
        std::fs::remove_file(runtime.root.join(PUSH_ENDPOINT))?;
    }
    Ok(())
}

fn accept(
    runtime: &Arc<Runtime>,
    listener: &TcpListener,
    endpoint: &Endpoint,
    serve: fn(Arc<Runtime>, Endpoint, TcpStream),
) -> Result<bool> {
    match listener.accept() {
        Ok((stream, _)) => {
            if runtime.clients.load(Ordering::Acquire) < MAX_CLIENTS {
                let shared = Arc::clone(runtime);
                let endpoint = endpoint.clone();
                runtime.clients.fetch_add(1, Ordering::AcqRel);
                if thread::Builder::new()
                    .name("terminal-client".into())
                    .spawn(move || serve(shared, endpoint, stream))
                    .is_err()
                {
                    runtime.clients.fetch_sub(1, Ordering::AcqRel);
                }
            }
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => Ok(false),
        Err(error) => Err(error.into()),
    }
}

// A Holder's private listener is never restarted for an existing terminal.
// A refused loopback connect definitively loses that Holder. Preserve the
// decision for other failures so a restart can retry the same claim and epoch.
fn report_unavailable(terminal: Terminal, error: &anyhow::Error) -> bool {
    eprintln!("recovering terminal {}: {error:#}", terminal.id);
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|error| error.kind() == std::io::ErrorKind::ConnectionRefused)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct HibernateRecord {
    launch: Launch,
    rows: Vec<Row>,
}

fn hibernate_file(terminal: Terminal) -> String {
    format!("terminal-hibernation-{}.json", terminal.id)
}

fn validate_launch(launch: &Launch) -> Result<()> {
    if !launch.size.valid()
        || launch.argv.is_empty()
        || launch.argv.iter().any(|arg| arg.contains('\0'))
        || launch.cwd.as_ref().is_some_and(|cwd| cwd.contains('\0'))
    {
        bail!("invalid size or foreground command");
    }
    Ok(())
}

fn load_hibernation(root: &std::path::Path, terminal: Terminal) -> Result<Option<HibernateRecord>> {
    store::read(root, &hibernate_file(terminal))
}

fn track(terminal: &Arc<Mutex<Local>>) -> Result<()> {
    let terminal = Arc::downgrade(terminal);
    thread::Builder::new()
        .name("terminal-grid-poller".into())
        .spawn(move || {
            while let Some(handle) = terminal.upgrade() {
                if let Ok(mut terminal) = handle.try_lock()
                    && terminal.sync().is_err()
                {
                    terminal.lost();
                }
                drop(handle);
                thread::sleep(Duration::from_millis(12));
            }
        })
        .context(
            "Runtime thread quota exhausted; close a terminal or raise the host thread limit",
        )?;
    Ok(())
}

fn env_limit(name: &str, default: usize, range: std::ops::RangeInclusive<usize>) -> Result<usize> {
    let Some(value) = std::env::var_os(name) else {
        return Ok(default);
    };
    let count = value.to_string_lossy().parse::<usize>()?;
    if !range.contains(&count) {
        bail!("{name} is outside the supported range {range:?}")
    }
    Ok(count)
}

fn load_host_plugins(root: &std::path::Path) -> lyrel_luau::host::HostPluginPool {
    if std::env::var_os("LYREL_SAFE_MODE").is_some_and(|v| v == "1" || v == "true") {
        return lyrel_luau::host::HostPluginPool::new();
    }
    let dir = if let Some(explicit) = std::env::var_os("LYREL_PLUGINS_DIR") {
        PathBuf::from(explicit)
    } else if let Some(cfg) = lyrel_foundation::core::config::config_dir_path() {
        cfg.join(lyrel_luau::manifest::PLUGINS_DIR_NAME)
    } else {
        root.join(lyrel_luau::manifest::PLUGINS_DIR_NAME)
    };
    if dir.is_dir() {
        lyrel_luau::host::HostPluginPool::load_from_dir(&dir)
    } else {
        lyrel_luau::host::HostPluginPool::new()
    }
}

fn maybe_write_runtime_api() {
    let config_dir = std::env::var_os("LYREL_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(lyrel_foundation::core::config::config_dir_path);
    if let Some(dir) = config_dir {
        if let Err(err) = lyrel_wire::runtime_api::write_runtime_api_dir(&dir) {
            eprintln!(
                "warning: failed to update runtime-api in {}: {err}",
                dir.display()
            );
        }
    }
}

fn main() -> Result<()> {
    run()
}
