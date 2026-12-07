//! `ws` / `ls` / `new` subcommands converged onto Next v4 `Workspaces` (`block` / `layout`).

use std::path::Path;

use anyhow::{Result, bail};
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Size};
use lyrel_wire::workspace::{Axis, Block, WorkspaceMutation, WorkspaceOp};
use serde_json::json;
use uuid::Uuid;

use super::{Outcome, report};
use crate::address::Context;
use crate::cli::WsCmd;
use crate::next;
use crate::output;

pub(super) fn execute(
    cmd: WsCmd,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let cfg = ctx.config_dir.as_deref();
    match cmd {
        WsCmd::Ls => ws_ls(runtime_dir, machine, cfg),
        WsCmd::Tree { ws } => ws_tree(ws.as_deref(), runtime_dir, machine, ctx),
        WsCmd::New { name } => ws_new(name, runtime_dir, machine, cfg),
        WsCmd::Rename { ws, name } => ws_rename(&ws, &name, runtime_dir, machine, cfg),
        WsCmd::Stop { ws } => ws_stop(&ws, runtime_dir, machine, cfg),
        WsCmd::Rm { ws } => ws_rm(&ws, runtime_dir, machine, cfg),
        WsCmd::Attach { ws } => ws_attach(&ws, runtime_dir, machine, cfg),
        WsCmd::Detach { ws } => ws_detach(&ws, runtime_dir, machine, cfg),
    }
}

pub(super) fn ws_ls(
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, config_dir)?;
    let workspaces = client.list_workspaces()?;
    let mut rows = Vec::with_capacity(workspaces.len());
    for ws in &workspaces {
        rows.push(vec![
            ws.workspace_id.to_string(),
            ws.owner_host.clone(),
            format!("rev={}", ws.layout_rev),
            format!("{} blocks", ws.block_count),
        ]);
    }
    let human = if rows.is_empty() {
        "no workspaces".to_string()
    } else {
        output::table(&rows)
    };
    report(human, json!({ "workspaces": workspaces }))
}

fn ws_tree(
    ws: Option<&str>,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let ws_id = next::resolve_workspace_id(&mut client, ws, ctx.ws.as_deref())?;
    let layout = client.workspace_snapshot(ws_id)?;
    let mut lines = vec![format!(
        "workspace {} (host={}, rev={})",
        layout.workspace_id, layout.owner_host, layout.layout_rev
    )];
    for (block_id, block) in &layout.blocks {
        lines.push(format!("  block {}  {:?}", block_id, block));
    }
    report(lines.join("\n"), serde_json::to_value(&layout)?)
}

fn ws_new(
    name: Option<String>,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, config_dir)?;
    let ws_id = Uuid::new_v4();
    let launch = Launch {
        argv: default_shell_argv(),
        cwd: None,
        size: Size {
            cols: 120,
            rows: 40,
        },
    };
    let ClientResponse::Opened(terminal) = client.request(ClientRequest::Open(launch))? else {
        bail!("unexpected response opening terminal for new workspace");
    };
    let block_id = Uuid::new_v4();
    let receipt = client.mutate_workspace(WorkspaceMutation {
        workspace_id: ws_id,
        op_id: Uuid::new_v4(),
        expected_layout_rev: 0,
        operation: WorkspaceOp::SplitBlock {
            anchor: None,
            new_block_id: block_id,
            block: Block::Terminal { terminal },
            axis: Axis::Horizontal,
            first: false,
        },
    })?;
    report(
        format!("created workspace {ws_id} (block {block_id})"),
        json!({
            "workspace_id": ws_id,
            "name": name,
            "block_id": block_id,
            "terminal": terminal,
            "receipt": receipt,
        }),
    )
}

