//! The independently built Next terminal client.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Result, bail};
use lyrel_wire::io::{Endpoint, PUBLIC, Wire};
use lyrel_wire::terminal::{
    CLIENT_VERSION, ClientRequest, ClientResponse, Color, Frame, ResourceContent, ResourceId, Row,
    Screen, Size, Style, Terminal, ViewportResources,
};

pub struct Client {
    wire: Wire,
    screen: Option<Screen>,
    rows: Vec<Row>,
    resources: ViewportResources,
}

impl Client {
    pub fn connect(state: &Path) -> Result<Self> {
        let wire = Endpoint::runtime(state)?.connect(CLIENT_VERSION, PUBLIC)?;
        Ok(Self {
            wire,
            screen: None,
            rows: Vec::new(),
            resources: ViewportResources::default(),
        })
    }

    pub fn request(&mut self, request: ClientRequest) -> Result<ClientResponse> {
        self.wire.send(&request)?;
        let response = self.wire.recv()?;
        match response {
            ClientResponse::Error { code, message } => bail!("{code}: {message}"),
            response => Ok(response),
        }
    }

    pub fn attach(&mut self, terminal: Terminal, viewport: Size) -> Result<()> {
        let response = self.request(ClientRequest::Attach { terminal, viewport })?;
        self.accept(response)
    }

    pub fn update(&mut self) -> Result<()> {
        let base_rev = self.screen.as_ref().map_or(0, |screen| screen.rev);
        let response = self.request(ClientRequest::Update { base_rev })?;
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
        if frame.base_rev.is_none() {
            self.rows = frame.rows;
        } else {
            for row in frame.rows {
                let Some(slot) = self.rows.get_mut(usize::from(row.index)) else {
                    bail!("invalid viewport update row")
                };
                *slot = row;
            }
        }
        if let Some(resources) = frame.resources {
            self.resources = resources;
        } else if frame.base_rev.is_none() {
            self.resources = ViewportResources::default();
        }
        self.screen = Some(frame.screen);
        Ok(())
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

pub fn render(rows: &[Row], styled: bool) -> String {
    let mut output = String::new();
    for row in rows {
        for run in &row.runs {
            if styled {
                render_style(&mut output, run.style);
            }
            for cell in &run.cells {
                output.push_str(cell);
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
