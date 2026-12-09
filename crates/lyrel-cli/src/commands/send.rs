use std::path::Path;

use anyhow::{Context as _, Result};
use lyrel_wire::agent::SendMode;
use uuid::Uuid;

use super::{Outcome, report};
use crate::address::Context;
use crate::cli::SendArgs;
use crate::runtime_client;

pub(super) fn send(
    args: SendArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let mut client =
        runtime_client::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let (target_arg, text) = if args.stdin || args.from_file.is_some() {
        let bytes = match &args.from_file {
            Some(path) => {
                std::fs::read(path).with_context(|| format!("reading {}", path.display()))?
            }
            None => {
                let mut buf = Vec::new();
                std::io::Read::read_to_end(&mut std::io::stdin(), &mut buf)
                    .context("reading stdin")?;
                buf
            }
        };
        (
            args.first.as_deref(),
            String::from_utf8_lossy(&bytes).into_owned(),
        )
    } else {
        match (&args.first, &args.second) {
            (Some(first), Some(second)) => (Some(first.as_str()), second.clone()),
            (Some(first), None) => {
                if Uuid::parse_str(first.trim()).is_ok() {
                    (Some(first.as_str()), String::new())
                } else {
                    (None, first.clone())
                }
            }
            (None, _) => (None, String::new()),
        }
    };

    let block_id = runtime_client::resolve_block_id(target_arg)?;
    let submit = args.submit || args.enter;
    let confirm_id = args
        .confirm_id
        .as_deref()
        .map(|raw| {
            Uuid::parse_str(raw.trim()).with_context(|| format!("invalid --confirm-id '{raw}'"))
        })
        .transpose()?;

    let mode = if args.inject_pty
        || args.pty_token.is_some()
        || confirm_id.is_some()
        || (submit && !args.draft)
    {
        SendMode::InjectPty {
            submit,
            token: args.pty_token.clone(),
            confirm_id,
            draft_wait_ms: args.draft_wait_ms,
            draft_wait_timeout_ms: None,
            allow_alt_screen: args.allow_alt_screen,
        }
    } else if args.draft {
        SendMode::Draft { submit }
    } else {
        SendMode::Inbox {
            kind: args.kind.clone(),
            metadata: None,
        }
    };

    let outcome = client.agent_send(block_id, text, mode)?;
    let human = format!("sent to {block_id}: {outcome:?}\n");
    report(human, serde_json::to_value(&outcome)?)
}
