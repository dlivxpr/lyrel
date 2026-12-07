use std::io::ErrorKind;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use anyhow::{Context, Result, bail};
use lyrel_transport::{DRAINING_ENDPOINT, DrainingEndpoint, Mux};
use lyrel_wire::push::{CONTROL, Command as PushCommand, Control as PushControl};
use lyrel_wire::terminal::{
    ClientRequest, ClientResponse, Frame, HistoryRange, Launch, Precision, Process, Size, SshHost,
    Terminal, WriteOutcome,
};
use uuid::Uuid;

use crate::{
    Runtime, View,
    bare::{Bare, Command},
    grid::Grid,
    store,
};

use lyrel_wire::terminal::DrainingConnection;

pub(crate) struct FrameSource<'a> {
    pub grid: &'a Grid,
    pub process: &'a Process,
    pub precision: &'a Precision,
    pub retained_output: Option<HistoryRange>,
    pub holder_memory_lost: bool,
    pub hibernated: bool,
    pub controlling: bool,
    pub revision: u64,
    pub geometry: u64,
    pub resume_verified: bool,
}

impl Runtime {
    pub(crate) fn open_bare(&self, host: SshHost, launch: Launch) -> Result<Terminal> {
        let _catalog = self.catalog.lock().unwrap();
        if self.transferred.load(Ordering::Acquire) || self.stopping.load(Ordering::Acquire) {
            bail!("Runtime is transferring ownership");
        }
        if self.active_bare().len() >= self.limit {
            bail!(
                "Bare SSH terminal quota exhausted. Close a terminal or increase LYREL_NEXT_HOLDER_LIMIT before restarting the Runtime."
            );
        }
        let connection = Arc::new(Bare::spawn(host, launch)?);
        let id = connection.id;
        self.bare.lock().unwrap().insert(id, connection);
        Ok(id)
    }

    pub(crate) fn bare_terminal(&self, id: Terminal) -> Option<Arc<Bare>> {
        self.bare.lock().unwrap().get(&id).cloned()
    }

    pub(crate) fn active_bare(&self) -> Vec<Terminal> {
        self.bare
            .lock()
            .unwrap()
            .values()
            .filter(|terminal| terminal.running())
            .map(|terminal| terminal.id)
            .collect()
    }

    pub(crate) fn name_connections(&self, terminals: &[Terminal]) -> Vec<DrainingConnection> {
        let bare = self.bare.lock().unwrap();
        terminals
            .iter()
            .filter_map(|terminal| {
                let connection = bare.get(terminal)?;
                Some(DrainingConnection {
                    terminal: *terminal,
                    destination: connection.destination.clone(),
                })
            })
            .collect()
    }

    pub(crate) fn drain_record(&self) -> Result<Option<DrainingEndpoint>> {
        store::read(&self.root, DRAINING_ENDPOINT)
    }

    fn drain_wire(&self, record: &DrainingEndpoint) -> Result<Option<Mux>> {
        if record.endpoint.key == self.endpoint.key {
            return Ok(None);
        }
        match record.endpoint.connect_push() {
            Ok(wire) => Ok(Some(wire)),
            Err(error) if error.kind() == ErrorKind::ConnectionRefused => Ok(None),
            Err(error) => {
                Err(error).context("Unable to authenticate a compatible draining Runtime")
            }
        }
    }

    fn drain_request(wire: &mut Mux, request: ClientRequest) -> Result<ClientResponse> {
        wire.send(CONTROL, &PushCommand::Request(request))?;
        loop {
            let Some((channel, payload)) = wire.receive()? else {
                continue;
            };
            if channel != CONTROL {
                continue;
            }
            if let PushControl::Reply(response) = serde_json::from_slice::<PushControl>(&payload)? {
                return Ok(response);
            }
        }
    }

    pub(crate) fn draining_connections(&self) -> Result<(Vec<Terminal>, Vec<DrainingConnection>)> {
        let Some(record) = self.drain_record()? else {
            return Ok((Vec::new(), Vec::new()));
        };
        let Some(mut wire) = self.drain_wire(&record)? else {
            return Ok((Vec::new(), Vec::new()));
        };
        match Self::drain_request(&mut wire, ClientRequest::DrainingTerminals)? {
            ClientResponse::Listed(terminals)
                if terminals.iter().all(|id| record.terminals.contains(id)) =>
            {
                let mut connections = record.connections;
                connections.retain(|connection| terminals.contains(&connection.terminal));
                Ok((terminals, connections))
            }
            _ => bail!("incompatible draining Runtime terminal list"),
        }
    }

    pub(crate) fn draining_terminals(&self) -> Result<Vec<Terminal>> {
        self.draining_connections().map(|(terminals, _)| terminals)
    }

    pub(crate) fn disconnect_draining(&self, terminals: Vec<Terminal>) -> Result<ClientResponse> {
        let _catalog = self.catalog.lock().unwrap();
        let record = self.drain_record()?.context("no draining Runtime")?;
        let mut wire = self
            .drain_wire(&record)?
            .context("draining Runtime already disconnected")?;
        let response = Self::drain_request(&mut wire, ClientRequest::DisconnectDraining { terminals })?;
        if response == ClientResponse::Done {
            // The old owner confirmed that it closed every approved session.
            // Retire its descriptor before the caller starts the next handover.
            std::fs::remove_file(self.root.join(DRAINING_ENDPOINT))?;
        }
        Ok(response)
    }

