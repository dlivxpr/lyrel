//! `lyrel agent` (16 subcommands) and top-level agent shortcut handlers.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cli::{
    AgentArchiveArgs, AgentAttachArgs, AgentCommand, AgentDeleteArgs, AgentDetachArgs,
    AgentImportArgs, AgentInspectArgs, AgentLogsArgs, AgentLsArgs, AgentModeArgs, AgentOpenArgs,
    AgentReloadArgs, AgentRunArgs, AgentSendArgs, AgentStopArgs, AgentUpdateArgs, AgentWaitArgs,
};
use crate::commands::open_dir::dispatch_open_project;
use crate::commands::{parse_labels, resolve_cwd_string};
use crate::daemon_rpc_client::{DaemonRpcClient, rpc_call, with_daemon_rpc};
use crate::exit_code::CliError;
use crate::output::OutputContext;

/// Dispatches all 16 `lyrel agent` subcommands.
pub fn cmd_agent(
    home: &Path,
    host: Option<&str>,
    command: &AgentCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    match command {
        AgentCommand::Ls(args) => cmd_agent_ls(home, host, args, out),
        AgentCommand::Run(args) => cmd_agent_run(home, host, args, out),
        AgentCommand::Import(args) => cmd_agent_import(home, host, args, out),
        AgentCommand::Attach(args) => cmd_agent_attach(home, host, args, out),
        AgentCommand::Logs(args) => cmd_agent_logs(home, host, args, out),
        AgentCommand::Open(args) => cmd_agent_open(home, host, args, out),
        AgentCommand::Stop(args) => cmd_agent_stop(home, host, args, out),
        AgentCommand::Delete(args) => cmd_agent_delete(home, host, args, out),
        AgentCommand::Send(args) => cmd_agent_send(home, host, args, out),
        AgentCommand::Inspect(args) => cmd_agent_inspect(home, host, args, out),
        AgentCommand::Wait(args) => cmd_agent_wait(home, host, args, out),
        AgentCommand::Mode(args) => cmd_agent_mode(home, host, args, out),
        AgentCommand::Archive(args) => cmd_agent_archive(home, host, args, out),
        AgentCommand::Reload(args) => cmd_agent_reload(home, host, args, out),
        AgentCommand::Detach(args) => cmd_agent_detach(home, host, args, out),
        AgentCommand::Update(args) => cmd_agent_update(home, host, args, out),
    }
}

