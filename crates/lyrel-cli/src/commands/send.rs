use std::path::Path;

use anyhow::{Context as _, Result, bail};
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
                } else if first.trim_start().starts_with('%') {
                    // Retired one-generation pane addresses must never fall
                    // through to "text into my own Inbox" (ADR-0016).
                    bail!(
                        "'{first}' is a retired % pane address — pass the target Block UUID instead"
                    );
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

    // `--key` and `--paste` deliver real terminal input, so they run strictly
    // through fail-closed PTY injection (ADR-0011): unauthorized means an
    // error, never a silent empty Inbox delivery.
    let key_payload: Vec<u8> = args
        .keys
        .iter()
        .flat_map(|key| key.bytes.iter().copied())
        .collect();
    let inject_bytes = if !key_payload.is_empty() || args.paste {
        let mut bytes = Vec::new();
        if args.paste && !text.is_empty() {
            bytes.extend_from_slice(&lyrel_foundation::core::paste::paste_bytes(
                text.as_bytes(),
                true,
            ));
        } else {
            bytes.extend_from_slice(text.as_bytes());
        }
        if args.enter {
            bytes.push(b'\r');
        }
        bytes.extend_from_slice(&key_payload);
        Some(bytes)
    } else {
        None
    };

    let (text, mode) = if let Some(bytes) = inject_bytes {
        (
            String::from_utf8_lossy(&bytes).into_owned(),
            SendMode::InjectPty {
                // `--enter` already appends `\r` in sequence before `--key`;
                // honor explicit `--submit` without double-sending CR.
                submit: args.submit && !args.enter,
                token: args.pty_token.clone(),
                confirm_id,
                draft_wait_ms: args.draft_wait_ms,
                draft_wait_timeout_ms: None,
                allow_alt_screen: args.allow_alt_screen,
            },
        )
    } else if args.inject_pty
        || args.pty_token.is_some()
        || confirm_id.is_some()
        || (submit && !args.draft)
    {
        (
            text,
            SendMode::InjectPty {
                submit,
                token: args.pty_token.clone(),
                confirm_id,
                draft_wait_ms: args.draft_wait_ms,
                draft_wait_timeout_ms: None,
                allow_alt_screen: args.allow_alt_screen,
            },
        )
    } else if args.draft {
        (text, SendMode::Draft { submit })
    } else {
        (
            text,
            SendMode::Inbox {
                kind: args.kind.clone(),
                metadata: None,
            },
        )
    };

    let outcome = client.agent_send(block_id, text, mode)?;
    let human = format!("sent to {block_id}: {outcome:?}\n");
    report(human, serde_json::to_value(&outcome)?)
}
