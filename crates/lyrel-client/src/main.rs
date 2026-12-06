use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use lyrel_client::{Client, PushClient, PushNotice, render};
use lyrel_wire::file::{self, BEST_EFFORT, Baseline, Host, Reply, Target, Version};
use lyrel_wire::push::{EventCursor, HISTORY_BYTES, HistoryItem, HistoryPoint, HistoryRequest};
use lyrel_wire::terminal::{
    ClientRequest, ClientResponse, Launch, ManagedSsh, Size, SshHost, Terminal,
};

const DEFAULT_SIZE: Size = Size { cols: 80, rows: 24 };
const USAGE: &str = "Usage: lyrel-client STATE_DIR list | open PROGRAM [ARG ...] | open-with-disk-history PROGRAM [ARG ...] | open-ssh HOST PORT USER IDENTITY KNOWN_HOSTS [PROGRAM ...] | attach TERMINAL_JSON [EVENT_CURSOR_JSON] | handover | handover-accept ISSUE_JSON [...] | handover-cancel | draining | disconnect-draining TERMINAL_JSON ... | shutdown\n       lyrel-client managed LOCAL_RUNTIME HOST PORT USER IDENTITY KNOWN_HOSTS REMOTE_RUNTIME REMOTE_STATE COMMAND\nIn an attached window: /take, /resize COLS ROWS, /history, /search TEXT, /select, /interrupt, /close, /quit";
const FILE_USAGE: &str = "  sftp-policy HOST PORT USER IDENTITY KNOWN_HOSTS on|off\n  file-read TARGET\n  file-save OP_ID BASELINE DRAFT_FILE TARGET\n  file-reconcile OP_ID TARGET\n  file-confirm OP_ID\n  TARGET: runtime REMOTE_PATH | sftp HOST PORT USER IDENTITY KNOWN_HOSTS REMOTE_PATH\n  BASELINE: path to the originally read file, --missing (Save As), or --overwrite (explicit overwrite)";
const STREAMED_SAVE: &str = "  /save JSON_ARRAY  (operation UUID, baseline path or --missing/--overwrite, draft path, Runtime target path)";

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let state = args.next().context(USAGE)?;
    if matches!(state.as_str(), "-h" | "--help") {
        println!("{USAGE}");
        println!("{FILE_USAGE}");
        println!("{STREAMED_SAVE}");
        return Ok(());
    }
    let managed = if state == "managed" {
        let runtime = args.next().context(USAGE)?;
        let spec = ManagedSsh {
            host: ssh_host(&mut args)?,
            runtime: args.next().context(USAGE)?,
            state: args.next().context(USAGE)?,
        };
        Some((runtime, spec))
    } else {
        None
    };
    let action = args.next();
    let legacy = || match &managed {
        Some((runtime, spec)) => Client::connect_managed(Path::new(runtime), spec),
        None => Client::connect(Path::new(&state)),
    };
    if action.as_deref() == Some("attach") {
        let terminal = serde_json::from_str::<Terminal>(
            &args
                .next()
                .context("missing TERMINAL_JSON from list or open")?,
        )?;
        let resume = args
            .next()
            .map(|cursor| serde_json::from_str::<EventCursor>(&cursor))
            .transpose()?;
        let push = match &managed {
            Some((runtime, spec)) => PushClient::prefer_managed(Path::new(runtime), spec)?,
            None => PushClient::prefer_local(Path::new(&state), terminal)?,
        };
        let view = if let Some(mut client) = push {
            let subscription = client.attach(terminal, DEFAULT_SIZE, resume)?;
            if let Some(gap) = subscription.gap {
                eprintln!(
                    "Event history expired after {:?}. Process {:?}. Controller {:?}.",
                    gap.requested, gap.process, gap.controller
                );
            }
            show_cursor(subscription.cursor)?;
            let mut view = Attached::Push(client);
            let deadline = std::time::Instant::now() + Duration::from_secs(12);
            while view.screen().is_none() {
                view.poll(Duration::from_millis(100))?;
                if std::time::Instant::now() >= deadline {
                    bail!("initial terminal viewport timed out");
                }
            }
            view
        } else {
            if resume.is_some() {
                bail!("event replay requires a v2 terminal endpoint");
            }
            let mut client = legacy()?;
            client.attach(terminal, DEFAULT_SIZE)?;
            Attached::Legacy(client)
        };
        return attach(view);
    }
    let mut client = legacy()?;
    match action.as_deref() {
        Some("list") => show(client.request(ClientRequest::List)?)?,
        Some("open" | "open-with-disk-history") => {
            let launch = Launch {
                argv: args.collect(),
                cwd: None,
                size: DEFAULT_SIZE,
            };
            let request = if action.as_deref() == Some("open-with-disk-history") {
                ClientRequest::OpenWithDiskHistory(launch)
            } else {
                ClientRequest::Open(launch)
            };
            show(client.request(request)?)?;
        }
        Some("open-ssh") => show(client.request(ClientRequest::OpenSsh {
            host: ssh_host(&mut args)?,
            launch: Launch {
                argv: args.collect(),
                cwd: None,
                size: DEFAULT_SIZE,
            },
        })?)?,
        Some("handover") => show(client.request(ClientRequest::Handover)?)?,
        Some("draining") => show(client.request(ClientRequest::DrainingTerminals)?)?,
        Some("disconnect-draining") => {
            let terminals = args
                .map(|arg| serde_json::from_str(&arg))
                .collect::<Result<Vec<Terminal>, _>>()?;
            if terminals.is_empty() {
                bail!("List the terminal IDs that you explicitly chose to disconnect");
            }
            show(client.request(ClientRequest::DisconnectDraining { terminals })?)?;
        }
        Some("handover-accept") => {
            let accept = args
                .map(|arg| serde_json::from_str(&arg))
                .collect::<Result<Vec<_>, _>>()?;
            if accept.is_empty() {
                bail!("Pass the reported ISSUE_JSON for each named terminal you accept as Inexact");
            }
            show(client.request(ClientRequest::HandoverWithExceptions { accept })?)?;
        }
        Some("handover-cancel") => show(client.request(ClientRequest::CancelHandover)?)?,
        Some("shutdown") => show(client.request(ClientRequest::Shutdown)?)?,
        Some("sftp-policy") => {
            let host = ssh_host(&mut args)?;
            let best_effort = match args.next().as_deref() {
                Some("on") => true,
                Some("off") => false,
                _ => bail!("{FILE_USAGE}"),
            };
            if best_effort {
                eprintln!("{BEST_EFFORT}");
            }
            show(
                client.request(ClientRequest::File(file::Request::SetSftpPolicy {
                    host,
                    best_effort,
                }))?,
            )?;
        }
        Some("file-read") => {
            match client.request(ClientRequest::File(file::Request::Read(file_target(
                &mut args,
            )?)))? {
                ClientResponse::File(Reply::Read { bytes: Some(bytes) }) => {
                    io::stdout().write_all(&bytes)?
                }
                ClientResponse::File(Reply::Read { bytes: None }) => bail!("document is missing"),
                _ => bail!("unexpected document writer reply"),
            }
        }
        Some("file-save") => {
            let id: file::OperationId = args.next().context(FILE_USAGE)?.parse()?;
            let baseline = match args.next().context(FILE_USAGE)?.as_str() {
                "--overwrite" => Baseline::Overwrite,
                "--missing" => Baseline::Missing,
                path => Baseline::Version(Version::of(&std::fs::read(path)?)),
            };
            let draft = std::fs::read(args.next().context(FILE_USAGE)?)?;
            let target = file_target(&mut args)?;
            client.begin_save(id, target, baseline, draft)?;
            show_file(client.finish_save()?)?;
        }
        Some("file-reconcile") => {
            let id = args.next().context(FILE_USAGE)?.parse()?;
            let target = file_target(&mut args)?;
            match client.request(ClientRequest::File(file::Request::Reconcile { id, target }))? {
                ClientResponse::File(reply) => show_file(reply)?,
                _ => bail!("unexpected document writer reply"),
            }
        }
        Some("file-confirm") => {
            let id = args.next().context(FILE_USAGE)?.parse()?;
            show(client.request(ClientRequest::File(file::Request::Acknowledge { id }))?)?;
        }
        _ => bail!("{USAGE}"),
    }
    Ok(())
}