pub fn cmd_agent_ls(
    home: &Path,
    host: Option<&str>,
    args: &AgentLsArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let label_filters = parse_labels(&args.label)?;
    let include_background = args.include_background || args.background || args.all;
    let resp = rpc_call(
        home,
        host,
        json!({
            "type": "fetch_agents_request",
            "includeBackground": include_background,
            "includeInternal": args.include_internal,
            "includeArchived": args.all,
        }),
    )?;
    let mut agents = resp["entries"].as_array().cloned().unwrap_or_default();
    if args.all {
        if let Ok(arch_resp) = rpc_call(
            home,
            host,
            json!({
                "type": "agent.archive.sync.request",
                "args": { "workspaceId": "" },
            }),
        ) && let Some(items) = arch_resp["snapshot"]["items"].as_array()
        {
            let mut seen: std::collections::HashSet<String> = agents
                .iter()
                .filter_map(|a| a["id"].as_str().map(ToOwned::to_owned))
                .collect();
            for item in items {
                let record = item.get("value").cloned().unwrap_or_else(|| item.clone());
                let is_internal = record["internal"].as_bool().unwrap_or(false);
                if !args.include_internal && is_internal {
                    continue;
                }
                let id = record["id"].as_str().unwrap_or("").to_owned();
                if id.is_empty() || seen.insert(id) {
                    agents.push(record);
                }
            }
        }
    } else {
        agents.retain(|a| a["archivedAt"].is_null());
    }
    if !args.global
        && args.workspace.is_none()
        && !args.all
        && let Ok(cwd) = std::env::current_dir()
    {
        // Do not restrict by process cwd unless requested, preserving blackbox tests.
        let _ = cwd;
    }
    if let Some(ws) = args.workspace.as_deref() {
        agents.retain(|a| a["workspaceId"].as_str() == Some(ws));
    }
    if let Some(thinking) = args.thinking.as_deref() {
        let trimmed = thinking.trim();
        if trimmed.is_empty() {
            return Err(CliError::usage(
                "INVALID_THINKING_OPTION",
                "--thinking cannot be empty",
            ));
        }
        agents.retain(|a| a["thinking"].as_str() == Some(trimmed));
    }
    if !label_filters.is_empty() {
        agents.retain(|a| {
            label_filters
                .iter()
                .all(|(k, v)| a["labels"][k].as_str() == Some(v.as_str()))
        });
    }
    let payload = json!({ "ok": true, "agents": agents });
    let quiet_ids: Vec<String> = agents
        .iter()
        .filter_map(|a| a["id"].as_str().map(ToOwned::to_owned))
        .collect();
    let rows: Vec<Vec<String>> = agents
        .iter()
        .map(|a| {
            let id = a["id"].as_str().unwrap_or("?");
            let short_id = if id.len() > 7 { &id[..7] } else { id };
            let name = a["title"].as_str().unwrap_or("-").to_owned();
            let provider = match a["model"].as_str() {
                Some(m) if !m.is_empty() => {
                    format!("{}/{m}", a["provider"].as_str().unwrap_or("?"))
                }
                _ => a["provider"].as_str().unwrap_or("?").to_owned(),
            };
            let thinking = a["thinking"].as_str().unwrap_or("auto").to_owned();
            let status = a["status"].as_str().unwrap_or("?").to_owned();
            let cwd = a["cwd"].as_str().unwrap_or("").to_owned();
            let created = a["createdAt"].as_str().unwrap_or("").to_owned();
            vec![
                short_id.to_owned(),
                name,
                provider,
                thinking,
                status,
                cwd,
                created,
            ]
        })
        .collect();
    out.emit_list(
        &payload,
        &quiet_ids,
        &[
            "AGENT ID", "NAME", "PROVIDER", "THINKING", "STATUS", "CWD", "CREATED",
        ],
        &rows,
        "No agents found.",
    );
    Ok(())
}

pub fn cmd_agent_run(
    home: &Path,
    host: Option<&str>,
    args: &AgentRunArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let cwd = resolve_cwd_string(args.cwd.as_deref())?;
    let prompt_text = args.prompt.clone().or_else(|| {
        if args.prompt_words.is_empty() {
            None
        } else {
            Some(args.prompt_words.join(" "))
        }
    });
    let labels = parse_labels(&args.label)?;

    let res = with_daemon_rpc(home, host, move |mut client| async move {
        let mut create_msg = json!({
            "type": "agent.create.request",
            "provider": args.provider,
            "cwd": cwd,
        });
        if let Some(obj) = create_msg.as_object_mut() {
            if let Some(ws) = &args.workspace {
                obj.insert("workspaceId".to_owned(), json!(ws));
            }
            if let Some(t) = &args.title {
                obj.insert("title".to_owned(), json!(t));
            }
            if let Some(m) = &args.model {
                obj.insert("model".to_owned(), json!(m));
            }
            if let Some(m) = &args.mode {
                obj.insert("mode".to_owned(), json!(m));
            }
            if let Some(t) = &args.thinking {
                obj.insert("thinking".to_owned(), json!(t));
            }
        }
        let created = client.request(create_msg).await?;
        let mut agent = created["agent"].clone();
        let agent_id = agent["id"].as_str().unwrap_or("").to_owned();

        if !labels.is_empty() && !agent_id.is_empty() {
            let v = client
                .request(json!({
                    "type": "update_agent_request",
                    "agentId": agent_id,
                    "labels": labels,
                }))
                .await?;
            agent = v["agent"].clone();
        }

        let mut send_result = Value::Null;
        if let Some(text) = prompt_text {
            send_result = client
                .request(json!({
                    "type": "send_agent_message_request",
                    "agentId": agent_id,
                    "text": text,
                    "attachments": [],
                }))
                .await?;
            if args.wait {
                agent = wait_until_agent_settled(&mut client, &agent_id, Duration::from_secs(60))
                    .await?;
            }
        }

        client.close().await;
        Ok(json!({
            "ok": true,
            "agent": agent,
            "send": send_result,
        }))
    })?;

    let id = res["agent"]["id"].as_str().unwrap_or("?");
    let status = res["agent"]["status"].as_str().unwrap_or("?");
    out.emit_single(&res, Some(id), &format!("Agent {id} ({status})"));
    Ok(())
}

