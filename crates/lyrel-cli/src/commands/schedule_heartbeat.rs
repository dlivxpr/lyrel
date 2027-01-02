//! `lyrel schedule` and agent-scoped `lyrel heartbeat` CLI subcommand handlers.

use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use serde_json::{Map, Value, json};

use crate::commands::{emit_payload, insert_opt_str, insert_opt_u64};
use crate::daemon_rpc_client::{
    obj_map, require_owned_heartbeat, resolve_heartbeat_agent_id, with_daemon_rpc,
};
use crate::exit_code::CliError;
use crate::output::OutputContext;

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
                    .request_typed("schedule/create", body, "schedule/create/response")
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        ScheduleCommand::Ls => with_daemon_rpc(home, host, |mut rpc| async move {
            let resp = rpc
                .request_typed("schedule/list", Map::new(), "schedule/list/response")
                .await?;
            rpc.close().await;
            Ok(resp)
        })?,
        ScheduleCommand::Inspect { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let resp = rpc
                    .request_typed(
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
                    .request_typed(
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
                    .request_typed(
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
                    .request_typed(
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
                    .request_typed(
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
                    .request_typed(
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
                    .request_typed("schedule/update", body, "schedule/update/response")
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
                    .request_typed("schedule/create", body, "schedule/create/response")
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
                    .request_typed(
                        "schedule/inspect",
                        obj_map(json!({ "scheduleId": id })),
                        "schedule/inspect/response",
                    )
                    .await?;
                require_owned_heartbeat(&inspected["schedule"], &caller_agent_id)?;
                let resp = rpc
                    .request_typed("schedule/update", body, "schedule/update/response")
                    .await?;
                rpc.close().await;
                Ok(resp)
            })?
        }
        HeartbeatCommand::Delete { id } => {
            let id = id.clone();
            with_daemon_rpc(home, host, |mut rpc| async move {
                let inspected = rpc
                    .request_typed(
                        "schedule/inspect",
                        obj_map(json!({ "scheduleId": id })),
                        "schedule/inspect/response",
                    )
                    .await?;
                require_owned_heartbeat(&inspected["schedule"], &caller_agent_id)?;
                let resp = rpc
                    .request_typed(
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