fn ssh_host(args: &mut impl Iterator<Item = String>) -> Result<SshHost> {
    Ok(SshHost {
        host: args.next().context(USAGE)?,
        port: args.next().context(USAGE)?.parse()?,
        user: args.next().context(USAGE)?,
        identity: args.next().context(USAGE)?.into(),
        known_hosts: args.next().context(USAGE)?.into(),
    })
}

fn file_target(args: &mut impl Iterator<Item = String>) -> Result<Target> {
    let host = match args.next().as_deref() {
        Some("sftp") => Host::Bare(ssh_host(args)?),
        Some("runtime") => Host::Runtime,
        _ => bail!("{FILE_USAGE}"),
    };
    let path = args.next().context(FILE_USAGE)?;
    Ok(Target { host, path })
}

fn show_file(reply: Reply) -> Result<()> {
    match reply {
        Reply::Conflict => bail!(
            "File changed on its host. The draft is still available for Save As or explicit overwrite."
        ),
        Reply::Unchanged => bail!(
            "Reread found the original bytes. Submit a new save after confirming this result."
        ),
        Reply::Unresolved => bail!(
            "Write confirmation unavailable. Keep the draft and reconcile this operation before retrying."
        ),
        reply => show(ClientResponse::File(reply)),
    }
}

fn show(response: ClientResponse) -> Result<()> {
    match response {
        ClientResponse::Opened(terminal) => println!("{}", serde_json::to_string(&terminal)?),
        ClientResponse::Listed(terminals) => {
            for terminal in terminals {
                println!("{}", serde_json::to_string(&terminal)?);
            }
        }
        ClientResponse::UpdateBlocked { terminals, .. } => {
            bail!(
                "Update deferred. These bare SSH connections are still running: {}. Leave them running or explicitly disconnect them with disconnect-draining.",
                serde_json::to_string(&terminals)?
            );
        }
        ClientResponse::HandoverBlocked { blockers } => {
            for issue in blockers {
                eprintln!(
                    "Terminal {}: {}. Missing bytes {:?}. Retained bytes {:?}.",
                    issue.terminal.id,
                    issue.reason.message(),
                    issue.missing,
                    issue.retained
                );
                if issue.can_continue {
                    println!("{}", serde_json::to_string(&issue)?);
                }
            }
            bail!(
                "Handover preparation stopped. To accept Inexact for a live terminal, pass its ISSUE_JSON to handover-accept"
            );
        }
        other => println!("{}", serde_json::to_string(&other)?),
    }
    Ok(())
}

