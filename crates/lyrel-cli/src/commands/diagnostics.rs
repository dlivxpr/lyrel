use anyhow::{Result, bail};
use lyrel_protocol::core::agent_hooks::{HookAgent, HooksState};
use lyrel_protocol::daemon::control::{CONTROL_VERSION, ControlRequest, ReplyOk};
use lyrel_protocol::daemon::diagnostics::{evaluate_endpoint, format_uptime};
use lyrel_protocol::daemon::protocol::PROTOCOL_VERSION;
use serde_json::{Value, json};

use super::{Outcome, Report};
use crate::address::{self, Context};
use crate::backend::Backend;
use crate::output;

pub(super) fn doctor(
    ctx: &Context,
    machine: Option<&str>,
    backend: &mut dyn Backend,
) -> Result<Outcome> {
    let cli_build = env!("CARGO_PKG_VERSION");
    let restart_command = match machine {
        Some(target) => format!("lyrel -m {target} server restart"),
        None => "lyrel server restart".to_string(),
    };
    let mark = |v: &Option<String>| match v {
        Some(value) => format!("set ({value})"),
        None => "missing".to_string(),
    };
    let mark_target_env = |v: &Option<String>| match (machine, v) {
        (Some(target), Some(value)) => format!("ignored for -m {target} (local shell: {value})"),
        (Some(_), None) => "missing".to_string(),
        (None, value) => mark(value),
    };
    let mut rows = vec![
        vec!["cli build".to_string(), cli_build.to_string()],
        vec![address::ENV_CONFIG_DIR.to_string(), mark(&ctx.config_dir)],
        vec![address::ENV_WS.to_string(), mark_target_env(&ctx.ws)],
        vec![address::ENV_PANE.to_string(), mark_target_env(&ctx.pane)],
    ];
    let mut server = json!({
        "reachable": false,
        "restart_command": restart_command,
    });
    let mut hooks: Vec<(HookAgent, HooksState)> = Vec::new();
    match backend.hello() {
        Ok(hello) => {
            let dialect_ok = hello.control_version == CONTROL_VERSION
                && hello.protocol_version == PROTOCOL_VERSION;
            let dialect = if dialect_ok {
                format!("ok (control v{CONTROL_VERSION}, protocol v{PROTOCOL_VERSION})")
            } else {
                format!(
                    "MISMATCH (server speaks control v{} protocol v{}, this build \
                     v{CONTROL_VERSION}/v{PROTOCOL_VERSION})",
                    hello.control_version, hello.protocol_version
                )
            };
            let server_label = match &hello.os {
                Some(os) => format!("ok (build {}, {os})", hello.build),
                None => format!("ok (build {})", hello.build),
            };
            rows.push(vec!["server".to_string(), server_label]);
            rows.push(vec!["dialect".to_string(), dialect]);
            let status = match backend.control(ControlRequest::Status)? {
                ReplyOk::Status(status) => status,
                other => bail!("the server answered Status with {other:?}"),
            };
            let endpoint_label = machine.unwrap_or("local");
            let diag = evaluate_endpoint(endpoint_label, &hello, Some(&status));
            let uptime_human = format_uptime(status.uptime_secs);
            rows.push(vec![
                "status".to_string(),
                format!(
                    "pid {}, up {uptime_human} ({}s), {} panes",
                    status.pid, status.uptime_secs, status.panes
                ),
            ]);
            rows.push(vec![
                "capabilities".to_string(),
                if diag.features.is_empty() {
                    "none".to_string()
                } else {
                    format!(
                        "{} negotiated ({})",
                        diag.features.len(),
                        diag.features.join(", ")
                    )
                },
            ]);
            if !diag.incompatibilities.is_empty() {
                rows.push(vec![
                    "incompatibilities".to_string(),
                    diag.incompatibilities.join("; "),
                ]);
            }
            if !diag.missing_capabilities.is_empty() {
                let summary = diag
                    .missing_capabilities
                    .iter()
                    .map(|gap| format!("{}: {}", gap.capability, gap.reason))
                    .collect::<Vec<_>>()
                    .join("; ");
                rows.push(vec!["missing capabilities".to_string(), summary]);
            }
            let routes = match backend.control(ControlRequest::Routes)? {
                ReplyOk::Routes(routes) => routes,
                other => bail!("the server answered Routes with {other:?}"),
            };
            let connected_keys: Vec<&str> = routes
                .iter()
                .filter(|r| r.connected)
                .map(|r| r.key.as_str())
                .collect();
            let links_summary = if connected_keys.is_empty() {
                format!("{} known, 0 connected", routes.len())
            } else {
                format!(
                    "{} known, {} connected ({})",
                    routes.len(),
                    connected_keys.len(),
                    connected_keys.join(", ")
                )
            };
            rows.push(vec!["machine links".to_string(), links_summary]);
            rows.push(vec!["restart server".to_string(), restart_command.clone()]);
            // Without hooks an agent reports no status, which means `lyrel
            // agents` shows it standing still and `lyrel wait` never wakes. That
            // failure looks like a hang rather than a missing install, so the
            // check that explains it belongs in the verb people run when
            // something is not working.
            hooks = hook_survey(backend);
            rows.push(vec!["agent hooks".to_string(), hooks_summary(&hooks)]);
            server = json!({
                "reachable": true,
                "dialect_ok": dialect_ok,
                "build": hello.build,
                "os": hello.os,
                "control_version": hello.control_version,
                "protocol_version": hello.protocol_version,
                "uptime_secs": status.uptime_secs,
                "capabilities": diag.features,
                "incompatibilities": diag.incompatibilities,
                "missing_capabilities": diag.missing_capabilities,
                "restart_command": restart_command,
                "status": serde_json::to_value(&status)?,
                "routes": serde_json::to_value(&routes)?,
            });
        }
        Err(e) => {
            rows.push(vec!["server".to_string(), format!("unreachable — {e:#}")]);
            rows.push(vec!["restart server".to_string(), restart_command]);
        }
    }
    let mut human = output::table(&["CHECK", "RESULT"], &rows);
    if let Some(target) = machine {
        human.push_str(&format!(
            "\ntargeting remote machine '{target}' — local ${} and ${} are ignored; address commands need an explicit %pane/@tab/workspace\n",
            address::ENV_WS,
            address::ENV_PANE,
        ));
    } else if ctx.config_dir.is_none() && ctx.pane.is_none() {
        human.push_str(
            "\nnot inside a lyrel shell — address commands need an explicit %pane/@tab/workspace\n",
        );
    }
    let effective = ctx.for_machine(machine);
    let mut context_json = json!({
        "config_dir": effective.config_dir.is_some(),
        "workspace": effective.ws.is_some(),
        "pane": effective.pane.is_some(),
    });
    if let Some(target) = machine {
        context_json["machine"] = json!(target);
    }
    let mut report_json = json!({
        "cli_build": cli_build,
        "context": context_json,
        "server": server,
        "hooks": hooks_json(&hooks),
    });
    if machine.is_some() {
        report_json["local_env"] = json!({
            "workspace": ctx.ws.is_some(),
            "pane": ctx.pane.is_some(),
        });
    }
    let report = Report {
        human,
        json: report_json,
    };
    if report.json["server"]["reachable"] == false {
        // doctor is the verb people run when something is not working, so an
        // unreachable server is *the* finding — not a row to exit 0 over:
        // `lyrel doctor || alert` has to fire (#592). The table and JSON go
        // out all the same, and stderr carries the headline under `-q`.
        eprintln!("lyrel: doctor: the server is unreachable");
        return Ok(Outcome::Exit(1, report));
    }
    Ok(Outcome::Report(report))
}