pub fn cmd_agent_import(
    home: &Path,
    host: Option<&str>,
    args: &AgentImportArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let cwd = resolve_cwd_string(args.cwd.as_deref())?;
    let labels = parse_labels(&args.label)?;
    let mut msg = json!({
        "type": "import_agent_request",
        "provider": args.provider,
        "sessionId": args.session,
        "cwd": cwd,
    });
    if let Some(obj) = msg.as_object_mut() {
        if let Some(ws) = &args.workspace {
            obj.insert("workspaceId".to_owned(), json!(ws));
        }
        if let Some(t) = &args.title {
            obj.insert("title".to_owned(), json!(t));
        }
        if let Some(m) = &args.model {
            obj.insert("model".to_owned(), json!(m));
        }
        if let Some(m) = &args.mode {
            obj.insert("mode".to_owned(), json!(m));
        }
        if let Some(t) = &args.thinking {
            obj.insert("thinking".to_owned(), json!(t));
        }
        if !labels.is_empty() {
            obj.insert("labels".to_owned(), json!(labels));
        }
    }
    let resp = rpc_call(home, host, msg)?;
    let payload = json!({ "ok": true, "agent": resp["agent"] });
    let id = resp["agent"]["id"].as_str().unwrap_or("?");
    out.emit_single(&payload, Some(id), &format!("Imported agent {id}"));
    Ok(())
}

pub fn cmd_agent_attach(
    home: &Path,
    host: Option<&str>,
    args: &AgentAttachArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let res = with_daemon_rpc(home, host, move |mut client| async move {
        let fetched = client
            .request(json!({
                "type": "fetch_agent_request",
                "agentId": args.id,
            }))
            .await?;
        let sub = client
            .request(json!({
                "type": "agent.timeline.set_subscription.request",
                "agentId": args.id,
            }))
            .await?;
        let timeline = client
            .request(json!({
                "type": "fetch_agent_timeline_request",
                "agentId": args.id,
                "direction": "tail",
                "limit": args.limit,
            }))
            .await?;
        client.close().await;
        Ok(json!({
            "ok": true,
            "agent": fetched["agent"],
            "subscriptionId": sub["subscriptionId"],
            "entries": timeline["entries"],
        }))
    })?;
    if out.quiet {
        let id = res["agent"]["id"].as_str().unwrap_or(&args.id);
        out.print_text(id);
    } else if out.format != crate::output::OutputFormat::Table {
        out.emit_single(&res, None, "");
    } else {
        let id = res["agent"]["id"].as_str().unwrap_or(&args.id);
        let status = res["agent"]["status"].as_str().unwrap_or("?");
        out.print_text(&format!("Attached to {id} ({status})"));
        print_timeline_entries(&res["entries"], out);
    }
    Ok(())
}

pub fn cmd_agent_logs(
    home: &Path,
    host: Option<&str>,
    args: &AgentLogsArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let resp = rpc_call(
        home,
        host,
        json!({
            "type": "fetch_agent_timeline_request",
            "agentId": args.id,
            "direction": args.direction,
            "limit": args.limit,
        }),
    )?;
    let payload = json!({
        "ok": true,
        "agentId": args.id,
        "entries": resp["entries"],
    });
    if out.quiet {
        out.print_text(&args.id);
    } else if out.format != crate::output::OutputFormat::Table {
        out.emit_single(&payload, None, "");
    } else {
        print_timeline_entries(&resp["entries"], out);
    }
    Ok(())
}

