//! `pane` / `split` subcommands converged onto Next v4 `block` / `layout` semantics.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Result, bail};
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Size};
use lyrel_wire::workspace::{Axis, Block, WorkspaceMutation, WorkspaceOp};
use serde_json::json;
use uuid::Uuid;

use super::{Outcome, report};
use crate::address::Context;
use crate::cli::{PaneCmd, SplitArgs};
use crate::next;
use crate::output;

pub(super) fn execute(
    cmd: PaneCmd,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    match cmd {
        PaneCmd::Ls { ws, all } => pane_ls(ws.as_deref(), all, runtime_dir, machine, ctx),
        PaneCmd::Split(args) => pane_split(args, runtime_dir, machine, ctx),
        PaneCmd::Close { targets, orphans } => {
            pane_close(targets, orphans, runtime_dir, machine, ctx)
        }
    }
}

fn pane_ls(
    ws: Option<&str>,
    all: bool,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    if all {
        let terminals = match client.request(ClientRequest::List)? {
            ClientResponse::Listed(list) => list,
            _ => Vec::new(),
        };
        let mut rows = Vec::with_capacity(terminals.len());
        for t in &terminals {
            rows.push(vec![t.id.to_string(), t.generation.to_string()]);
        }
        let human = if rows.is_empty() {
            "no active terminals".to_string()
        } else {
            output::table(&rows)
        };
        return report(human, json!({ "panes": terminals }));
    }

    let ws_ids = if ws.is_some() || ctx.ws.is_some() {
        vec![next::resolve_workspace_id(
            &mut client,
            ws,
            ctx.ws.as_deref(),
        )?]
    } else {
        client
            .list_workspaces()?
            .into_iter()
            .map(|w| w.workspace_id)
            .collect()
    };

    let mut rows = Vec::new();
    let mut entries = Vec::new();
    for ws_id in ws_ids {
        let layout = client.workspace_snapshot(ws_id)?;
        for (block_id, block) in &layout.blocks {
            if let Block::Terminal { terminal } = block {
                rows.push(vec![
                    block_id.to_string(),
                    ws_id.to_string(),
                    format!("{}:{}", terminal.id, terminal.generation),
                ]);
                entries.push(json!({
                    "block_id": block_id,
                    "workspace_id": ws_id,
                    "terminal": terminal,
                }));
            }
        }
    }
    let human = if rows.is_empty() {
        "no terminal blocks".to_string()
    } else {
        output::table(&rows)
    };
    report(human, json!({ "panes": entries }))
}

pub(super) fn pane_split(
    args: SplitArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let anchor = args
        .target
        .as_deref()
        .and_then(|s| Uuid::parse_str(s.trim().trim_start_matches('%')).ok())
        .or_else(|| next::resolve_block_id(None).ok());

    let (ws_id, expected_rev) = if let Some(anchor_id) = anchor {
        let mut found = None;
        for ws in client.list_workspaces()? {
            let layout = client.workspace_snapshot(ws.workspace_id)?;
            if layout.blocks.contains_key(&anchor_id) {
                found = Some((ws.workspace_id, layout.layout_rev));
                break;
            }
        }
        match found {
            Some(pair) => pair,
            None => bail!("anchor block {anchor_id} not found in any workspace"),
        }
    } else {
        let ws_id = next::resolve_workspace_id(&mut client, None, ctx.ws.as_deref())
            .unwrap_or_else(|_| Uuid::new_v4());
        let rev = client
            .workspace_snapshot(ws_id)
            .map(|l| l.layout_rev)
            .unwrap_or(0);
        (ws_id, rev)
    };

    let launch = Launch {
        argv: default_shell_argv(),
        cwd: None,
        size: Size {
            cols: 120,
            rows: 40,
        },
    };
    let ClientResponse::Opened(terminal) = client.request(ClientRequest::Open(launch))? else {
        bail!("unexpected response opening terminal for split");
    };
    let axis = if args.vertical {
        Axis::Vertical
    } else {
        Axis::Horizontal
    };
    let new_block_id = Uuid::new_v4();
    let receipt = client.mutate_workspace(WorkspaceMutation {
        workspace_id: ws_id,
        op_id: Uuid::new_v4(),
        expected_layout_rev: expected_rev,
        operation: WorkspaceOp::SplitBlock {
            anchor,
            new_block_id,
            block: Block::Terminal { terminal },
            axis,
            first: false,
        },
    })?;
    report(
        format!("split workspace {ws_id} with new block {new_block_id}"),
        json!({
            "workspace_id": ws_id,
            "block_id": new_block_id,
            "anchor": anchor,
            "axis": if args.vertical { "vertical" } else { "horizontal" },
            "terminal": terminal,
            "receipt": receipt,
        }),
    )
}

fn pane_close(
    targets: Vec<String>,
    orphans: bool,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    if orphans {
        let mut referenced = HashSet::new();
        for ws in client.list_workspaces()? {
            if let Ok(layout) = client.workspace_snapshot(ws.workspace_id) {
                for block in layout.blocks.values() {
                    if let Block::Terminal { terminal } = block {
                        referenced.insert(terminal.id);
                    }
                }
            }
        }
        let terminals = match client.request(ClientRequest::List)? {
            ClientResponse::Listed(list) => list,
            _ => Vec::new(),
        };
        let mut closed = Vec::new();
        for term in terminals {
            if !referenced.contains(&term.id) {
                if client
                    .attach(
                        term,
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
                closed.push(term);
            }
        }
        return report(
            format!("closed {} orphan terminal(s)", closed.len()),
            json!({ "closed": closed }),
        );
    }

    let targets = if targets.is_empty() {
        vec![next::resolve_block_id(None)?.to_string()]
    } else {
        targets
    };
    let mut closed_ids = Vec::new();
    for raw in &targets {
        let trimmed = raw.trim().trim_start_matches('%');
        if let Ok(block_id) = Uuid::parse_str(trimmed) {
            for ws in client.list_workspaces()? {
                let layout = client.workspace_snapshot(ws.workspace_id)?;
                if let Some(block) = layout.blocks.get(&block_id) {
                    if let Block::Terminal { terminal } = block {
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
                    let _ = client.mutate_workspace(WorkspaceMutation {
                        workspace_id: ws.workspace_id,
                        op_id: Uuid::new_v4(),
                        expected_layout_rev: layout.layout_rev,
                        operation: WorkspaceOp::CloseBlockLeaf { block_id },
                    })?;
                    closed_ids.push(block_id.to_string());
                    break;
                }
            }
        } else if let Ok(terminal) = next::resolve_terminal(&mut client, trimmed) {
            if client
                .attach(
                    terminal,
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
            closed_ids.push(format!("{}:{}", terminal.id, terminal.generation));
        } else {
            bail!("unknown pane/block target '{raw}'");
        }
    }
    report(
        format!("closed {} pane(s)", closed_ids.len()),
        json!({ "closed": closed_ids }),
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
