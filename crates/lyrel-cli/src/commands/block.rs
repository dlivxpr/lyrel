use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use lyrel_wire::agent::PtyTokenScope;
use lyrel_wire::workspace::{Axis, Block, UnknownBlock, WorkspaceMutation, WorkspaceOp};
use serde_json::json;
use uuid::Uuid;

use super::{Outcome, report};
use crate::cli::{BlockArgs, BlockCmd, PtyTokenCmd};
use crate::runtime_client;

pub(super) fn execute(
    args: BlockArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = runtime_client::connect_required(runtime_dir, machine, config_dir)?;
    match args.command {
        BlockCmd::List { ws } => {
            if let Some(ws_str) = ws {
                let ws_id = Uuid::parse_str(ws_str.trim())
                    .with_context(|| format!("invalid workspace UUID '{ws_str}'"))?;
                let layout = client.workspace_snapshot(ws_id)?;
                let mut human = format!(
                    "Workspace {} (rev {}, {} blocks)\n",
                    layout.workspace_id,
                    layout.layout_rev,
                    layout.blocks.len()
                );
                for (id, block) in &layout.blocks {
                    writeln!(human, "  {id}  {block:?}")?;
                }
                report(human, serde_json::to_value(&layout)?)
            } else {
                let workspaces = client.list_workspaces()?;
                let mut human = String::new();
                for ws in &workspaces {
                    writeln!(
                        human,
                        "{}  host={}  rev={}  blocks={}",
                        ws.workspace_id, ws.owner_host, ws.layout_rev, ws.block_count
                    )?;
                }
                report(human, json!({ "workspaces": workspaces }))
            }
        }
        BlockCmd::Split {
            workspace_id,
            anchor,
            block_id,
            op_id,
            expected_rev,
            horizontal,
            vertical,
            first,
            terminal,
            unknown_kind,
            unknown_payload,
        } => {
            let workspace_id = Uuid::parse_str(workspace_id.trim())
                .with_context(|| format!("invalid workspace UUID '{workspace_id}'"))?;
            let anchor = anchor
                .as_deref()
                .map(|s| {
                    Uuid::parse_str(s.trim()).with_context(|| format!("invalid anchor UUID '{s}'"))
                })
                .transpose()?;
            let new_block_id = match block_id {
                Some(s) => Uuid::parse_str(s.trim())
                    .with_context(|| format!("invalid block UUID '{s}'"))?,
                None => Uuid::new_v4(),
            };
            let op_id = match op_id {
                Some(s) => Uuid::parse_str(s.trim())
                    .with_context(|| format!("invalid op_id UUID '{s}'"))?,
                None => Uuid::new_v4(),
            };
            let expected_layout_rev = match expected_rev {
                Some(rev) => rev,
                None => client
                    .workspace_snapshot(workspace_id)
                    .map(|l| l.layout_rev)
                    .unwrap_or(0),
            };
            let axis = if vertical && !horizontal {
                Axis::Vertical
            } else {
                Axis::Horizontal
            };
            let block = if let Some(term_spec) = terminal {
                let terminal = runtime_client::parse_terminal_spec(&term_spec)?;
                Block::Terminal { terminal }
            } else {
                Block::Unknown(UnknownBlock {
                    kind: unknown_kind.unwrap_or_else(|| "lyrel.block".into()),
                    raw_payload: unknown_payload.unwrap_or_else(|| "{}".into()),
                })
            };
            let receipt = client.mutate_workspace(WorkspaceMutation {
                workspace_id,
                op_id,
                expected_layout_rev,
                operation: WorkspaceOp::SplitBlock {
                    anchor,
                    new_block_id,
                    block,
                    axis,
                    first,
                },
            })?;
            report(
                format!(
                    "split block {new_block_id} in workspace {workspace_id} (rev {}, op_id {})\n",
                    receipt.layout_rev, receipt.op_id
                ),
                serde_json::to_value(&receipt)?,
            )
        }
        BlockCmd::Move {
            workspace_id,
            block_id,
            anchor,
            op_id,
            expected_rev,
            horizontal,
            vertical,
            first,
        } => {
            let workspace_id = Uuid::parse_str(workspace_id.trim())?;
            let block_id = Uuid::parse_str(block_id.trim())?;
            let anchor = Uuid::parse_str(anchor.trim())?;
            let op_id = match op_id {
                Some(s) => Uuid::parse_str(s.trim())?,
                None => Uuid::new_v4(),
            };
            let expected_layout_rev = match expected_rev {
                Some(rev) => rev,
                None => client.workspace_snapshot(workspace_id)?.layout_rev,
            };
            let axis = if vertical && !horizontal {
                Axis::Vertical
            } else {
                Axis::Horizontal
            };
            let receipt = client.mutate_workspace(WorkspaceMutation {
                workspace_id,
                op_id,
                expected_layout_rev,
                operation: WorkspaceOp::MoveBlock {
                    block_id,
                    anchor,
                    axis,
                    first,
                },
            })?;
            report(
                format!(
                    "moved block {block_id} in workspace {workspace_id} (rev {}, op_id {})\n",
                    receipt.layout_rev, receipt.op_id
                ),
                serde_json::to_value(&receipt)?,
            )
        }
        BlockCmd::Close {
            workspace_id,
            block_id,
            op_id,
            expected_rev,
        } => {
            let workspace_id = Uuid::parse_str(workspace_id.trim())?;
            let block_id = Uuid::parse_str(block_id.trim())?;
            let op_id = match op_id {
                Some(s) => Uuid::parse_str(s.trim())?,
                None => Uuid::new_v4(),
            };
            let expected_layout_rev = match expected_rev {
                Some(rev) => rev,
                None => client.workspace_snapshot(workspace_id)?.layout_rev,
            };
            let receipt = client.mutate_workspace(WorkspaceMutation {
                workspace_id,
                op_id,
                expected_layout_rev,
                operation: WorkspaceOp::CloseBlockLeaf { block_id },
            })?;
            report(
                format!(
                    "closed block {block_id} in workspace {workspace_id} (rev {}, op_id {})\n",
                    receipt.layout_rev, receipt.op_id
                ),
                serde_json::to_value(&receipt)?,
            )
        }
        BlockCmd::PtyToken(cmd) => match cmd {
            PtyTokenCmd::Grant { block, ws, ttl } => {
                let scope = match (block, ws) {
                    (Some(b), None) => PtyTokenScope::Block {
                        block_id: Uuid::parse_str(b.trim())?,
                    },
                    (None, Some(w)) => PtyTokenScope::Workspace {
                        workspace_id: Uuid::parse_str(w.trim())?,
                    },
                    _ => bail!("specify exactly one of --block <BLOCK_ID> or --ws <WORKSPACE_ID>"),
                };
                let grant = client.grant_pty_token(scope, ttl)?;
                report(
                    format!(
                        "granted PTY token {} secret={}\n",
                        grant.token_id, grant.secret
                    ),
                    serde_json::to_value(&grant)?,
                )
            }
            PtyTokenCmd::Revoke { token_id } => {
                let token_id = Uuid::parse_str(token_id.trim())?;
                let revoked = client.revoke_pty_token(token_id)?;
                report(
                    format!("revoked={revoked}\n"),
                    json!({ "token_id": token_id, "revoked": revoked }),
                )
            }
        },
    }
}
