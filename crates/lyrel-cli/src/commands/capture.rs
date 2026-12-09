use std::path::Path;

use anyhow::Result;
use lyrel_wire::terminal::{ClientRequest, ClientResponse};
use serde_json::json;

use super::{Outcome, report};
use crate::address::Context;
use crate::cli::CaptureArgs;
use crate::{output, runtime_client};

pub(super) fn capture(
    args: CaptureArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let mut client =
        runtime_client::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let target_str = match args.target.as_deref() {
        Some(t) => t.to_owned(),
        None => runtime_client::resolve_block_id(None)?.to_string(),
    };
    let terminal = runtime_client::resolve_terminal(&mut client, &target_str)?;
    let rendered = runtime_client::capture_terminal_text(&mut client, terminal, args.scrollback)?;
    let bytes = rendered.len();
    let text = match args.tail {
        Some(keep) => last_lines(&rendered, keep as usize),
        None => rendered,
    };
    report(
        text.clone(),
        json!({
            "target": target_str,
            "terminal": terminal,
            "text": text,
            "bytes": bytes,
        }),
    )
}

pub(super) fn procs(
    target: Option<&str>,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let mut client =
        runtime_client::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    if let Some(target_str) = target {
        let terminal = runtime_client::resolve_terminal(&mut client, target_str)?;
        let resume = client.resume_status(terminal)?;
        return report(
            format!(
                "{}:{}  resume={:?}",
                terminal.id, terminal.generation, resume
            ),
            json!({
                "target": target_str,
                "terminal": terminal,
                "resume": resume,
            }),
        );
    }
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
    report(human, json!({ "terminals": terminals }))
}

fn last_lines(text: &str, keep: usize) -> String {
    let (body, trailer) = match text.strip_suffix('\n') {
        Some(b) => (b, "\n"),
        None => (text, ""),
    };
    if keep == 0 || body.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = body.split('\n').collect();
    let start = lines.len().saturating_sub(keep);
    format!("{}{}", lines[start..].join("\n"), trailer)
}
