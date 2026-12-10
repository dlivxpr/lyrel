//! The independently built Lyrel runtime terminal client.

#[cfg(target_os = "linux")]
mod image_mapping;
#[cfg(windows)]
#[path = "image_mapping_windows.rs"]
mod image_mapping;
#[cfg(any(target_os = "linux", windows))]
pub use image_mapping::ImageMapping;
mod file_writer;
mod history;
mod push;
pub use file_writer::FileWriter;
pub use history::HistorySelection;
pub use lyrel_transport::{DRAINING_ENDPOINT, PUSH_ENDPOINT};
pub use push::{AgentListing, PushClient, PushNotice};

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};

use anyhow::{Context, Result, bail};
use lyrel_transport::{DrainingEndpoint, Endpoint, Mux};
use lyrel_wire::push::{CONTROL, Command as PushCommand, Control as PushControl};
use lyrel_wire::terminal::{
    ClientRequest, ClientResponse, Color, Frame, ManagedSsh, Process, ResourceContent, ResourceId,
    Row, Screen, Size, Style, Terminal, ViewportResources,
};

/// A terminal connection using the negotiated public dialect.
pub enum TerminalClient {
    Legacy(Client),
    Push(PushClient),
}

impl TerminalClient {
    pub fn request(&mut self, request: ClientRequest) -> Result<ClientResponse> {
        match self {
            Self::Legacy(client) => client.request(request),
            Self::Push(client) => client.request(request),
        }
    }

    pub fn screen(&self) -> Option<&Screen> {
        match self {
            Self::Legacy(client) => client.screen(),
            Self::Push(client) => client.screen(),
        }
    }

    pub fn rows(&self) -> &[Row] {
        match self {
            Self::Legacy(client) => client.rows(),
            Self::Push(client) => client.rows(),
        }
    }

    pub fn resources(&self) -> &ViewportResources {
        match self {
            Self::Legacy(client) => client.resources(),
            Self::Push(client) => client.resources(),
        }
    }

    pub fn resource(&mut self, id: ResourceId) -> Result<ResourceContent> {
        match self {
            Self::Legacy(client) => client.resource(id),
            Self::Push(client) => client.resource(id),
        }
    }
}

pub struct Client {
    wire: Mux,
    save_wire: Option<SaveConnection>,
    screen: Option<Screen>,
    rows: Vec<Row>,
    resources: ViewportResources,
    state: Option<std::path::PathBuf>,
    draining: bool,
    _tunnel: Option<Tunnel>,
}

enum SaveConnection {
    Managed,
    Current(Mux),
}

struct Tunnel(Child);

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn dial(endpoint: &Endpoint) -> Result<Mux> {
    endpoint
        .connect_push()
        .context("Runtime endpoint unavailable, unauthenticated, or incompatible")
}

fn managed_endpoint(
    runtime: &Path,
    spec: &ManagedSsh,
    push: bool,
    bootstrap: bool,
    holder: Option<&str>,
) -> Result<(Vec<u8>, Tunnel)> {
    let child = Command::new(runtime)
        .arg("--managed-ssh")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("launching the managed SSH transport")?;
    let mut tunnel = Tunnel(child);
    let mut input = tunnel
        .0
        .stdin
        .take()
        .context("missing managed SSH transport input")?;
    let mut request = serde_json::to_value(spec)?;
    if push {
        request["prefer_push"] = serde_json::Value::Bool(true);
    }
    if bootstrap {
        request["bootstrap"] = serde_json::Value::Bool(true);
    }
    if let Some(holder) = holder {
        request["holder"] = serde_json::Value::String(holder.to_owned());
    }
    serde_json::to_writer(&mut input, &request)?;
    input.flush()?;
    drop(input);
    let mut output = BufReader::new(
        tunnel
            .0
            .stdout
            .take()
            .context("missing managed SSH transport output")?,
    );
    let mut line = Vec::new();
    output.read_until(b'\n', &mut line)?;
    Ok((line, tunnel))
}

impl Client {
    pub fn connect(state: &Path) -> Result<Self> {
        Ok(Self {
            wire: dial(&Endpoint::push_runtime(state)?)?,
            save_wire: None,
            screen: None,
            rows: Vec::new(),
            state: Some(state.to_path_buf()),
            draining: false,
            _tunnel: None,
            resources: ViewportResources::default(),
        })
    }

    pub fn connect_managed(runtime: &Path, spec: &ManagedSsh) -> Result<Self> {
        Self::connect_managed_with_options(runtime, spec, false, None)
    }

    pub fn connect_managed_bootstrap(
        runtime: &Path,
        spec: &ManagedSsh,
        holder: Option<&str>,
    ) -> Result<Self> {
        Self::connect_managed_with_options(runtime, spec, true, holder)
    }

