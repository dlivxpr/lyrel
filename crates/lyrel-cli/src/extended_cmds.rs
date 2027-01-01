//! `clap` definitions and real RPC/local handlers for Slice 9 Ticket 03's 11 subcommand groups:
//! `schedule`, `heartbeat`, `provider`, `usage`, `host`, `hub`, `access`, `auth`, `permit`,
//! `plugin` (all 12, with hidden `status` and `install` alias `add`), and `speech`.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use lyrel_daemon::hub_controller::{HubCliAuthStore, normalize_hub_url};
use lyrel_daemon::speech::cli::execute_speech_cli;
use lyrel_protocol::plugin_manifest::{
    PLUGIN_MANIFEST_FILENAME, parse_plugin_manifest, validate_plugin_id,
};
use serde_json::{Map, Value, json};

use crate::exit_code::{CliError, EXIT_OK};
use crate::extended_rpc::{
    check_wire_error, obj_map, require_owned_heartbeat, resolve_heartbeat_agent_id, with_daemon_rpc,
};
use crate::output::{OutputContext, OutputFormat};

// ---------------------------------------------------------------------------
// 1. schedule
// ---------------------------------------------------------------------------

/// Subcommands under `lyrel schedule`.
#[derive(Debug, Subcommand)]
pub enum ScheduleCommand {
    /// Create a persistent schedule targeting an existing or new agent.
    Create(ScheduleCreateArgs),
    /// List all persisted schedules.
    #[command(alias = "list")]
    Ls,
    /// Inspect one schedule by ID.
    Inspect {
        /// Schedule identifier.
        id: String,
    },
    /// Show recent run logs for a schedule.
    Logs {
        /// Schedule identifier.
        id: String,
    },
    /// Pause an active schedule.
    Pause {
        /// Schedule identifier.
        id: String,
    },
    /// Resume a paused schedule.
    Resume {
        /// Schedule identifier.
        id: String,
    },
    /// Delete a schedule by ID.
    Delete {
        /// Schedule identifier.
        id: String,
    },
    /// Trigger one immediate run of a schedule.
    RunOnce {
        /// Schedule identifier.
        id: String,
    },
    /// Update fields on an existing schedule.
    Update(ScheduleUpdateArgs),
}

/// Arguments for `schedule create`.
#[derive(Debug, Clone, Args)]
pub struct ScheduleCreateArgs {
    /// Prompt text executed on trigger.
    #[arg(long)]
    pub prompt: String,
    /// Optional human-readable name.
    #[arg(long)]
    pub name: Option<String>,
    /// 5-field cron expression (mutually exclusive with `--at` and `--every-ms`).
    #[arg(long, conflicts_with_all = ["at", "every_ms"])]
    pub cron: Option<String>,
    /// Optional IANA timezone for `--cron`.
    #[arg(long)]
    pub timezone: Option<String>,
    /// One-shot RFC-3339 timestamp.
    #[arg(long, conflicts_with_all = ["cron", "every_ms"])]
    pub at: Option<String>,
    /// Legacy fixed interval in milliseconds (`COMPAT(scheduleEveryMs)`).
    #[arg(long, conflicts_with_all = ["cron", "at"])]
    pub every_ms: Option<u64>,
    /// Existing target agent session ID.
    #[arg(long, conflicts_with = "cwd")]
    pub agent_id: Option<String>,
    /// Working directory for spawning a new agent per run.
    #[arg(long, conflicts_with = "agent_id")]
    pub cwd: Option<PathBuf>,
    /// Provider for newly spawned agents.
    #[arg(long)]
    pub provider: Option<String>,
    /// Model for newly spawned agents.
    #[arg(long)]
    pub model: Option<String>,
    /// Mode ID for newly spawned agents.
    #[arg(long)]
    pub mode: Option<String>,
    /// Maximum run count (loop convergence).
    #[arg(long)]
    pub max_runs: Option<u64>,
    /// Optional RFC-3339 expiry timestamp.
    #[arg(long)]
    pub expires_at: Option<String>,
    /// Execute immediately upon creation.
    #[arg(long)]
    pub run_on_create: bool,
    /// Archive newly spawned agents after completion.
    #[arg(long)]
    pub archive_on_finish: bool,
}

/// Arguments for `schedule update`.
#[derive(Debug, Clone, Args)]
pub struct ScheduleUpdateArgs {
    /// Schedule identifier.
    pub id: String,
    /// Updated name.
    #[arg(long)]
    pub name: Option<String>,
    /// Updated prompt.
    #[arg(long)]
    pub prompt: Option<String>,
    /// Updated 5-field cron expression.
    #[arg(long, conflicts_with_all = ["at", "every_ms"])]
    pub cron: Option<String>,
    /// Optional IANA timezone for `--cron`.
    #[arg(long)]
    pub timezone: Option<String>,
    /// Updated one-shot RFC-3339 timestamp.
    #[arg(long, conflicts_with_all = ["cron", "every_ms"])]
    pub at: Option<String>,
    /// Updated legacy fixed interval in milliseconds.
    #[arg(long, conflicts_with_all = ["cron", "at"])]
    pub every_ms: Option<u64>,
    /// Updated max run count.
    #[arg(long)]
    pub max_runs: Option<u64>,
    /// Updated RFC-3339 expiry timestamp.
    #[arg(long)]
    pub expires_at: Option<String>,
    /// Archive newly spawned agents on finish (`true` or `false`).
    #[arg(long)]
    pub archive_on_finish: Option<bool>,
}

