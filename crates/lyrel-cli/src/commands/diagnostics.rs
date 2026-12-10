use std::path::Path;

use anyhow::Result;
use lyrel_foundation::core::agent_hooks::{HookAgent, HookTarget, HooksState, hooks_state};
use lyrel_wire::push::VERSION as PUSH_VERSION;
use serde_json::{Value, json};

use super::{Outcome, Report};
use crate::address::{self, Context};
use crate::output;
use crate::runtime_client;

pub(super) fn doctor(
    ctx: &Context,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
) -> Result<Outcome> {
    let cli_build = env!("CARGO_PKG_VERSION");
    let restart_command = match machine {
        Some(target) => format!("lyrel -m {target} runtime restart"),
        None => "lyrel runtime restart".to_string(),
    };
    let mark = |v: &Option<String>| match v {
        Some(value) => format!("set ({value})"),
        None => "missing".to_string(),
    };

    let mut rows = vec![
        vec!["cli build".to_string(), cli_build.to_string()],
        vec!["protocol".to_string(), format!("Next push v{PUSH_VERSION}")],
        vec![address::ENV_CONFIG_DIR.to_string(), mark(&ctx.config_dir)],
        vec![address::ENV_WS.to_string(), mark(&ctx.ws)],
        vec![
            address::ENV_BLOCK_ID.to_string(),
            mark(
                &std::env::var(address::ENV_BLOCK_ID)
                    .ok()
                    .filter(|v| !v.is_empty()),
            ),
        ],
    ];

    let mut runtime_json = json!({
        "reachable": false,
        "restart_command": restart_command,
    });

    let mut hooks: Vec<(HookAgent, HooksState)> = Vec::new();

    match runtime_client::connect_required(runtime_dir, machine, ctx.config_dir.as_deref()) {
        Ok(mut client) => {
            let negotiated = client.protocol_version();
            let caps = client.server_capabilities().to_vec();
            let st = client.runtime_status()?;
            let uptime_human = output::format_uptime(st.uptime_secs);
            rows.push(vec![
                "runtime".to_string(),
                format!("ok (build {}, {}, host {})", st.build, st.os, st.host_id),
            ]);
            rows.push(vec![
                "dialect".to_string(),
                format!("ok (push v{negotiated})"),
            ]);
            rows.push(vec![
                "status".to_string(),
                format!(
                    "pid {}, up {uptime_human} ({}s), {} terminals, {} workspaces",
                    st.pid, st.uptime_secs, st.terminals, st.workspaces
                ),
            ]);
            rows.push(vec![
                "capabilities".to_string(),
                if caps.is_empty() {
                    "none".to_string()
                } else {
                    format!("{} negotiated ({})", caps.len(), caps.join(", "))
                },
            ]);
            runtime_json = json!({
                "reachable": true,
                "protocol_version": negotiated,
                "build": st.build,
                "os": st.os,
                "host_id": st.host_id,
                "pid": st.pid,
                "uptime_secs": st.uptime_secs,
                "terminals": st.terminals,
                "workspaces": st.workspaces,
                "app_subscribers": st.app_subscribers,
                "state_dir": st.state_dir,
                "capabilities": caps,
                "restart_command": restart_command,
            });
        }
        Err(err) => {
            rows.push(vec![
                "runtime".to_string(),
                format!("UNREACHABLE ({err:#})"),
            ]);
            runtime_json = json!({
                "reachable": false,
                "error": format!("{err:#}"),
                "restart_command": restart_command,
            });
        }
    }

    if let Ok(host) =
        runtime_client::host_for_machine(runtime_dir, machine, ctx.config_dir.as_deref())
    {
        let target = if machine.is_none() {
            HookTarget::local(host.as_ref())
        } else {
            None
        };
        if let Some(target) = target {
            for agent in HookAgent::ALL {
                let state = hooks_state(&target, agent);
                hooks.push((agent, state));
            }
        }
    }

    let hooks_json: Vec<Value> = hooks
        .iter()
        .map(|(agent, state)| {
            rows.push(vec![
                format!("hooks ({})", agent.display_name()),
                format!("{state:?}"),
            ]);
            json!({
                "agent": agent.display_name(),
                "state": format!("{state:?}"),
            })
        })
        .collect();

    Ok(Outcome::Report(Report {
        human: output::table(&rows),
        json: json!({
            "cli_build": cli_build,
            "protocol_version": PUSH_VERSION,
            "machine": machine,
            "runtime": runtime_json,
            "hooks": hooks_json,
        }),
    }))
}
