use std::fmt::Write as _;
use std::path::Path;

use anyhow::Result;
use lyrel_client::AgentListing;
use serde_json::json;

use super::{Outcome, report};
use crate::runtime_client;

pub(super) fn agents(
    all: bool,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = runtime_client::connect_required(runtime_dir, machine, config_dir)?;
    let listing = if all {
        AgentListing::IncludeClosed
    } else {
        AgentListing::Active
    };
    let snapshots = client.list_agents(listing)?;
    let mut human = String::new();
    if snapshots.is_empty() {
        human.push_str("no agents reporting status\n");
    } else {
        for snap in &snapshots {
            let _ = writeln!(
                human,
                "{}  state={:?}  task_gen={}  source={:?}  freshness={:?}  cursor={}",
                snap.block_id, snap.state, snap.task_gen, snap.source, snap.freshness, snap.cursor
            );
        }
    }
    report(human, json!({ "agents": snapshots }))
}