/// Dispatches `lyrel schedule`.
pub fn cmd_schedule(
    home: &Path,
    host: Option<&str>,
    command: &ScheduleCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = match command {
        ScheduleCommand::Create(args) => {
            let cadence = build_cadence(
                args.cron.as_deref(),
                args.timezone.as_deref(),
                args.at.as_deref(),
                args.every_ms,
                true,
            )?
            .expect("required cadence");
            let target = if let Some(agent_id) = args.agent_id.as_deref() {
                json!({ "kind": "existing_agent", "agentId": agent_id })
            } else if let Some(cwd) = args.cwd.as_deref() {
                let mut t = obj_map(json!({
                    "kind": "new_agent",
                    "cwd": cwd.to_string_lossy(),
                }));
                if let Some(v) = args.provider.as_deref() {
                    t.insert("provider".to_owned(), json!(v));
                }
                if let Some(v) = args.model.as_deref() {
                    t.insert("model".to_owned(), json!(v));
                }
                if let Some(v) = args.mode.as_deref() {
                    t.insert("modeId".to_owned(), json!(v));
                }
                Value::Object(t)
            } else {
                return Err(CliError::usage(
                    "INVALID_ARGS",
                    "specify either --agent-id or --cwd for schedule target",
                ));
            };
            let mut body = obj_map(json!({
                "prompt": args.prompt,
                "cadence": cadence,
                "target": target,
            }));
            insert_opt_str(&mut body, "name", args.name.as_deref());
            insert_opt_u64(&mut body, "maxRuns", args.max_runs);
            insert_opt_str(&mut body, "expiresAt", args.expires_at.as_deref());
            if args.run_on_create {
                body.insert("runOnCreate".to_owned(), json!(true));
            }
            if args.archive_on_finish {
                body.insert("archiveOnFinish".to_owned(), json!(true));
            }
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request("schedule/create", body, "schedule/create/response")
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        ScheduleCommand::Ls => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request("schedule/list", Map::new(), "schedule/list/response")
                .await?;
            rpc.close().await;
            Ok(resp)
        })?,
        ScheduleCommand::Inspect { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "schedule/inspect",
                        obj_map(json!({ "scheduleId": id })),
                        "schedule/inspect/response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        ScheduleCommand::Logs { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "schedule/logs",
                        obj_map(json!({ "scheduleId": id })),
                        "schedule/logs/response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        ScheduleCommand::Pause { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "schedule/pause",
                        obj_map(json!({ "scheduleId": id })),
                        "schedule/pause/response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        ScheduleCommand::Resume { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "schedule/resume",
                        obj_map(json!({ "scheduleId": id })),
                        "schedule/resume/response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        ScheduleCommand::Delete { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "schedule/delete",
                        obj_map(json!({ "scheduleId": id })),
                        "schedule/delete/response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        ScheduleCommand::RunOnce { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "schedule/run-once",
                        obj_map(json!({ "scheduleId": id })),
                        "schedule/run-once/response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        ScheduleCommand::Update(args) => {
            let cadence = build_cadence(
                args.cron.as_deref(),
                args.timezone.as_deref(),
                args.at.as_deref(),
                args.every_ms,
                false,
            )?;
            let mut body = obj_map(json!({ "scheduleId": args.id }));
            insert_opt_str(&mut body, "name", args.name.as_deref());
            insert_opt_str(&mut body, "prompt", args.prompt.as_deref());
            if let Some(c) = cadence {
                body.insert("cadence".to_owned(), c);
            }
            insert_opt_u64(&mut body, "maxRuns", args.max_runs);
            insert_opt_str(&mut body, "expiresAt", args.expires_at.as_deref());
            if let Some(v) = args.archive_on_finish {
                body.insert("archiveOnFinish".to_owned(), json!(v));
            }
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request("schedule/update", body, "schedule/update/response")
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(list) = p.get("schedules").and_then(Value::as_array) {
            if list.is_empty() {
                return "No schedules".to_owned();
            }
            list.iter()
                .map(|s| {
                    format!(
                        "{} [{}] {}",
                        s["id"].as_str().unwrap_or(""),
                        s["status"].as_str().unwrap_or(""),
                        s["name"].as_str().unwrap_or("(unnamed)")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else if let Some(logs) = p.get("logs").and_then(Value::as_array) {
            if logs.is_empty() {
                return "No run logs".to_owned();
            }
            logs.iter()
                .map(|l| {
                    format!(
                        "{} [{}] {}",
                        l["runId"].as_str().unwrap_or(""),
                        l["status"].as_str().unwrap_or(""),
                        l["startedAt"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else if let Some(deleted) = p.get("deleted").and_then(Value::as_bool) {
            format!("Deleted: {deleted}")
        } else if let Some(sched) = p.get("schedule") {
            format!(
                "{} [{}] {}",
                sched["id"].as_str().unwrap_or(""),
                sched["status"].as_str().unwrap_or(""),
                sched["prompt"].as_str().unwrap_or("")
            )
        } else {
            p.to_string()
        }
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. heartbeat (agent-session-scoped wrapper over schedule)
// ---------------------------------------------------------------------------

/// Subcommands under `lyrel heartbeat`.
///
/// Wraps `schedule` scoped to the calling agent identified by `LYREL_AGENT_ID`
/// (with backward-compatible fallback to `PASEO_AGENT_ID`).
#[derive(Debug, Subcommand)]
pub enum HeartbeatCommand {
    /// Create a heartbeat schedule owned by the current agent session.
    Create(HeartbeatCreateArgs),
    /// Update a heartbeat schedule owned by the current agent session.
    Update(HeartbeatUpdateArgs),
    /// Delete a heartbeat schedule owned by the current agent session.
    Delete {
        /// Heartbeat schedule identifier.
        id: String,
    },
}

/// Arguments for `heartbeat create`.
#[derive(Debug, Clone, Args)]
pub struct HeartbeatCreateArgs {
    /// Prompt delivered to the current agent session when the heartbeat fires.
    #[arg(long)]
    pub prompt: String,
    /// Optional heartbeat display name.
    #[arg(long)]
    pub name: Option<String>,
    /// 5-field cron expression.
    #[arg(long, conflicts_with_all = ["at", "every_ms"])]
    pub cron: Option<String>,
    /// Optional IANA timezone for `--cron`.
    #[arg(long)]
    pub timezone: Option<String>,
    /// One-shot RFC-3339 timestamp.
    #[arg(long, conflicts_with_all = ["cron", "every_ms"])]
    pub at: Option<String>,
    /// Legacy fixed interval in milliseconds.
    #[arg(long, conflicts_with_all = ["cron", "at"])]
    pub every_ms: Option<u64>,
    /// Maximum run count.
    #[arg(long)]
    pub max_runs: Option<u64>,
    /// Optional RFC-3339 expiry timestamp.
    #[arg(long)]
    pub expires_at: Option<String>,
    /// Execute immediately on creation.
    #[arg(long)]
    pub run_on_create: bool,
}

/// Arguments for `heartbeat update`.
#[derive(Debug, Clone, Args)]
pub struct HeartbeatUpdateArgs {
    /// Heartbeat schedule identifier.
    pub id: String,
    /// Updated name.
    #[arg(long)]
    pub name: Option<String>,
    /// Updated prompt.
    #[arg(long)]
    pub prompt: Option<String>,
    /// Updated 5-field cron expression.
    #[arg(long, conflicts_with_all = ["at", "every_ms"])]
    pub cron: Option<String>,
    /// Optional IANA timezone for `--cron`.
    #[arg(long)]
    pub timezone: Option<String>,
    /// Updated one-shot RFC-3339 timestamp.
    #[arg(long, conflicts_with_all = ["cron", "every_ms"])]
    pub at: Option<String>,
    /// Updated legacy fixed interval in milliseconds.
    #[arg(long, conflicts_with_all = ["cron", "at"])]
    pub every_ms: Option<u64>,
    /// Updated max run count.
    #[arg(long)]
    pub max_runs: Option<u64>,
    /// Updated RFC-3339 expiry timestamp.
    #[arg(long)]
    pub expires_at: Option<String>,
}

/// Dispatches `lyrel heartbeat`.
pub fn cmd_heartbeat(
    home: &Path,
    host: Option<&str>,
    command: &HeartbeatCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let caller_agent_id = resolve_heartbeat_agent_id()?;
    let payload = match command {
        HeartbeatCommand::Create(args) => {
            let cadence = build_cadence(
                args.cron.as_deref(),
                args.timezone.as_deref(),
                args.at.as_deref(),
                args.every_ms,
                true,
            )?
            .expect("required cadence");
            let mut body = obj_map(json!({
                "prompt": args.prompt,
                "cadence": cadence,
                "target": { "kind": "existing_agent", "agentId": caller_agent_id },
            }));
            insert_opt_str(&mut body, "name", args.name.as_deref());
            insert_opt_u64(&mut body, "maxRuns", args.max_runs);
            insert_opt_str(&mut body, "expiresAt", args.expires_at.as_deref());
            if args.run_on_create {
                body.insert("runOnCreate".to_owned(), json!(true));
            }
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request("schedule/create", body, "schedule/create/response")
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        HeartbeatCommand::Update(args) => {
            let id = args.id.clone();
            let cadence = build_cadence(
                args.cron.as_deref(),
                args.timezone.as_deref(),
                args.at.as_deref(),
                args.every_ms,
                false,
            )?;
            let mut body = obj_map(json!({ "scheduleId": id }));
            insert_opt_str(&mut body, "name", args.name.as_deref());
            insert_opt_str(&mut body, "prompt", args.prompt.as_deref());
            if let Some(c) = cadence {
                body.insert("cadence".to_owned(), c);
            }
            insert_opt_u64(&mut body, "maxRuns", args.max_runs);
            insert_opt_str(&mut body, "expiresAt", args.expires_at.as_deref());
            with_daemon_rpc(home, host, |mut rpc| async move {
                let inspected = rpc
                    .request(
                        "schedule/inspect",
                        obj_map(json!({ "scheduleId": id })),
                        "schedule/inspect/response",
                    )
                    .await?;
                require_owned_heartbeat(&inspected["schedule"], &caller_agent_id)?;
                let resp = rpc
                    .request("schedule/update", body, "schedule/update/response")
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        HeartbeatCommand::Delete { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let inspected = rpc
                    .request(
                        "schedule/inspect",
                        obj_map(json!({ "scheduleId": id })),
                        "schedule/inspect/response",
                    )
                    .await?;
                require_owned_heartbeat(&inspected["schedule"], &caller_agent_id)?;
                let resp = rpc
                    .request(
                        "schedule/delete",
                        obj_map(json!({ "scheduleId": id })),
                        "schedule/delete/response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(deleted) = p.get("deleted").and_then(Value::as_bool) {
            format!("Heartbeat deleted: {deleted}")
        } else if let Some(s) = p.get("schedule") {
            format!(
                "Heartbeat {} [{}] {}",
                s["id"].as_str().unwrap_or(""),
                s["status"].as_str().unwrap_or(""),
                s["name"].as_str().unwrap_or("")
            )
        } else {
            p.to_string()
        }
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. provider
// ---------------------------------------------------------------------------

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
                .request(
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
                    .request(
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
                    .request(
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

// ---------------------------------------------------------------------------
// 4. usage
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// 5. host
// ---------------------------------------------------------------------------

/// Subcommands under `lyrel host`.
#[derive(Debug, Subcommand)]
pub enum HostCommand {
    /// List registered connected hosts.
    #[command(alias = "list")]
    Ls,
    /// Register a new connected host.
    Add {
        /// Connection URI or invite link.
        connection: String,
        /// Optional display label.
        #[arg(long)]
        label: Option<String>,
        /// Optional deduplication key scoped to the caller.
        #[arg(long)]
        source_key: Option<String>,
        /// Metadata entries formatted as `key=value`.
        #[arg(long = "meta")]
        meta: Vec<String>,
    },
    /// Update a registered connected host.
    Update {
        /// Host registration ID.
        registration_id: String,
        /// New display label.
        #[arg(long, conflicts_with = "clear_label")]
        label: Option<String>,
        /// Clear the display label.
        #[arg(long)]
        clear_label: bool,
        /// Replacement connection string.
        #[arg(long)]
        connection: Option<String>,
        /// Unpin and replace remote identity (requires `--connection`).
        #[arg(long)]
        replace_identity: bool,
        /// Set enabled state (`true` or `false`).
        #[arg(long)]
        enabled: Option<bool>,
        /// Replacement metadata entries formatted as `key=value`.
        #[arg(long = "meta")]
        meta: Vec<String>,
    },
    /// Inspect one connected host registration by ID (or `serverId`).
    Inspect {
        /// Host registration ID or `serverId`.
        id: String,
    },
    /// Enable a connected host registration.
    Enable {
        /// Host registration ID.
        id: String,
    },
    /// Disable a connected host registration.
    Disable {
        /// Host registration ID.
        id: String,
    },
    /// Remove a connected host registration.
    Rm {
        /// Host registration ID.
        id: String,
    },
}

/// Dispatches `lyrel host`.
pub fn cmd_host(
    home: &Path,
    host: Option<&str>,
    command: &HostCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = match command {
        HostCommand::Ls => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request("hosts.list.request", Map::new(), "hosts.list.response")
                .await?;
            rpc.close().await;
            Ok(resp)
        })?,
        HostCommand::Add {
            connection,
            label,
            source_key,
            meta,
        } => {
            let metadata = parse_kv_meta(meta)?;
            let mut input = obj_map(json!({ "connection": connection }));
            insert_opt_str(&mut input, "label", label.as_deref());
            insert_opt_str(&mut input, "sourceKey", source_key.as_deref());
            if !metadata.is_empty() {
                input.insert("metadata".to_owned(), json!(metadata));
            }
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "hosts.add.request",
                        obj_map(json!({ "input": input })),
                        "hosts.add.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        HostCommand::Update {
            registration_id,
            label,
            clear_label,
            connection,
            replace_identity,
            enabled,
            meta,
        } => {
            let mut patch = Map::new();
            if *clear_label {
                patch.insert("label".to_owned(), Value::Null);
            } else if let Some(l) = label {
                patch.insert("label".to_owned(), json!(l));
            }
            if let Some(c) = connection {
                patch.insert("connection".to_owned(), json!(c));
            }
            if *replace_identity {
                patch.insert("replaceIdentity".to_owned(), json!(true));
            }
            if let Some(e) = enabled {
                patch.insert("enabled".to_owned(), json!(e));
            }
            if !meta.is_empty() {
                patch.insert("metadata".to_owned(), json!(parse_kv_meta(meta)?));
            }
            let reg_id = registration_id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "hosts.update.request",
                        obj_map(json!({ "registrationId": reg_id, "patch": patch })),
                        "hosts.update.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        HostCommand::Inspect { id } => {
            let target = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request("hosts.list.request", Map::new(), "hosts.list.response")
                    .await?;
                rpc.close().await;
                let hosts = resp["directory"]["hosts"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let found = hosts.into_iter().find(|h| {
                    h.get("registrationId").and_then(Value::as_str) == Some(target.as_str())
                        || h.get("serverId").and_then(Value::as_str) == Some(target.as_str())
                });
                match found {
                    Some(h) => Ok(json!({ "ok": true, "host": h })),
                    None => Err(CliError::not_found(
                        "HOST_UNKNOWN",
                        format!("connected host '{target}' not found"),
                    )),
                }
            })?
        }
        HostCommand::Enable { id } => {
            let reg_id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "hosts.update.request",
                        obj_map(json!({ "registrationId": reg_id, "patch": { "enabled": true } })),
                        "hosts.update.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        HostCommand::Disable { id } => {
            let reg_id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "hosts.update.request",
                        obj_map(json!({ "registrationId": reg_id, "patch": { "enabled": false } })),
                        "hosts.update.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        HostCommand::Rm { id } => {
            let reg_id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "hosts.remove.request",
                        obj_map(json!({ "registrationId": reg_id })),
                        "hosts.remove.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(list) = p
            .get("directory")
            .and_then(|d| d.get("hosts"))
            .and_then(Value::as_array)
        {
            if list.is_empty() {
                return "No connected hosts".to_owned();
            }
            list.iter()
                .map(|h| {
                    format!(
                        "{} [{}] {}",
                        h["registrationId"].as_str().unwrap_or(""),
                        h["status"].as_str().unwrap_or(""),
                        h["label"]
                            .as_str()
                            .or_else(|| h["targetDescription"].as_str())
                            .unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else if let Some(h) = p.get("host") {
            format!(
                "{} [{}] {}",
                h["registrationId"].as_str().unwrap_or(""),
                h["status"].as_str().unwrap_or(""),
                h["label"].as_str().unwrap_or("")
            )
        } else {
            "OK".to_owned()
        }
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// 6. hub
// ---------------------------------------------------------------------------

/// Subcommands under `lyrel hub`.
#[derive(Debug, Subcommand)]
pub enum HubCommand {
    /// Store a human CLI credential in isolated `$LYREL_HOME/hub-cli-auth.json`.
    Login {
        /// Hub origin URL.
        #[arg(long)]
        url: String,
        /// Optional human user identifier.
        #[arg(long)]
        user_id: Option<String>,
        /// Read access token from the first line of stdin.
        #[arg(long)]
        token_stdin: bool,
    },
    /// Initialize a Hub project configuration file in the current directory.
    Init {
        /// Optional target directory.
        dir: Option<PathBuf>,
    },
    /// Connect this daemon to a Hub control plane.
    Connect {
        /// Hub origin URL.
        #[arg(long)]
        url: String,
        /// Read enrollment token from stdin.
        #[arg(long)]
        token_stdin: bool,
        /// Explicit permissions granted to the Hub relationship.
        #[arg(long = "perm")]
        permissions: Vec<String>,
    },
    /// Show the daemon's current Hub relationship status.
    Status,
    /// Disconnect this daemon from its Hub relationship.
    Disconnect {
        /// Force local disconnect if remote revocation is unreachable.
        #[arg(long)]
        force: bool,
    },
    /// Inspect or modify permissions granted to the Hub relationship.
    Permissions {
        /// Permissions action.
        #[command(subcommand)]
        command: HubPermissionsCommand,
    },
    /// List Hub projects (requires Hub control-plane API support).
    Projects {
        /// Optional Hub origin URL override.
        #[arg(long)]
        url: Option<String>,
    },
    /// Export a Hub project bundle (requires Hub control-plane API support).
    Export {
        /// Optional project path.
        path: Option<PathBuf>,
    },
    /// Deploy a project to Hub (requires Hub control-plane API support).
    Deploy {
        /// Optional project path.
        path: Option<PathBuf>,
    },
    /// Run a Hub project workflow (requires Hub control-plane API support).
    Run {
        /// Optional workflow name or ID.
        target: Option<String>,
    },
    /// Clear the human CLI credential from `$LYREL_HOME/hub-cli-auth.json`.
    Logout {
        /// Hub origin URL (clears all stored origins when omitted).
        #[arg(long)]
        url: Option<String>,
    },
}

/// Subcommands under `lyrel hub permissions`.
#[derive(Debug, Subcommand)]
pub enum HubPermissionsCommand {
    /// List effective permissions granted to the Hub relationship.
    List,
    /// Grant one permission to the Hub relationship.
    Grant {
        /// Daemon permission string (e.g. `hub.execute`).
        perm: String,
    },
    /// Revoke one permission from the Hub relationship.
    Revoke {
        /// Daemon permission string.
        perm: String,
    },
}

/// Dispatches `lyrel hub`.
pub fn cmd_hub(
    home: &Path,
    host: Option<&str>,
    command: &HubCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = match command {
        HubCommand::Login {
            url,
            user_id,
            token_stdin,
        } => {
            let token = read_secret_line(*token_stdin, "Hub access token: ", out)?;
            let store = HubCliAuthStore::new(home.to_path_buf());
            let origin = store
                .set_credential(url, token, user_id.clone())
                .map_err(|err| CliError::from_daemon_code("INVALID_ARGS", err.to_string()))?;
            json!({ "ok": true, "origin": origin, "storedIn": store.file_path().to_string_lossy() })
        }
        HubCommand::Logout { url } => {
            let store = HubCliAuthStore::new(home.to_path_buf());
            if let Some(target) = url {
                let origin = normalize_hub_url(target)
                    .map_err(|err| CliError::usage("INVALID_ARGS", err.to_string()))?;
                let removed = store
                    .clear_credential(&origin)
                    .map_err(|err| CliError::runtime("STORAGE_ERROR", err.to_string()))?;
                json!({ "ok": true, "origin": origin, "removed": removed })
            } else {
                let origins = store
                    .list_origins()
                    .map_err(|err| CliError::runtime("STORAGE_ERROR", err.to_string()))?;
                let mut removed = Vec::new();
                for origin in origins {
                    if store.clear_credential(&origin).unwrap_or(false) {
                        removed.push(origin);
                    }
                }
                json!({ "ok": true, "removedOrigins": removed })
            }
        }
        HubCommand::Connect {
            url,
            token_stdin,
            permissions,
        } => {
            let token = read_secret_line(*token_stdin, "Hub enrollment token: ", out)?;
            let url = url.clone();
            let perms = permissions.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "hub.management.daemon.connect.request",
                        obj_map(json!({
                            "hubUrl": url,
                            "token": token,
                            "permissions": perms,
                        })),
                        "hub.management.daemon.connect.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        HubCommand::Status => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request(
                    "hub.management.daemon.get_status.request",
                    Map::new(),
                    "hub.management.daemon.get_status.response",
                )
                .await?;
            rpc.close().await;
            Ok(resp)
        })?,
        HubCommand::Disconnect { force } => {
            let force = *force;
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "hub.management.daemon.disconnect.request",
                        obj_map(json!({ "force": force })),
                        "hub.management.daemon.disconnect.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        HubCommand::Permissions { command } => match command {
            HubPermissionsCommand::List => with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "hub.management.daemon.get_status.request",
                        Map::new(),
                        "hub.management.daemon.get_status.response",
                    )
                    .await?;
                rpc.close().await;
                let perms = resp["status"]["permissions"].clone();
                Ok(json!({ "ok": true, "permissions": perms, "status": resp["status"] }))
            })?,
            HubPermissionsCommand::Grant { perm } => {
                let perm = perm.clone();
                with_daemon_rpc(home, host, |mut rpc| async move {
                    let resp = rpc
                        .request(
                            "hub.management.daemon.permissions.update.request",
                            obj_map(json!({ "grant": [perm], "revoke": [] })),
                            "hub.management.daemon.permissions.update.response",
                        )
                        .await?;
                    rpc.close().await;
                    Ok(resp)
                })?
            }
            HubPermissionsCommand::Revoke { perm } => {
                let perm = perm.clone();
                with_daemon_rpc(home, host, |mut rpc| async move {
                    let resp = rpc
                        .request(
                            "hub.management.daemon.permissions.update.request",
                            obj_map(json!({ "grant": [], "revoke": [perm] })),
                            "hub.management.daemon.permissions.update.response",
                        )
                        .await?;
                    rpc.close().await;
                    Ok(resp)
                })?
            }
        },
        HubCommand::Init { dir: _ }
        | HubCommand::Projects { url: _ }
        | HubCommand::Export { path: _ }
        | HubCommand::Deploy { path: _ }
        | HubCommand::Run { target: _ } => {
            let store = HubCliAuthStore::new(home.to_path_buf());
            let origins = store.list_origins().unwrap_or_default();
            if origins.is_empty() {
                return Err(CliError::auth_denied(
                    "HUB_LOGIN_REQUIRED",
                    "no Hub CLI credential found; run `lyrel hub login --url <origin> --token-stdin` first",
                ));
            }
            return Err(CliError::runtime(
                "HUB_API_UNAVAILABLE",
                "remote Hub project control-plane API is not configured in this daemon build",
            ));
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(status) = p.get("status") {
            let state = status["state"].as_str().unwrap_or("unknown");
            format!("Hub state: {state}")
        } else if let Some(origin) = p.get("origin").and_then(Value::as_str) {
            format!("OK ({origin})")
        } else {
            p.to_string()
        }
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// 7. access
// ---------------------------------------------------------------------------

/// Subcommands under `lyrel access`.
#[derive(Debug, Subcommand)]
pub enum AccessCommand {
    /// Show daemon access policy and current caller account.
    Status,
    /// Enable protected access mode (`mode: "protected"`).
    Enable,
    /// Switch to open access mode (`mode: "open"`).
    Disable,
    /// Latch `relayRequiresAuth` on (one-way security tightening).
    RequireRelayInvites,
    /// Create a pairing/account invitation.
    Invite {
        /// Account label for a new account invitation.
        #[arg(long, conflicts_with = "account")]
        label: Option<String>,
        /// Existing account ID to invite into.
        #[arg(long, conflicts_with = "label")]
        account: Option<String>,
        /// Explicit permissions granted to a new account.
        #[arg(long = "perm")]
        permissions: Vec<String>,
        /// Invitation TTL in seconds (`1..=2592000`).
        #[arg(long)]
        ttl: Option<u64>,
    },
    /// List accounts and pending invitations.
    #[command(alias = "list")]
    Ls,
    /// Revoke an invitation, credential, or account.
    Revoke {
        /// Identifier (`inv_*`, `cred_*`, or account ID).
        id: String,
        /// Explicit target kind (`invitation`, `credential`, or `account`).
        #[arg(long)]
        kind: Option<String>,
    },
}

/// Dispatches `lyrel access`.
pub fn cmd_access(
    home: &Path,
    host: Option<&str>,
    command: &AccessCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = match command {
        AccessCommand::Status => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request(
                    "access.status.get.request",
                    Map::new(),
                    "access.status.get.response",
                )
                .await?;
            rpc.close().await;
            Ok(resp)
        })?,
        AccessCommand::Enable => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request(
                    "access.policy.set.request",
                    obj_map(json!({ "mode": "protected" })),
                    "access.policy.set.response",
                )
                .await?;
            rpc.close().await;
            Ok(resp)
        })?,
        AccessCommand::Disable => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request(
                    "access.policy.set.request",
                    obj_map(json!({ "mode": "open" })),
                    "access.policy.set.response",
                )
                .await?;
            rpc.close().await;
            Ok(resp)
        })?,
        AccessCommand::RequireRelayInvites => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request(
                    "access.policy.set.request",
                    obj_map(json!({ "relayRequiresAuth": true })),
                    "access.policy.set.response",
                )
                .await?;
            rpc.close().await;
            Ok(resp)
        })?,
        AccessCommand::Invite {
            label,
            account,
            permissions,
            ttl,
        } => {
            let mut body = Map::new();
            if let Some(acc_id) = account {
                body.insert("targetKind".to_owned(), json!("existing_account"));
                body.insert("targetAccountId".to_owned(), json!(acc_id));
            } else {
                body.insert("targetKind".to_owned(), json!("new_account"));
                body.insert(
                    "targetLabel".to_owned(),
                    json!(label.as_deref().unwrap_or("Invited device")),
                );
                let perms = if permissions.is_empty() {
                    vec!["daemon.read".to_owned()]
                } else {
                    permissions.clone()
                };
                body.insert("targetPermissions".to_owned(), json!(perms));
            }
            if let Some(secs) = ttl {
                body.insert("expiresInMs".to_owned(), json!(secs.saturating_mul(1_000)));
            }
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "access.invitation.create.request",
                        body,
                        "access.invitation.create.response",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        AccessCommand::Ls => with_daemon_rpc(home, host, |mut rpc| async move {
            let accounts = rpc
                .request(
                    "access.accounts.list.request",
                    Map::new(),
                    "access.accounts.list.response",
                )
                .await?;
            let invitations = rpc
                .request(
                    "access.invitation.list.request",
                    Map::new(),
                    "access.invitation.list.response",
                )
                .await?;
            rpc.close().await;
            Ok(json!({
                "ok": true,
                "accounts": accounts.get("accounts").cloned().unwrap_or_else(|| json!([])),
                "invitations": invitations.get("invitations").cloned().unwrap_or_else(|| json!([])),
            }))
        })?,
        AccessCommand::Revoke { id, kind } => {
            let resolved_kind = kind
                .as_deref()
                .map(str::to_ascii_lowercase)
                .unwrap_or_else(|| {
                    if id.starts_with("inv_") {
                        "invitation".to_owned()
                    } else if id.starts_with("cred_") {
                        "credential".to_owned()
                    } else {
                        "account".to_owned()
                    }
                });
            let id = id.clone();
            match resolved_kind.as_str() {
                "invitation" => with_daemon_rpc(home, host, |mut rpc| async move {
                    let resp = rpc
                        .request(
                            "access.invitation.revoke.request",
                            obj_map(json!({ "invitationId": id })),
                            "access.invitation.revoke.response",
                        )
                        .await?;
                    rpc.close().await;
                    Ok(resp)
                })?,
                "credential" => with_daemon_rpc(home, host, |mut rpc| async move {
                    let resp = rpc
                        .request(
                            "access.credential.revoke.request",
                            obj_map(json!({ "credentialId": id })),
                            "access.credential.revoke.response",
                        )
                        .await?;
                    rpc.close().await;
                    Ok(resp)
                })?,
                "account" => with_daemon_rpc(home, host, |mut rpc| async move {
                    let resp = rpc
                        .request(
                            "access.account.revoke.request",
                            obj_map(json!({ "accountId": id })),
                            "access.account.revoke.response",
                        )
                        .await?;
                    rpc.close().await;
                    Ok(resp)
                })?,
                other => {
                    return Err(CliError::usage(
                        "INVALID_ARGS",
                        format!(
                            "unknown revoke kind '{other}' (expected invitation, credential, or account)"
                        ),
                    ));
                }
            }
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(policy) = p.get("policy") {
            format!(
                "mode: {}, relayRequiresAuth: {}",
                policy["mode"].as_str().unwrap_or("unknown"),
                policy["relayRequiresAuth"].as_bool().unwrap_or(false)
            )
        } else if let Some(inv) = p.get("invitation") {
            format!(
                "Invitation: {}\nToken: {}",
                inv["id"].as_str().unwrap_or(""),
                p["token"].as_str().unwrap_or("")
            )
        } else if let Some(revoked) = p.get("revoked").and_then(Value::as_bool) {
            format!("Revoked: {revoked}")
        } else {
            p.to_string()
        }
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// 8. auth (Plugin authentication sources — distinct from daemon pairing!)
// ---------------------------------------------------------------------------

/// Subcommands under `lyrel auth` (plugin authentication sources, not daemon pairing).
#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// List registered plugin authentication sources.
    #[command(alias = "list")]
    Ls,
    /// Start an interactive login flow for a plugin authentication source.
    Login {
        /// Plugin authentication source ID.
        source_id: String,
        /// Authentication method ID.
        #[arg(long)]
        method: String,
    },
    /// Start an authentication attempt for a plugin authentication source.
    Start {
        /// Plugin authentication source ID.
        source_id: String,
        /// Authentication method ID.
        #[arg(long)]
        method: String,
    },
    /// Inspect an active or recent authentication attempt.
    Observe {
        /// Authentication attempt ID.
        attempt_id: String,
    },
    /// Submit prompt input for a waiting authentication attempt.
    Input {
        /// Authentication attempt ID.
        attempt_id: String,
        /// Prompt ID returned by `start` or `observe`.
        #[arg(long)]
        prompt: String,
        /// Read input value from stdin (recommended for secrets).
        #[arg(long)]
        value_stdin: bool,
    },
    /// Cancel a running authentication attempt.
    Cancel {
        /// Authentication attempt ID.
        attempt_id: String,
    },
    /// Disconnect a plugin authentication source.
    Disconnect {
        /// Plugin authentication source ID.
        source_id: String,
    },
    /// Revoke credentials for a plugin authentication source.
    Revoke {
        /// Plugin authentication source ID.
        source_id: String,
    },
}

/// Dispatches `lyrel auth`.
pub fn cmd_auth(
    home: &Path,
    host: Option<&str>,
    command: &AuthCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = match command {
        AuthCommand::Ls => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request(
                    "authentication.list_sources.request",
                    Map::new(),
                    "authentication.list_sources.response",
                )
                .await?;
            check_wire_error(&resp)?;
            rpc.close().await;
            Ok(resp)
        })?,
        AuthCommand::Login { source_id, method } | AuthCommand::Start { source_id, method } => {
            let source_id = source_id.clone();
            let method = method.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let is_local = !rpc.is_remote;
                let resp = rpc
                    .request(
                        "authentication.start.request",
                        obj_map(json!({
                            "sourceId": source_id,
                            "methodId": method,
                            "isLocalClient": is_local,
                        })),
                        "authentication.start.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        AuthCommand::Observe { attempt_id } => {
            let attempt_id = attempt_id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "authentication.observe_attempt.request",
                        obj_map(json!({ "attemptId": attempt_id })),
                        "authentication.observe_attempt.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        AuthCommand::Input {
            attempt_id,
            prompt,
            value_stdin,
        } => {
            // Never log or echo the submitted authentication value.
            let value = read_secret_line(*value_stdin, "Auth input value: ", out)?;
            let attempt_id = attempt_id.clone();
            let prompt = prompt.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "authentication.input.request",
                        obj_map(json!({
                            "attemptId": attempt_id,
                            "promptId": prompt,
                            "value": value,
                        })),
                        "authentication.input.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        AuthCommand::Cancel { attempt_id } => {
            let attempt_id = attempt_id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "authentication.cancel.request",
                        obj_map(json!({ "attemptId": attempt_id })),
                        "authentication.cancel.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        AuthCommand::Disconnect { source_id } => {
            let source_id = source_id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "authentication.disconnect.request",
                        obj_map(json!({ "sourceId": source_id })),
                        "authentication.disconnect.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        AuthCommand::Revoke { source_id } => {
            let source_id = source_id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "authentication.revoke.request",
                        obj_map(json!({ "sourceId": source_id })),
                        "authentication.revoke.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(sources) = p.get("sources").and_then(Value::as_array) {
            if sources.is_empty() {
                return "No plugin authentication sources".to_owned();
            }
            sources
                .iter()
                .map(|s| {
                    format!(
                        "{} [{}] {}",
                        s["id"].as_str().unwrap_or(""),
                        s["status"].as_str().unwrap_or(""),
                        s["label"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else if let Some(att) = p.get("attempt") {
            format!(
                "Attempt {} [{}]",
                att["id"].as_str().unwrap_or(""),
                att["state"].as_str().unwrap_or("")
            )
        } else {
            "OK".to_owned()
        }
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// 9. permit
// ---------------------------------------------------------------------------

/// Subcommands under `lyrel permit`.
#[derive(Debug, Subcommand)]
pub enum PermitCommand {
    /// List pending permission requests across agents.
    #[command(alias = "list")]
    Ls {
        /// Optional agent ID filter.
        #[arg(long)]
        agent: Option<String>,
    },
    /// Allow a pending permission request.
    Allow {
        /// Target agent session ID.
        agent_id: String,
        /// Pending permission request ID.
        permission_id: String,
        /// Optional explicit option ID to select (defaults to `allow`).
        #[arg(long)]
        option: Option<String>,
        /// Optional response message.
        #[arg(long)]
        message: Option<String>,
    },
    /// Deny a pending permission request.
    Deny {
        /// Target agent session ID.
        agent_id: String,
        /// Pending permission request ID.
        permission_id: String,
        /// Optional explicit option ID to select.
        #[arg(long)]
        option: Option<String>,
        /// Optional denial message.
        #[arg(long)]
        message: Option<String>,
    },
}

/// Dispatches `lyrel permit`.
pub fn cmd_permit(
    home: &Path,
    host: Option<&str>,
    command: &PermitCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = match command {
        PermitCommand::Ls { agent } => {
            let filter_agent = agent.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let agent_ids = if let Some(id) = filter_agent {
                    vec![id]
                } else {
                    let list = rpc
                        .request("fetch_agents_request", Map::new(), "fetch_agents_response")
                        .await?;
                    list.get("entries")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|e| {
                                    e.get("id").and_then(Value::as_str).map(ToOwned::to_owned)
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default()
                };
                let mut pending = Vec::new();
                for agent_id in agent_ids {
                    let detail = rpc
                        .request(
                            "fetch_agent_request",
                            obj_map(json!({ "agentId": agent_id })),
                            "fetch_agent_response",
                        )
                        .await?;
                    if let Some(perms) = detail.get("pendingPermissions").and_then(Value::as_array)
                    {
                        for perm in perms {
                            pending.push(json!({
                                "agentId": agent_id,
                                "permission": perm,
                            }));
                        }
                    }
                }
                rpc.close().await;
                Ok(json!({ "ok": true, "pending": pending }))
            })?
        }
        PermitCommand::Allow {
            agent_id,
            permission_id,
            option,
            message,
        } => {
            let mut body = obj_map(json!({
                "agentId": agent_id,
                "permissionId": permission_id,
                "optionId": option.as_deref().unwrap_or("allow"),
                "cancelled": false,
            }));
            insert_opt_str(&mut body, "message", message.as_deref());
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "agent_permission_response",
                        body,
                        "agent_permission_resolved",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PermitCommand::Deny {
            agent_id,
            permission_id,
            option,
            message,
        } => {
            let mut body = obj_map(json!({
                "agentId": agent_id,
                "permissionId": permission_id,
                "cancelled": true,
            }));
            insert_opt_str(&mut body, "optionId", option.as_deref());
            insert_opt_str(&mut body, "message", message.as_deref());
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "agent_permission_response",
                        body,
                        "agent_permission_resolved",
                    )
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(pending) = p.get("pending").and_then(Value::as_array) {
            if pending.is_empty() {
                return "No pending permissions".to_owned();
            }
            pending
                .iter()
                .map(|item| {
                    format!(
                        "{}: {}",
                        item["agentId"].as_str().unwrap_or(""),
                        item["permission"]["id"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            format!(
                "Resolved {} ({})",
                p["permissionId"].as_str().unwrap_or(""),
                p["agentId"].as_str().unwrap_or("")
            )
        }
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// 10. plugin (all 12 subcommands; `status` hidden; `install` alias `add`)
// ---------------------------------------------------------------------------

/// Subcommands under `lyrel plugin` (all 12 subcommands).
#[derive(Debug, Subcommand)]
pub enum PluginCommand {
    /// Scaffold a new plugin directory with a valid `lyrel-plugin.json`.
    Init {
        /// Destination directory path.
        dir: PathBuf,
        /// Plugin identifier (defaults to directory basename).
        #[arg(long)]
        id: Option<String>,
        /// Human-readable plugin display name.
        #[arg(long)]
        name: Option<String>,
        /// Initial semantic version.
        #[arg(long, default_value = "0.1.0")]
        version: String,
        /// Overwrite existing manifest/entry files.
        #[arg(long)]
        force: bool,
    },
    /// List installed plugins (or inspect one plugin by ID).
    #[command(alias = "list")]
    Ls {
        /// Optional plugin ID filter.
        id: Option<String>,
    },
    /// Hidden status alias for installed plugins.
    #[command(hide = true)]
    Status {
        /// Optional plugin ID filter.
        id: Option<String>,
    },
    /// Retrieve bounded redacted tail logs for a plugin.
    Logs {
        /// Plugin identifier.
        id: String,
    },
    /// Install a plugin from a local directory or Git source (alias: `add`).
    #[command(alias = "add")]
    Install {
        /// Local directory path or Git repository URL.
        target: Option<String>,
        /// Explicit local directory path.
        #[arg(long)]
        path: Option<PathBuf>,
        /// Explicit Git repository source URL.
        #[arg(long)]
        source: Option<String>,
        /// Override installed plugin ID.
        #[arg(long)]
        id: Option<String>,
        /// Optional Git ref or tag.
        #[arg(long = "ref")]
        git_ref: Option<String>,
        /// Optional subdirectory inside the Git repository.
        #[arg(long)]
        plugin_path: Option<String>,
    },
    /// Preview or apply updates for Git-managed plugins.
    Update {
        /// Optional plugin ID filter.
        id: Option<String>,
        /// Preview update proposals without mutating installed plugins.
        #[arg(long)]
        preview: bool,
    },
    /// Reload a plugin subprocess in place.
    Reload {
        /// Plugin identifier.
        id: String,
    },
    /// Enable an installed plugin.
    Enable {
        /// Plugin identifier.
        id: String,
    },
    /// Disable an installed plugin.
    Disable {
        /// Plugin identifier.
        id: String,
    },
    /// Mark a plugin as required (fail-closed on crash/failure).
    Require {
        /// Plugin identifier.
        id: String,
    },
    /// Clear the required flag from a plugin.
    Unrequire {
        /// Plugin identifier.
        id: String,
    },
    /// Remove an installed plugin (retains `<LYREL_HOME>/plugin-data/<id>`).
    Remove {
        /// Plugin identifier.
        id: String,
    },
}

/// Dispatches `lyrel plugin`.
pub fn cmd_plugin(
    home: &Path,
    host: Option<&str>,
    command: &PluginCommand,
    out: &OutputContext,
) -> Result<(), CliError> {
    let payload = match command {
        PluginCommand::Init {
            dir,
            id,
            name,
            version,
            force,
        } => scaffold_plugin(dir, id.as_deref(), name.as_deref(), version, *force)?,
        PluginCommand::Ls { id } | PluginCommand::Status { id } => {
            let filter_id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request("plugin.list.request", Map::new(), "plugin.list.response")
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                if let Some(target) = filter_id {
                    let plugins: Vec<Value> = resp
                        .get("plugins")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|p| p.get("id").and_then(Value::as_str) == Some(target.as_str()))
                        .collect();
                    if plugins.is_empty() {
                        return Err(CliError::not_found(
                            "PLUGIN_NOT_FOUND",
                            format!("plugin '{target}' is not installed"),
                        ));
                    }
                    Ok(json!({
                        "ok": true,
                        "plugins": plugins,
                        "pluginsEnabled": resp.get("pluginsEnabled").cloned().unwrap_or(Value::Null),
                    }))
                } else {
                    Ok(resp)
                }
            })?
        }
        PluginCommand::Logs { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "plugin.logs.get.request",
                        obj_map(json!({ "pluginId": id })),
                        "plugin.logs.get.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Install {
            target,
            path,
            source,
            id,
            git_ref,
            plugin_path,
        } => {
            let (is_dir, spec) = if let Some(p) = path {
                (true, p.to_string_lossy().into_owned())
            } else if let Some(s) = source {
                (false, s.clone())
            } else if let Some(t) = target {
                (Path::new(t).exists(), t.clone())
            } else {
                return Err(CliError::usage(
                    "INVALID_ARGS",
                    "specify a plugin directory path, Git source URL, --path, or --source",
                ));
            };
            let id_override = id.clone();
            let git_ref = git_ref.clone();
            let plugin_path = plugin_path.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = if is_dir {
                    let mut body = obj_map(json!({ "path": spec }));
                    insert_opt_str(&mut body, "id", id_override.as_deref());
                    rpc.request(
                        "plugin.directory.install.request",
                        body,
                        "plugin.directory.install.response",
                    )
                    .await?
                } else {
                    let mut body = obj_map(json!({ "source": spec }));
                    insert_opt_str(&mut body, "id", id_override.as_deref());
                    insert_opt_str(&mut body, "ref", git_ref.as_deref());
                    insert_opt_str(&mut body, "pluginPath", plugin_path.as_deref());
                    rpc.request(
                        "plugin.source.install.request",
                        body,
                        "plugin.source.install.response",
                    )
                    .await?
                };
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Update { id, preview } => {
            let id = id.clone();
            let preview = *preview;
            with_daemon_rpc(home, host, |mut rpc| async move {
                let mut body = Map::new();
                insert_opt_str(&mut body, "pluginId", id.as_deref());
                let resp = if preview {
                    rpc.request(
                        "plugin.source.update.preview.request",
                        body,
                        "plugin.source.update.preview.response",
                    )
                    .await?
                } else {
                    rpc.request(
                        "plugin.source.update.request",
                        body,
                        "plugin.source.update.response",
                    )
                    .await?
                };
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Reload { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "plugin.reload.request",
                        obj_map(json!({ "pluginId": id })),
                        "plugin.reload.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Enable { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "plugin.enable.request",
                        obj_map(json!({ "pluginId": id })),
                        "plugin.enable.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Disable { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "plugin.disable.request",
                        obj_map(json!({ "pluginId": id })),
                        "plugin.disable.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Require { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "plugin.set_required.request",
                        obj_map(json!({ "pluginId": id, "required": true })),
                        "plugin.set_required.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Unrequire { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "plugin.set_required.request",
                        obj_map(json!({ "pluginId": id, "required": false })),
                        "plugin.set_required.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        PluginCommand::Remove { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request(
                        "plugin.remove.request",
                        obj_map(json!({ "pluginId": id })),
                        "plugin.remove.response",
                    )
                    .await?;
                check_wire_error(&resp)?;
                rpc.close().await;
                Ok(resp)
            })?
        }
    };

    emit_payload(out, &payload, |p| {
        if let Some(plugins) = p.get("plugins").and_then(Value::as_array) {
            if plugins.is_empty() {
                return "No plugins installed".to_owned();
            }
            plugins
                .iter()
                .map(|pl| {
                    format!(
                        "{} {} [{}]{}",
                        pl["id"].as_str().unwrap_or(""),
                        pl["version"].as_str().unwrap_or(""),
                        pl["state"].as_str().unwrap_or(""),
                        if pl["required"].as_bool() == Some(true) {
                            " (required)"
                        } else {
                            ""
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else if let Some(entries) = p.get("entries").and_then(Value::as_array) {
            if entries.is_empty() {
                return "No log entries".to_owned();
            }
            entries
                .iter()
                .map(|e| {
                    format!(
                        "{} [{}] {}",
                        e["timestamp"].as_str().unwrap_or(""),
                        e["level"].as_str().unwrap_or(""),
                        e["message"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else if let Some(plugin) = p.get("plugin") {
            format!(
                "{} [{}]",
                plugin["id"].as_str().unwrap_or(""),
                plugin["state"].as_str().unwrap_or("")
            )
        } else if p.get("removed").and_then(Value::as_bool) == Some(true) {
            format!("Removed {}", p["pluginId"].as_str().unwrap_or(""))
        } else {
            p.to_string()
        }
    });
    Ok(())
}

fn scaffold_plugin(
    dir: &Path,
    id_override: Option<&str>,
    name_override: Option<&str>,
    version: &str,
    force: bool,
) -> Result<Value, CliError> {
    let raw_id = id_override
        .map(str::to_owned)
        .or_else(|| dir.file_name().and_then(|s| s.to_str()).map(str::to_owned))
        .ok_or_else(|| CliError::usage("INVALID_ID", "could not infer plugin id; pass --id"))?;
    validate_plugin_id(&raw_id)
        .map_err(|err| CliError::from_daemon_code(err.code.as_str(), err.message))?;

    let manifest_path = dir.join(PLUGIN_MANIFEST_FILENAME);
    let entry_path = dir.join("server.sh");
    if !force && (manifest_path.exists() || entry_path.exists()) {
        return Err(CliError::usage(
            "INVALID_ARGS",
            format!(
                "plugin directory '{}' already contains plugin files (pass --force to overwrite)",
                dir.display()
            ),
        ));
    }
    fs::create_dir_all(dir)
        .map_err(|err| CliError::runtime("IO_ERROR", format!("create dir failed: {err}")))?;

    let display_name = name_override.unwrap_or(&raw_id);
    let manifest_json = json!({
        "id": raw_id,
        "name": display_name,
        "version": version,
        "lyrel": ">=0.1.0 <2.0.0",
        "server": "server.sh",
    });
    let encoded = serde_json::to_string_pretty(&manifest_json)
        .map_err(|err| CliError::runtime("JSON_ERROR", err.to_string()))?;
    parse_plugin_manifest(&encoded)
        .map_err(|err| CliError::from_daemon_code(err.code.as_str(), err.message))?;

    fs::write(&manifest_path, format!("{encoded}\n"))
        .map_err(|err| CliError::runtime("IO_ERROR", err.to_string()))?;
    fs::write(&entry_path, "#!/bin/sh\n# Lyrel plugin server entry\n")
        .map_err(|err| CliError::runtime("IO_ERROR", err.to_string()))?;

    Ok(json!({
        "ok": true,
        "id": raw_id,
        "dir": dir.to_string_lossy(),
        "manifestPath": manifest_path.to_string_lossy(),
        "entryPath": entry_path.to_string_lossy(),
    }))
}

// ---------------------------------------------------------------------------
// 11. speech (directly reuses Slice 7 `lyrel_daemon::speech::cli`)
// ---------------------------------------------------------------------------

/// Subcommands under `lyrel speech`.
#[derive(Debug, Subcommand)]
pub enum SpeechCommand {
    /// Inspect speech configuration, local worker health, and downloaded models.
    Status,
    /// Run offline PCM16LE mono WAV recognition verification.
    TestWav {
        /// Path to a 16 kHz mono PCM16LE `.wav` file.
        file: PathBuf,
        /// Optional recognition prompt hint.
        #[arg(long)]
        prompt: Option<String>,
    },
}

/// Dispatches `lyrel speech` directly to `lyrel_daemon::speech::cli` and returns its exit code.
pub fn cmd_speech(home: &Path, command: &SpeechCommand, out: &OutputContext) -> i32 {
    let mut args = Vec::new();
    match command {
        SpeechCommand::Status => {
            args.push("status".to_owned());
        }
        SpeechCommand::TestWav { file, prompt } => {
            args.push("test-wav".to_owned());
            args.push(file.to_string_lossy().into_owned());
            if let Some(p) = prompt {
                args.push("--prompt".to_owned());
                args.push(p.clone());
            }
        }
    }
    args.push("--home".to_owned());
    args.push(home.to_string_lossy().into_owned());
    if out.json {
        args.push("--json".to_owned());
    }

    let result = execute_speech_cli(&args);
    if !result.stdout.is_empty() {
        let mut stdout = io::stdout().lock();
        let _ = stdout.write_all(result.stdout.as_bytes());
        let _ = stdout.flush();
    }
    if !result.stderr.is_empty() {
        let mut stderr = io::stderr().lock();
        let _ = stderr.write_all(result.stderr.as_bytes());
        let _ = stderr.flush();
    }
    if result.exit_code == EXIT_OK {
        EXIT_OK
    } else {
        result.exit_code
    }
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn build_cadence(
    cron: Option<&str>,
    timezone: Option<&str>,
    at: Option<&str>,
    every_ms: Option<u64>,
    required: bool,
) -> Result<Option<Value>, CliError> {
    if let Some(expr) = cron {
        let mut obj = obj_map(json!({ "kind": "cron", "expression": expr }));
        insert_opt_str(&mut obj, "timezone", timezone);
        return Ok(Some(Value::Object(obj)));
    }
    if let Some(run_at) = at {
        return Ok(Some(json!({ "kind": "once", "runAt": run_at })));
    }
    if let Some(ms) = every_ms {
        return Ok(Some(json!({ "kind": "every_ms", "everyMs": ms })));
    }
    if required {
        return Err(CliError::usage(
            "INVALID_ARGS",
            "one of --cron, --at, or --every-ms is required",
        ));
    }
    Ok(None)
}

fn parse_kv_meta(items: &[String]) -> Result<BTreeMap<String, String>, CliError> {
    let mut map = BTreeMap::new();
    for item in items {
        let Some((k, v)) = item.split_once('=') else {
            return Err(CliError::usage(
                "INVALID_ARGS",
                format!("invalid --meta entry '{item}': expected key=value"),
            ));
        };
        if k.trim().is_empty() {
            return Err(CliError::usage(
                "INVALID_ARGS",
                format!("invalid --meta entry '{item}': key must not be empty"),
            ));
        }
        map.insert(k.to_owned(), v.to_owned());
    }
    Ok(map)
}

fn read_secret_line(
    force_stdin: bool,
    prompt: &str,
    out: &OutputContext,
) -> Result<String, CliError> {
    if !force_stdin && out.is_interactive() {
        let mut stderr = io::stderr().lock();
        let _ = write!(stderr, "{prompt}");
        let _ = stderr.flush();
    }
    let mut line = String::new();
    let n = io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|err| CliError::runtime("STDIN_READ_ERROR", err.to_string()))?;
    if n == 0 {
        return Err(CliError::usage(
            "INVALID_ARGS",
            "input value is required on stdin",
        ));
    }
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return Err(CliError::usage(
            "INVALID_ARGS",
            "input value must not be empty",
        ));
    }
    Ok(trimmed.to_owned())
}

fn insert_opt_str(map: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(v) = value {
        map.insert(key.to_owned(), Value::String(v.to_owned()));
    }
}

fn insert_opt_u64(map: &mut Map<String, Value>, key: &str, value: Option<u64>) {
    if let Some(v) = value {
        map.insert(key.to_owned(), json!(v));
    }
}

fn emit_payload<F>(out: &OutputContext, payload: &Value, human_fmt: F)
where
    F: FnOnce(&Value) -> String,
{
    if out.quiet {
        let ids = extract_quiet_ids(payload);
        out.print_quiet(&ids);
        return;
    }
    match out.format {
        OutputFormat::Json => out.print_json(payload),
        OutputFormat::Yaml => out.print_yaml(payload),
        OutputFormat::Table => out.print_text(&human_fmt(payload)),
    }
}

fn extract_quiet_ids(payload: &Value) -> Vec<String> {
    for list_key in [
        "schedules",
        "providers",
        "models",
        "reports",
        "hosts",
        "accounts",
        "invitations",
        "sources",
        "requests",
        "plugins",
        "logs",
        "entries",
    ] {
        if let Some(arr) = payload.get(list_key).and_then(Value::as_array) {
            return arr
                .iter()
                .filter_map(|item| {
                    item.get("id")
                        .or_else(|| item.get("provider"))
                        .or_else(|| item.get("registrationId"))
                        .or_else(|| item.get("serverId"))
                        .or_else(|| item.get("accountId"))
                        .or_else(|| item.get("invitationId"))
                        .or_else(|| item.get("requestId"))
                        .or_else(|| item.get("pluginId"))
                        .or_else(|| item.get("runId"))
                        .and_then(Value::as_str)
                        .or_else(|| item.as_str())
                        .map(ToOwned::to_owned)
                })
                .collect();
        }
    }
    for single_key in ["schedule", "report", "host", "plugin"] {
        if let Some(id) = payload
            .get(single_key)
            .and_then(|v| {
                v.get("id")
                    .or_else(|| v.get("registrationId"))
                    .or_else(|| v.get("serverId"))
            })
            .and_then(Value::as_str)
        {
            return vec![id.to_owned()];
        }
    }
    for scalar_key in ["id", "scheduleId", "pluginId", "requestId", "registrationId"] {
        if let Some(id) = payload.get(scalar_key).and_then(Value::as_str) {
            return vec![id.to_owned()];
        }
    }
    Vec::new()
}
