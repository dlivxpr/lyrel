use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail};
use lyrel_client::PushNotice;
use lyrel_wire::push::WorkspaceEvent;
use lyrel_wire::terminal::{ClientRequest, ClientResponse};
use serde_json::json;

use super::{Outcome, report};
use crate::cli::{MachineCmd, ServerCmd};
use crate::next;
use crate::output;
use crate::stdio;

pub(super) fn execute(
    cmd: ServerCmd,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    match cmd {
        ServerCmd::Status => status(runtime_dir, machine, config_dir),
        ServerCmd::Start => {
            if let Some(m) = machine {
                bail!(
                    "`lyrel server start` manages the local runtime; remote '{m}' auto-starts on connect"
                );
            }
            crate::server::start(runtime_dir, config_dir)
        }
        ServerCmd::Stop => {
            if let Some(m) = machine {
                let mut client = next::connect_required(runtime_dir, Some(m), config_dir)?;
                match client.request(ClientRequest::Shutdown)? {
                    ClientResponse::Done => report(
                        format!("stopped remote Next runtime on '{m}'"),
                        json!({ "stopped": true, "machine": m }),
                    ),
                    ClientResponse::Error { code, message } => bail!("{code}: {message}"),
                    other => bail!("unexpected Shutdown response: {other:?}"),
                }
            } else {
                crate::server::stop(runtime_dir, config_dir)
            }
        }
        ServerCmd::Restart { hard } => {
            if let Some(m) = machine {
                let mut client = next::connect_required(runtime_dir, Some(m), config_dir)?;
                let _ = client.request(ClientRequest::Shutdown)?;
                report(
                    format!("restarted Next runtime on '{m}'"),
                    json!({ "restarted": true, "machine": m, "hard": hard }),
                )
            } else {
                crate::server::restart(runtime_dir, config_dir, hard)
            }
        }
        ServerCmd::Logs => {
            if let Some(m) = machine {
                let host = next::host_for_machine(runtime_dir, Some(m), config_dir)?;
                let client = next::connect_required(runtime_dir, Some(m), config_dir)?;
                let mut client = client;
                let st = client.runtime_status()?;
                let log_path = Path::new(&st.state_dir).join("runtime.log");
                match host.read_file(&log_path, 4 * 1024 * 1024) {
                    Ok(bytes) => {
                        let contents = String::from_utf8_lossy(&bytes);
                        let mut lines: Vec<String> = contents
                            .lines()
                            .rev()
                            .take(40)
                            .map(str::to_string)
                            .collect();
                        lines.reverse();
                        let human = format!("{}\n{}", log_path.display(), lines.join("\n"));
                        report(
                            human,
                            json!({ "machine": m, "path": log_path.to_string_lossy(), "lines": lines }),
                        )
                    }
                    Err(_) => report(
                        format!("{}\nno remote log file yet", log_path.display()),
                        json!({ "machine": m, "path": log_path.to_string_lossy(), "lines": Vec::<String>::new() }),
                    ),
                }
            } else {
                crate::server::logs(runtime_dir, config_dir)
            }
        }
    }
}

pub(super) fn status(
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, config_dir)?;
    let st = client.runtime_status()?;
    let protocol_version = client.protocol_version();
    let uptime = output::format_uptime(st.uptime_secs);
    let rows = vec![
        vec!["host_id".into(), st.host_id.clone()],
        vec!["pid".into(), st.pid.to_string()],
        vec!["build".into(), format!("{} ({})", st.build, st.os)],
        vec!["protocol".into(), format!("v{protocol_version}")],
        vec!["uptime".into(), format!("{uptime} ({}s)", st.uptime_secs)],
        vec!["terminals".into(), st.terminals.to_string()],
        vec!["workspaces".into(), st.workspaces.to_string()],
        vec!["app_subscribers".into(), st.app_subscribers.to_string()],
        vec!["state_dir".into(), st.state_dir.clone()],
    ];
    report(
        output::table(&rows),
        json!({
            "host_id": st.host_id,
            "pid": st.pid,
            "build": st.build,
            "os": st.os,
            "protocol_version": protocol_version,
            "uptime_secs": st.uptime_secs,
            "terminals": st.terminals,
            "workspaces": st.workspaces,
            "app_subscribers": st.app_subscribers,
            "state_dir": st.state_dir,
        }),
    )
}

pub(super) fn events(
    json_mode: bool,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = next::connect_required(runtime_dir, machine, config_dir)?;
    client.subscribe_app_events()?;
    for ws in client.list_workspaces()? {
        let _ = client.subscribe_workspace(ws.workspace_id);
    }
    loop {
        if let Some(PushNotice::WorkspaceEvent(ev)) = client.next(Duration::from_millis(250))? {
            if json_mode {
                stdio::line(&serde_json::to_string(&ev)?);
            } else {
                let summary = match &ev {
                    WorkspaceEvent::LayoutUpdated { layout } => format!(
                        "workspace {} layout_rev={} blocks={}",
                        layout.workspace_id,
                        layout.layout_rev,
                        layout.blocks.len()
                    ),
                    WorkspaceEvent::GuiOpen { path, .. } => {
                        format!("gui_open path={}", path.as_deref().unwrap_or("<activate>"))
                    }
                    WorkspaceEvent::BrowserOpen { url, .. } => format!("browser_open {url}"),
                    WorkspaceEvent::Preview { url, file, .. } => {
                        format!("preview {}", file.as_deref().unwrap_or(url.as_str()))
                    }
                };
                stdio::line(&summary);
            }
        }
    }
}

pub(super) fn machine(
    cmd: MachineCmd,
    runtime_dir: Option<&Path>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    match cmd {
        MachineCmd::Ls => {
            let profiles = lyrel_foundation::core::config::Config::load().ssh_profiles;
            let mut rows = Vec::with_capacity(profiles.len());
            let mut entries = Vec::with_capacity(profiles.len());
            for p in &profiles {
                let target = p.connect_string();
                rows.push(vec![p.name.clone(), target.clone()]);
                entries.push(json!({
                    "name": p.name,
                    "host": p.host,
                    "port": p.port,
                    "user": p.user,
                    "target": target,
                }));
            }
            let human = if rows.is_empty() {
                "no remote machines configured".to_string()
            } else {
                output::table(&rows)
            };
            report(human, json!({ "machines": entries }))
        }
        MachineCmd::Connect { profile: name } => {
            let mut client = next::connect_required(runtime_dir, Some(&name), config_dir)?;
            let st = client.runtime_status()?;
            report(
                format!(
                    "connected to '{name}' (host_id {}, pid {})",
                    st.host_id, st.pid
                ),
                json!({
                    "machine": name,
                    "connected": true,
                    "host_id": st.host_id,
                    "pid": st.pid,
                }),
            )
        }
        MachineCmd::Disconnect { machine: name } => report(
            format!("disconnected '{name}'"),
            json!({ "machine": name, "disconnected": true }),
        ),
    }
}