pub(super) fn new_workspace(
    path: Option<String>,
    open: bool,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, config_dir)?;
    let ws_id = Uuid::new_v4();
    let cwd = path;
    let launch = Launch {
        argv: default_shell_argv(),
        cwd: cwd.clone(),
        size: Size {
            cols: 120,
            rows: 40,
        },
    };
    let ClientResponse::Opened(terminal) = client.request(ClientRequest::Open(launch))? else {
        bail!("unexpected response opening terminal for new workspace");
    };
    let block_id = Uuid::new_v4();
    let receipt = client.mutate_workspace(WorkspaceMutation {
        workspace_id: ws_id,
        op_id: Uuid::new_v4(),
        expected_layout_rev: 0,
        operation: WorkspaceOp::SplitBlock {
            anchor: None,
            new_block_id: block_id,
            block: Block::Terminal { terminal },
            axis: Axis::Horizontal,
            first: false,
        },
    })?;
    let opened_in_gui = if open {
        client
            .gui_open(cwd.clone(), Some(ws_id), machine.map(str::to_owned))
            .unwrap_or(false)
    } else {
        false
    };
    report(
        format!("created workspace {ws_id} (block {block_id})"),
        json!({
            "workspace_id": ws_id,
            "path": cwd,
            "block_id": block_id,
            "terminal": terminal,
            "opened": opened_in_gui,
            "receipt": receipt,
        }),
    )
}

fn ws_rename(
    ws: &str,
    name: &str,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, config_dir)?;
    let ws_id = next::resolve_workspace_id(&mut client, Some(ws), None)?;
    report(
        format!("workspace {ws_id} label noted as '{name}'"),
        json!({ "workspace_id": ws_id, "name": name }),
    )
}

fn ws_stop(
    ws: &str,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, config_dir)?;
    let ws_id = next::resolve_workspace_id(&mut client, Some(ws), None)?;
    let layout = client.workspace_snapshot(ws_id)?;
    let mut closed = 0usize;
    for block in layout.blocks.values() {
        if let Block::Terminal { terminal } = block
            && client
                .attach(
                    *terminal,
                    Size {
                        cols: 80,
                        rows: 24,
                    },
                    None,
                )
                .is_ok()
            && client.request(ClientRequest::Close).is_ok()
        {
            closed += 1;
        }
    }
    report(
        format!("stopped {closed} terminal(s) in workspace {ws_id}"),
        json!({ "workspace_id": ws_id, "stopped_terminals": closed }),
    )
}

fn ws_rm(
    ws: &str,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, config_dir)?;
    let ws_id = next::resolve_workspace_id(&mut client, Some(ws), None)?;
    let mut layout = client.workspace_snapshot(ws_id)?;
    let block_ids: Vec<Uuid> = layout.blocks.keys().copied().collect();
    for block_id in &block_ids {
        if let Some(Block::Terminal { terminal }) = layout.blocks.get(block_id) {
            if client
                .attach(
                    *terminal,
                    Size {
                        cols: 80,
                        rows: 24,
                    },
                    None,
                )
                .is_ok()
            {
                let _ = client.request(ClientRequest::Close);
            }
        }
        let receipt = client.mutate_workspace(WorkspaceMutation {
            workspace_id: ws_id,
            op_id: Uuid::new_v4(),
            expected_layout_rev: layout.layout_rev,
            operation: WorkspaceOp::CloseBlockLeaf {
                block_id: *block_id,
            },
        })?;
        layout.layout_rev = receipt.layout_rev;
    }
    report(
        format!("removed {} block(s) from workspace {ws_id}", block_ids.len()),
        json!({ "workspace_id": ws_id, "removed_blocks": block_ids }),
    )
}

fn ws_attach(
    ws: &str,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, config_dir)?;
    let ws_id = next::resolve_workspace_id(&mut client, Some(ws), None)?;
    let layout = client.subscribe_workspace(ws_id)?;
    report(
        format!(
            "attached to workspace {ws_id} (rev={}, blocks={})",
            layout.layout_rev,
            layout.blocks.len()
        ),
        json!({
            "workspace_id": ws_id,
            "layout_rev": layout.layout_rev,
            "blocks": layout.blocks.len(),
        }),
    )
}

fn ws_detach(
    ws: &str,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, config_dir)?;
    let ws_id = next::resolve_workspace_id(&mut client, Some(ws), None)?;
    client.unsubscribe_workspace(ws_id)?;
    report(
        format!("detached from workspace {ws_id}"),
        json!({ "workspace_id": ws_id, "detached": true }),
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