fn show_cursor(cursor: EventCursor) -> Result<()> {
    eprintln!("Event cursor {}", serde_json::to_string(&cursor)?);
    Ok(())
}

enum Attached {
    Legacy(Client),
    Push(PushClient),
}

impl Attached {
    fn screen(&self) -> Option<&lyrel_wire::terminal::Screen> {
        match self {
            Self::Legacy(client) => client.screen(),
            Self::Push(client) => client.screen(),
        }
    }

    fn rows(&self) -> &[lyrel_wire::terminal::Row] {
        match self {
            Self::Legacy(client) => client.rows(),
            Self::Push(client) => client.rows(),
        }
    }

    fn request(&mut self, request: ClientRequest) -> Result<ClientResponse> {
        match self {
            Self::Legacy(client) => client.request(request),
            Self::Push(client) => client.request(request),
        }
    }

    fn poll(&mut self, timeout: Duration) -> Result<()> {
        match self {
            Self::Legacy(client) => client.update(),
            Self::Push(client) => {
                while let Some(notice) = client.next(timeout)? {
                    match notice {
                        PushNotice::Display { .. } => break,
                        PushNotice::Event(event) => {
                            eprintln!("Terminal event {:?}", event.change);
                            client.acknowledge_event(event.cursor)?;
                            show_cursor(event.cursor)?;
                        }
                        PushNotice::Input(response) => show(response)?,
                        PushNotice::Save { outcome, .. } => show_file(outcome?)?,
                        PushNotice::Image { outcome, .. } => {
                            outcome?;
                        }
                        PushNotice::MappingWithdrawn(_) => {}
                    }
                }
                Ok(())
            }
        }
    }
}

