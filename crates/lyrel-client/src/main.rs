use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use lyrel_client::{Client, render};
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Size, Terminal};

const DEFAULT_SIZE: Size = Size { cols: 80, rows: 24 };
const USAGE: &str = "Usage: lyrel-client STATE_DIR list | open PROGRAM [ARG ...] | open-with-disk-history PROGRAM [ARG ...] | attach TERMINAL_JSON | handover | handover-accept ISSUE_JSON [...] | handover-cancel | shutdown\nIn an attached window: /take, /resize COLS ROWS, /history, /interrupt, /close, /quit";

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let state = args.next().context(USAGE)?;
    if matches!(state.as_str(), "-h" | "--help") {
        println!("{USAGE}");
        return Ok(());
    }
    let mut client = Client::connect(Path::new(&state))?;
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
        Some("handover") => show(client.request(ClientRequest::Handover)?)?,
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

fn show(response: ClientResponse) -> Result<()> {
    match response {
        ClientResponse::Opened(terminal) => println!("{}", serde_json::to_string(&terminal)?),
        ClientResponse::Listed(terminals) => {
            for terminal in terminals {
                println!("{}", serde_json::to_string(&terminal)?);
            }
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
