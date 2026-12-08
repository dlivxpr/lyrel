use std::io::{BufRead, Read, Write};

use lyrel_client::{Client, PushClient, PushNotice};
use lyrel_transport::{Endpoint, PRIVATE, Wire};
use lyrel_wire::holder::{Event, Position, Request, Response, VERSION_V2};
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Color, Launch, ResourceId, Size};
use lyrel_wire::terminal::{Cursor, Placement, ResourceContent, Row, Style, Terminal};
use rio_vt::ansi::CursorShape;
use rio_vt::config::colors::AnsiColor;
use rio_vt::crosswords::Crosswords;
use rio_vt::crosswords::grid::Dimensions;
use rio_vt::crosswords::pos::{Column, Line, Pos};
use rio_vt::crosswords::square::{CellFlags, Wide};
use rio_vt::event::{EventListener, RioEvent, WindowId};
use rio_vt::performer::handler::Processor;

use super::{Runtime, await_client, await_text, fixture_state, raw_input};

const START: Size = Size { cols: 24, rows: 8 };
const WIDER: Size = Size { cols: 40, rows: 8 };
const PRIMARY: &str = "\x1bc\x1b[44m\x1b[2Ke\u{301}中\x1b[0m\x1b]8;id=doc;https://example.test/guide\x1b\\link\x1b]8;;\x1b\\\r\n0123456789abcdefghijklmno-continued\r\nprimary";
const ALT: &str = "\x1b[?1049h\x1b[?2004h\x1b[?25l\x1b[3;4H\x1b_Ga=T,f=24,s=1,v=1,i=31,p=4,c=1,r=1,C=1,q=2;/wAA\x1b\\alternate 👩\u{200d}💻";
const LEAVE: &str = "\x1b[?1049l\x1b[?25h";

#[test]
#[ignore = "started as a foreground process by the compact-grid acceptance test"]
fn foreground_program() {
    assert!(
        std::process::Command::new("stty")
            .args(["raw", "-echo"])
            .status()
            .unwrap()
            .success()
    );
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    write!(output, "{PRIMARY}").unwrap();
    output.flush().unwrap();
    let mut command = String::new();
    while input.read_line(&mut command).unwrap() != 0 {
        match command.as_str() {
            "alternate\n" => write!(output, "{ALT}").unwrap(),
            "leave\n" => write!(output, "{LEAVE}").unwrap(),
            "query\n" => {
                write!(output, "\x1b[6n").unwrap();
                output.flush().unwrap();
                let mut reply = Vec::new();
                let mut byte = [0];
                loop {
                    input.read_exact(&mut byte).unwrap();
                    reply.push(byte[0]);
                    assert!(reply.len() < 24);
                    if byte[0] == b'R' {
                        break;
                    }
                }
                write!(output, "\r\nquery:{}", String::from_utf8_lossy(&reply[2..])).unwrap();
            }
            unexpected => panic!("unexpected fixture input: {unexpected:?}"),
        }
        output.flush().unwrap();
        command.clear();
    }
}

