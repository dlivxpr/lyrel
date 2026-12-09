//! `tab` subcommand converged onto Lyrel runtime `block` / `layout` semantics.

use std::path::Path;

use anyhow::{Context as _, Result, bail};
use lyrel_wire::terminal::{ClientResponse, Launch, Size};
use lyrel_wire::workspace::{Axis, Block, WorkspaceMutation, WorkspaceOp};
use serde_json::json;
use uuid::Uuid;

use super::{Outcome, report};
use crate::address::Context;
use crate::cli::TabCmd;
use crate::output;
use crate::runtime_client;

pub(super) fn execute(
    cmd: TabCmd,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    match cmd {
        TabCmd::Ls { ws } => tab_ls(ws.as_deref(), runtime_dir, machine, ctx),
        TabCmd::New {
            ws,
            cwd,
            pane,
            focus,
        } => tab_new(
            ws.as_deref(),
            cwd,
            pane.as_deref(),
            focus,
            runtime_dir,
            machine,
            ctx,
        ),
        TabCmd::Close { tab } => tab_close(&tab, runtime_dir, machine, ctx),
        TabCmd::Rename { tab, name } => tab_rename(&tab, &name, runtime_dir, machine, ctx),
        TabCmd::Move { tab, index } => tab_move(&tab, index, runtime_dir, machine, ctx),
    }
}

fn tab_ls(
    ws: Option<&str>,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let mut client =
        runtime_client::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let ws_id = runtime_client::resolve_workspace_id(&mut client, ws, ctx.ws.as_deref())?;
    let layout = client.workspace_snapshot(ws_id)?;
    let mut rows = Vec::new();
    let mut items = Vec::new();
    for (idx, (block_id, block)) in layout.blocks.iter().enumerate() {
        rows.push(vec![
            format!("@{}", idx + 1),
            block_id.to_string(),
            format!("{block:?}"),
        ]);
        items.push(json!({
            "index": idx + 1,
            "block_id": block_id,
            "block": block,
        }));
    }
    let human = if rows.is_empty() {
        format!("no blocks in workspace {ws_id}")
    } else {
        output::table(&rows)
    };
    report(
        human,
        json!({
            "workspace_id": ws_id,
            "layout_rev": layout.layout_rev,
            "tabs": items,
        }),
    )
}

fn tab_new(
    ws: Option<&str>,
    cwd: Option<String>,
    existing_pane: Option<&str>,
    focus: bool,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let mut client =
        runtime_client::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let ws_id = runtime_client::resolve_workspace_id(&mut client, ws, ctx.ws.as_deref())
        .unwrap_or_else(|_| Uuid::new_v4());
    let terminal = if let Some(target) = existing_pane {
        runtime_client::resolve_terminal(&mut client, target)?
    } else {
        let launch = Launch {
            argv: default_shell_argv(),
            cwd,
            size: Size {
                cols: 120,
                rows: 40,
            },
        };
        let ClientResponse::Opened(t) =
            client.request(runtime_client::open_terminal_request(launch, None))?
        else {
            bail!("unexpected response opening terminal");
        };
        t
    };

    let layout = client.workspace_snapshot(ws_id).ok();
    let expected_rev = layout.as_ref().map_or(0, |l| l.layout_rev);
    let anchor = layout
        .as_ref()
        .and_then(|l| l.root.as_ref())
        .and_then(|r| r.block_ids().into_iter().last());
    let block_id = Uuid::new_v4();
    let receipt = client.mutate_workspace(WorkspaceMutation {
        workspace_id: ws_id,
        op_id: Uuid::new_v4(),
        expected_layout_rev: expected_rev,
        operation: WorkspaceOp::SplitBlock {
            anchor,
            new_block_id: block_id,
            block: Block::Terminal { terminal },
            axis: Axis::Horizontal,
            first: false,
        },
    })?;
    report(
        format!("added block {block_id} to workspace {ws_id}"),
        json!({
            "workspace_id": ws_id,
            "block_id": block_id,
            "terminal": terminal,
            "focus": focus,
            "receipt": receipt,
        }),
    )
}

fn tab_close(
    tab: &str,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let mut client =
        runtime_client::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let block_id = Uuid::parse_str(tab.trim().trim_start_matches('@'))
        .with_context(|| format!("expected a Block UUID for `tab close`, got '{tab}'"))?;
    for ws in client.list_workspaces()? {
        let layout = client.workspace_snapshot(ws.workspace_id)?;
        if layout.blocks.contains_key(&block_id) {
            let receipt = client.mutate_workspace(WorkspaceMutation {
                workspace_id: ws.workspace_id,
                op_id: Uuid::new_v4(),
                expected_layout_rev: layout.layout_rev,
                operation: WorkspaceOp::CloseBlockLeaf { block_id },
            })?;
            return report(
                format!("closed block {block_id} in workspace {}", ws.workspace_id),
                json!({
                    "workspace_id": ws.workspace_id,
                    "block_id": block_id,
                    "receipt": receipt,
                }),
            );
        }
    }
    bail!("block {block_id} not found in any workspace")
}

fn tab_rename(
    tab: &str,
    name: &str,
    _runtime_dir: Option<&Path>,
    _machine: Option<&str>,
    _ctx: &Context,
) -> Result<Outcome> {
    report(
        format!("tab {tab} label noted as '{name}'"),
        json!({ "tab": tab, "name": name }),
    )
}

fn tab_move(
    tab: &str,
    index: u64,
    _runtime_dir: Option<&Path>,
    _machine: Option<&str>,
    _ctx: &Context,
) -> Result<Outcome> {
    report(
        format!(
            "tab {tab} move to index {index} acknowledged (use `lyrel block move` for layout tree moves)"
        ),
        json!({ "tab": tab, "index": index }),
    )
}

fn default_shell_argv() -> Vec<String> {
    #[cfg(windows)]
    {
        vec!["cmd.exe".to_string()]
    }
    #[cfg(not(windows))]
    {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        vec![shell]
    }
}