/// Where every installable status hook stands on the addressed machine.
///
/// Agents whose state cannot be read at all are left out rather than guessed
/// at: the backend answers `None` when the target cannot be inspected (for
/// example, an older remote server without `agent_environment`, or when the
/// local app binary cannot be found), and neither is the same as "not
/// installed".
fn hook_survey(backend: &mut dyn Backend) -> Vec<(HookAgent, HooksState)> {
    HookAgent::ALL
        .into_iter()
        .filter_map(|agent| Some((agent, backend.agent_hooks_state(agent)?)))
        .collect()
}

fn hooks_summary(hooks: &[(HookAgent, HooksState)]) -> String {
    if hooks.is_empty() {
        return "unknown — this check could not read agent hook state on the target machine".into();
    }
    let named = |want: HooksState| -> Vec<&'static str> {
        hooks
            .iter()
            .filter(|(_, state)| *state == want)
            .map(|(agent, _)| agent.display_name())
            .collect()
    };
    let installed = named(HooksState::Installed);
    let outdated = named(HooksState::Outdated);

    // The current ones are named because that is the answer to "can I delegate
    // to this agent"; the missing ones are a count, since listing every agent
    // lyrel knows about would bury it. "Up to date" rather than "installed":
    // an outdated hook *is* installed, and saying "none installed" next to six
    // outdated ones reads as a contradiction.
    let mut summary = if installed.is_empty() {
        "none up to date".to_string()
    } else {
        format!("{} up to date", installed.join(", "))
    };
    if !outdated.is_empty() {
        summary.push_str(&format!("; {} OUTDATED", outdated.join(", ")));
    }
    let missing = hooks.len() - installed.len() - outdated.len();
    if missing > 0 {
        summary.push_str(&format!("; {missing} not installed"));
    }
    if installed.is_empty() || !outdated.is_empty() {
        summary.push_str(" (Settings → Integrations)");
    }
    summary
}

fn hooks_json(hooks: &[(HookAgent, HooksState)]) -> Value {
    let slugs = |want: HooksState| -> Vec<&'static str> {
        hooks
            .iter()
            .filter(|(_, state)| *state == want)
            .map(|(agent, _)| agent.slug())
            .collect()
    };
    json!({
        "installed": slugs(HooksState::Installed),
        "outdated": slugs(HooksState::Outdated),
        "not_installed": slugs(HooksState::NotInstalled),
    })
}

#[cfg(test)]
mod tests;
