use anyhow::Result;
use serde_json::Value;

use crate::address::Context;
use crate::backend::Backend;
use crate::cli::{Cli, Command};

mod agents;
mod api;
mod block;
mod capture;
mod cp;
mod diagnostics;
#[cfg(test)]
mod dispatch_tests;
mod execution;
mod forward;
mod inbox;
mod launch;
mod layout;
mod legacy;
mod mcp;
mod pane;
mod plugin;
mod preview;
mod send;
mod server;
mod shot;
mod skill;
mod tab;
mod target;
#[cfg(test)]
mod test_support;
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

pub fn execute(cli: Cli, ctx: &Context, backend: &mut dyn Backend) -> Result<Outcome> {
    let json_mode = cli.json;
    let machine = cli.machine.clone();
    let runtime_dir = cli.runtime_dir.clone();
    let command_ctx = ctx.for_machine(machine.as_deref());
    match cli.command {
        None => launch::execute(cli.path, machine.as_deref(), backend),
        Some(Command::Ls) => workspace::ws_ls(backend),
        Some(Command::Legacy(args)) => legacy::execute(args, machine.as_deref()),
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
        Some(Command::Ws(cmd)) => workspace::execute(cmd, &command_ctx, backend),
        Some(Command::New { path, open }) => {
            workspace::new_workspace(path, open, machine.as_deref(), backend)
        }
        Some(Command::Run(args)) => execution::run(
            args,
            json_mode,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
            backend,
        ),
        Some(Command::Split(args)) => pane::pane_split(args, &command_ctx, backend),
        Some(Command::Pane(cmd)) => pane::execute(cmd, &command_ctx, backend),
        Some(Command::Send(args)) => send::send(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
            backend,
        ),
        Some(Command::Exec(args)) => execution::exec(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
            backend,
        ),
        Some(Command::Capture(args)) => capture::capture(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
            backend,
        ),
        Some(Command::Preview(args)) => preview::preview(args, &command_ctx, backend),
        Some(Command::Procs { target }) => capture::procs(target.as_deref(), &command_ctx, backend),
        Some(Command::Tab(cmd)) => tab::execute(cmd, &command_ctx, backend),
        Some(Command::Worktree(cmd)) => {
            worktree::execute(cmd, machine.as_deref(), &command_ctx, backend)
        }
        Some(Command::Events) => server::events(json_mode, backend),
        Some(Command::Agents) => agents::agents(
            runtime_dir.as_deref(),
            machine.as_deref(),
            ctx.config_dir.as_deref(),
            backend,
        ),
        Some(Command::Wait(args)) => wait::wait(
            args,
            runtime_dir.as_deref(),
            machine.as_deref(),
            &command_ctx,
            backend,
        ),
        Some(Command::Status) => server::status(backend),
        Some(Command::Server(cmd)) => server::execute(cmd, machine.as_deref(), backend),
        Some(Command::Skill(cmd)) => skill::execute(cmd, backend),
        Some(Command::Cp(args)) => cp::cp(args, machine.as_deref(), backend),
        Some(Command::Forward(cmd)) => forward::execute(cmd, &command_ctx, backend),
        Some(Command::Machine(cmd)) => server::machine(cmd, backend),
        Some(Command::Doctor) => diagnostics::doctor(ctx, machine.as_deref(), backend),
    }
}
