//! `lyrel provider` and `lyrel usage` CLI subcommand handlers.

use std::path::{Path, PathBuf};

use clap::Subcommand;
use serde_json::{Map, Value, json};

use crate::commands::{emit_payload, insert_opt_str};
use crate::daemon_rpc_client::{check_wire_error, obj_map, with_daemon_rpc};
use crate::exit_code::CliError;
use crate::output::OutputContext;

/// Subcommands under `lyrel provider`.
#[derive(Debug, Subcommand)]
pub enum ProviderCommand {
    /// List available providers and their capabilities.
    #[command(alias = "list")]
    Ls,
    /// List models advertised by a provider.
    Models {
        /// Provider identifier.
        provider: String,
        /// Optional working directory context.
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
    /// Run diagnostic probe for a provider.
    Diagnostic {
        /// Provider identifier.
        provider: String,
    },
}

/// Dispatches `lyrel provider`.
pub fn cmd_provider(
    home: &Path,
    host: Option<&str>,
    command: &ProviderCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = match command {
        ProviderCommand::Ls => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request_typed(
                    "list_available_providers_request",
                    Map::new(),
                    "list_available_providers_response",
                )
                .await?;
            rpc.close().await;
            Ok(resp)
        })?,
        ProviderCommand::Models { provider, cwd } => {
            let mut body = obj_map(json!({ "provider": provider }));
            if let Some(dir) = cwd {
                body.insert("cwd".to_owned(), json!(dir.to_string_lossy()));
            }
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "list_provider_models_request",
                        body,
                        "list_provider_models_response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        ProviderCommand::Diagnostic { provider } => {
            let provider = provider.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
                        "provider_diagnostic_request",
                        obj_map(json!({ "provider": provider })),
                        "provider_diagnostic_response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(list) = p.get("providers").and_then(Value::as_array) {
            if list.is_empty() {
                return "No providers".to_owned();
            }
            list.iter()
                .map(|item| {
                    let id = item["provider"].as_str().unwrap_or("");
                    let avail = if item["available"].as_bool() == Some(true) {
                        "available"
                    } else {
                        "unavailable"
                    };
                    format!("{id} ({avail})")
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else if let Some(models) = p.get("models").and_then(Value::as_array) {
            models
                .iter()
                .map(|m| {
                    m["id"]
                        .as_str()
                        .or_else(|| m.as_str())
                        .unwrap_or("")
                        .to_owned()
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else if let Some(diag) = p.get("diagnostic").and_then(Value::as_str) {
            diag.to_owned()
        } else {
            p.to_string()
        }
    });
    Ok(())
}

/// Subcommands under `lyrel usage`.
#[derive(Debug, Subcommand)]
pub enum UsageCommand {
    /// List usage reports from all configured usage sources.
    #[command(alias = "list")]
    Ls {
        /// Optional agent ID filter.
        #[arg(long)]
        agent: Option<String>,
        /// Optional subset of report IDs.
        #[arg(long = "report-id")]
        report_ids: Vec<String>,
        /// Force refresh bypassing caches.
        #[arg(long)]
        refresh: bool,
    },
    /// Inspect one usage report by ID.
    Inspect {
        /// Usage report identifier.
        id: String,
        /// Optional agent ID context.
        #[arg(long)]
        agent: Option<String>,
        /// Force refresh bypassing caches.
        #[arg(long)]
        refresh: bool,
    },
}

/// Dispatches `lyrel usage`.
pub fn cmd_usage(
    home: &Path,
    host: Option<&str>,
    command: &UsageCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = match command {
        UsageCommand::Ls {
            agent,
            report_ids,
            refresh,
        } => {
            let mut body = Map::new();
            insert_opt_str(&mut body, "agentId", agent.as_deref());
            if !report_ids.is_empty() {
                body.insert("reportIds".to_owned(), json!(report_ids));
            }
            if *refresh {
                body.insert("forceRefresh".to_owned(), json!(true));
            }
            with_daemon_rpc(home, host, |mut rpc| async move {
                let (updates, done) = rpc
                    .request_stream(
                        "usage.list_reports.request",
                        body,
                        "usage.list_reports.update",
                        "usage.list_reports.response",
                    )
                    .await?;
                check_wire_error(&done)?;
                let reports: Vec<Value> = updates
                    .into_iter()
                    .filter_map(|u| u.get("report").cloned())
                    .collect();
                rpc.close().await;
                Ok(json!({ "ok": true, "reports": reports }))
            })?
        }
        UsageCommand::Inspect { id, agent, refresh } => {
            let target_id = id.clone();
            let mut body = obj_map(json!({ "reportIds": [target_id] }));
            insert_opt_str(&mut body, "agentId", agent.as_deref());
            if *refresh {
                body.insert("forceRefresh".to_owned(), json!(true));
            }
            with_daemon_rpc(home, host, |mut rpc| async move {
                let (updates, done) = rpc
                    .request_stream(
                        "usage.list_reports.request",
                        body,
                        "usage.list_reports.update",
                        "usage.list_reports.response",
                    )
                    .await?;
                check_wire_error(&done)?;
                let report = updates
                    .into_iter()
                    .filter_map(|u| u.get("report").cloned())
                    .find(|r| r.get("id").and_then(Value::as_str) == Some(target_id.as_str()));
                rpc.close().await;
                match report {
                    Some(r) => Ok(json!({ "ok": true, "report": r })),
                    None => Err(CliError::not_found(
                        "NOT_FOUND",
                        format!("usage report '{target_id}' not found"),
                    )),
                }
            })?
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(reports) = p.get("reports").and_then(Value::as_array) {
            if reports.is_empty() {
                return "No usage reports".to_owned();
            }
            reports
                .iter()
                .map(|r| {
                    let id = r["id"].as_str().unwrap_or("");
                    let status = r["report"]["status"].as_str().unwrap_or("unknown");
                    format!("{id} [{status}]")
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            serde_json::to_string_pretty(&p["report"]).unwrap_or_else(|_| p.to_string())
        }
    });
    Ok(())
}
