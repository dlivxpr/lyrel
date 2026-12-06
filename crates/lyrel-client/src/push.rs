use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use lyrel_transport::{Endpoint, Mux};
use lyrel_wire::frame::decode_payload;
use lyrel_wire::push::{
    Attachment, CONTROL, Command, Control, DISPLAY, Display, DisplayAck, EVENTS, Event,
    EventCursor, HistoryPage, HistoryRequest,
};
use lyrel_wire::terminal::{
    ClientRequest, ClientResponse, Frame, ManagedSsh, Row, Screen, Size, Terminal,
    ViewportResources,
};

use crate::{Tunnel, apply_frame, draining_endpoint, managed_endpoint, render};

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(12);

pub enum PushNotice {
    Display { base_revision: Option<u64> },
    Event(Event),
}

enum Incoming {
    Control(Control),
    Display(Display),
    Event(Event),
}

/// The renderer consumes notices on the same connection as its input.
/// Display credit is returned explicitly after paint. Reliable events use a
/// separate continuous cursor and can be acknowledged without painting.
pub struct PushClient {
    wire: Mux,
    notices: VecDeque<Incoming>,
    screen: Option<Screen>,
    rows: Vec<Row>,
    resources: ViewportResources,
    received_frame: Option<u64>,
    confirmed_event: Option<EventCursor>,
    delivered_event: Option<EventCursor>,
    recovering: bool,
    logical_history: bool,
    _tunnel: Option<Tunnel>,
}

impl PushClient {
    pub fn connect(state: &Path) -> Result<Self> {
        Self::dial(&Endpoint::push_runtime(state)?, None)
    }

    pub fn prefer_local(state: &Path, terminal: Terminal) -> Result<Option<Self>> {
        if draining_endpoint(state, terminal)?.is_some() {
            return Ok(None);
        }
        match Self::connect(state) {
            Ok(client) => Ok(Some(client)),
            Err(error)
                if error.downcast_ref::<io::Error>().is_some_and(|error| {
                    matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    )
                }) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub fn prefer_managed(runtime: &Path, spec: &ManagedSsh) -> Result<Option<Self>> {
        let (endpoints, tunnel) = managed_endpoint(runtime, spec, true)?;
        let endpoints: lyrel_transport::PublicEndpoints = serde_json::from_slice(&endpoints)
            .context("managed Runtime endpoint unavailable or incompatible")?;
        endpoints
            .push
            .as_ref()
            .map(|endpoint| Self::dial(endpoint, Some(tunnel)))
            .transpose()
    }

    fn dial(endpoint: &Endpoint, tunnel: Option<Tunnel>) -> Result<Self> {
        let wire = endpoint
            .connect_push()
            .context("v2 Runtime endpoint unavailable, unauthenticated, or incompatible")?;
        Ok(Self {
            wire,
            notices: VecDeque::new(),
            screen: None,
            rows: Vec::new(),
            resources: ViewportResources::default(),
            received_frame: None,
            confirmed_event: None,
            delivered_event: None,
            recovering: false,
            logical_history: false,
            _tunnel: tunnel,
        })
    }

    pub fn attach(
        &mut self,
        terminal: Terminal,
        viewport: Size,
        resume: Option<EventCursor>,
    ) -> Result<Attachment> {
        self.wire.send(
            CONTROL,
            &Command::Attach {
                terminal,
                viewport,
                resume,
            },
        )?;
        match self.control()? {
            Control::Attached(info) => {
                self.confirmed_event = Some(info.cursor);
                self.delivered_event = Some(info.cursor);
                self.logical_history = info.logical_history;
                Ok(info)
            }
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected a terminal subscription")
            }
            _ => bail!("expected a terminal subscription"),
        }
    }

    pub fn request(&mut self, request: ClientRequest) -> Result<ClientResponse> {
        self.wire.send(CONTROL, &Command::Request(request))?;
        match self.control()? {
            Control::Reply(response) => check_response(response),
            _ => bail!("expected a terminal operation reply"),
        }
    }

    pub fn supports_logical_history(&self) -> bool {
        self.logical_history
    }

    pub fn history_page(&mut self, request: HistoryRequest) -> Result<HistoryPage> {
        if !self.logical_history {
            bail!("this Runtime does not support logical history");
        }
        self.wire.send(CONTROL, &Command::History(request))?;
        match self.control()? {
            Control::History(page) if page.terminal == request.terminal => Ok(page),
            Control::Reply(response) => {
                check_response(response)?;
                bail!("expected a history page")
            }
            _ => bail!("expected a history page for the attached terminal"),
        }
    }