fn attach(mut client: Attached) -> Result<()> {
    let (send, input) = mpsc::sync_channel(8);
    std::thread::Builder::new()
        .name("terminal-client-input".into())
        .spawn(move || {
            for line in io::stdin().lock().lines() {
                if send.send(line).is_err() {
                    break;
                }
            }
        })?;
    let styled = io::stdout().is_terminal();
    let mut painted = None;
    let mut before = client.screen().unwrap().history.end;
    let mut history = HistoryNavigation::default();
    let input_interval = Duration::from_millis(if matches!(client, Attached::Push(_)) {
        8
    } else {
        32
    });
    loop {
        let screen = client.screen().unwrap();
        if painted != Some(screen.rev) {
            if styled {
                print!("\x1b[H\x1b[2J");
            }
            print!("{}", render(client.rows(), styled));
            println!(
                "Original process {:?} | Screen {:?} | History {}..{} | {}",
                screen.process,
                screen.precision,
                screen.history.first,
                screen.history.end,
                if screen.controlling {
                    "Controller"
                } else {
                    "Read-only"
                }
            );
            match screen.retained_output {
                Some(range) => println!("Holder output bytes {}..{}", range.first, range.end),
                None if screen.holder_memory_lost => println!("Holder memory unavailable"),
                None => {}
            }
            io::stdout().flush()?;
            painted = Some(screen.rev);
            if let Attached::Push(client) = &mut client {
                client.acknowledge_display()?;
            }
        }
        match input.recv_timeout(input_interval) {
            Ok(Ok(line)) => {
                if history.command(&mut client, &line, styled) {
                    io::stdout().flush()?;
                    continue;
                }
                if let Some(request) = line.strip_prefix("/save ") {
                    if let Err(error) = attached_save(&mut client, request) {
                        eprintln!("{error:#}");
                    }
                    continue;
                }
                let request = match line.as_str() {
                    "/quit" => return Ok(()),
                    "/take" => ClientRequest::TakeControl,
                    "/interrupt" => ClientRequest::Interrupt,
                    "/close" => ClientRequest::Close,
                    "/history" => ClientRequest::History { before, limit: 32 },
                    other if other.starts_with("/resize ") => {
                        let dimensions = other
                            .split_ascii_whitespace()
                            .skip(1)
                            .map(str::parse::<u16>)
                            .collect::<Result<Vec<_>, _>>();
                        match dimensions.as_deref() {
                            Ok([cols, rows]) => ClientRequest::Resize(Size {
                                cols: *cols,
                                rows: *rows,
                            }),
                            _ => {
                                eprintln!("Usage: /resize COLS ROWS");
                                continue;
                            }
                        }
                    }
                    _ => {
                        ClientRequest::Input(line.into_bytes().into_iter().chain([b'\r']).collect())
                    }
                };
                match client.request(request) {
                    Ok(ClientResponse::History { rows, .. }) => {
                        if let Some(first) = rows.first() {
                            before = first.anchor;
                        }
                        print!("{}", render(&rows, styled));
                        io::stdout().flush()?;
                    }
                    Ok(ClientResponse::Written(outcome))
                        if outcome != lyrel_wire::terminal::WriteOutcome::Applied =>
                    {
                        eprintln!("Terminal input outcome {outcome:?}")
                    }
                    Ok(_) => {}
                    Err(error) => eprintln!("{error:#}"),
                }
            }
            Ok(Err(error)) => return Err(error.into()),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        client.poll(Duration::from_millis(1))?;
    }
}

#[derive(Default)]
struct HistoryNavigation {
    before: Option<HistoryPoint>,
    ended: bool,
    selection: Option<lyrel_client::HistorySelection>,
}

impl HistoryNavigation {
    fn command(&mut self, client: &mut Attached, line: &str, styled: bool) -> bool {
        let search = line.strip_prefix("/search ");
        if line != "/history" && line != "/select" && search.is_none() {
            return false;
        }
        let Attached::Push(push) = client else {
            return unsupported_history(line);
        };
        if !push.supports_logical_history() {
            return unsupported_history(line);
        }
        let terminal = push.screen().unwrap().terminal;
        let result = if line == "/history" {
            self.page(push, terminal, styled)
        } else if let Some(text) = search {
            push.find_history(terminal, text).map(|selection| {
                self.selection = selection;
                if let Some(hit) = selection {
                    println!(
                        "History match {:?}..{:?}. Use /select to read it.",
                        hit.first, hit.end
                    );
                } else {
                    eprintln!("No match in readable terminal history");
                }
            })
        } else if let Some(hit) = self.selection {
            push.history_selection_text(hit)
                .map(|text| println!("{text}"))
        } else {
            eprintln!("Use /search TEXT to select a history match");
            Ok(())
        };
        if let Err(error) = result {
            eprintln!("{error:#}");
        }
        true
    }

    fn page(&mut self, client: &mut PushClient, terminal: Terminal, styled: bool) -> Result<()> {
        if self.ended {
            eprintln!("End of terminal history");
            return Ok(());
        }
        let page = client.history_page(HistoryRequest {
            terminal,
            before: self.before,
            rows: 32,
            bytes: HISTORY_BYTES,
        })?;
        if let Some(gap) = page.truncated {
            eprintln!(
                "History quota removed {:?}..{:?}. Earliest readable {:?}",
                gap.first, gap.end, page.earliest
            );
        }
        self.before = page.next;
        self.ended = page.next.is_none();
        for item in page.items {
            match item {
                HistoryItem::Row(row) => print!(
                    "{}",
                    render(
                        &[lyrel_wire::terminal::Row {
                            index: 0,
                            anchor: row.start.anchor,
                            wrapped: row.wrapped,
                            runs: row.runs
                        }],
                        styled
                    )
                ),
                HistoryItem::Gap(gap) => eprintln!(
                    "History unavailable {:?}..{:?} ({:?})",
                    gap.first, gap.end, gap.reason
                ),
            }
        }
        Ok(())
    }
}

fn unsupported_history(line: &str) -> bool {
    if line == "/history" {
        return false;
    }
    eprintln!("This Runtime does not support logical history search");
    true
}

fn attached_save(client: &mut Attached, request: &str) -> Result<()> {
    let Attached::Push(client) = client else {
        bail!("Streamed save requires a v2 endpoint");
    };
    let [id, baseline, draft, path]: [String; 4] =
        serde_json::from_str(request).context(STREAMED_SAVE)?;
    let id = id.parse()?;
    let baseline = match baseline.as_str() {
        "--overwrite" => Baseline::Overwrite,
        "--missing" => Baseline::Missing,
        path => Baseline::Version(Version::of(&std::fs::read(path)?)),
    };
    let mut source = std::fs::File::open(draft)?;
    let mut bytes = Vec::new();
    use std::io::{Read, Seek};
    (&mut source)
        .take(lyrel_wire::push::MAX_STREAMED_FILE as u64 + 1)
        .read_to_end(&mut bytes)?;
    let version = Version::of(&bytes);
    source.rewind()?;
    client.start_save(
        id,
        Target {
            host: Host::Runtime,
            path,
        },
        baseline,
        version,
        source,
    )
}
