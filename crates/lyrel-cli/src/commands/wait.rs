use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail};
use lyrel_wire::agent::WaitFilter;

use super::{Outcome, Report, report};
use crate::address::Context;
use crate::cli::WaitArgs;
use crate::runtime_client;

pub(super) fn wait(
    args: WaitArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let mut client =
        runtime_client::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let block_id = runtime_client::resolve_block_id(args.target.as_deref())?;
    // No --timeout means wait indefinitely: the client loops across atomic
    // 5-second slices, so even a multi-hour wait never blocks the FIFO
    // CONTROL reply path past the transport timeout.
    let timeout = args.timeout.map(Duration::from_secs);
    let mut filters = Vec::new();
    for raw in &args.filter {
        filters.push(parse_wait_filter(raw)?);
    }
    let result = client.agent_wait(block_id, args.since_cursor, timeout, filters)?;
    let human = format!(
        "{}  state={:?}  task_gen={}  source={:?}  freshness={:?}  cursor={}  events={}\n",
        result.snapshot.block_id,
        result.snapshot.state,
        result.snapshot.task_gen,
        result.snapshot.source,
        result.snapshot.freshness,
        result.cursor,
        result.events.len()
    );
    let json_val = serde_json::to_value(&result)?;
    if result.timed_out {
        Ok(Outcome::Exit(
            124,
            Report {
                human,
                json: json_val,
            },
        ))
    } else {
        report(human, json_val)
    }
}

fn parse_wait_filter(raw: &str) -> Result<WaitFilter> {
    match raw.trim() {
        "any" => Ok(WaitFilter::Any),
        "process_exited" => Ok(WaitFilter::ProcessExited),
        "turn_completed" => Ok(WaitFilter::TurnCompleted),
        "block_closed" => Ok(WaitFilter::BlockClosed),
        "terminal_hibernated" => Ok(WaitFilter::TerminalHibernated),
        other => bail!(
            "unknown wait filter '{other}'; expected one of: any, process_exited, turn_completed, block_closed, terminal_hibernated"
        ),
    }
}
