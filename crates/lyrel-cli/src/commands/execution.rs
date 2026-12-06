use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use lyrel_client::PushNotice;
use lyrel_protocol::core::machine::PaneSeed;
use lyrel_protocol::core::session::WorkspaceId;
use lyrel_protocol::daemon::control::ControlRequest;
use lyrel_wire::agent::SendMode;
use lyrel_wire::push::Change;
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Process, Size};
use serde_json::json;
use uuid::Uuid;

use super::target::fetch_machine;
use super::{Outcome, Report};
use crate::address::{self, Context};
use crate::backend::{Backend, RunSpec};
use crate::cli::{ExecArgs, RunArgs};
use crate::exec::ExecEnd;
use crate::{next, resolve, screen};

const EXIT_CODE_UNKNOWN: &str = "the command exited but its real exit code could not be determined — exiting 1 as a \
     stand-in, not as the command's own code";

pub(super) fn run(
    args: RunArgs,
    json_mode: bool,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
    backend: &mut dyn Backend,
) -> Result<Outcome> {
    if let Some(mut client) = next::maybe_connect(runtime_dir, machine, ctx.config_dir.as_deref())?
    {
        return run_next_v3(args, json_mode, &mut client);
    }
    run_legacy(args, json_mode, ctx, backend)
}

fn run_next_v3(
    args: RunArgs,
    json_mode: bool,
    client: &mut lyrel_client::PushClient,
) -> Result<Outcome> {
    let size = Size {
        cols: 120,
        rows: 40,
    };
    let ClientResponse::Opened(terminal) = client.request(ClientRequest::Open(Launch {
        argv: args.cmd,
        cwd: args.cwd,
        size,
    }))?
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
    let output = next::render_rows_plain(client.rows());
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

fn run_legacy(
    args: RunArgs,
    json_mode: bool,
    ctx: &Context,
    backend: &mut dyn Backend,
) -> Result<Outcome> {
    let workspace = match args.ws.as_deref() {
        Some(explicit) => {
            let machine = fetch_machine(backend)?;
            Some(resolve::workspace(&machine, &address::parse_workspace(explicit))?.id)
        }
        None => ctx
            .ws
            .as_deref()
            .and_then(|v| v.parse::<WorkspaceId>().ok()),
    };
    if args.keep && workspace.is_none() {
        bail!(
            "`run --keep` keeps the pane alive, so it must be filed into a workspace — \
             pass --ws, or run inside a lyrel shell where $LYREL_WS names one"
        );
    }
    let pane = backend.run_spawn(RunSpec {
        workspace,
        cwd: args.cwd.clone(),
        command: args.cmd,
        keep: args.keep,
        stream_to_stderr: json_mode,
    })?;
    if args.keep {
        let workspace = workspace.expect("checked above: --keep requires a workspace");
        backend.control(ControlRequest::TabCreate {
            workspace,
            at: None,
            pane: PaneSeed {
                pane,
                cwd: args.cwd,
                ssh_spec: None,
                agent: None,
                shell: None,
            },
            tab: None,
            focus: args.focus,
        })?;
    }
    if !args.wait {
        backend.run_detach()?;
        return Ok(Outcome::Report(Report {
            human: format!("%{pane}"),
            json: json!({
                "pane": pane,
                "pane_id": format!("%{pane}"),
                "kept": args.keep,
                "waiting": false,
                "focus": args.focus,
            }),
        }));
    }
    let (code, exact) = match backend.run_wait()? {
        Some(code) => (code, true),
        None => {
            eprintln!("lyrel: {EXIT_CODE_UNKNOWN}");
            (1, false)
        }
    };
    // In `--json` mode child output went to stderr so stdout carries only this
    // JSON object; in human mode child output already went to stdout so `human`
    // stays empty. `exit_code_known` distinguishes a real 1 from the stand-in.
    Ok(Outcome::Exit(
        code,
        Report {
            human: String::new(),
            json: json!({
                "pane": pane,
                "pane_id": format!("%{pane}"),
                "exit": code,
                "exit_code_known": exact,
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
    backend: &mut dyn Backend,
) -> Result<Outcome> {
    if let Some(mut client) = next::maybe_connect(runtime_dir, machine, ctx.config_dir.as_deref())?
    {
        return exec_next_v3(args, &mut client);
    }
    exec_legacy(args, ctx, backend)
}

fn exec_next_v3(args: ExecArgs, client: &mut lyrel_client::PushClient) -> Result<Outcome> {
    let block_id = next::resolve_block_id(args.target.as_deref())?;
    let terminal = next::resolve_terminal(client, &block_id.to_string())?;
    let line = args.cmd.join(" ");
    let confirm_id = args
        .confirm_id
        .as_deref()
        .map(|raw| {
            Uuid::parse_str(raw.trim()).with_context(|| format!("invalid --confirm-id '{raw}'"))
        })
        .transpose()?;

    // Baseline cursor before submitting command line.
    let before = client.agent_wait(block_id, None, 0, Vec::new())?;
    let before_text = next::capture_terminal_text(client, terminal, false).unwrap_or_default();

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

    let timeout_ms = args.timeout.map_or(5_000, |s| s.saturating_mul(1000));
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let wait_res = client.agent_wait(
        block_id,
        Some(before.cursor),
        timeout_ms.min(500),
        vec![lyrel_wire::agent::WaitFilter::TurnCompleted],
    )?;

    // Capture fresh viewport text after command runs.
    let mut after_text = next::capture_terminal_text(client, terminal, false).unwrap_or_default();
    if after_text == before_text && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(120));
        after_text = next::capture_terminal_text(client, terminal, false).unwrap_or_default();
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
                "timed_out": wait_res.timed_out,
            }),
        },
    ))
}

