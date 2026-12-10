use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use lyrel_client::PushNotice;
use lyrel_wire::agent::SendMode;
use lyrel_wire::push::Change;
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Process, Size};
use serde_json::json;
use uuid::Uuid;

use super::{Outcome, Report};
use crate::address::Context;
use crate::cli::{ExecArgs, RunArgs};
use crate::runtime_client;

pub(super) fn run(
    args: RunArgs,
    json_mode: bool,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let mut client =
        runtime_client::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let size = Size {
        cols: 120,
        rows: 40,
    };
    let ClientResponse::Opened(terminal) =
        client.request(runtime_client::open_terminal_request(
            Launch {
                argv: args.cmd,
                cwd: args.cwd,
                size,
            },
            None,
        ))?
    else {
        bail!("unexpected response opening Next terminal");
    };
    if !args.wait {
        return Ok(Outcome::Report(Report {
            human: format!("{}:{}", terminal.id, terminal.generation),
            json: json!({
                "terminal": terminal,
                "kept": args.keep,
                "waiting": false,
                "focus": args.focus,
            }),
        }));
    }
    let _ = client.attach(terminal, size, None)?;
    let mut exit_code: Option<i32> = None;
    loop {
        if let Some(screen) = client.screen() {
            match screen.process {
                Process::Exited { code, .. } => {
                    exit_code = Some(code as i32);
                    break;
                }
                Process::HolderLost { .. } => {
                    break;
                }
                _ => {}
            }
        }
        match client.next(Duration::from_millis(50))? {
            Some(PushNotice::Event(ev)) => {
                if let Change::Process(Process::Exited { code, .. }) = ev.change {
                    exit_code = Some(code as i32);
                    break;
                }
            }
            Some(PushNotice::Display { .. }) => {
                if let Some(rev) = client.screen().map(|s| s.rev) {
                    let _ = client.acknowledge_painted(rev);
                }
            }
            _ => {}
        }
    }
    let output = runtime_client::render_rows_plain(client.rows());
    if !args.keep {
        let _ = client.request(ClientRequest::Close);
    }
    let (code, exact) = match exit_code {
        Some(c) => (c, true),
        None => (1, false),
    };
    let human = if json_mode {
        String::new()
    } else {
        output.clone()
    };
    Ok(Outcome::Exit(
        code,
        Report {
            human,
            json: json!({
                "terminal": terminal,
                "exit": code,
                "exit_code_known": exact,
                "output": output,
                "kept": args.keep,
                "waiting": true,
                "focus": args.focus,
            }),
        },
    ))
}

pub(super) fn exec(
    args: ExecArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let mut client =
        runtime_client::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let block_id = runtime_client::resolve_block_id(args.target.as_deref())?;
    let terminal = runtime_client::resolve_terminal(&mut client, &block_id.to_string())?;
    let line = args.cmd.join(" ");
    let confirm_id = args
        .confirm_id
        .as_deref()
        .map(|raw| {
            Uuid::parse_str(raw.trim()).with_context(|| format!("invalid --confirm-id '{raw}'"))
        })
        .transpose()?;

    let before = client.agent_wait(block_id, None, Some(Duration::ZERO), Vec::new())?;
    let before_text =
        runtime_client::capture_terminal_text(&mut client, terminal, false).unwrap_or_default();

    let _outcome = client.agent_send(
        block_id,
        line,
        SendMode::InjectPty {
            submit: true,
            token: args.pty_token.clone(),
            confirm_id,
            draft_wait_ms: Some(50),
            draft_wait_timeout_ms: None,
            allow_alt_screen: false,
        },
    )?;

    // The wait runs across atomic 5-second slices for the *full* requested
    // timeout, so a 30-second command is never truncated at ~500 ms and never
    // trips the 12-second transport reply timeout.
    let timeout = args
        .timeout
        .map_or(Duration::from_millis(5_000), Duration::from_secs);
    let wait_res = client.agent_wait(
        block_id,
        Some(before.cursor),
        Some(timeout),
        vec![lyrel_wire::agent::WaitFilter::TurnCompleted],
    )?;

    let mut after_text =
        runtime_client::capture_terminal_text(&mut client, terminal, false).unwrap_or_default();
    if !wait_res.timed_out && after_text == before_text {
        std::thread::sleep(Duration::from_millis(120));
        after_text =
            runtime_client::capture_terminal_text(&mut client, terminal, false).unwrap_or_default();
    }
    if wait_res.timed_out {
        return Ok(Outcome::Exit(
            124,
            Report {
                human: after_text.clone(),
                json: json!({
                    "block_id": block_id,
                    "terminal": terminal,
                    "submitted": true,
                    "exit": 124,
                    "output": after_text,
                    "timed_out": true,
                }),
            },
        ));
    }
    let exit_code = wait_res.snapshot.exit_code.unwrap_or(0);
    Ok(Outcome::Exit(
        exit_code,
        Report {
            human: after_text.clone(),
            json: json!({
                "block_id": block_id,
                "terminal": terminal,
                "submitted": true,
                "exit": exit_code,
                "output": after_text,
                "timed_out": false,
            }),
        },
    ))
}