    pub(crate) fn disconnect_bare(&self, terminals: Vec<Terminal>) -> Result<ClientResponse> {
        let active = self.active_bare();
        let approved = terminals
            .iter()
            .copied()
            .collect::<std::collections::HashSet<_>>();
        if !active.iter().all(|id| approved.contains(id))
            || !terminals.iter().all(|id| self.bare_terminal(*id).is_some())
        {
            return Ok(ClientResponse::UpdateBlocked {
                connections: self.name_connections(&active),
                terminals: active,
            });
        }
        for id in active {
            self.bare_terminal(id).unwrap().close()?;
        }
        Ok(ClientResponse::Done)
    }

    pub(crate) fn attach_bare(
        &self,
        id: Uuid,
        connection: &Bare,
        viewport: Size,
    ) -> Result<(View, Frame)> {
        if !viewport.valid() {
            bail!("invalid observer viewport size");
        }
        let mut view = View {
            terminal: connection.id,
            viewport,
            rev: 0,
            previous: None,
        };
        let frame = bare_frame(&mut view, connection, false, 0);
        let mut controller = connection.controller.lock().unwrap();
        if *controller == Some(id) {
            connection.set_controller(&mut controller, None);
        }
        Ok((view, frame))
    }

    pub(crate) fn handle_bare(
        &self,
        id: Uuid,
        view: &mut View,
        connection: &Bare,
        request: ClientRequest,
    ) -> Result<ClientResponse> {
        let mut controller = connection.controller.lock().unwrap();
        match request {
            ClientRequest::Update { base_rev } => Ok(ClientResponse::Frame(bare_frame(
                view,
                connection,
                *controller == Some(id),
                base_rev,
            ))),
            ClientRequest::History { before, limit } => {
                let state = connection.state.lock().unwrap();
                Ok(ClientResponse::History {
                    available: state.grid.history(),
                    rows: state.grid.page(before, limit),
                })
            }
            ClientRequest::ReadResource {
                resource,
                screen_rev,
            } => {
                let state = connection.state.lock().unwrap();
                if !view
                    .previous
                    .as_ref()
                    .is_some_and(|(rev, source, _)| *rev == screen_rev && *source == state.revision)
                {
                    return Ok(Self::error(
                        "StaleViewport",
                        "update the viewport before reading terminal resources",
                    ));
                }
                Ok(state.grid.resource(resource).map_or_else(
                    || Self::error("MissingResource", "the terminal resource is unavailable"),
                    ClientResponse::Resource,
                ))
            }
            ClientRequest::TakeControl => {
                if !connection.running() {
                    bail!("bare SSH terminal is disconnected");
                }
                connection.take_control(&mut controller, id);
                Ok(ClientResponse::Done)
            }
            ClientRequest::Resize(size) => {
                if !size.valid() {
                    bail!("invalid terminal viewport size");
                }
                if *controller == Some(id)
                    && connection.command(Command::Resize(size))? != WriteOutcome::Applied
                {
                    bail!("SSH resize outcome is unknown");
                }
                view.viewport = size;
                view.previous = None;
                Ok(ClientResponse::Done)
            }
            ClientRequest::Input(bytes) if *controller == Some(id) => Ok(ClientResponse::Written(
                connection.command(Command::Input(bytes))?,
            )),
            ClientRequest::PointerInput {
                geometry_rev,
                bytes,
            } if *controller == Some(id) => {
                let current = connection.state.lock().unwrap().geometry;
                if geometry_rev != current {
                    Ok(ClientResponse::Written(WriteOutcome::Applied))
                } else {
                    Ok(ClientResponse::Written(
                        connection.command(Command::Input(bytes))?,
                    ))
                }
            }
            ClientRequest::Interrupt if *controller == Some(id) => Ok(ClientResponse::Written(
                connection.command(Command::Interrupt)?,
            )),
            ClientRequest::Close if *controller == Some(id) => {
                connection.close_locked(&mut controller)?;
                Ok(ClientResponse::Done)
            }
            ClientRequest::Input(_)
            | ClientRequest::PointerInput { .. }
            | ClientRequest::Interrupt
            | ClientRequest::Close => {
                Ok(Self::error(
                    "ReadOnly",
                    "take control before sending terminal input, signals, or closing the terminal",
                ))
            }
            ClientRequest::Hibernate(_) => bail!("bare SSH terminals cannot hibernate"),
            _ => unreachable!("terminal operations only"),
        }
    }
}

fn bare_frame(view: &mut View, connection: &Bare, controlling: bool, base_rev: u64) -> Frame {
    let state = connection.state.lock().unwrap();
    view.frame_from(state.frame_source(controlling), base_rev)
}

impl crate::bare::State {
    pub(crate) fn frame_source(&self, controlling: bool) -> FrameSource<'_> {
        FrameSource {
            grid: &self.grid,
            process: &self.process,
            precision: &Precision::Exact,
            retained_output: None,
            holder_memory_lost: false,
            hibernated: false,
            controlling: controlling && matches!(self.process, Process::SshConnected),
            revision: self.revision,
            geometry: self.geometry,
            resume_verified: false,
        }
    }
}