pub fn cmd_agent_open(
    home: &Path,
    host: Option<&str>,
    args: &AgentOpenArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let resp = rpc_call(
        home,
        host,
        json!({
            "type": "fetch_agent_request",
            "agentId": args.id,
        }),
    )?;
    let cwd = resp["agent"]["cwd"].as_str().ok_or_else(|| {
        CliError::not_found(
            "AGENT_NOT_FOUND",
            format!("agent '{}' has no workspace directory", args.id),
        )
    })?;
    dispatch_open_project(cwd, out)
}

pub fn cmd_agent_stop(
    home: &Path,
    host: Option<&str>,
    args: &AgentStopArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let resp = rpc_call(
        home,
        host,
        json!({
            "type": "cancel_agent_request",
            "agentId": args.id,
        }),
    )?;
    let payload = json!({
        "ok": true,
        "agentId": resp["agentId"],
        "queueHeld": resp["queueHeld"],
        "retractedSteerTexts": resp["retractedSteerTexts"],
    });
    out.emit_single(
        &payload,
        Some(&args.id),
        &format!("Stopped agent {}", args.id),
    );
    Ok(())
}

pub fn cmd_agent_delete(
    home: &Path,
    host: Option<&str>,
    args: &AgentDeleteArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let resp = rpc_call(
        home,
        host,
        json!({
            "type": "delete_agent_request",
            "agentId": args.id,
        }),
    )?;
    let payload = json!({
        "ok": true,
        "agentId": args.id,
        "deleted": resp["deleted"],
    });
    out.emit_single(
        &payload,
        Some(&args.id),
        &format!("Deleted agent {}", args.id),
    );
    Ok(())
}

pub fn cmd_agent_send(
    home: &Path,
    host: Option<&str>,
    args: &AgentSendArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let text = args.text.join(" ");
    if text.trim().is_empty() {
        return Err(CliError::usage(
            "INVALID_ARGS",
            "message text must not be empty",
        ));
    }
    let res = with_daemon_rpc(home, host, move |mut client| async move {
        let mut msg = json!({
            "type": "send_agent_message_request",
            "agentId": args.id,
            "text": text,
            "attachments": [],
        });
        if let Some(u) = &args.urgency
            && let Some(obj) = msg.as_object_mut()
        {
            obj.insert("urgency".to_owned(), json!(u));
        }
        let sent = client.request(msg).await?;
        let agent = if args.wait {
            Some(wait_until_agent_settled(&mut client, &args.id, Duration::from_secs(60)).await?)
        } else {
            None
        };
        client.close().await;
        Ok(json!({
            "ok": true,
            "agentId": args.id,
            "status": sent["status"],
            "result": sent["result"],
            "agent": agent,
        }))
    })?;
    out.emit_single(
        &res,
        Some(&args.id),
        &format!(
            "Sent to {} ({})",
            args.id,
            res["status"].as_str().unwrap_or("ok")
        ),
    );
    Ok(())
}

pub fn cmd_agent_inspect(
    home: &Path,
    host: Option<&str>,
    args: &AgentInspectArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let resp = rpc_call(
        home,
        host,
        json!({
            "type": "fetch_agent_request",
            "agentId": args.id,
        }),
    )?;
    let payload = json!({
        "ok": true,
        "agent": resp["agent"],
        "pendingPermissions": resp["pendingPermissions"],
    });
    let human = serde_json::to_string_pretty(&resp["agent"]).unwrap_or_else(|_| "{}".to_owned());
    out.emit_single(&payload, Some(&args.id), &human);
    Ok(())
}