#[test]
fn compact_foreground_preserves_styled_cells_links_graphics_and_queries() {
    let state = fixture_state();
    let mut runtime = Runtime::start(state.path());
    let mut client = await_client(state.path());
    let ClientResponse::Opened(terminal) = client
        .request(ClientRequest::Open(Launch {
            argv: vec![
                std::env::current_exe().unwrap().display().to_string(),
                "--exact".into(),
                "local_terminal::compact_grid::foreground_program".into(),
                "--ignored".into(),
                "--nocapture".into(),
            ],
            cwd: None,
            size: START,
        }))
        .unwrap()
    else {
        panic!("terminal did not open")
    };
    client.attach(terminal, START).unwrap();
    client.request(ClientRequest::TakeControl).unwrap();
    await_text(&mut client, "primary");
    let mut reference = Reference::new(state.path(), terminal, 1);
    reference.compare(&client);
    let first = &client.rows()[0];
    assert_eq!(&first.runs[0].cells, &["e\u{301}", "中", ""]);
    assert_eq!(first.runs[0].style.bg, Color::Named(4));
    assert!(
        first.runs.iter().any(
            |run| run.cells.iter().any(|cell| cell == " ") && run.style.bg == Color::Indexed(4)
        )
    );
    assert!(
        lyrel_client::render(client.rows(), true)
            .contains("\x1b]8;id=doc;https://example.test/guide\x1b\\link\x1b]8;;\x1b\\")
    );
    assert!(client.text().starts_with("e\u{301}中link"));
    assert!(client.rows()[1].wrapped);

    let mut observer = PushClient::connect(state.path()).unwrap();
    observer.attach(terminal, START, None).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        let notice = observer
            .next(deadline.saturating_duration_since(std::time::Instant::now()))
            .unwrap();
        match notice {
            Some(PushNotice::Display { .. }) => {
                observer.acknowledge_display().unwrap();
                if observer.text().contains("primary") {
                    break;
                }
            }
            Some(PushNotice::Event(event)) => observer.acknowledge_event(event.cursor).unwrap(),
            None => panic!("the pushed viewport never showed the foreground"),
            Some(_) => panic!("unexpected terminal operation"),
        }
    }
    assert_eq!(observer.rows(), client.rows());
    let runs = &observer.rows()[0].runs;
    assert!(runs.iter().any(|run| {
        run.hyperlink
            .as_ref()
            .is_some_and(|link| link.uri == "https://example.test/guide")
    }));
    assert!(runs.iter().any(|run| run.hyperlink.is_none()));

    raw_input(&mut client, b"alternate\n");
    await_text(&mut client, "alternate 👩\u{200d}💻");
    let screen = client.screen().unwrap();
    assert!(
        screen
            .modes
            .contains(lyrel_wire::terminal::TerminalModes::ALT_SCREEN)
    );
    assert!(!screen.cursor.visible);
    let graphic = ResourceId::Kitty(31);
    reference.compare(&client);
    reference.compare_image(&mut client, 31);
    assert_eq!(
        client.resource(graphic).unwrap(),
        ResourceContent::Pixels {
            width: 1,
            height: 1,
            channels: 4,
            bytes: vec![255, 0, 0, 255],
        }
    );
    client.request(ClientRequest::Resize(WIDER)).unwrap();
    await_text(&mut client, "alternate 👩\u{200d}💻");
    reference.compare(&client);
    reference.compare_image(&mut client, 31);
    raw_input(&mut client, b"leave\n");
    await_text(&mut client, "primary");
    reference.compare(&client);
    assert!(client.resources().placements.is_empty());
    raw_input(&mut client, b"query\n");
    await_text(&mut client, "query:3;8R");
    reference.compare(&client);
    assert_eq!(
        &*reference.replies.0.lock().unwrap(),
        &[b"\x1b[3;8R".to_vec()]
    );
    client.request(ClientRequest::Shutdown).unwrap();
    runtime.wait();
}

#[derive(Clone, Default)]
struct Replies(std::sync::Arc<std::sync::Mutex<Vec<Vec<u8>>>>);

impl EventListener for Replies {
    fn send_event(&self, event: RioEvent, _: WindowId) {
        if let RioEvent::PtyWrite(_, reply) = event {
            self.0.lock().unwrap().push(reply.into_bytes());
        }
    }
}

struct Geometry(Size);

impl Dimensions for Geometry {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
    fn screen_lines(&self) -> usize {
        self.0.rows.into()
    }
    fn columns(&self) -> usize {
        self.0.cols.into()
    }
    fn square_width(&self) -> f32 {
        8.0
    }
    fn square_height(&self) -> f32 {
        16.0
    }
}

struct Reference {
    trace: Wire,
    through: Position,
    control_epoch: u64,
    parser: Processor,
    terminal: Crosswords<Replies>,
    replies: Replies,
}