    fn connect_managed_with_options(
        runtime: &Path,
        spec: &ManagedSsh,
        bootstrap: bool,
        holder: Option<&str>,
    ) -> Result<Self> {
        let (advertisement, tunnel) = managed_endpoint(runtime, spec, false, bootstrap, holder)?;
        let endpoint = serde_json::from_slice(&advertisement)
            .context("managed Runtime endpoint unavailable or incompatible")?;
        let wire = dial(&endpoint)?;
        Ok(Self {
            wire,
            save_wire: None,
            screen: None,
            rows: Vec::new(),
            resources: ViewportResources::default(),
            state: None,
            draining: false,
            _tunnel: Some(tunnel),
        })
    }

    /// Begin a write without waiting for its reply. A user can reconnect and
    /// reconcile this ID if the connection ends before the confirmation.
    pub fn begin_save(
        &mut self,
        id: impl Into<lyrel_wire::file::OperationId>,
        target: lyrel_wire::file::Target,
        baseline: lyrel_wire::file::Baseline,
        bytes: Vec<u8>,
    ) -> Result<()> {
        if self.save_wire.is_some() {
            bail!("await the outstanding document save first");
        }
        let writer = self.current_file_writer()?;
        let request = ClientRequest::File(lyrel_wire::file::Request::Save {
            id: id.into(),
            target,
            baseline,
            bytes,
        });
        self.save_wire = Some(if let Some(mut wire) = writer {
            wire.send(CONTROL, &PushCommand::Request(request))?;
            SaveConnection::Current(wire)
        } else {
            self.wire.send(CONTROL, &PushCommand::Request(request))?;
            SaveConnection::Managed
        });
        Ok(())
    }

    pub fn finish_save(&mut self) -> Result<lyrel_wire::file::Reply> {
        let response = match self.save_wire.take().context("no outstanding save")? {
            SaveConnection::Current(mut wire) => Self::receive(&mut wire)?,
            SaveConnection::Managed => Self::receive(&mut self.wire)?,
        };
        match response {
            ClientResponse::File(reply) => Ok(reply),
            _ => bail!("unexpected document writer reply"),
        }
    }

    pub fn request(&mut self, request: ClientRequest) -> Result<ClientResponse> {
        let mut writer = if matches!(request, ClientRequest::File(_)) {
            self.current_file_writer()?
        } else {
            None
        };
        if writer.is_none() && matches!(self.save_wire, Some(SaveConnection::Managed)) {
            bail!("await the outstanding managed save before reusing its connection");
        }
        let wire = writer.as_mut().unwrap_or(&mut self.wire);
        wire.send(CONTROL, &PushCommand::Request(request))?;
        Self::receive(wire)
    }

    fn current_file_writer(&self) -> Result<Option<Mux>> {
        self.state
            .as_ref()
            .map(|state| dial(&Endpoint::push_runtime(state)?))
            .transpose()
    }

    pub(crate) fn receive(wire: &mut Mux) -> Result<ClientResponse> {
        loop {
            let Some((channel, payload)) = wire.receive()? else {
                continue;
            };
            if channel != CONTROL {
                continue;
            }
            match serde_json::from_slice::<PushControl>(payload)? {
                PushControl::Reply(ClientResponse::Error { code, message }) => {
                    bail!("{code}: {message}")
                }
                PushControl::Reply(response) => return Ok(response),
                PushControl::Error { code, message } => bail!("{code}: {message}"),
                _ => continue,
            }
        }
    }

    pub fn attach(&mut self, terminal: Terminal, viewport: Size) -> Result<()> {
        if let Some(state) = &self.state {
            if let Some(endpoint) = draining_endpoint(state, terminal)? {
                self.wire = dial(&endpoint.endpoint)
                    .context("bare SSH terminal disconnected from its original Runtime")?;
                self.draining = true;
            } else if self.draining {
                self.wire = dial(&Endpoint::push_runtime(state)?)?;
                self.draining = false;
            }
        }
        let response = self.request(ClientRequest::Attach { terminal, viewport })?;
        self.accept(response)
    }

