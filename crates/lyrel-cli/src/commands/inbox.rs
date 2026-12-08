use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::json;

use super::{Outcome, report};
use crate::cli::{InboxArgs, InboxCmd};
use crate::runtime_client;

pub(super) fn execute(
    args: InboxArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = runtime_client::connect_required(runtime_dir, machine, config_dir)?;
    match args.command {
        InboxCmd::Deliver {
            block_id,
            body,
            kind,
            metadata,
        } => {
            let block_id = runtime_client::resolve_block_id(Some(&block_id))?;
            let metadata_val = match metadata {
                Some(raw) => Some(
                    serde_json::from_str::<serde_json::Value>(&raw)
                        .context("parsing --metadata JSON")?,
                ),
                None => None,
            };
            let (message_id, dropped_count, sender) =
                client.inbox_deliver(block_id, body, kind, metadata_val)?;
            report(
                format!(
                    "delivered message #{message_id} to {block_id} (dropped: {dropped_count})\n"
                ),
                json!({
                    "block_id": block_id,
                    "message_id": message_id,
                    "dropped_count": dropped_count,
                    "sender": sender,
                }),
            )
        }
        InboxCmd::Read {
            block_id,
            consume,
            limit,
        } => {
            let block_id = runtime_client::resolve_block_id(block_id.as_deref())?;
            let snapshot = client.inbox_read(block_id, consume, limit)?;
            let mut human = format!(
                "Inbox {block_id}: {} message(s), {} byte(s), dropped={}\n",
                snapshot.messages.len(),
                snapshot.total_bytes,
                snapshot.dropped_count
            );
            for msg in &snapshot.messages {
                let kind = msg.kind.as_deref().unwrap_or("message");
                writeln!(
                    human,
                    "  #{} [{}] from {}: {}",
                    msg.id, kind, msg.sender.client_id, msg.body
                )?;
            }
            report(human, serde_json::to_value(&snapshot)?)
        }
        InboxCmd::Ack {
            block_id,
            ids,
            up_to,
        } => {
            let block_id = runtime_client::resolve_block_id(block_id.as_deref())?;
            if ids.is_empty() && up_to.is_none() {
                bail!("inbox ack requires --id <ID> or --up-to <ID>");
            }
            let (acked, remaining) = client.inbox_ack(block_id, ids, up_to)?;
            report(
                format!("acked {acked} message(s), {remaining} remaining\n"),
                json!({
                    "block_id": block_id,
                    "acked": acked,
                    "remaining": remaining,
                }),
            )
        }
    }
}