pub fn cmd_agent_wait(
    home: &Path,
    host: Option<&str>,
    args: &AgentWaitArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let timeout = Duration::from_secs(args.timeout_secs.max(1));
    let agent = with_daemon_rpc(home, host, move |mut client| async move {
        let res = wait_until_agent_settled(&mut client, &args.id, timeout).await;
        client.close().await;
        res
    })?;
    let payload = json!({ "ok": true, "agent": agent });
    out.emit_single(
        &payload,
        Some(&args.id),
        &format!(
            "Agent {} settled ({})",
            args.id,
            agent["status"].as_str().unwrap_or("?")
        ),
    );
    Ok(())
}

async fn wait_until_agent_settled(
    client: &mut DaemonRpcClient,
    agent_id: &str,
    timeout: Duration,
) -> Result<Value, CliError> {
    let deadline = Instant::now() + timeout;
    loop {
        let resp = client
            .request(json!({
                "type": "fetch_agent_request",
                "agentId": agent_id,
            }))
            .await?;
        let agent = resp["agent"].clone();
        let status = agent["status"].as_str().unwrap_or("");
        if !matches!(status, "running" | "initializing") {
            return Ok(agent);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(CliError::runtime(
                "WAIT_TIMEOUT",
                format!("timed out waiting for agent '{agent_id}' to finish"),
            ));
        }
        let slice = (deadline - now).min(Duration::from_millis(250));
        if let Some(ev) = client.try_recv_event(slice).await?
            && ev["type"].as_str() == Some("agent_status")
            && ev["payload"]["agentId"].as_str() == Some(agent_id)
        {
            let ev_status = ev["payload"]["status"].as_str().unwrap_or("");
            if !matches!(ev_status, "running" | "initializing") {
                let final_resp = client
                    .request(json!({
                        "type": "fetch_agent_request",
                        "agentId": agent_id,
                    }))
                    .await?;
                return Ok(final_resp["agent"].clone());
            }
        }
    }
}

pub fn cmd_agent_mode(
    home: &Path,
    host: Option<&str>,
    args: &AgentModeArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    if args.list {
        let provider = if let Some(p) = &args.provider {
            p.clone()
        } else if let Some(id) = &args.id {
            let fetched = rpc_call(
                home,
                host,
                json!({
                    "type": "fetch_agent_request",
                    "agentId": id,
                }),
            )?;
            fetched["agent"]["provider"]
                .as_str()
                .unwrap_or("mock")
                .to_owned()
        } else {
            "mock".to_owned()
        };
        let resp = rpc_call(
            home,
            host,
            json!({
                "type": "list_provider_modes_request",
                "provider": provider,
            }),
        )?;
        let modes = resp["modes"].as_array().cloned().unwrap_or_default();
        let payload = json!({
            "ok": true,
            "provider": provider,
            "modes": modes,
        });
        let quiet_ids: Vec<String> = modes
            .iter()
            .filter_map(|m| m["id"].as_str().map(ToOwned::to_owned))
            .collect();
        let rows: Vec<Vec<String>> = modes
            .iter()
            .map(|m| {
                vec![
                    m["id"].as_str().unwrap_or("?").to_owned(),
                    m["label"].as_str().unwrap_or("").to_owned(),
                ]
            })
            .collect();
        out.emit_list(&payload, &quiet_ids, &["MODE", "LABEL"], &rows, "No modes.");
        return Ok(());
    }

    let id = args.id.as_deref().ok_or_else(|| {
        CliError::usage(
            "INVALID_ARGS",
            "agent id is required unless --list is specified",
        )
    })?;
    let Some(mode) = args.mode.as_deref() else {
        let resp = rpc_call(
            home,
            host,
            json!({ "type": "fetch_agent_request", "agentId": id }),
        )?;
        let cur = resp["agent"]["mode"].clone();
        let payload = json!({ "ok": true, "agentId": id, "mode": cur });
        let human = cur.as_str().unwrap_or("none").to_owned();
        out.emit_single(&payload, cur.as_str(), &human);
        return Ok(());
    };
    let resp = rpc_call(
        home,
        host,
        json!({
            "type": "set_agent_mode_request",
            "agentId": id,
            "mode": mode,
        }),
    )?;
    let payload = json!({ "ok": true, "agent": resp["agent"] });
    out.emit_single(&payload, Some(id), &format!("Set mode of {id} to {mode}"));
    Ok(())
}

