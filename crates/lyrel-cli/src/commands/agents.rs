use std::fmt::Write as _;
use std::path::Path;

use anyhow::Result;
use serde_json::json;

use super::{Outcome, report};
use crate::next;

pub(super) fn agents(
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, config_dir)?;
    let snapshots = client.list_agents()?;
    let mut human = String::new();
    if snapshots.is_empty() {
        human.push_str("no agents reporting status\n");
    } else {
        for snap in &snapshots {
            let _ = writeln!(
                human,
                "{}  state={:?}  task_gen={}  source={:?}  freshness={:?}  cursor={}",
                snap.block_id,
                snap.state,
                snap.task_gen,
                snap.source,
                snap.freshness,
                snap.cursor
            );
        }
    }
    report(human, json!({ "agents": snapshots }))
}
