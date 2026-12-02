use std::collections::BTreeMap;

use anyhow::{Result, bail};
use lyrel_protocol::core::web::{self, LoopbackUrl};
use lyrel_protocol::daemon::control::{BrowserOpenOutcome, ControlRequest, ReplyOk, feature};
use lyrel_protocol::daemon::protocol::{PortEntry, PortProbe};
use serde_json::json;

use super::target::fetch_machine;
use super::{Outcome, Report, report};
use crate::address::{self, Context};
use crate::backend::Backend;
use crate::cli::{ForwardCmd, ForwardOpenArgs, ForwardShareArgs};
use crate::resolve;

/// Consistent exit code for ambiguous port or desktop-client selection.
pub const EXIT_AMBIGUOUS: i32 = 2;

pub(super) fn execute(
    cmd: ForwardCmd,
    ctx: &Context,
    backend: &mut dyn Backend,
) -> Result<Outcome> {
    match cmd {
        ForwardCmd::Open(args) => open(args, ctx, backend),
        ForwardCmd::Share(args) => share(args, ctx, backend),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedTarget {
    url: String,
    loopback: Option<LoopbackUrl>,
}

enum TargetResolution {
    Resolved(ResolvedTarget),
    AmbiguousPorts(Vec<PortEntry>),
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

fn dedup_listening_ports(ports: Vec<PortEntry>) -> Vec<PortEntry> {
    let mut by_port: BTreeMap<u16, PortEntry> = BTreeMap::new();
    for entry in ports {
        by_port.entry(entry.port).or_insert(entry);
    }
    by_port.into_values().collect()
}

fn resolve_target(
    raw: Option<&str>,
    pane: u64,
    allow_external_url: bool,
    backend: &mut dyn Backend,
) -> Result<TargetResolution> {
    if let Some(raw) = raw {
        return Ok(TargetResolution::Resolved(parse_explicit_target(
            raw,
            allow_external_url,
        )?));
    }
    let procs = backend.procs(pane)?;
    let candidates = dedup_listening_ports(procs.ports);
    match candidates.len() {
        0 => match procs.probe {
            PortProbe::Unavailable(reason) => {
                bail!("no listening ports found in %{pane} ({reason}) — pass a port explicitly")
            }
            PortProbe::Restricted => {
                bail!(
                    "no listening ports found in %{pane} (port probe restricted) — pass a port explicitly"
                )
            }
            PortProbe::Ok => {
                bail!(
                    "no listening ports found in %{pane} — start a server or pass a port explicitly"
                )
            }
        },
        1 => {
            let port = candidates[0].port;
            let url = format!("http://localhost:{port}");
            let loopback = web::parse_loopback_url(&url);
            Ok(TargetResolution::Resolved(ResolvedTarget { url, loopback }))
        }
        _ => Ok(TargetResolution::AmbiguousPorts(candidates)),
    }
}

fn ambiguous_ports_outcome(verb: &str, pane: u64, candidates: &[PortEntry]) -> Outcome {
    let mut lines = vec![format!(
        "Multiple listening ports found in %{pane} — choose one:"
    )];
    let mut json_candidates = Vec::with_capacity(candidates.len());
    for entry in candidates {
        let proc_label = if entry.name.is_empty() {
            format!("pid {}", entry.pid)
        } else {
            entry.name.clone()
        };
        lines.push(format!(
            "  {}  {} ({}:{})",
            entry.port, proc_label, entry.addr, entry.port
        ));
        json_candidates.push(json!({
            "port": entry.port,
            "addr": entry.addr,
            "process": entry.name,
            "pid": entry.pid,
            "url": format!("http://localhost:{}", entry.port),
        }));
    }
    lines.push(format!("Re-run with a port: lyrel forward {verb} <port>"));
    Outcome::Exit(
        EXIT_AMBIGUOUS,
        Report {
            human: lines.join("\n"),
            json: json!({
                "pane": pane,
                "ambiguous": true,
                "reason": "multiple_ports",
                "opened": false,
                "candidates": json_candidates,
            }),
        },
    )
}

fn open(args: ForwardOpenArgs, ctx: &Context, backend: &mut dyn Backend) -> Result<Outcome> {
    let pane = address::pane_or_context(args.pane.as_deref(), ctx)?;
    let resolved = match resolve_target(args.target.as_deref(), pane, true, backend)? {
        TargetResolution::Resolved(target) => target,
        TargetResolution::AmbiguousPorts(candidates) => {
            return Ok(ambiguous_ports_outcome("open", pane, &candidates));
        }
    };

    if args.url_only {
        let (final_url, local_port, forwarded) = maybe_forward_loopback(pane, &resolved, backend)?;
        return report(
            final_url.clone(),
            json!({
                "pane": pane,
                "port": resolved.loopback.as_ref().map(|l| l.port),
                "local_port": local_port,
                "forwarded": forwarded,
                "url": final_url,
                "url_only": true,
                "opened": false,
            }),
        );
    }

    if !backend.hello()?.has_feature(feature::BROWSER_HANDOFF) {
        bail!(
            "the lyrel server does not support remote browser hand-off yet — \
             update the server and retry (or pass --url-only)"
        );
    }

    let machine = fetch_machine(backend)?;
    let workspace = resolve::workspace_of_pane(&machine, pane)?.id;

    let outcome = match backend.control(ControlRequest::BrowserOpen {
        pane,
        url: resolved.url.clone(),
        client: args.client.clone(),
    })? {
        ReplyOk::BrowserOpen(outcome) => outcome,
        other => bail!("the server answered BrowserOpen with {other:?}"),
    };

    match outcome {
        BrowserOpenOutcome::Delivered { client } => report(
            format!(
                "opened {} on {} (%{pane}, workspace {workspace})",
                resolved.url, client.hostname
            ),
            json!({
                "pane": pane,
                "workspace": workspace,
                "port": resolved.loopback.as_ref().map(|l| l.port),
                "url": resolved.url,
                "url_only": false,
                "opened": true,
                "client": {
                    "token": client.token,
                    "hostname": client.hostname,
                },
            }),
        ),
        BrowserOpenOutcome::Ambiguous { clients } => {
            let mut lines = vec![
                "Multiple desktop clients are attached — choose one with --client:".to_string(),
            ];
            for c in &clients {
                lines.push(format!("  {} ({})", c.hostname, c.token));
            }
            lines.push(format!(
                "Re-run: lyrel forward open {} --client <client>",
                resolved.url
            ));
            Ok(Outcome::Exit(
                EXIT_AMBIGUOUS,
                Report {
                    human: lines.join("\n"),
                    json: json!({
                        "pane": pane,
                        "workspace": workspace,
                        "port": resolved.loopback.as_ref().map(|l| l.port),
                        "url": resolved.url,
                        "ambiguous": true,
                        "reason": "multiple_clients",
                        "opened": false,
                        "clients": clients,
                    }),
                },
            ))
        }
        BrowserOpenOutcome::NoClient => Ok(Outcome::Exit(
            1,
            Report {
                human: format!(
                    "no attached desktop client is available to open {} — use --url-only in headless scripts",
                    resolved.url
                ),
                json: json!({
                    "pane": pane,
                    "workspace": workspace,
                    "port": resolved.loopback.as_ref().map(|l| l.port),
                    "url": resolved.url,
                    "opened": false,
                    "reason": "no_client",
                }),
            },
        )),
    }
}

fn share(args: ForwardShareArgs, ctx: &Context, backend: &mut dyn Backend) -> Result<Outcome> {
    let pane = address::pane_or_context(args.pane.as_deref(), ctx)?;
    let resolved = match resolve_target(args.target.as_deref(), pane, false, backend)? {
        TargetResolution::Resolved(target) => target,
        TargetResolution::AmbiguousPorts(candidates) => {
            return Ok(ambiguous_ports_outcome("share", pane, &candidates));
        }
    };

    let (final_url, local_port, forwarded) = maybe_forward_loopback(pane, &resolved, backend)?;
    let port = resolved.loopback.as_ref().map(|l| l.port);
    report(
        final_url.clone(),
        json!({
            "pane": pane,
            "port": port,
            "local_port": local_port,
            "forwarded": forwarded,
            "url": final_url,
            "url_only": args.url_only,
            "opened": false,
        }),
    )
}

fn maybe_forward_loopback(
    pane: u64,
    resolved: &ResolvedTarget,
    backend: &mut dyn Backend,
) -> Result<(String, Option<u16>, bool)> {
    let Some(loopback) = &resolved.loopback else {
        return Ok((resolved.url.clone(), None, false));
    };
    match backend.ensure_loopback_forward(pane, loopback.forward_host(), loopback.port)? {
        Some(local_port) => Ok((loopback.forwarded_url(local_port), Some(local_port), true)),
        None => Ok((resolved.url.clone(), Some(loopback.port), false)),
    }
}

#[cfg(test)]
mod tests {
    use lyrel_protocol::daemon::control::{BrowserClientInfo, BrowserOpenOutcome};
    use lyrel_protocol::daemon::protocol::{PaneProcs, PortEntry, PortProbe};

    use super::*;
    use crate::commands::execute;
    use crate::commands::test_support::{cli, json_of, mock, run_cli};

    fn port(p: u16, process: &str) -> PortEntry {
        PortEntry {
            port: p,
            addr: "127.0.0.1".into(),
            pid: 1000 + u32::from(p),
            name: process.into(),
        }
    }

    #[test]
    fn forward_open_sends_browser_open_and_reports_delivered_client() {
        let mut backend = mock();
        let expected_workspace = backend.machine.workspaces[1].id;
        backend
            .replies
            .push_back(ReplyOk::BrowserOpen(BrowserOpenOutcome::Delivered {
                client: BrowserClientInfo {
                    token: "tok-a".into(),
                    hostname: "macbook".into(),
                },
            }));

        let outcome = run_cli(
            &["lyrel", "forward", "open", "3000", "--pane", "%5"],
            &Context::default(),
            &mut backend,
        );
        let json = json_of(outcome);
        assert_eq!(json["pane"], 5);
        assert_eq!(json["workspace"], expected_workspace.to_string());
        assert_eq!(json["port"], 3000);
        assert_eq!(json["url"], "http://localhost:3000");
        assert_eq!(json["opened"], true);
        assert_eq!(json["client"]["hostname"], "macbook");
        assert_eq!(
            backend.control_calls,
            [
                ControlRequest::MachineGet,
                ControlRequest::BrowserOpen {
                    pane: 5,
                    url: "http://localhost:3000".into(),
                    client: None,
                },
            ]
        );
    }

    #[test]
    fn forward_open_url_only_prints_url_without_opening_browser() {
        let mut backend = mock();
        backend.loopback_forward_port = Some(49152);
        let outcome = run_cli(
            &[
                "lyrel",
                "forward",
                "open",
                "http://localhost:3000/app",
                "--pane",
                "%5",
                "--url-only",
            ],
            &Context::default(),
            &mut backend,
        );
        let Outcome::Report(rep) = outcome else {
            panic!("expected Outcome::Report");
        };
        assert_eq!(rep.human, "http://127.0.0.1:49152/app");
        let json = rep.json;
        assert_eq!(json["url"], "http://127.0.0.1:49152/app");
        assert_eq!(json["url_only"], true);
        assert_eq!(json["opened"], false);
        assert_eq!(json["forwarded"], true);
        assert!(
            backend.control_calls.is_empty(),
            "--url-only must never send BrowserOpen"
        );
    }

    #[test]
    fn forward_open_and_share_list_ambiguous_ports_with_exit_code_2() {
        for verb in ["open", "share"] {
            let mut backend = mock();
            backend.procs_reply = PaneProcs {
                ports: vec![port(5173, "vite"), port(3000, "node")],
                probe: PortProbe::Ok,
                ..PaneProcs::default()
            };
            let outcome = run_cli(
                &["lyrel", "forward", verb, "--pane", "%5"],
                &Context::default(),
                &mut backend,
            );
            let Outcome::Exit(code, report) = outcome else {
                panic!("expected Outcome::Exit for ambiguous ports in `forward {verb}`");
            };
            assert_eq!(code, EXIT_AMBIGUOUS);
            assert!(report.human.contains("3000"));
            assert!(report.human.contains("5173"));
            assert_eq!(report.json["ambiguous"], true);
            assert_eq!(report.json["reason"], "multiple_ports");
            assert_eq!(report.json["opened"], false);
            assert_eq!(report.json["candidates"].as_array().unwrap().len(), 2);
            assert!(
                backend.control_calls.is_empty(),
                "ambiguous ports must never auto-open"
            );
        }
    }

    #[test]
    fn forward_open_selects_single_listening_port_automatically() {
        let mut backend = mock();
        backend.procs_reply = PaneProcs {
            ports: vec![port(8080, "python")],
            probe: PortProbe::Ok,
            ..PaneProcs::default()
        };
        backend
            .replies
            .push_back(ReplyOk::BrowserOpen(BrowserOpenOutcome::Delivered {
                client: BrowserClientInfo {
                    token: "tok-a".into(),
                    hostname: "macbook".into(),
                },
            }));

        let outcome = run_cli(
            &["lyrel", "forward", "open", "--pane", "%5"],
            &Context::default(),
            &mut backend,
        );
        let json = json_of(outcome);
        assert_eq!(json["url"], "http://localhost:8080");
        assert_eq!(json["opened"], true);
    }

    #[test]
    fn forward_open_reports_ambiguous_desktop_clients_with_exit_code_2() {
        let mut backend = mock();
        backend
            .replies
            .push_back(ReplyOk::BrowserOpen(BrowserOpenOutcome::Ambiguous {
                clients: vec![
                    BrowserClientInfo {
                        token: "tok-a".into(),
                        hostname: "macbook".into(),
                    },
                    BrowserClientInfo {
                        token: "tok-b".into(),
                        hostname: "thinkpad".into(),
                    },
                ],
            }));

        let outcome = run_cli(
            &[
                "lyrel",
                "forward",
                "open",
                "https://auth.example.com/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A8400%2Fcb",
                "--pane",
                "%5",
            ],
            &Context::default(),
            &mut backend,
        );
        let Outcome::Exit(code, report) = outcome else {
            panic!("expected Outcome::Exit(2) for ambiguous clients");
        };
        assert_eq!(code, EXIT_AMBIGUOUS);
        assert!(report.human.contains("macbook"));
        assert!(report.human.contains("thinkpad"));
        assert_eq!(report.json["ambiguous"], true);
        assert_eq!(report.json["reason"], "multiple_clients");
        assert_eq!(report.json["opened"], false);
        assert_eq!(report.json["clients"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn forward_share_rejects_external_non_loopback_urls() {
        let mut backend = mock();
        let err = execute(
            cli(&[
                "lyrel",
                "forward",
                "share",
                "https://example.com",
                "--pane",
                "%5",
            ]),
            &Context::default(),
            &mut backend,
        )
        .expect_err("forward share should reject external non-loopback URLs");
        assert!(err.to_string().contains("port number or localhost URL"));
    }

    #[test]
    fn forward_open_refuses_unsupported_server_before_wire() {
        let mut backend = mock();
        backend.browser_handoff_supported = false;
        let err = execute(
            cli(&["lyrel", "forward", "open", "3000", "--pane", "%5"]),
            &Context::default(),
            &mut backend,
        )
        .expect_err("missing browser-handoff-v1 must fail before wire");
        assert!(err.to_string().contains("browser hand-off"));
        assert!(backend.control_calls.is_empty());
    }
}
