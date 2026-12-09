use std::path::Path;

use anyhow::{Result, bail};
use lyrel_foundation::core::web::{self, LoopbackUrl};
use serde_json::json;

use super::{Outcome, report};
use crate::address::Context;
use crate::cli::{ForwardCmd, ForwardOpenArgs, ForwardShareArgs};
use crate::runtime_client;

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
        bail!("unsupported target '{trimmed}' — pass a port number (1-65535) or an http(s):// URL");
    }
    bail!("unsupported target '{trimmed}' — pass a port number (1-65535) or a localhost URL")
}

fn open(
    args: ForwardOpenArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let raw = args.target.as_deref().ok_or_else(|| {
        anyhow::anyhow!("pass a port number or http(s) URL to `lyrel forward open`")
    })?;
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

    let mut client =
        runtime_client::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let block = args
        .pane
        .as_deref()
        .and_then(|raw| uuid::Uuid::parse_str(raw.trim()).ok())
        .or_else(|| runtime_client::resolve_block_id(None).ok());
    let workspace = runtime_client::resolve_workspace_id(&mut client, None, ctx.ws.as_deref()).ok();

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

fn establish_ssh_local_forward(
    machine: &str,
    forward_host: &str,
    remote_port: u16,
) -> Result<(u16, u32)> {
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let profiles = lyrel_foundation::core::config::Config::load().ssh_profiles;
    let profile = profiles
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(machine) || p.host.eq_ignore_ascii_case(machine))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "cannot forward port {remote_port} from remote machine '{machine}': no matching SSH profile in config"
            )
        })?;

    // Reserve an ephemeral free localhost port.
    let probe = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|e| anyhow::anyhow!("failed to allocate local port for SSH forward: {e}"))?;
    let local_port = probe.local_addr()?.port();
    drop(probe);

    let target = profile.connect_string();
    let mut cmd = Command::new("ssh");
    cmd.arg("-N")
        .arg("-o")
        .arg("ExitOnForwardFailure=yes")
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-L")
        .arg(format!(
            "127.0.0.1:{local_port}:{forward_host}:{remote_port}"
        ));
    if profile.port != 22 {
        cmd.arg("-p").arg(profile.port.to_string());
    }
    for identity in profile.expanded_identity_files() {
        cmd.arg("-i").arg(identity);
    }
    cmd.arg(&target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| {
        anyhow::anyhow!("failed to spawn ssh for local port forward to '{machine}': {e}")
    })?;
    let pid = child.id();

    let addr = SocketAddr::from(([127, 0, 0, 1], local_port));
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            let output = child.wait_with_output().ok();
            let stderr = output
                .map(|o| String::from_utf8_lossy(&o.stderr).trim().to_owned())
                .unwrap_or_default();
            bail!(
                "SSH port forward to '{machine}' exited with {status}{}",
                if stderr.is_empty() {
                    String::new()
                } else {
                    format!(": {stderr}")
                }
            );
        }
        if TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_ok() {
            return Ok((local_port, pid));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    bail!(
        "timed out waiting for SSH local port forward 127.0.0.1:{local_port} -> {machine}:{remote_port}"
    )
}

fn share(
    args: ForwardShareArgs,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    ctx: &Context,
) -> Result<Outcome> {
    let raw = args.target.as_deref().ok_or_else(|| {
        anyhow::anyhow!("pass a port number or localhost URL to `lyrel forward share`")
    })?;
    let resolved = parse_explicit_target(raw, false)?;
    let loopback = resolved.loopback.as_ref().ok_or_else(|| {
        anyhow::anyhow!("forward share requires a localhost port or loopback URL")
    })?;

    // Ensure the Lyrel runtime is reachable on the target machine.
    let mut client =
        runtime_client::connect_required(runtime_dir, machine, ctx.config_dir.as_deref())?;
    let status = client.runtime_status()?;

    if let Some(remote_machine) = machine
        && runtime_client::machine_env_override_dir(remote_machine).is_none()
    {
        let (local_port, tunnel_pid) =
            establish_ssh_local_forward(remote_machine, loopback.forward_host(), loopback.port)?;
        let final_url = loopback.forwarded_url(local_port);
        return report(
            final_url.clone(),
            json!({
                "host_id": status.host_id,
                "port": loopback.port,
                "local_port": local_port,
                "forwarded": true,
                "tunnel_pid": tunnel_pid,
                "url": final_url,
                "shared": true,
            }),
        );
    }

    report(
        resolved.url.clone(),
        json!({
            "host_id": status.host_id,
            "port": loopback.port,
            "local_port": loopback.port,
            "forwarded": false,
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
            parse_explicit_target("https://example.com", true)
                .unwrap()
                .url,
            "https://example.com"
        );
    }
}