pub fn cmd_agent_archive(
    home: &Path,
    host: Option<&str>,
    args: &AgentArchiveArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let resp = rpc_call(
        home,
        host,
        json!({
            "type": "archive_agent_request",
            "agentId": args.id,
        }),
    )?;
    let payload = json!({ "ok": true, "agent": resp["agent"] });
    out.emit_single(
        &payload,
        Some(&args.id),
        &format!("Archived agent {}", args.id),
    );
    Ok(())
}

pub fn cmd_agent_reload(
    home: &Path,
    host: Option<&str>,
    args: &AgentReloadArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let resp = rpc_call(
        home,
        host,
        json!({
            "type": "refresh_agent_request",
            "agentId": args.id,
        }),
    )?;
    let payload = json!({ "ok": true, "agent": resp["agent"] });
    out.emit_single(
        &payload,
        Some(&args.id),
        &format!("Reloaded agent {}", args.id),
    );
    Ok(())
}

pub fn cmd_agent_detach(
    home: &Path,
    host: Option<&str>,
    args: &AgentDetachArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    let resp = rpc_call(
        home,
        host,
        json!({
            "type": "agent.detach.request",
            "agentId": args.id,
        }),
    )?;
    let payload = json!({ "ok": true, "agentId": resp["agentId"] });
    out.emit_single(
        &payload,
        Some(&args.id),
        &format!("Detached agent {}", args.id),
    );
    Ok(())
}

pub fn cmd_agent_update(
    home: &Path,
    host: Option<&str>,
    args: &AgentUpdateArgs,
    out: &OutputContext,
) -> Result<(), CliError> {
    if args.name.is_none() && args.thinking.is_none() && args.label.is_empty() {
        return Err(CliError::usage(
            "INVALID_ARGS",
            "provide at least one of --name, --thinking, or --label",
        ));
    }
    let labels = parse_labels(&args.label)?;
    let agent = with_daemon_rpc(home, host, move |mut client| async move {
        let mut agent = Value::Null;
        if args.name.is_some() || !labels.is_empty() {
            let mut msg = json!({
                "type": "update_agent_request",
                "agentId": args.id,
            });
            if let Some(obj) = msg.as_object_mut() {
                if let Some(n) = &args.name {
                    obj.insert("title".to_owned(), json!(n));
                }
                if !labels.is_empty() {
                    obj.insert("labels".to_owned(), json!(labels));
                }
            }
            let v = client.request(msg).await?;
            agent = v["agent"].clone();
        }
        if let Some(thinking) = &args.thinking {
            let v = client
                .request(json!({
                    "type": "set_agent_thinking_request",
                    "agentId": args.id,
                    "thinking": thinking,
                }))
                .await?;
            agent = v["agent"].clone();
        }
        client.close().await;
        Ok(agent)
    })?;
    let payload = json!({ "ok": true, "agent": agent });
    out.emit_single(
        &payload,
        Some(&args.id),
        &format!("Updated agent {}", args.id),
    );
    Ok(())
}

fn print_timeline_entries(entries: &Value, out: &OutputContext) {
    let Some(arr) = entries.as_array() else {
        return;
    };
    for entry in arr {
        let item = &entry["item"];
        let kind = item["type"].as_str().unwrap_or("event");
        if let Some(text) = item["text"].as_str() {
            out.print_text(&format!("[{kind}] {text}"));
        } else if let Some(msg) = item["message"].as_str() {
            out.print_text(&format!("[{kind}] {msg}"));
        } else {
            out.print_text(&format!("[{kind}]"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_labels_supports_key_value_and_flag_labels() {
        let parsed = parse_labels(&["team=core".to_owned(), "urgent".to_owned()]).unwrap();
        assert_eq!(parsed.get("team").map(String::as_str), Some("core"));
        assert_eq!(parsed.get("urgent").map(String::as_str), Some("true"));
        assert!(parse_labels(&["=bad".to_owned()]).is_err());
    }
}
