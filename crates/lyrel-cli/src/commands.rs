use anyhow::Result;
use serde_json::Value;

use crate::address::Context;
use crate::cli::{Cli, Command};

mod agents;
mod api;
mod block;
mod capture;
mod cp;
mod diagnostics;
mod execution;
mod forward;
mod inbox;
mod launch;
mod layout;
mod mcp;
mod pane;
mod plugin;
mod preview;
mod runtime;
mod send;
mod shot;
mod skill;
mod tab;
mod wait;
mod workspace;
mod worktree;

#[derive(Debug)]
pub struct Report {
    pub human: String,
    pub json: Value,
}

#[derive(Debug)]
pub enum Outcome {
    Report(Report),
    /// A verb that stands in for a child process: the code is the CLI's own
    /// exit status. The report comes too, so `--json` still answers here.
    Exit(i32, Report),
}

fn report(human: impl Into<String>, json: Value) -> Result<Outcome> {
    Ok(Outcome::Report(Report {
        human: human.into(),
        json,
    }))
}

pub fn execute(cli: Cli, ctx: &Context) -> Result<Outcome> {
    let json_mode = cli.json;
    let machine = cli.machine.clone();
    let runtime_dir = cli.runtime_dir.clone();
    let command_ctx = ctx.for_machine(machine.as_deref());
    match cli.command {
        None => launch::execute(
            cli.path,
            runtime_dir.as_deref(),
            machine.as_deref(),
            ctx.config_dir.as_deref(),
        ),
        Some(Command::Ls) => workspace::ws_ls(
            runtime_dir.as_deref(),
            machine.as_deref(),
            ctx.config_dir.as_deref(),
        ),
        Some(Command::Api(args)) => api::execute(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            ctx.config_dir.as_deref(),
        ),
        Some(Command::Mcp(args)) => mcp::execute(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            ctx.config_dir.as_deref(),
        ),
        Some(Command::Inbox(args)) => inbox::execute(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            ctx.config_dir.as_deref(),
        ),
        Some(Command::Block(args)) => block::execute(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            ctx.config_dir.as_deref(),
        ),
        Some(Command::Layout(args)) => layout::execute(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            ctx.config_dir.as_deref(),
        ),
        Some(Command::Plugin(args)) => plugin::execute(args),
        Some(Command::Shot(args)) => shot::execute(args),
        Some(Command::Ws(cmd)) => workspace::execute(
            cmd,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
        ),
        Some(Command::New { path, open }) => workspace::new_workspace(
            path,
            open,
            runtime_dir.as_deref(),
            machine.as_deref(),
            ctx.config_dir.as_deref(),
        ),
        Some(Command::Run(args)) => execution::run(
            args,
            json_mode,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
        ),
        Some(Command::Split(args)) => pane::pane_split(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
        ),
        Some(Command::Pane(cmd)) => pane::execute(
            cmd,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
        ),
        Some(Command::Send(args)) => send::send(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
        ),
        Some(Command::Exec(args)) => execution::exec(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
        ),
        Some(Command::Capture(args)) => capture::capture(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
        ),
        Some(Command::Preview(args)) => preview::preview(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
        ),
        Some(Command::Procs { target }) => capture::procs(
            target.as_deref(),
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
        ),
        Some(Command::Tab(cmd)) => tab::execute(
            cmd,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
        ),
        Some(Command::Worktree(cmd)) => worktree::execute(
            cmd,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
        ),
        Some(Command::Events) => runtime::events(
            json_mode,
            runtime_dir.as_deref(),
            machine.as_deref(),
            ctx.config_dir.as_deref(),
        ),
        Some(Command::Agents { all }) => agents::agents(
            all,
            runtime_dir.as_deref(),
            machine.as_deref(),
            ctx.config_dir.as_deref(),
        ),
        Some(Command::Wait(args)) => wait::wait(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
        ),
        Some(Command::Status) => runtime::status(
            runtime_dir.as_deref(),
            machine.as_deref(),
            ctx.config_dir.as_deref(),
        ),
        Some(Command::Runtime(cmd) | Command::Server(cmd)) => runtime::execute(
            cmd,
            runtime_dir.as_deref(),
            machine.as_deref(),
            ctx.config_dir.as_deref(),
        ),
        Some(Command::Skill(cmd)) => skill::execute(
            cmd,
            runtime_dir.as_deref(),
            machine.as_deref(),
            ctx.config_dir.as_deref(),
        ),
        Some(Command::Cp(args)) => cp::cp(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            ctx.config_dir.as_deref(),
        ),
        Some(Command::Forward(cmd)) => forward::execute(
            cmd,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
        ),
        Some(Command::Machine(cmd)) => {
            runtime::machine(cmd, runtime_dir.as_deref(), ctx.config_dir.as_deref())
        }
        Some(Command::Doctor) => {
            diagnostics::doctor(ctx, runtime_dir.as_deref(), machine.as_deref())
        }
    }
}