fn exec_legacy(args: ExecArgs, ctx: &Context, backend: &mut dyn Backend) -> Result<Outcome> {
    let pane = address::pane_or_context(args.target.as_deref(), ctx)?;
    let line = args.cmd.join(" ");
    if line.trim().is_empty() {
        bail!("exec needs a command after `--`");
    }
    // The line is typed, so every byte of it goes through the shell's line
    // editor: a newline would submit half of it and a Tab would complete. One
    // line of printable text is the only thing that runs as written — the same
    // test the GUI applies before it types a line rather than pasting it.
    if line.chars().any(char::is_control) {
        bail!(
            "exec types one line at the shell's prompt, and this one holds a control \
             character (a newline, a tab, an escape) the line editor would act on — join \
             the commands with `;` or `&&`, or put them in a script and exec that"
        );
    }
    let mut wire = line.clone().into_bytes();
    wire.push(b'\r');
    let started = std::time::Instant::now();
    let run = backend.exec(pane, wire, args.timeout.map(Duration::from_secs))?;
    let elapsed_ms = started.elapsed().as_millis() as u64;

    // The caller's own pane is the one pane that can never be at a prompt
    // while this runs: its shell is busy running `lyrel exec`.
    let own = ctx
        .pane
        .as_deref()
        .and_then(|p| address::parse_pane(p).ok())
        == Some(pane);
    match run.end {
        ExecEnd::NoIntegration => bail!(
            "pane %{pane} has sent no shell-integration prompt marks, so nothing would say \
             when a command there ends — exec needs lyrel's shell integration loaded in the \
             pane's shell (`lyrel doctor`); without it, `send … --enter` and \
             `wait --until free` are the way"
        ),
        ExecEnd::Busy if own => bail!(
            "pane %{pane} is this shell, and it is busy running this very command — exec \
             into another pane"
        ),
        ExecEnd::Busy => bail!(
            "pane %{pane} is not at a shell prompt — something is already running there. \
             `lyrel wait %{pane} --until free` waits for it"
        ),
        _ => {}
    }

    let text = if args.raw {
        String::from_utf8_lossy(&run.output).into_owned()
    } else {
        screen::render(&[crate::backend::CaptureSegment {
            size: run.size,
            bytes: run.output.clone(),
        }])
    };
    if run.dropped > 0 {
        eprintln!(
            "lyrel: exec %{pane}: the first {} bytes of output were dropped to keep the rest \
             in memory — the pane's own scrollback may still hold them",
            run.dropped
        );
    }
    let (code, known, timed_out) = match run.end {
        ExecEnd::Finished {
            exit: Some(code),
            ran: true,
        } => (code, true, false),
        ExecEnd::Finished {
            exit: None,
            ran: true,
        } => {
            eprintln!("lyrel: {EXIT_CODE_UNKNOWN}");
            (1, false, false)
        }
        ExecEnd::Finished { ran: false, .. } => {
            eprintln!(
                "lyrel: pane %{pane}: the shell came back to its prompt without running the \
                 line — a syntax error, most likely; what it printed is the output"
            );
            (1, false, false)
        }
        ExecEnd::TimedOut { started: true } => {
            eprintln!(
                "lyrel: pane %{pane}: still running after {}s — timed out, and left running \
                 (`lyrel send %{pane} --key C-c` interrupts it)",
                args.timeout.unwrap_or_default()
            );
            (124, false, true)
        }
        ExecEnd::TimedOut { started: false } => {
            eprintln!(
                "lyrel: pane %{pane}: timed out after {}s, and the shell never started the \
                 line — it is most likely waiting on a continuation prompt (an unclosed \
                 quote or bracket); `lyrel send %{pane} --key C-c` abandons it",
                args.timeout.unwrap_or_default()
            );
            (124, false, true)
        }
        ExecEnd::PaneExited(_) => {
            eprintln!("lyrel: pane %{pane} exited before its shell came back to a prompt");
            (1, false, false)
        }
        ExecEnd::NoIntegration | ExecEnd::Busy => unreachable!("refused above"),
    };
    // `-q` keeps the exit code and drops the output, which is what the global
    // flag already does to any report.
    Ok(Outcome::Exit(
        code,
        Report {
            human: text.clone(),
            json: json!({
                "pane": pane,
                "command": line,
                "exit": code,
                "exit_code_known": known,
                "timed_out": timed_out,
                "pane_exited": matches!(run.end, ExecEnd::PaneExited(_)),
                "output": text,
                "bytes": run.output.len(),
                "elapsed_ms": elapsed_ms,
            }),
        },
    ))
}

#[cfg(test)]
mod tests;