impl Reference {
    fn new(path: &std::path::Path, terminal: Terminal, control_epoch: u64) -> Self {
        let catalog: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path.join("terminal-catalog-v1.json")).unwrap())
                .unwrap();
        let entry = catalog["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| {
                serde_json::from_value::<Terminal>(entry["terminal"].clone()).ok() == Some(terminal)
            })
            .unwrap();
        let endpoint: Endpoint = serde_json::from_value(entry["endpoint"].clone()).unwrap();
        let replies = Replies::default();
        Self {
            trace: endpoint.connect(VERSION_V2, PRIVATE).unwrap(),
            through: Position::INITIAL,
            control_epoch,
            parser: Processor::default(),
            terminal: Crosswords::new(
                Geometry(START),
                CursorShape::Block,
                replies.clone(),
                WindowId::from(0),
                0,
                2048,
            ),
            replies,
        }
    }

    fn compare(&mut self, client: &Client) {
        self.trace
            .send(&Request::Read { from: self.through })
            .unwrap();
        let Response::Read { events, evidence } = self.trace.recv().unwrap() else {
            panic!("missing Holder trace")
        };
        for event in events {
            assert!(event.advance(&mut self.through));
            match event {
                Event::Output { bytes, .. } => self.parser.advance(&mut self.terminal, &bytes),
                Event::Resize { size, .. } => self.terminal.resize(Geometry(size)),
            }
        }
        assert_eq!(self.through, evidence.head);
        let screen = client.screen().unwrap();
        assert_eq!(
            screen.geometry_rev,
            self.through.last_resize + self.control_epoch
        );
        assert_eq!(screen.size, evidence.current_size);
        assert_eq!(
            serde_json::to_value(screen.modes).unwrap(),
            self.terminal.mode().bits()
        );
        let cursor = self.terminal.cursor();
        assert_eq!(
            screen.cursor,
            Cursor {
                row: cursor.pos.row.0 as u16,
                col: cursor.pos.col.0 as u16,
                visible: cursor.content != CursorShape::Hidden,
                shape: cursor.content as u8,
            }
        );
        assert_eq!(
            screen.history.end - screen.history.first,
            self.terminal.history_size() as u64
        );
        let mut logical = String::new();
        for row in client.rows() {
            let (wrapped, cells) = self.project(row, screen.size.cols);
            let compact: Vec<_> = row
                .runs
                .iter()
                .flat_map(|run| {
                    run.cells.iter().map(|text| {
                        (
                            text.clone(),
                            run.style,
                            run.hyperlink
                                .as_ref()
                                .map(|link| (link.id.clone(), link.uri.clone())),
                        )
                    })
                })
                .collect();
            assert_eq!(row.wrapped, wrapped, "wrap at row {}", row.index);
            assert_eq!(compact, cells, "cells at row {}", row.index);
            let segment: String = cells.iter().map(|(text, _, _)| text.as_str()).collect();
            if wrapped {
                logical.push_str(&segment);
            } else {
                logical.push_str(segment.trim_end());
                logical.push('\n');
            }
        }
        let compact: String = client
            .rows()
            .iter()
            .map(|row| {
                let segment: String = row
                    .runs
                    .iter()
                    .flat_map(|run| &run.cells)
                    .map(String::as_str)
                    .collect();
                if row.wrapped {
                    segment
                } else {
                    format!("{}\n", segment.trim_end())
                }
            })
            .collect();
        assert_eq!(compact, logical);
    }

    fn project(
        &self,
        row: &Row,
        cols: u16,
    ) -> (bool, Vec<(String, Style, Option<(String, String)>)>) {
        let grid = &self.terminal.grid;
        let mut wrapped = false;
        let cells = (0..cols)
            .map(|col| {
                let cell = grid[Pos::new(Line(i32::from(row.index)), Column(col.into()))];
                wrapped |= cell.contains_cell_flag(CellFlags::WRAPLINE);
                let extra = cell
                    .extras_id_checked()
                    .and_then(|id| grid.extras_table.get(id));
                let text = if matches!(cell.wide(), Wide::Spacer | Wide::LeadingSpacer) {
                    String::new()
                } else {
                    let mut text = if cell.c() == '\0' {
                        " ".into()
                    } else {
                        cell.c().to_string()
                    };
                    if let Some(extra) = extra {
                        text.extend(&extra.zerowidth);
                    }
                    text
                };
                let hyperlink = extra
                    .and_then(|extra| extra.hyperlink.as_ref())
                    .map(|link| (link.id().to_owned(), link.uri().to_owned()));
                let style = grid.style_of(&cell);
                (
                    text,
                    Style {
                        fg: reference_color(style.fg),
                        bg: reference_color(style.bg),
                        flags: 0,
                    },
                    hyperlink,
                )
            })
            .collect();
        (wrapped, cells)
    }

    fn compare_image(&self, client: &mut Client, id: u32) {
        let graphic = ResourceId::Kitty(id);
        let expected = self
            .terminal
            .graphics
            .kitty_placements
            .get(&(id, 4))
            .unwrap();
        assert_eq!(
            &client.resources().placements,
            &[Placement {
                graphic,
                id: expected.placement_id,
                row: expected.dest_row,
                column: expected.dest_col,
                columns: expected.columns,
                rows: expected.rows,
                source: [
                    expected.source_x,
                    expected.source_y,
                    expected.source_width,
                    expected.source_height
                ],
                pixel_offset: [expected.cell_x_offset, expected.cell_y_offset],
                z: expected.z_index,
            }]
        );
        let image = &self.terminal.graphics.get_kitty_image(id).unwrap().data;
        assert_eq!(
            client.resource(graphic).unwrap(),
            ResourceContent::Pixels {
                width: image.width,
                height: image.height,
                channels: if image.color_type == rio_graphics::ColorType::Rgb {
                    3
                } else {
                    4
                },
                bytes: image.pixels.clone(),
            }
        );
    }
}

fn reference_color(color: AnsiColor) -> Color {
    match color {
        AnsiColor::Spec(rgb) => Color::Rgb(rgb.r, rgb.g, rgb.b),
        AnsiColor::Indexed(index) => Color::Indexed(index),
        AnsiColor::Named(named) => Color::Named(u8::try_from(named as usize).unwrap_or(u8::MAX)),
    }
}
