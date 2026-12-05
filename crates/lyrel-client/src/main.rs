use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use lyrel_client::{Client, render};
use lyrel_wire::file::{self, BEST_EFFORT, Baseline, Host, Reply, Target, Version};
use lyrel_wire::terminal::{
    ClientRequest, ClientResponse, Launch, ManagedSsh, Size, SshHost, Terminal,
};

const DEFAULT_SIZE: Size = Size { cols: 80, rows: 24 };
const USAGE: &str = "Usage: lyrel-client STATE_DIR list | open PROGRAM [ARG ...] | open-with-disk-history PROGRAM [ARG ...] | open-ssh HOST PORT USER IDENTITY KNOWN_HOSTS [PROGRAM ...] | attach TERMINAL_JSON | handover | handover-accept ISSUE_JSON [...] | handover-cancel | draining | disconnect-draining TERMINAL_JSON ... | shutdown\n       lyrel-client managed LOCAL_RUNTIME HOST PORT USER IDENTITY KNOWN_HOSTS REMOTE_RUNTIME REMOTE_STATE COMMAND\nIn an attached window: /take, /resize COLS ROWS, /history, /interrupt, /close, /quit";
const FILE_USAGE: &str = "  sftp-policy HOST PORT USER IDENTITY KNOWN_HOSTS on|off\n  file-read TARGET\n  file-save OP_ID BASELINE DRAFT_FILE TARGET\n  file-reconcile OP_ID TARGET\n  file-confirm OP_ID\n  TARGET: runtime REMOTE_PATH | sftp HOST PORT USER IDENTITY KNOWN_HOSTS REMOTE_PATH\n  BASELINE: path to the originally read file, --missing (Save As), or --overwrite (explicit overwrite)";

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let state = args.next().context(USAGE)?;
    if matches!(state.as_str(), "-h" | "--help") {
        println!("{USAGE}");
        println!("{FILE_USAGE}");
        return Ok(());
    }
    let mut client = if state == "managed" {
        let runtime = args.next().context(USAGE)?;
        let spec = ManagedSsh {
            host: ssh_host(&mut args)?,
            runtime: args.next().context(USAGE)?,
            state: args.next().context(USAGE)?,
        };
        Client::connect_managed(Path::new(&runtime), &spec)?
    } else {
        Client::connect(Path::new(&state))?
    };
    let action = args.next();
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
        Some("attach") => {
            let terminal = serde_json::from_str::<Terminal>(
                &args
                    .next()
                    .context("missing TERMINAL_JSON from list or open")?,
            )?;
            client.attach(terminal, DEFAULT_SIZE)?;
            attach(client)?;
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

fn attach(mut client: Client) -> Result<()> {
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
        }
        match input.recv_timeout(Duration::from_millis(32)) {
            Ok(Ok(line)) => {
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
        client.update()?;
    }
}
