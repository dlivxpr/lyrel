use std::path::Path;

use anyhow::{Result, bail};
use lyrel_foundation::core::web::{self, LoopbackUrl};
use serde_json::json;

use super::{Outcome, report};
use crate::address::Context;
use crate::cli::{ForwardCmd, ForwardOpenArgs, ForwardShareArgs};
use crate::next;

pub(super) fn execute(
    cmd: ForwardCmd,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    match cmd {
        ForwardCmd::Open(args) => open(args, runtime_dir, machine, ctx),
        ForwardCmd::Share(args) => share(args, runtime_dir, machine, ctx),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedTarget {
    url: String,
    loopback: Option<LoopbackUrl>,
}

fn parse_explicit_target(raw: &str, allow_external_url: bool) -> Result<ResolvedTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("target cannot be empty — pass a port number or http(s) URL");
    }
    if let Ok(port) = trimmed.parse::<u16>() {
        if port == 0 {
            bail!("port must be between 1 and 65535");
        }
        let url = format!("http://localhost:{port}");
        let loopback = web::parse_loopback_url(&url);
        return Ok(ResolvedTarget { url, loopback });
    }
    if let Some(loopback) = web::parse_loopback_url(trimmed) {
        return Ok(ResolvedTarget {
            url: loopback.normalized(),
            loopback: Some(loopback),
        });
    }
    if web::is_preview_address(trimmed) {
        if !allow_external_url {
            bail!("forward share requires a port number or localhost URL (got '{trimmed}')");
        }
        return Ok(ResolvedTarget {
            url: trimmed.to_string(),
            loopback: None,
        });
    }
    if allow_external_url {
        bail!(
            "unsupported target '{trimmed}' — pass a port number (1-65535) or an http(s):// URL"
        );
    }
    bail!("unsupported target '{trimmed}' — pass a port number (1-65535) or a localhost URL")
}

fn open(
    args: ForwardOpenArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let raw = args
        .target
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("pass a port number or http(s) URL to `lyrel forward open`"))?;
    let resolved = parse_explicit_target(raw, true)?;

    if args.url_only {
        return report(
            resolved.url.clone(),
            json!({
                "port": resolved.loopback.as_ref().map(|l| l.port),
                "url": resolved.url,
                "url_only": true,
                "opened": false,
            }),
        );
    }

    let mut client = next::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let block = args
        .pane
        .as_deref()
        .and_then(|raw| uuid::Uuid::parse_str(raw.trim()).ok())
        .or_else(|| next::resolve_block_id(None).ok());
    let workspace = next::resolve_workspace_id(&mut client, None, ctx.ws.as_deref()).ok();

    let delivered = client.browser_open(workspace, block, resolved.url.clone())?;
    if !delivered {
        bail!(
            "no desktop window is attached to open {} — open a Lyrel window or pass --url-only",
            resolved.url
        );
    }

    report(
        format!("opened {} in desktop browser", resolved.url),
        json!({
            "workspace": workspace,
            "block": block,
            "port": resolved.loopback.as_ref().map(|l| l.port),
            "url": resolved.url,
            "opened": true,
        }),
    )
}

fn share(
    args: ForwardShareArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let raw = args
        .target
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("pass a port number or localhost URL to `lyrel forward share`"))?;
    let resolved = parse_explicit_target(raw, false)?;

    // Ensure the Next runtime is reachable on the target machine.
    let mut client = next::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let status = client.runtime_status()?;

    report(
        resolved.url.clone(),
        json!({
            "host_id": status.host_id,
            "port": resolved.loopback.as_ref().map(|l| l.port),
            "url": resolved.url,
            "shared": true,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_explicit_target_handles_ports_and_urls() {
        let p = parse_explicit_target("3000", false).unwrap();
        assert_eq!(p.url, "http://localhost:3000");
        assert_eq!(p.loopback.unwrap().port, 3000);

        assert!(parse_explicit_target("0", true).is_err());
        assert!(parse_explicit_target("https://example.com", false).is_err());
        assert_eq!(
            parse_explicit_target("https://example.com", true).unwrap().url,
            "https://example.com"
        );
    }
}