    pub fn next(&mut self, timeout: Duration) -> Result<Option<PushNotice>> {
        let deadline = Instant::now() + timeout;
        loop {
            let incoming = match self.notices.pop_front() {
                Some(incoming) => incoming,
                None => match self.receive(deadline)? {
                    Some(incoming) => incoming,
                    None => return Ok(None),
                },
            };
            match incoming {
                Incoming::Event(event) => {
                    let previous = self.delivered_event.context("event before attachment")?;
                    if event.cursor.stream != previous.stream
                        || event.cursor.sequence != previous.sequence + 1
                    {
                        bail!("noncontinuous reliable event stream");
                    }
                    self.delivered_event = Some(event.cursor);
                    return Ok(Some(PushNotice::Event(event)));
                }
                Incoming::Display(display) => {
                    let base_revision = display.base_rev;
                    let revision = display.screen.rev;
                    self.received_frame = Some(revision);
                    if let Some(base) = base_revision
                        && (self.recovering
                            || self.screen.as_ref().is_none_or(|screen| {
                                (screen.rev, screen.geometry_rev, screen.viewport)
                                    != (base, display.screen.geometry_rev, display.screen.viewport)
                            }))
                    {
                        if self.recovering {
                            self.wire.send(DISPLAY, &DisplayAck::Applied(revision))?;
                        } else {
                            self.resynchronize_display()?;
                        }
                        continue;
                    }
                    let frame = Frame::try_from(display)?;
                    apply_frame(&mut self.screen, &mut self.rows, &mut self.resources, frame)?;
                    self.recovering = false;
                    return Ok(Some(PushNotice::Display { base_revision }));
                }
                Incoming::Control(Control::Probe(nonce)) => {
                    self.wire.send(CONTROL, &Command::Pong(nonce))?
                }
                Incoming::Control(_) => bail!("unsolicited terminal control response"),
            }
        }
    }

    /// Confirm the latest painted frame, including all earlier painted frames.
    pub fn acknowledge_display(&mut self) -> Result<()> {
        let revision = self.screen.as_ref().context("no display baseline")?.rev;
        Ok(self.wire.send(DISPLAY, &DisplayAck::Applied(revision))?)
    }

    pub fn resynchronize_display(&mut self) -> Result<()> {
        self.wire
            .send(DISPLAY, &DisplayAck::Resync(self.received_frame))?;
        self.recovering = true;
        Ok(())
    }

    pub fn acknowledge_event(&mut self, cursor: EventCursor) -> Result<()> {
        let previous = self
            .confirmed_event
            .context("event acknowledgement before attachment")?;
        let delivered = self.delivered_event.expect("attached event cursor");
        if cursor.stream != previous.stream
            || cursor.sequence != previous.sequence + 1
            || cursor.sequence > delivered.sequence
        {
            bail!("noncontinuous reliable event acknowledgement");
        }
        self.wire.send(EVENTS, &cursor)?;
        self.confirmed_event = Some(cursor);
        Ok(())
    }

    pub fn screen(&self) -> Option<&Screen> {
        self.screen.as_ref()
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn text(&self) -> String {
        render(self.rows(), false)
    }

    fn receive(&mut self, deadline: Instant) -> Result<Option<Incoming>> {
        let timeout = deadline.saturating_duration_since(Instant::now());
        if timeout.is_zero() {
            return Ok(None);
        }
        self.wire
            .read_timeout(timeout.max(Duration::from_millis(1)))?;
        let Some((channel, payload)) = self.wire.receive()? else {
            return Ok(None);
        };
        Ok(Some(match channel {
            CONTROL => Incoming::Control(decode_payload(payload)?),
            DISPLAY => Incoming::Display(decode_payload(payload)?),
            EVENTS => Incoming::Event(decode_payload(payload)?),
            _ => bail!("unknown terminal channel {channel}"),
        }))
    }

    fn control(&mut self) -> Result<Control> {
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        while let Some(incoming) = self.receive(deadline)? {
            match incoming {
                Incoming::Control(Control::Probe(nonce)) => {
                    self.wire.send(CONTROL, &Command::Pong(nonce))?
                }
                Incoming::Control(reply) => return Ok(reply),
                notice => self.notices.push_back(notice),
            }
        }
        bail!("terminal control reply timed out")
    }
}

fn check_response(response: ClientResponse) -> Result<ClientResponse> {
    match response {
        ClientResponse::Error { code, message } => bail!("{code}: {message}"),
        response => Ok(response),
    }
}