    pub fn update(&mut self) -> Result<()> {
        let base_rev = self.screen.as_ref().map_or(0, |screen| screen.rev);
        let response = match self.request(ClientRequest::Update { base_rev }) {
            Ok(response) => response,
            Err(error)
                if self.screen.as_ref().is_some_and(|screen| {
                    matches!(
                        screen.process,
                        Process::SshConnected | Process::SshDisconnected { .. }
                    )
                }) && error.downcast_ref::<std::io::Error>().is_some_and(|error| {
                    matches!(
                        error.kind(),
                        std::io::ErrorKind::UnexpectedEof
                            | std::io::ErrorKind::ConnectionReset
                            | std::io::ErrorKind::BrokenPipe
                            | std::io::ErrorKind::ConnectionAborted
                    )
                }) =>
            {
                let screen = self.screen.as_mut().unwrap();
                if screen.process == Process::SshConnected {
                    screen.process = Process::SshDisconnected { exit_code: None };
                    screen.controlling = false;
                    screen.rev += 1;
                }
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if matches!(&response, ClientResponse::Frame(Frame { base_rev: Some(base), .. }) if *base != base_rev)
        {
            let response = self.request(ClientRequest::Update { base_rev: 0 })?;
            return self.accept(response);
        }
        self.accept(response)
    }

    fn accept(&mut self, response: ClientResponse) -> Result<()> {
        let ClientResponse::Frame(frame) = response else {
            bail!("expected a terminal viewport")
        };
        apply_frame(&mut self.screen, &mut self.rows, &mut self.resources, frame)
    }

    pub fn screen(&self) -> Option<&Screen> {
        self.screen.as_ref()
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn resources(&self) -> &ViewportResources {
        &self.resources
    }

    pub fn resource(&mut self, resource: ResourceId) -> Result<ResourceContent> {
        let screen_rev = self.screen.as_ref().map_or(0, |screen| screen.rev);
        match self.request(ClientRequest::ReadResource {
            resource,
            screen_rev,
        })? {
            ClientResponse::Resource(data) => Ok(data),
            _ => bail!("expected a terminal resource"),
        }
    }

    pub fn text(&self) -> String {
        render(&self.rows, false)
    }
}

fn draining_endpoint(state: &Path, terminal: Terminal) -> Result<Option<DrainingEndpoint>> {
    match std::fs::read(state.join(DRAINING_ENDPOINT)) {
        Ok(bytes) => Ok(Some(serde_json::from_slice::<DrainingEndpoint>(&bytes)?)
            .filter(|owner| owner.terminals.contains(&terminal))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn apply_frame(
    screen: &mut Option<Screen>,
    rows: &mut Vec<Row>,
    resources: &mut ViewportResources,
    frame: Frame,
) -> Result<()> {
    if frame.base_rev.is_none() {
        *rows = frame.rows;
    } else {
        for row in frame.rows {
            let slot = rows
                .get_mut(usize::from(row.index))
                .context("invalid viewport update row")?;
            *slot = row;
        }
    }
    if let Some(next) = frame.resources {
        *resources = next;
    } else if frame.base_rev.is_none() {
        *resources = ViewportResources::default();
    }
    *screen = Some(frame.screen);
    Ok(())
}

pub fn render(rows: &[Row], styled: bool) -> String {
    let mut output = String::new();
    for row in rows {
        for run in &row.runs {
            if styled {
                render_style(&mut output, run.style);
                if let Some(link) = &run.hyperlink {
                    // OSC components received over the wire are data, never control sequences.
                    let id = link
                        .id
                        .chars()
                        .filter(|c| !c.is_control() && !matches!(c, ';' | ':'));
                    let uri = link.uri.chars().filter(|c| !c.is_control());
                    output.push_str("\x1b]8;id=");
                    output.extend(id);
                    output.push(';');
                    output.extend(uri);
                    output.push_str("\x1b\\");
                }
            }
            for cell in &run.cells {
                output.push_str(cell);
            }
            if styled && run.hyperlink.is_some() {
                output.push_str("\x1b]8;;\x1b\\");
            }
        }
        if styled {
            output.push_str("\x1b[0m");
        }
        output.push('\n');
    }
    output
}

fn render_style(output: &mut String, style: Style) {
    output.push_str("\x1b[0m");
    for (flag, sgr) in [
        (1, 1),
        (2, 2),
        (4, 3),
        (8, 4),
        (16, 5),
        (32, 7),
        (64, 8),
        (128, 9),
    ] {
        if style.flags & flag != 0 {
            let _ = write!(output, "\x1b[{sgr}m");
        }
    }
    for (color, foreground) in [(style.fg, true), (style.bg, false)] {
        let prefix = if foreground { 38 } else { 48 };
        match color {
            Color::Named(0..=7) => {
                let Color::Named(index) = color else {
                    unreachable!()
                };
                let _ = write!(
                    output,
                    "\x1b[{}m",
                    (if foreground { 30 } else { 40 }) + index
                );
            }
            Color::Named(8..=15) => {
                let Color::Named(index) = color else {
                    unreachable!()
                };
                let _ = write!(
                    output,
                    "\x1b[{}m",
                    (if foreground { 90 } else { 100 }) + index - 8
                );
            }
            Color::Named(_) => {
                let _ = write!(output, "\x1b[{}m", prefix + 1);
            }
            Color::Indexed(index) => {
                let _ = write!(output, "\x1b[{prefix};5;{index}m");
            }
            Color::Rgb(red, green, blue) => {
                let _ = write!(output, "\x1b[{prefix};2;{red};{green};{blue}m");
            }
        }
    }
}
