use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail};
use lyrel_client::PushNotice;
use lyrel_wire::push::WorkspaceEvent;
use lyrel_wire::terminal::{ClientRequest, ClientResponse};
use serde_json::json;

use super::{Outcome, report};
use crate::cli::{MachineCmd, RuntimeCmd};
use crate::output;
use crate::runtime_client;
use crate::stdio;

pub(super) fn execute(
    cmd: RuntimeCmd,
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    match cmd {
        RuntimeCmd::Status => status(runtime_dir, machine, config_dir),
        RuntimeCmd::Start => {
            if let Some(m) = machine {
                bail!(
                    "`lyrel runtime start` manages the local runtime; remote '{m}' auto-starts on connect"
                );
            }
            crate::runtime_lifecycle::start(runtime_dir, config_dir)
        }
        RuntimeCmd::Stop => {
            if let Some(m) = machine {
                let mut client =
                    runtime_client::connect_required(runtime_dir, Some(m), config_dir)?;
                match client.request(ClientRequest::Shutdown)? {
                    ClientResponse::Done => report(
                        format!("stopped remote Lyrel runtime on '{m}'"),
                        json!({ "stopped": true, "machine": m }),
                    ),
                    ClientResponse::Error { code, message } => bail!("{code}: {message}"),
                    other => bail!("unexpected Shutdown response: {other:?}"),
                }
            } else {
                crate::runtime_lifecycle::stop(runtime_dir, config_dir)
            }
        }
        RuntimeCmd::Restart { hard } => {
            if let Some(m) = machine {
                let mut client =
                    runtime_client::connect_required(runtime_dir, Some(m), config_dir)?;
                let previous_pid = client.runtime_status().ok().map(|s| s.pid);
                match client.request(ClientRequest::Shutdown)? {
                    ClientResponse::Done => {}
                    ClientResponse::Error { code, message } => bail!("{code}: {message}"),
                    other => bail!("unexpected Shutdown response: {other:?}"),
                }
                drop(client);

                // Wait briefly for the remote runtime to exit, then re-bootstrap /
                // reconnect and verify the new runtime is actually alive before
                // reporting success.
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                loop {
                    std::thread::sleep(Duration::from_millis(150));
                    let last_err =
                        match runtime_client::connect_required(runtime_dir, Some(m), config_dir)
                            .and_then(|mut c| c.runtime_status())
                        {
                            Ok(st) if previous_pid.is_none_or(|old| st.pid != old) => {
                                return report(
                                    format!("restarted Lyrel runtime on '{m}' (pid {})", st.pid),
                                    json!({
                                        "restarted": true,
                                        "machine": m,
                                        "hard": hard,
                                        "previous_pid": previous_pid,
                                        "pid": st.pid,
                                        "host_id": st.host_id,
                                    }),
                                );
                            }
                            Ok(_) => anyhow::anyhow!(
                                "remote runtime on '{m}' has not yet cycled past previous pid"
                            ),
                            Err(err) => err,
                        };
                    if std::time::Instant::now() >= deadline {
                        bail!(
                            "stopped remote Lyrel runtime on '{m}' but failed to bring it back up: {last_err:#}"
                        );
                    }
                }
            } else {
                crate::runtime_lifecycle::restart(runtime_dir, config_dir, hard)
            }
        }
        RuntimeCmd::Logs => {
            if let Some(m) = machine {
                let host = runtime_client::host_for_machine(runtime_dir, Some(m), config_dir)?;
                let client = runtime_client::connect_required(runtime_dir, Some(m), config_dir)?;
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
                crate::runtime_lifecycle::logs(runtime_dir, config_dir)
            }
        }
    }
}

pub(super) fn status(
    runtime_dir: Option<&Path>,
    machine: Option<&str>,
    config_dir: Option<&str>,
) -> Result<Outcome> {
    let mut client = runtime_client::connect_required(runtime_dir, machine, config_dir)?;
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
    let mut client = runtime_client::connect_required(runtime_dir, machine, config_dir)?;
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
            let mut client =
                runtime_client::connect_required(runtime_dir, Some(&name), config_dir)?;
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
        MachineCmd::Disconnect { machine: name } => {
            let profiles = lyrel_foundation::core::config::Config::load().ssh_profiles;
            let matched_profile = profiles
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(&name) || p.host.eq_ignore_ascii_case(&name));

            let mut disconnected_terminals = 0usize;
            if let Ok(Some(mut client)) =
                runtime_client::maybe_connect(runtime_dir, None, config_dir)
                && let Ok(ClientResponse::UpdateBlocked { connections, .. }) =
                    client.request(ClientRequest::DrainingTerminals)
            {
                let target_host = matched_profile.map(|p| p.host.as_str()).unwrap_or(&name);
                let matching: Vec<_> = connections
                    .into_iter()
                    .filter(|c| {
                        c.destination
                            .to_ascii_lowercase()
                            .contains(&target_host.to_ascii_lowercase())
                            || c.destination
                                .to_ascii_lowercase()
                                .contains(&name.to_ascii_lowercase())
                    })
                    .map(|c| c.terminal)
                    .collect();
                if !matching.is_empty() {
                    let count = matching.len();
                    let _ = client.request(ClientRequest::DisconnectDraining {
                        terminals: matching,
                    });
                    disconnected_terminals = count;
                }
            }
            if matched_profile.is_none() && disconnected_terminals == 0 {
                bail!(
                    "no configured SSH profile or active draining connections found for '{name}'"
                );
            }
            report(
                format!(
                    "disconnected '{name}' ({disconnected_terminals} active draining connection(s) closed)"
                ),
                json!({
                    "machine": name,
                    "disconnected": true,
                    "disconnected_connections": disconnected_terminals,
                }),
            )
        }
    }
}
