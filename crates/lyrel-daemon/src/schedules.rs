//! File-backed persistent **Schedules** engine (`$LYREL_HOME/schedules/<8hex>.json`).
//!
//! Strictly distinct from in-session [`crate::heartbeat::HeartbeatStore`] (SQLite metadata
//! scoped to one agent session) and replaces any separate server-side `loop/` module via
//! `maxRuns` / `expiresAt` loop convergence.
//!
//! Guarantees:
//! - Non-SQLite single-file atomic JSON persistence via [`crate::atomic_fs::write_file_atomic`]
//!   (POSIX `0600`, Windows `250ms` transient-lock retry).
//! - Dual ID validation on every operation: strict ASCII regex `^[a-zA-Z0-9_-]+$` AND
//!   canonical path containment inside `$LYREL_HOME/schedules/` (blocking traversal & symlinks).
//! - Pure Rust 5-field cron evaluator with DOM/DOW OR semantics, Gregorian 400-year
//!   `146_097`-day search bound, and IANA timezone / DST handling via `chrono-tz`.
//! - `COMPAT(scheduleEveryMs)` (`2027-01-17`): wire parsing compatibility retained only for
//!   legacy `everyMs` interval schedules.
//! - Explicit **Plugin** readiness cutoff gate (`plugins_ready`): never ticks or fires before
//!   release; before ticking begins, runs `recover_interrupted_runs` followed by
//!   `sweep_orphaned_schedules` (`ScheduleTargetGoneError`).

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::{DateTime, Datelike, LocalResult, NaiveDate, SecondsFormat, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use lyrel_protocol::session::legacy_slash::{
    LegacySlashInbound, LegacySlashOutbound, ScheduleCadence, ScheduleRecord, ScheduleRunLogEntry,
    ScheduleStatus, ScheduleTarget,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent_manager::{AgentManager, AgentManagerEvent};
use crate::agent_types::{AgentPromptInput, AgentStatus, BoxFuture, ToolPolicy};
use crate::atomic_fs::{ensure_private_dir, read_file_with_retry, write_file_atomic};
use crate::http_server::SharedDaemonState;
use crate::ws_transport::{OutboundSender, send_rpc_error_pub, send_session_json_pub};

/// Exact number of days in one Gregorian 400-year cycle (cron search upper bound).
pub const MAX_CRON_SEARCH_DAYS: i64 = 146_097;

/// Default scheduler tick interval (`1_000ms`).
pub const DEFAULT_TICK_INTERVAL: Duration = Duration::from_millis(1_000);

/// Maximum number of run log entries retained per persisted schedule file.
pub const MAX_SCHEDULE_LOG_ENTRIES: usize = 100;

/// Stable permanent error code emitted when a schedule target no longer exists.
pub const SCHEDULE_TARGET_GONE_ERROR: &str = "ScheduleTargetGoneError";

/// Current persisted JSON file schema version.
pub const SCHEDULE_FILE_VERSION: u32 = 1;

/// Clock abstraction for deterministic scheduler and convergence testing.
pub trait ScheduleClock: Send + Sync {
    /// Returns the current UTC instant.
    fn now(&self) -> DateTime<Utc>;
}

/// Default wall-clock implementation backed by [`Utc::now`].
#[derive(Debug, Default)]
pub struct SystemScheduleClock;

impl ScheduleClock for SystemScheduleClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// Explicit **Plugin** readiness cutoff gate blocking scheduler ticks until released.
///
/// Slice 6 releases this gate by default during daemon startup when no plugins are present.
/// Tests and future Slice 8 plugin loaders can hold it closed to defer recovery, sweep, and
/// ticking until all plugin-provided targets are ready.
#[derive(Clone)]
pub struct PluginsReadyGate {
    tx: Arc<watch::Sender<bool>>,
    rx: watch::Receiver<bool>,
}

impl std::fmt::Debug for PluginsReadyGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginsReadyGate")
            .field("ready", &self.is_ready())
            .finish()
    }
}

impl PluginsReadyGate {
    /// Creates a gate initially held closed (not ready).
    pub fn pending() -> Self {
        let (tx, rx) = watch::channel(false);
        Self {
            tx: Arc::new(tx),
            rx,
        }
    }

    /// Creates an already-released gate.
    pub fn released() -> Self {
        let (tx, rx) = watch::channel(true);
        Self {
            tx: Arc::new(tx),
            rx,
        }
    }

    /// Releases the gate so the scheduler may perform recovery, sweep, and ticking.
    pub fn release(&self) {
        let _ = self.tx.send(true);
    }

    /// Returns whether the gate has already been released.
    pub fn is_ready(&self) -> bool {
        *self.rx.borrow()
    }

    /// Asynchronously waits until the gate is released.
    pub async fn wait_ready(&self) {
        let mut rx = self.rx.clone();
        while !*rx.borrow_and_update() {
            if rx.changed().await.is_err() {
                return;
            }
        }
    }
}

/// Errors produced by schedule validation, persistence, or execution.
#[derive(Debug, Error)]
pub enum ScheduleError {
    /// Invalid schedule ID (failed ASCII allowlist or canonical directory containment).
    #[error("Invalid schedule id: {0}")]
    InvalidId(String),
    /// Invalid schedule configuration or payload field.
    #[error("Invalid schedule: {0}")]
    Invalid(String),
    /// Invalid 5-field cron expression or unsatisfiable cron within the 400-year search bound.
    #[error("Invalid cron expression: {0}")]
    InvalidCron(String),
    /// Unknown or invalid IANA timezone name.
    #[error("Invalid timezone: {0}")]
    InvalidTimezone(String),
    /// Referenced schedule does not exist.
    #[error("Schedule '{0}' not found")]
    NotFound(String),
    /// Target agent or working directory is permanently gone (`ScheduleTargetGoneError`).
    #[error("{SCHEDULE_TARGET_GONE_ERROR}: {0}")]
    TargetGone(String),
    /// Filesystem or JSON persistence failure.
    #[error("Schedule storage error: {0}")]
    Storage(String),
}

impl ScheduleError {
    /// Stable wire error code for RPC and tool responses.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidId(_) => "invalid_schedule_id",
            Self::Invalid(_) => "invalid_schedule",
            Self::InvalidCron(_) => "invalid_cron",
            Self::InvalidTimezone(_) => "invalid_timezone",
            Self::NotFound(_) => "schedule_not_found",
            Self::TargetGone(_) => "schedule_target_gone",
            Self::Storage(_) => "schedule_storage_error",
        }
    }
}

/// Error returned by [`ScheduleTargetExecutor::execute`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleRunError {
    /// Target is permanently missing/archived; schedule transitions to `Completed`.
    TargetGone(String),
    /// Transient execution error; run is logged as failed while schedule may remain active.
    Transient(String),
}

/// Narrow execution seam connecting [`ScheduleService`] to agent sessions.
pub trait ScheduleTargetExecutor: Send + Sync {
    /// Checks whether `target` still exists (returns `Err(reason)` if permanently gone).
    fn check_target_alive(&self, target: &ScheduleTarget) -> Result<(), String>;

    /// Executes one scheduled run and returns the associated `agent_id`, if any.
    fn execute<'a>(
        &'a self,
        schedule: &'a ScheduleRecord,
    ) -> BoxFuture<'a, Result<Option<String>, ScheduleRunError>>;
}

/// Default [`ScheduleTargetExecutor`] backed by [`AgentManager`].
pub struct AgentManagerScheduleExecutor {
    agents: Arc<AgentManager>,
}

impl AgentManagerScheduleExecutor {
    /// Wraps an [`AgentManager`] for executing schedule triggers.
    pub fn new(agents: Arc<AgentManager>) -> Self {
        Self { agents }
    }
}

impl ScheduleTargetExecutor for AgentManagerScheduleExecutor {
    fn check_target_alive(&self, target: &ScheduleTarget) -> Result<(), String> {
        match target {
            ScheduleTarget::ExistingAgent { agent_id } => {
                let record = self
                    .agents
                    .get_agent(agent_id)
                    .map_err(|e| format!("failed to inspect agent '{agent_id}': {e}"))?;
                match record {
                    None => Err(format!("target agent '{agent_id}' no longer exists")),
                    Some(rec) if rec.archived_at.is_some() => {
                        Err(format!("target agent '{agent_id}' is archived"))
                    }
                    Some(rec) if rec.status == AgentStatus::Closed => {
                        Err(format!("target agent '{agent_id}' is closed"))
                    }
                    Some(_) => Ok(()),
                }
            }
            ScheduleTarget::NewAgent { cwd, .. } => {
                if !Path::new(cwd).is_dir() {
                    Err(format!("target working directory '{cwd}' does not exist"))
                } else {
                    Ok(())
                }
            }
        }
    }

    fn execute<'a>(
        &'a self,
        schedule: &'a ScheduleRecord,
    ) -> BoxFuture<'a, Result<Option<String>, ScheduleRunError>> {
        Box::pin(async move {
            match &schedule.target {
                ScheduleTarget::ExistingAgent { agent_id } => {
                    self.check_target_alive(&schedule.target)
                        .map_err(ScheduleRunError::TargetGone)?;
                    let prompt = AgentPromptInput {
                        text: schedule.prompt.clone(),
                        client_message_id: None,
                        attachments: Vec::new(),
                        source_agent_id: None,
                        author: Some(json!({ "kind": "schedule", "scheduleId": schedule.id })),
                    };
                    self.agents
                        .send_message(agent_id, prompt, None)
                        .await
                        .map_err(|e| ScheduleRunError::Transient(e.to_string()))?;
                    Ok(Some(agent_id.clone()))
                }
                ScheduleTarget::NewAgent {
                    cwd,
                    provider,
                    model,
                    mode_id,
                } => {
                    self.check_target_alive(&schedule.target)
                        .map_err(ScheduleRunError::TargetGone)?;
                    let provider_name = provider
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("mock")
                        .to_owned();
                    let created = self
                        .agents
                        .create_agent(crate::agent_manager::CreateAgentInput {
                            id: None,
                            provider: provider_name,
                            cwd: cwd.clone(),
                            workspace_id: None,
                            title: schedule.name.clone(),
                            model: model.clone(),
                            mode: mode_id.clone(),
                            thinking: None,
                            provider_options: std::collections::BTreeMap::new(),
                            tool_policy: ToolPolicy::default(),
                            background: true,
                            internal: false,
                            parent_agent_id: None,
                        })
                        .await
                        .map_err(|e| ScheduleRunError::Transient(e.to_string()))?;
                    let mut rx = self.agents.subscribe();
                    let prompt = AgentPromptInput {
                        text: schedule.prompt.clone(),
                        client_message_id: None,
                        attachments: Vec::new(),
                        source_agent_id: None,
                        author: Some(json!({ "kind": "schedule", "scheduleId": schedule.id })),
                    };
                    let send_res = self.agents.send_message(&created.id, prompt, None).await;
                    if let Err(err) = send_res {
                        if schedule.archive_on_finish == Some(true) {
                            let _ = self.agents.archive_agent(&created.id).await;
                        }
                        return Err(ScheduleRunError::Transient(err.to_string()));
                    }

                    // Wait for the spawned agent turn to settle before evaluating failure
                    // or archiving on finish so the turn is never aborted mid-flight.
                    let wait_res = tokio::time::timeout(Duration::from_secs(300), async {
                        loop {
                            match rx.recv().await {
                                Ok(AgentManagerEvent::AgentStatus { agent_id, status })
                                    if agent_id == created.id =>
                                {
                                    match status {
                                        AgentStatus::Idle => return Ok(()),
                                        AgentStatus::Error => {
                                            return Err(ScheduleRunError::Transient(format!(
                                                "scheduled agent '{}' failed",
                                                created.id
                                            )));
                                        }
                                        AgentStatus::Closed => return Ok(()),
                                        _ => {}
                                    }
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                    if let Ok(Some(rec)) = self.agents.get_agent(&created.id) {
                                        match rec.status {
                                            AgentStatus::Idle | AgentStatus::Closed => {
                                                return Ok(());
                                            }
                                            AgentStatus::Error => {
                                                return Err(ScheduleRunError::Transient(format!(
                                                    "scheduled agent '{}' failed",
                                                    created.id
                                                )));
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                    return Ok(());
                                }
                                Ok(_) => {}
                            }
                        }
                    })
                    .await;

                    if schedule.archive_on_finish == Some(true) {
                        let _ = self.agents.archive_agent(&created.id).await;
                    }
                    match wait_res {
                        Ok(Ok(())) => Ok(Some(created.id)),
                        Ok(Err(err)) => Err(err),
                        Err(_) => Err(ScheduleRunError::Transient(format!(
                            "scheduled agent '{}' timed out after 300s",
                            created.id
                        ))),
                    }
                }
            }
        })
    }
}

/// No-op target executor used by standalone [`ScheduleService::new`].
struct NoopTargetExecutor;

impl ScheduleTargetExecutor for NoopTargetExecutor {
    fn check_target_alive(&self, target: &ScheduleTarget) -> Result<(), String> {
        match target {
            ScheduleTarget::ExistingAgent { agent_id } if agent_id.trim().is_empty() => {
                Err("empty target agentId".to_owned())
            }
            ScheduleTarget::NewAgent { cwd, .. } if !Path::new(cwd).is_dir() => {
                Err(format!("target working directory '{cwd}' does not exist"))
            }
            _ => Ok(()),
        }
    }

    fn execute<'a>(
        &'a self,
        schedule: &'a ScheduleRecord,
    ) -> BoxFuture<'a, Result<Option<String>, ScheduleRunError>> {
        let agent_id = match &schedule.target {
            ScheduleTarget::ExistingAgent { agent_id } => Some(agent_id.clone()),
            ScheduleTarget::NewAgent { .. } => None,
        };
        Box::pin(async move { Ok(agent_id) })
    }
}

/// On-disk atomic JSON representation stored at `$LYREL_HOME/schedules/<8hex>.json`.
///
/// Flattens [`ScheduleRecord`] fields to the top level so external inspectors see standard
/// camelCase schedule fields alongside `logs`, `lastErrorCode`, `createdAt`, and `updatedAt`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedScheduleFile {
    /// Schema version (`1`).
    #[serde(default = "default_file_version")]
    pub version: u32,
    /// Core schedule record fields flattened to top-level JSON.
    #[serde(flatten)]
    pub record: ScheduleRecord,
    /// Bounded run history ordered oldest-to-newest on disk (returned newest-first by API).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub logs: Vec<ScheduleRunLogEntry>,
    /// Optional structured error code (e.g. `"ScheduleTargetGoneError"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_code: Option<String>,
    /// ISO-8601 creation timestamp.
    #[serde(default)]
    pub created_at: String,
    /// ISO-8601 last-modified timestamp.
    #[serde(default)]
    pub updated_at: String,
}

const fn default_file_version() -> u32 {
    SCHEDULE_FILE_VERSION
}

/// Input parameters for creating (or idempotently updating) a schedule.
#[derive(Debug, Clone)]
pub struct CreateScheduleInput {
    /// Optional human-readable name (normalized for idempotent dedup).
    pub name: Option<String>,
    /// Prompt delivered on execution.
    pub prompt: String,
    /// Trigger cadence (`cron`, `once`, or legacy `everyMs`).
    pub cadence: ScheduleCadence,
    /// Execution target (`existing_agent` or `new_agent`).
    pub target: ScheduleTarget,
    /// Optional loop convergence run cap.
    pub max_runs: Option<u64>,
    /// Optional RFC3339 expiry timestamp (loop convergence).
    pub expires_at: Option<String>,
    /// Optional flag to archive newly spawned agents on finish (excluded from dedup identity).
    pub archive_on_finish: Option<bool>,
}

/// Result returned by [`ScheduleService::create`].
#[derive(Debug, Clone, PartialEq)]
pub struct CreateScheduleResult {
    /// Persisted schedule record.
    pub record: ScheduleRecord,
    /// `true` when an existing schedule matched normalized `(name, targetIdentity)` and was updated.
    pub deduplicated: bool,
}

/// Patch parameters for updating an existing schedule.
#[derive(Debug, Clone, Default)]
pub struct UpdateScheduleInput {
    /// Optional updated name.
    pub name: Option<String>,
    /// Optional updated prompt.
    pub prompt: Option<String>,
    /// Optional updated cadence.
    pub cadence: Option<ScheduleCadence>,
    /// Optional partial update to `NewAgent` target configuration.
    pub new_agent_config: Option<Value>,
    /// Optional updated max run cap.
    pub max_runs: Option<u64>,
    /// Optional updated RFC3339 expiry timestamp.
    pub expires_at: Option<String>,
    /// Optional updated `archiveOnFinish` flag.
    pub archive_on_finish: Option<bool>,
    /// Explicitly clears `max_runs` when set to `true`.
    pub clear_max_runs: bool,
    /// Explicitly clears `expires_at` when set to `true`.
    pub clear_expires_at: bool,
}

/// Result returned by [`ScheduleService::run_once`] or one executed tick trigger.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleRunResult {
    /// Updated schedule record after execution and convergence checks.
    pub record: ScheduleRecord,
    /// Run log entry recorded for this execution.
    pub run: ScheduleRunLogEntry,
}

/// Summary counts produced by startup recovery & orphan sweep.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    /// Number of leftover `"running"` log entries converged to `"interrupted"`.
    pub interrupted_runs_recovered: usize,
    /// Number of orphaned schedules permanently marked `Completed` with `ScheduleTargetGoneError`.
    pub orphaned_schedules_completed: usize,
}

// ---------------------------------------------------------------------------
// Dual ID validation & canonical containment
// ---------------------------------------------------------------------------

/// Validates that `id` strictly matches ASCII `^[a-zA-Z0-9_-]+$`.
pub fn validate_schedule_id(id: &str) -> Result<(), ScheduleError> {
    if id.is_empty() || id.len() > 128 {
        return Err(ScheduleError::InvalidId(
            "schedule id must be 1..=128 ASCII characters matching ^[a-zA-Z0-9_-]+$".to_owned(),
        ));
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(ScheduleError::InvalidId(format!(
            "schedule id '{id}' contains disallowed characters"
        )));
    }
    Ok(())
}

fn reject_symlink_or_reparse(path: &Path) -> Result<(), ScheduleError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(ScheduleError::Storage(err.to_string())),
    };
    if meta.file_type().is_symlink() {
        return Err(ScheduleError::InvalidId(format!(
            "refusing symlink path '{}'",
            path.display()
        )));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(ScheduleError::InvalidId(format!(
                "refusing reparse point path '{}'",
                path.display()
            )));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Pure Rust 5-field cron evaluator + IANA timezone / DST (`chrono-tz`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct CronField {
    allowed: Vec<bool>,
    offset: u32,
    is_wildcard: bool,
}

impl CronField {
    fn matches(&self, value: u32) -> bool {
        value
            .checked_sub(self.offset)
            .and_then(|idx| self.allowed.get(idx as usize))
            .copied()
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone)]
struct ParsedCron {
    minute: CronField,
    hour: CronField,
    dom: CronField,
    month: CronField,
    dow: CronField,
}

impl ParsedCron {
    fn parse(raw: &str) -> Result<Self, ScheduleError> {
        let trimmed = raw.trim();
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(ScheduleError::InvalidCron(format!(
                "expected 5 fields (minute hour dom month dow), got {}",
                parts.len()
            )));
        }
        Ok(Self {
            minute: parse_cron_field(parts[0], 0, 59, false)?,
            hour: parse_cron_field(parts[1], 0, 23, false)?,
            dom: parse_cron_field(parts[2], 1, 31, false)?,
            month: parse_cron_field(parts[3], 1, 12, false)?,
            dow: parse_cron_field(parts[4], 0, 7, true)?,
        })
    }

    fn matches_day(&self, date: NaiveDate) -> bool {
        let dom_match = self.dom.matches(date.day());
        let dow_num = date.weekday().num_days_from_sunday(); // 0=Sun..=6=Sat
        let dow_match = self.dow.matches(dow_num);
        if !self.dom.is_wildcard && !self.dow.is_wildcard {
            // Standard Vixie cron OR semantics when both DOM and DOW are restricted.
            dom_match || dow_match
        } else {
            dom_match && dow_match
        }
    }
}

fn parse_cron_field(
    field: &str,
    min: u32,
    max: u32,
    normalize_sunday_7: bool,
) -> Result<CronField, ScheduleError> {
    if field.is_empty() {
        return Err(ScheduleError::InvalidCron("empty cron field".to_owned()));
    }
    let len = (max - min + 1) as usize;
    let mut allowed = vec![false; len];
    let is_wildcard = field.starts_with('*');

    for part in field.split(',') {
        if part.is_empty() {
            return Err(ScheduleError::InvalidCron(format!(
                "empty list item in field '{field}'"
            )));
        }
        let mut slash_iter = part.split('/');
        let base = slash_iter.next().unwrap_or("");
        let step = if let Some(step_str) = slash_iter.next() {
            if slash_iter.next().is_some() {
                return Err(ScheduleError::InvalidCron(format!(
                    "multiple '/' in '{part}'"
                )));
            }
            let s = parse_ascii_u32(step_str)?;
            if s == 0 {
                return Err(ScheduleError::InvalidCron(format!(
                    "step must be > 0 in '{part}'"
                )));
            }
            s
        } else {
            1
        };

        let (start, end) = if base == "*" {
            (min, max)
        } else if let Some((a_str, b_str)) = base.split_once('-') {
            if b_str.contains('-') {
                return Err(ScheduleError::InvalidCron(format!(
                    "invalid range '{base}'"
                )));
            }
            let a = parse_ascii_u32(a_str)?;
            let b = parse_ascii_u32(b_str)?;
            if a < min || b > max || a > b {
                return Err(ScheduleError::InvalidCron(format!(
                    "range '{base}' out of bounds {min}..={max}"
                )));
            }
            (a, b)
        } else {
            let v = parse_ascii_u32(base)?;
            if v < min || v > max {
                return Err(ScheduleError::InvalidCron(format!(
                    "value {v} out of bounds {min}..={max}"
                )));
            }
            let end = if step > 1 { max } else { v };
            (v, end)
        };

        let mut cur = start;
        while cur <= end {
            let normalized = if normalize_sunday_7 && cur == 7 {
                0
            } else {
                cur
            };
            allowed[(normalized - min) as usize] = true;
            match cur.checked_add(step) {
                Some(next) => cur = next,
                None => break,
            }
        }
    }

    Ok(CronField {
        allowed,
        offset: min,
        is_wildcard,
    })
}

fn parse_ascii_u32(s: &str) -> Result<u32, ScheduleError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ScheduleError::InvalidCron(format!("invalid number '{s}'")));
    }
    s.parse::<u32>()
        .map_err(|_| ScheduleError::InvalidCron(format!("number overflow '{s}'")))
}

fn parse_timezone(tz_name: Option<&str>) -> Result<Tz, ScheduleError> {
    match tz_name.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(chrono_tz::UTC),
        Some(name) => name
            .parse::<Tz>()
            .map_err(|_| ScheduleError::InvalidTimezone(format!("unknown IANA timezone '{name}'"))),
    }
}

fn truncate_to_minute(dt: DateTime<Utc>) -> DateTime<Utc> {
    dt.date_naive()
        .and_hms_opt(dt.hour(), dt.minute(), 0)
        .map(|n| n.and_utc())
        .unwrap_or(dt)
}

fn first_day_of_next_month(date: NaiveDate) -> Option<NaiveDate> {
    if date.month() == 12 {
        NaiveDate::from_ymd_opt(date.year().checked_add(1)?, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(date.year(), date.month() + 1, 1)
    }
}

/// Computes the next UTC firing timestamp strictly after `after_utc` for a 5-field cron
/// expression bound to an optional IANA timezone.
///
/// - Standard DOM/DOW OR semantics when both DOM and DOW are non-wildcard.
/// - Searches at most [`MAX_CRON_SEARCH_DAYS`] (`146_097`, one Gregorian 400-year cycle).
/// - DST spring-forward gaps (`LocalResult::None`) are skipped without panicking.
/// - DST fall-back ambiguities (`LocalResult::Ambiguous`) resolve deterministically to the
///   earliest instant strictly greater than `after_utc` (falling through to `latest` only when
///   `after_utc` is already past `earliest`, ensuring monotonic progress without duplicate firing).
pub fn next_cron_run_after(
    expression: &str,
    timezone: Option<&str>,
    after_utc: DateTime<Utc>,
) -> Result<DateTime<Utc>, ScheduleError> {
    let cron = ParsedCron::parse(expression)?;
    let tz = parse_timezone(timezone)?;

    let start_utc = truncate_to_minute(after_utc) + chrono::Duration::minutes(1);
    let start_local = start_utc.with_timezone(&tz).naive_local();
    let start_date = start_local.date();
    let max_date = start_date
        .checked_add_signed(chrono::Duration::days(MAX_CRON_SEARCH_DAYS))
        .unwrap_or(NaiveDate::MAX);

    let mut date = start_date;
    while date <= max_date {
        if !cron.month.matches(date.month()) {
            match first_day_of_next_month(date) {
                Some(next_month) => {
                    date = next_month;
                    continue;
                }
                None => break,
            }
        }
        if !cron.matches_day(date) {
            match date.succ_opt() {
                Some(next_day) => {
                    date = next_day;
                    continue;
                }
                None => break,
            }
        }

        let start_hour = if date == start_date {
            start_local.hour()
        } else {
            0
        };
        for hour in start_hour..=23 {
            if !cron.hour.matches(hour) {
                continue;
            }
            let start_min = if date == start_date && hour == start_local.hour() {
                start_local.minute()
            } else {
                0
            };
            for minute in start_min..=59 {
                if !cron.minute.matches(minute) {
                    continue;
                }
                let Some(naive) = date.and_hms_opt(hour, minute, 0) else {
                    continue;
                };
                match tz.from_local_datetime(&naive) {
                    LocalResult::None => {
                        // DST spring-forward non-existent local time: skip cleanly.
                    }
                    LocalResult::Single(dt) => {
                        let candidate = dt.with_timezone(&Utc);
                        if candidate > after_utc {
                            return Ok(candidate);
                        }
                    }
                    LocalResult::Ambiguous(earliest, latest) => {
                        let early_utc = earliest.with_timezone(&Utc);
                        if early_utc > after_utc {
                            return Ok(early_utc);
                        }
                        let late_utc = latest.with_timezone(&Utc);
                        if late_utc > after_utc {
                            return Ok(late_utc);
                        }
                    }
                }
            }
        }

        match date.succ_opt() {
            Some(next_day) => date = next_day,
            None => break,
        }
    }

    Err(ScheduleError::InvalidCron(format!(
        "cron expression '{expression}' has no match within {MAX_CRON_SEARCH_DAYS} days"
    )))
}

/// Validates a cadence descriptor (`cron`, `once`, or legacy `COMPAT(scheduleEveryMs)` `everyMs`).
pub fn validate_cadence(cadence: &ScheduleCadence) -> Result<(), ScheduleError> {
    cadence
        .validate()
        .map_err(|msg| ScheduleError::Invalid(msg.to_owned()))?;
    match cadence {
        ScheduleCadence::Cron {
            expression,
            timezone,
        } => {
            let _ = ParsedCron::parse(expression)?;
            let _ = parse_timezone(timezone.as_deref())?;
            Ok(())
        }
        ScheduleCadence::Once { run_at } => {
            let _ = parse_rfc3339(run_at)?;
            Ok(())
        }
        // COMPAT(scheduleEveryMs): retained for wire parsing compatibility; remove after 2027-01-17.
        ScheduleCadence::EveryMs { every_ms } => {
            if *every_ms == 0 {
                return Err(ScheduleError::Invalid(
                    "schedule everyMs interval must be greater than zero".to_owned(),
                ));
            }
            Ok(())
        }
    }
}

/// Computes the next UTC execution timestamp for `cadence` strictly after `after_utc`.
pub fn compute_next_run_at(
    cadence: &ScheduleCadence,
    after_utc: DateTime<Utc>,
    is_initial: bool,
) -> Result<Option<DateTime<Utc>>, ScheduleError> {
    match cadence {
        ScheduleCadence::Cron {
            expression,
            timezone,
        } => next_cron_run_after(expression, timezone.as_deref(), after_utc).map(Some),
        ScheduleCadence::Once { run_at } => {
            if !is_initial {
                return Ok(None);
            }
            let target = parse_rfc3339(run_at)?;
            Ok(Some(target))
        }
        // COMPAT(scheduleEveryMs): retained for wire parsing compatibility; remove after 2027-01-17.
        ScheduleCadence::EveryMs { every_ms } => {
            if *every_ms == 0 {
                return Err(ScheduleError::Invalid(
                    "schedule everyMs interval must be greater than zero".to_owned(),
                ));
            }
            let capped = (*every_ms).min(i64::MAX as u64) as i64;
            Ok(after_utc.checked_add_signed(chrono::Duration::milliseconds(capped)))
        }
    }
}

fn parse_rfc3339(raw: &str) -> Result<DateTime<Utc>, ScheduleError> {
    DateTime::parse_from_rfc3339(raw.trim())
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|err| ScheduleError::Invalid(format!("invalid ISO-8601 timestamp '{raw}': {err}")))
}

fn format_iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn normalized_name(name: Option<&str>) -> Option<String> {
    name.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
}

/// Computes the canonical dedup identity for a [`ScheduleTarget`].
///
/// `archiveOnFinish` is intentionally excluded from identity so changing it updates the
/// existing schedule instead of creating a duplicate.
pub fn target_identity(target: &ScheduleTarget) -> String {
    match target {
        ScheduleTarget::ExistingAgent { agent_id } => {
            format!("existing_agent:{}", agent_id.trim())
        }
        ScheduleTarget::NewAgent {
            cwd,
            provider,
            model,
            mode_id,
        } => {
            let mut norm_cwd = cwd.trim().replace('\\', "/");
            while norm_cwd.len() > 1 && norm_cwd.ends_with('/') {
                norm_cwd.pop();
            }
            #[cfg(windows)]
            {
                norm_cwd = norm_cwd.to_lowercase();
            }
            format!(
                "new_agent:{norm_cwd}|{}|{}|{}",
                provider.as_deref().unwrap_or("").trim().to_lowercase(),
                model.as_deref().unwrap_or("").trim().to_lowercase(),
                mode_id.as_deref().unwrap_or("").trim().to_lowercase(),
            )
        }
    }
}

fn generate_8hex_id() -> Result<String, ScheduleError> {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes)
        .map_err(|e| ScheduleError::Storage(format!("csprng error: {e}")))?;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3]
    ))
}

// ---------------------------------------------------------------------------
// ScheduleService
// ---------------------------------------------------------------------------

/// File-backed persistent scheduler service owning `$LYREL_HOME/schedules/<8hex>.json`.
pub struct ScheduleService {
    schedules_dir: PathBuf,
    fs_lock: Mutex<()>,
    run_guard: Mutex<HashSet<String>>,
    executor: Arc<dyn ScheduleTargetExecutor>,
    clock: RwLock<Arc<dyn ScheduleClock>>,
    tick_interval: RwLock<Duration>,
    plugins_ready: RwLock<PluginsReadyGate>,
    defer_auto_release: AtomicBool,
    scheduler_started: AtomicBool,
    tick_count: AtomicU64,
}

impl std::fmt::Debug for ScheduleService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScheduleService")
            .field("schedules_dir", &self.schedules_dir)
            .field("tick_count", &self.tick_count.load(Ordering::Relaxed))
            .finish()
    }
}

impl ScheduleService {
    /// Creates a standalone [`ScheduleService`] backed by `$lyrel_home/schedules/`.
    pub fn new(lyrel_home: PathBuf) -> Self {
        Self::with_executor(lyrel_home, Arc::new(NoopTargetExecutor))
    }

    /// Creates a [`ScheduleService`] with a custom [`ScheduleTargetExecutor`].
    pub fn with_executor(lyrel_home: PathBuf, executor: Arc<dyn ScheduleTargetExecutor>) -> Self {
        Self {
            schedules_dir: lyrel_home.join("schedules"),
            fs_lock: Mutex::new(()),
            run_guard: Mutex::new(HashSet::new()),
            executor,
            clock: RwLock::new(Arc::new(SystemScheduleClock)),
            tick_interval: RwLock::new(DEFAULT_TICK_INTERVAL),
            plugins_ready: RwLock::new(PluginsReadyGate::pending()),
            defer_auto_release: AtomicBool::new(false),
            scheduler_started: AtomicBool::new(false),
            tick_count: AtomicU64::new(0),
        }
    }

    /// Installs an explicit [`PluginsReadyGate`] and disables default auto-release on startup.
    pub fn set_plugins_ready_gate(&self, gate: PluginsReadyGate) {
        *self
            .plugins_ready
            .write()
            .unwrap_or_else(|e| e.into_inner()) = gate;
        self.defer_auto_release.store(true, Ordering::Release);
    }

    /// Returns a clone of the active [`PluginsReadyGate`].
    pub fn plugins_ready_gate(&self) -> PluginsReadyGate {
        self.plugins_ready
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Releases the active [`PluginsReadyGate`] (default Slice 6 startup path when no plugins exist).
    pub fn release_plugins_ready(&self) {
        self.plugins_ready_gate().release();
    }

    /// Releases `plugins_ready` automatically only when a caller did not inject a deferred gate.
    pub fn release_plugins_ready_if_not_deferred(&self) {
        if !self.defer_auto_release.load(Ordering::Acquire) {
            self.release_plugins_ready();
        }
    }

    /// Overrides the clock source for deterministic testing.
    pub fn set_clock_for_test(&self, clock: Arc<dyn ScheduleClock>) {
        *self.clock.write().unwrap_or_else(|e| e.into_inner()) = clock;
    }

    /// Overrides the scheduler tick interval for deterministic testing.
    pub fn set_tick_interval_for_test(&self, interval: Duration) {
        *self
            .tick_interval
            .write()
            .unwrap_or_else(|e| e.into_inner()) = interval;
    }

    /// Returns the number of scheduler ticks executed since startup.
    pub fn tick_count(&self) -> u64 {
        self.tick_count.load(Ordering::Acquire)
    }

    /// Returns the `$LYREL_HOME/schedules` directory path.
    pub fn schedules_dir(&self) -> &Path {
        &self.schedules_dir
    }

    fn now(&self) -> DateTime<Utc> {
        self.clock.read().unwrap_or_else(|e| e.into_inner()).now()
    }

    fn current_tick_interval(&self) -> Duration {
        *self.tick_interval.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Dual ID validation: ASCII allowlist `^[a-zA-Z0-9_-]+$` AND canonical directory containment.
    fn resolve_contained_path(&self, id: &str) -> Result<PathBuf, ScheduleError> {
        validate_schedule_id(id)?;
        reject_symlink_or_reparse(&self.schedules_dir)?;
        ensure_private_dir(&self.schedules_dir)
            .map_err(|e| ScheduleError::Storage(format!("cannot create schedules dir: {e}")))?;
        let canonical_dir = fs::canonicalize(&self.schedules_dir).map_err(|e| {
            ScheduleError::Storage(format!("cannot canonicalize schedules dir: {e}"))
        })?;

        let file_name = format!("{id}.json");
        let candidate = self.schedules_dir.join(&file_name);
        reject_symlink_or_reparse(&candidate)?;

        if candidate.exists() {
            let canonical_file = fs::canonicalize(&candidate).map_err(|e| {
                ScheduleError::Storage(format!("cannot canonicalize schedule file: {e}"))
            })?;
            if canonical_file.parent() != Some(canonical_dir.as_path())
                || !canonical_file.starts_with(&canonical_dir)
                || canonical_file.file_name() != Some(OsStr::new(&file_name))
            {
                return Err(ScheduleError::InvalidId(format!(
                    "schedule path '{id}' escapes schedules directory"
                )));
            }
            Ok(canonical_file)
        } else {
            let joined = canonical_dir.join(&file_name);
            if joined.parent() != Some(canonical_dir.as_path())
                || !joined.starts_with(&canonical_dir)
                || joined.file_name() != Some(OsStr::new(&file_name))
            {
                return Err(ScheduleError::InvalidId(format!(
                    "schedule path '{id}' escapes schedules directory"
                )));
            }
            Ok(joined)
        }
    }

    fn load_file_unlocked(&self, id: &str) -> Result<PersistedScheduleFile, ScheduleError> {
        let path = self.resolve_contained_path(id)?;
        if !path.is_file() {
            return Err(ScheduleError::NotFound(id.to_owned()));
        }
        let bytes = read_file_with_retry(&path)
            .map_err(|e| ScheduleError::Storage(format!("failed to read '{id}': {e}")))?;
        let parsed: PersistedScheduleFile = serde_json::from_slice(&bytes)
            .map_err(|e| ScheduleError::Storage(format!("corrupt schedule '{id}': {e}")))?;
        Ok(parsed)
    }

    fn save_file_unlocked(&self, file: &PersistedScheduleFile) -> Result<(), ScheduleError> {
        let path = self.resolve_contained_path(&file.record.id)?;
        let bytes = serde_json::to_vec_pretty(file)
            .map_err(|e| ScheduleError::Storage(format!("serialize error: {e}")))?;
        write_file_atomic(&path, &bytes)
            .map_err(|e| ScheduleError::Storage(format!("atomic write failed: {e}")))
    }

    fn list_files_unlocked(&self) -> Result<Vec<PersistedScheduleFile>, ScheduleError> {
        reject_symlink_or_reparse(&self.schedules_dir)?;
        if !self.schedules_dir.exists() {
            return Ok(Vec::new());
        }
        let entries = fs::read_dir(&self.schedules_dir)
            .map_err(|e| ScheduleError::Storage(format!("cannot read schedules dir: {e}")))?;
        let mut files = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension() != Some(OsStr::new("json")) {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(OsStr::to_str) else {
                continue;
            };
            if validate_schedule_id(stem).is_err() {
                continue;
            }
            match self.load_file_unlocked(stem) {
                Ok(file) => files.push(file),
                Err(ScheduleError::InvalidId(_)) => continue,
                Err(ScheduleError::NotFound(_)) => continue,
                Err(err) => {
                    eprintln!(
                        "[schedules] skipping unreadable schedule '{stem}': {}",
                        redact_log_message(&err.to_string())
                    );
                }
            }
        }
        files.sort_by(|a, b| a.record.id.cmp(&b.record.id));
        Ok(files)
    }

    /// Creates a new schedule or idempotently updates an existing schedule matching normalized
    /// `(name, targetIdentity)` (`archiveOnFinish` is excluded from identity).
    pub fn create(
        &self,
        input: CreateScheduleInput,
    ) -> Result<CreateScheduleResult, ScheduleError> {
        if input.prompt.trim().is_empty() {
            return Err(ScheduleError::Invalid(
                "prompt must not be empty".to_owned(),
            ));
        }
        validate_cadence(&input.cadence)?;
        if let Some(ref exp) = input.expires_at {
            let _ = parse_rfc3339(exp)?;
        }
        match &input.target {
            ScheduleTarget::ExistingAgent { agent_id } if agent_id.trim().is_empty() => {
                return Err(ScheduleError::Invalid(
                    "existing_agent target requires non-empty agentId".to_owned(),
                ));
            }
            ScheduleTarget::NewAgent { cwd, .. } if cwd.trim().is_empty() => {
                return Err(ScheduleError::Invalid(
                    "new_agent target requires non-empty cwd".to_owned(),
                ));
            }
            _ => {}
        }

        let _guard = self.fs_lock.lock().unwrap_or_else(|e| e.into_inner());
        let now = self.now();
        let now_s = format_iso(now);
        let req_name_norm = normalized_name(input.name.as_deref());
        let req_target_id = target_identity(&input.target);

        if let Some(ref norm_name) = req_name_norm {
            let existing = self.list_files_unlocked()?;
            if let Some(mut matched) = existing.into_iter().find(|f| {
                f.record.status != ScheduleStatus::Completed
                    && normalized_name(f.record.name.as_deref()).as_deref()
                        == Some(norm_name.as_str())
                    && target_identity(&f.record.target) == req_target_id
            }) {
                matched.record.name = input.name.map(|s| s.trim().to_owned());
                matched.record.prompt = input.prompt;
                matched.record.cadence = input.cadence.clone();
                matched.record.target = input.target;
                matched.record.max_runs = input.max_runs;
                matched.record.expires_at = input.expires_at;
                matched.record.archive_on_finish = input.archive_on_finish;
                matched.record.status = ScheduleStatus::Active;
                matched.record.next_run_at =
                    compute_next_run_at(&matched.record.cadence, now, true)?.map(format_iso);
                apply_convergence(&mut matched.record, now);
                matched.updated_at = now_s;
                self.save_file_unlocked(&matched)?;
                return Ok(CreateScheduleResult {
                    record: matched.record,
                    deduplicated: true,
                });
            }
        }

        let mut id = generate_8hex_id()?;
        for _ in 0..16 {
            let path = self.resolve_contained_path(&id)?;
            if !path.exists() {
                break;
            }
            id = generate_8hex_id()?;
        }

        let mut status = ScheduleStatus::Active;
        let mut next_run_at = compute_next_run_at(&input.cadence, now, true)?;
        if let Some(ref exp_str) = input.expires_at {
            let exp_dt = parse_rfc3339(exp_str)?;
            if now >= exp_dt {
                status = ScheduleStatus::Completed;
                next_run_at = None;
            }
        }
        if input.max_runs == Some(0) {
            status = ScheduleStatus::Completed;
            next_run_at = None;
        }

        let record = ScheduleRecord {
            id,
            name: input
                .name
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            prompt: input.prompt,
            cadence: input.cadence,
            target: input.target,
            status,
            run_count: 0,
            max_runs: input.max_runs,
            expires_at: input.expires_at,
            archive_on_finish: input.archive_on_finish,
            next_run_at: next_run_at.map(format_iso),
            last_run_at: None,
            last_error: None,
        };
        let file = PersistedScheduleFile {
            version: SCHEDULE_FILE_VERSION,
            record: record.clone(),
            logs: Vec::new(),
            last_error_code: None,
            created_at: now_s.clone(),
            updated_at: now_s,
        };
        self.save_file_unlocked(&file)?;
        Ok(CreateScheduleResult {
            record,
            deduplicated: false,
        })
    }

    /// Lists all persisted schedules ordered by ID.
    pub fn list(&self) -> Result<Vec<ScheduleRecord>, ScheduleError> {
        let _guard = self.fs_lock.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self
            .list_files_unlocked()?
            .into_iter()
            .map(|f| f.record)
            .collect())
    }

    /// Fetches a single schedule record after dual ID validation.
    pub fn inspect(&self, id: &str) -> Result<ScheduleRecord, ScheduleError> {
        let _guard = self.fs_lock.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self.load_file_unlocked(id)?.record)
    }

    /// Returns run log entries ordered newest-first for `id`.
    pub fn logs(&self, id: &str) -> Result<Vec<ScheduleRunLogEntry>, ScheduleError> {
        let _guard = self.fs_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut logs = self.load_file_unlocked(id)?.logs;
        logs.reverse();
        Ok(logs)
    }

    /// Pauses an active schedule.
    pub fn pause(&self, id: &str) -> Result<ScheduleRecord, ScheduleError> {
        let _guard = self.fs_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.load_file_unlocked(id)?;
        if file.record.status != ScheduleStatus::Completed {
            file.record.status = ScheduleStatus::Paused;
            file.record.next_run_at = None;
            file.updated_at = format_iso(self.now());
            self.save_file_unlocked(&file)?;
        }
        Ok(file.record)
    }

    /// Resumes a paused schedule and recomputes `next_run_at`.
    pub fn resume(&self, id: &str) -> Result<ScheduleRecord, ScheduleError> {
        let _guard = self.fs_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.load_file_unlocked(id)?;
        if file.record.status == ScheduleStatus::Paused {
            let now = self.now();
            file.record.status = ScheduleStatus::Active;
            file.record.next_run_at =
                compute_next_run_at(&file.record.cadence, now, true)?.map(format_iso);
            apply_convergence(&mut file.record, now);
            file.updated_at = format_iso(now);
            self.save_file_unlocked(&file)?;
        }
        Ok(file.record)
    }

    /// Deletes a persisted schedule file after dual ID validation.
    pub fn delete(&self, id: &str) -> Result<bool, ScheduleError> {
        let _guard = self.fs_lock.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.resolve_contained_path(id)?;
        if !path.exists() {
            return Ok(false);
        }
        fs::remove_file(&path)
            .map_err(|e| ScheduleError::Storage(format!("failed to delete '{id}': {e}")))?;
        Ok(true)
    }

    /// Updates mutable fields of an existing schedule.
    pub fn update(
        &self,
        id: &str,
        patch: UpdateScheduleInput,
    ) -> Result<ScheduleRecord, ScheduleError> {
        if let Some(ref p) = patch.prompt
            && p.trim().is_empty()
        {
            return Err(ScheduleError::Invalid(
                "prompt must not be empty".to_owned(),
            ));
        }
        if let Some(ref c) = patch.cadence {
            validate_cadence(c)?;
        }
        if let Some(ref exp) = patch.expires_at {
            let _ = parse_rfc3339(exp)?;
        }

        let _guard = self.fs_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.load_file_unlocked(id)?;
        let now = self.now();

        if let Some(name) = patch.name {
            let trimmed = name.trim();
            file.record.name = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            };
        }
        if let Some(prompt) = patch.prompt {
            file.record.prompt = prompt;
        }
        if let Some(cadence) = patch.cadence {
            file.record.cadence = cadence;
            if file.record.status == ScheduleStatus::Active {
                file.record.next_run_at =
                    compute_next_run_at(&file.record.cadence, now, true)?.map(format_iso);
            }
        }
        if let Some(cfg) = patch.new_agent_config
            && let ScheduleTarget::NewAgent {
                cwd,
                provider,
                model,
                mode_id,
            } = &mut file.record.target
        {
            if let Some(new_cwd) = cfg.get("cwd").and_then(Value::as_str) {
                if new_cwd.trim().is_empty() {
                    return Err(ScheduleError::Invalid(
                        "newAgentConfig.cwd must not be empty".to_owned(),
                    ));
                }
                *cwd = new_cwd.to_owned();
            }
            if let Some(v) = cfg.get("provider") {
                *provider = v.as_str().map(ToOwned::to_owned);
            }
            if let Some(v) = cfg.get("model") {
                *model = v.as_str().map(ToOwned::to_owned);
            }
            if let Some(v) = cfg.get("modeId") {
                *mode_id = v.as_str().map(ToOwned::to_owned);
            }
        }
        if patch.clear_max_runs {
            file.record.max_runs = None;
        } else if let Some(max_runs) = patch.max_runs {
            file.record.max_runs = Some(max_runs);
        }
        if patch.clear_expires_at {
            file.record.expires_at = None;
        } else if let Some(expires_at) = patch.expires_at {
            file.record.expires_at = Some(expires_at);
        }
        if let Some(archive_on_finish) = patch.archive_on_finish {
            file.record.archive_on_finish = Some(archive_on_finish);
        }

        apply_convergence(&mut file.record, now);
        file.updated_at = format_iso(now);
        self.save_file_unlocked(&file)?;
        Ok(file.record)
    }

    /// Executes a schedule immediately (even if paused, unless permanently completed).
    pub async fn run_once(&self, id: &str) -> Result<ScheduleRunResult, ScheduleError> {
        let now = self.now();
        self.execute_schedule_by_id(id, now).await
    }

    /// Converges any leftover `"running"` run log entries to `"interrupted"`.
    pub fn recover_interrupted_runs(&self) -> Result<usize, ScheduleError> {
        let _guard = self.fs_lock.lock().unwrap_or_else(|e| e.into_inner());
        let now_s = format_iso(self.now());
        let mut recovered = 0usize;
        for mut file in self.list_files_unlocked()? {
            let mut changed = false;
            for entry in &mut file.logs {
                if entry.status == "running" {
                    entry.status = "interrupted".to_owned();
                    entry.finished_at = Some(now_s.clone());
                    entry.error = Some("Interrupted by daemon restart".to_owned());
                    changed = true;
                    recovered += 1;
                }
            }
            if changed {
                file.updated_at = now_s.clone();
                self.save_file_unlocked(&file)?;
            }
        }
        Ok(recovered)
    }

    /// Marks any non-completed schedule whose target agent is deleted/archived or whose
    /// `new_agent` `cwd` is missing as permanently `Completed` with `ScheduleTargetGoneError`.
    pub fn sweep_orphaned_schedules(&self) -> Result<usize, ScheduleError> {
        let _guard = self.fs_lock.lock().unwrap_or_else(|e| e.into_inner());
        let now_s = format_iso(self.now());
        let mut swept = 0usize;
        for mut file in self.list_files_unlocked()? {
            if file.record.status == ScheduleStatus::Completed {
                continue;
            }
            if let Err(reason) = self.executor.check_target_alive(&file.record.target) {
                file.record.status = ScheduleStatus::Completed;
                file.record.next_run_at = None;
                file.record.last_error = Some(format!("{SCHEDULE_TARGET_GONE_ERROR}: {reason}"));
                file.last_error_code = Some(SCHEDULE_TARGET_GONE_ERROR.to_owned());
                file.updated_at = now_s.clone();
                self.save_file_unlocked(&file)?;
                swept += 1;
            }
        }
        Ok(swept)
    }

    /// Runs `recover_interrupted_runs` followed strictly by `sweep_orphaned_schedules`.
    pub fn recover_and_sweep(&self) -> Result<RecoveryReport, ScheduleError> {
        let interrupted_runs_recovered = self.recover_interrupted_runs()?;
        let orphaned_schedules_completed = self.sweep_orphaned_schedules()?;
        Ok(RecoveryReport {
            interrupted_runs_recovered,
            orphaned_schedules_completed,
        })
    }

    /// Performs one scheduler tick at `now`, converging expired schedules and firing due ones.
    pub async fn tick_once(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<ScheduleRunResult>, ScheduleError> {
        self.tick_count.fetch_add(1, Ordering::AcqRel);
        let due_ids: Vec<String> = {
            let _guard = self.fs_lock.lock().unwrap_or_else(|e| e.into_inner());
            let mut due = Vec::new();
            for mut file in self.list_files_unlocked()? {
                if file.record.status != ScheduleStatus::Active {
                    continue;
                }
                let prev_status = file.record.status;
                apply_convergence(&mut file.record, now);
                if file.record.status != prev_status {
                    file.updated_at = format_iso(now);
                    let _ = self.save_file_unlocked(&file);
                    continue;
                }
                let is_due = match file.record.next_run_at.as_deref() {
                    Some(raw) => parse_rfc3339(raw).is_ok_and(|dt| dt <= now),
                    None => false,
                };
                if is_due {
                    due.push(file.record.id);
                }
            }
            due
        };

        let mut results = Vec::new();
        for id in due_ids {
            match self.execute_schedule_by_id(&id, now).await {
                Ok(res) => results.push(res),
                Err(err) => {
                    eprintln!(
                        "[schedules] failed to execute due schedule '{id}': {}",
                        redact_log_message(&err.to_string())
                    );
                }
            }
        }
        Ok(results)
    }

    /// Starts the background scheduler loop bound to `shutdown`.
    ///
    /// Strictly waits for [`PluginsReadyGate::wait_ready`] BEFORE running
    /// `recover_interrupted_runs`, `sweep_orphaned_schedules`, or any tick.
    pub fn start_scheduler_loop(self: &Arc<Self>, shutdown: CancellationToken) {
        if self
            .scheduler_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let service = Arc::clone(self);
        tokio::spawn(async move {
            let gate = service.plugins_ready_gate();
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => return,
                _ = gate.wait_ready() => {}
            }
            if shutdown.is_cancelled() {
                return;
            }
            if let Err(err) = service.recover_and_sweep() {
                eprintln!(
                    "[schedules] startup recovery/sweep error: {}",
                    redact_log_message(&err.to_string())
                );
            }

            let interval = service.current_tick_interval();
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    _ = ticker.tick() => {
                        let now = service.now();
                        if let Err(err) = service.tick_once(now).await {
                            eprintln!(
                                "[schedules] tick error: {}",
                                redact_log_message(&err.to_string())
                            );
                        }
                    }
                }
            }
        });
    }

    async fn execute_schedule_by_id(
        &self,
        id: &str,
        now: DateTime<Utc>,
    ) -> Result<ScheduleRunResult, ScheduleError> {
        validate_schedule_id(id)?;
        {
            let mut guard = self.run_guard.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.insert(id.to_owned()) {
                return Err(ScheduleError::Invalid(format!(
                    "schedule '{id}' is already running"
                )));
            }
        }
        struct RunGuardDrop<'a> {
            set: &'a Mutex<HashSet<String>>,
            id: String,
        }
        impl Drop for RunGuardDrop<'_> {
            fn drop(&mut self) {
                self.set
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&self.id);
            }
        }
        let _run_drop = RunGuardDrop {
            set: &self.run_guard,
            id: id.to_owned(),
        };

        let run_id = format!("run_{}", Uuid::new_v4().simple());
        let started_at = format_iso(now);
        let snapshot = {
            let _guard = self.fs_lock.lock().unwrap_or_else(|e| e.into_inner());
            let mut file = self.load_file_unlocked(id)?;
            if file.record.status == ScheduleStatus::Completed {
                return Err(ScheduleError::Invalid(format!(
                    "schedule '{id}' is already completed"
                )));
            }
            let entry = ScheduleRunLogEntry {
                run_id: run_id.clone(),
                status: "running".to_owned(),
                started_at: started_at.clone(),
                finished_at: None,
                agent_id: None,
                error: None,
            };
            file.logs.push(entry);
            trim_logs(&mut file.logs);
            file.record.run_count = file.record.run_count.saturating_add(1);
            file.record.last_run_at = Some(started_at);
            file.updated_at = format_iso(now);
            self.save_file_unlocked(&file)?;
            file.record
        };

        let exec_result = self.executor.execute(&snapshot).await;
        let finished_now = self.now();
        let finished_at = format_iso(finished_now);

        let _guard = self.fs_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.load_file_unlocked(id)?;
        let mut finished_entry = ScheduleRunLogEntry {
            run_id: run_id.clone(),
            status: "failed".to_owned(),
            started_at: snapshot
                .last_run_at
                .clone()
                .unwrap_or_else(|| finished_at.clone()),
            finished_at: Some(finished_at.clone()),
            agent_id: None,
            error: None,
        };

        match exec_result {
            Ok(agent_id) => {
                finished_entry.status = "succeeded".to_owned();
                finished_entry.agent_id = agent_id;
                file.record.last_error = None;
                file.last_error_code = None;
                if file.record.status == ScheduleStatus::Active {
                    file.record.next_run_at =
                        compute_next_run_at(&file.record.cadence, finished_now, false)
                            .ok()
                            .flatten()
                            .map(format_iso);
                }
                apply_convergence(&mut file.record, finished_now);
            }
            Err(ScheduleRunError::TargetGone(reason)) => {
                let msg = format!("{SCHEDULE_TARGET_GONE_ERROR}: {reason}");
                finished_entry.status = "failed".to_owned();
                finished_entry.error = Some(msg.clone());
                file.record.status = ScheduleStatus::Completed;
                file.record.next_run_at = None;
                file.record.last_error = Some(msg);
                file.last_error_code = Some(SCHEDULE_TARGET_GONE_ERROR.to_owned());
            }
            Err(ScheduleRunError::Transient(reason)) => {
                finished_entry.status = "failed".to_owned();
                finished_entry.error = Some(reason.clone());
                file.record.last_error = Some(reason);
                if file.record.status == ScheduleStatus::Active {
                    file.record.next_run_at =
                        compute_next_run_at(&file.record.cadence, finished_now, false)
                            .ok()
                            .flatten()
                            .map(format_iso);
                }
                apply_convergence(&mut file.record, finished_now);
            }
        }

        if let Some(existing) = file.logs.iter_mut().find(|e| e.run_id == run_id) {
            *existing = finished_entry.clone();
        } else {
            file.logs.push(finished_entry.clone());
            trim_logs(&mut file.logs);
        }
        file.updated_at = finished_at;
        self.save_file_unlocked(&file)?;

        Ok(ScheduleRunResult {
            record: file.record,
            run: finished_entry,
        })
    }
}

fn trim_logs(logs: &mut Vec<ScheduleRunLogEntry>) {
    if logs.len() > MAX_SCHEDULE_LOG_ENTRIES {
        let excess = logs.len() - MAX_SCHEDULE_LOG_ENTRIES;
        logs.drain(0..excess);
    }
}

fn apply_convergence(record: &mut ScheduleRecord, now: DateTime<Utc>) {
    if record.status == ScheduleStatus::Completed {
        record.next_run_at = None;
        return;
    }
    if let Some(max_runs) = record.max_runs
        && record.run_count >= max_runs
    {
        record.status = ScheduleStatus::Completed;
        record.next_run_at = None;
        return;
    }
    if let Some(ref exp_raw) = record.expires_at
        && let Ok(exp_dt) = parse_rfc3339(exp_raw)
    {
        if now >= exp_dt {
            record.status = ScheduleStatus::Completed;
            record.next_run_at = None;
            return;
        }
        if let Some(ref next_raw) = record.next_run_at
            && let Ok(next_dt) = parse_rfc3339(next_raw)
            && next_dt > exp_dt
        {
            record.status = ScheduleStatus::Completed;
            record.next_run_at = None;
            return;
        }
    }
    if matches!(record.cadence, ScheduleCadence::Once { .. }) && record.run_count >= 1 {
        record.status = ScheduleStatus::Completed;
        record.next_run_at = None;
    }
}

// ---------------------------------------------------------------------------
// Session RPC wiring (`schedule/*` 9 inbound / 9 outbound)
// ---------------------------------------------------------------------------

/// Handles all 9 `schedule/*` inbound variants from [`LegacySlashInbound`].
///
/// Returns `true` if `msg` was a `schedule/*` variant and handled, or `false` so the caller
/// can respond for non-schedule legacy slash messages (`chat/*`, `loop/*`).
pub(crate) fn handle_legacy_slash_schedule_message(
    msg: LegacySlashInbound,
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
) -> bool {
    match msg {
        LegacySlashInbound::ScheduleCreate(req) => {
            let wire_tag = "schedule/create";
            let cadence = match req.parse_cadence() {
                Ok(c) => c,
                Err(err) => {
                    send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some(wire_tag),
                        "invalid_schedule",
                        &err.to_string(),
                    );
                    return true;
                }
            };
            let target: ScheduleTarget = match serde_json::from_value(req.target.clone()) {
                Ok(t) => t,
                Err(err) => {
                    send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some(wire_tag),
                        "invalid_schedule",
                        &format!("invalid schedule target: {err}"),
                    );
                    return true;
                }
            };
            let run_on_create = req.run_on_create == Some(true);
            let res = state.schedules.create(CreateScheduleInput {
                name: req.name,
                prompt: req.prompt,
                cadence,
                target,
                max_runs: req.max_runs,
                expires_at: req.expires_at,
                archive_on_finish: req.archive_on_finish,
            });
            match res {
                Ok(created) if run_on_create => {
                    let req_id = req.request_id;
                    let deduplicated = created.deduplicated;
                    let id = created.record.id.clone();
                    let fallback = created.record;
                    tokio::spawn(async move {
                        let (schedule, run) = match state.schedules.run_once(&id).await {
                            Ok(r) => (r.record, Some(r.run)),
                            Err(_) => (fallback, None),
                        };
                        send_session_json_pub(
                            &sender,
                            &LegacySlashOutbound::ScheduleCreateResponse {
                                payload: json!({
                                    "requestId": req_id,
                                    "schedule": schedule,
                                    "deduplicated": deduplicated,
                                    "run": run,
                                }),
                            },
                        );
                    });
                }
                Ok(created) => {
                    send_session_json_pub(
                        &sender,
                        &LegacySlashOutbound::ScheduleCreateResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "schedule": created.record,
                                "deduplicated": created.deduplicated,
                            }),
                        },
                    );
                }
                Err(err) => send_schedule_error(&sender, &req.request_id, wire_tag, err),
            }
            true
        }
        LegacySlashInbound::ScheduleList(req) => {
            match state.schedules.list() {
                Ok(schedules) => {
                    send_session_json_pub(
                        &sender,
                        &LegacySlashOutbound::ScheduleListResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "schedules": schedules,
                            }),
                        },
                    );
                }
                Err(err) => send_schedule_error(&sender, &req.request_id, "schedule/list", err),
            }
            true
        }
        LegacySlashInbound::ScheduleInspect(req) => {
            match state.schedules.inspect(&req.schedule_id) {
                Ok(schedule) => {
                    send_session_json_pub(
                        &sender,
                        &LegacySlashOutbound::ScheduleInspectResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "schedule": schedule,
                            }),
                        },
                    );
                }
                Err(err) => send_schedule_error(&sender, &req.request_id, "schedule/inspect", err),
            }
            true
        }
        LegacySlashInbound::ScheduleLogs(req) => {
            match state.schedules.logs(&req.schedule_id) {
                Ok(logs) => {
                    send_session_json_pub(
                        &sender,
                        &LegacySlashOutbound::ScheduleLogsResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "scheduleId": req.schedule_id,
                                "logs": logs,
                            }),
                        },
                    );
                }
                Err(err) => send_schedule_error(&sender, &req.request_id, "schedule/logs", err),
            }
            true
        }
        LegacySlashInbound::SchedulePause(req) => {
            match state.schedules.pause(&req.schedule_id) {
                Ok(schedule) => {
                    send_session_json_pub(
                        &sender,
                        &LegacySlashOutbound::SchedulePauseResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "schedule": schedule,
                            }),
                        },
                    );
                }
                Err(err) => send_schedule_error(&sender, &req.request_id, "schedule/pause", err),
            }
            true
        }
        LegacySlashInbound::ScheduleResume(req) => {
            match state.schedules.resume(&req.schedule_id) {
                Ok(schedule) => {
                    send_session_json_pub(
                        &sender,
                        &LegacySlashOutbound::ScheduleResumeResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "schedule": schedule,
                            }),
                        },
                    );
                }
                Err(err) => send_schedule_error(&sender, &req.request_id, "schedule/resume", err),
            }
            true
        }
        LegacySlashInbound::ScheduleDelete(req) => {
            match state.schedules.delete(&req.schedule_id) {
                Ok(deleted) => {
                    send_session_json_pub(
                        &sender,
                        &LegacySlashOutbound::ScheduleDeleteResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "scheduleId": req.schedule_id,
                                "deleted": deleted,
                            }),
                        },
                    );
                }
                Err(err) => send_schedule_error(&sender, &req.request_id, "schedule/delete", err),
            }
            true
        }
        LegacySlashInbound::ScheduleRunOnce(req) => {
            tokio::spawn(async move {
                match state.schedules.run_once(&req.schedule_id).await {
                    Ok(res) => {
                        send_session_json_pub(
                            &sender,
                            &LegacySlashOutbound::ScheduleRunOnceResponse {
                                payload: json!({
                                    "requestId": req.request_id,
                                    "schedule": res.record,
                                    "run": res.run,
                                }),
                            },
                        );
                    }
                    Err(err) => {
                        send_schedule_error(&sender, &req.request_id, "schedule/run-once", err);
                    }
                }
            });
            true
        }
        LegacySlashInbound::ScheduleUpdate(req) => {
            let cadence = match req.parse_cadence() {
                Ok(c) => c,
                Err(err) => {
                    send_rpc_error_pub(
                        &sender,
                        &req.request_id,
                        Some("schedule/update"),
                        "invalid_schedule",
                        &err.to_string(),
                    );
                    return true;
                }
            };
            let res = state.schedules.update(
                &req.schedule_id,
                UpdateScheduleInput {
                    name: req.name,
                    prompt: req.prompt,
                    cadence,
                    new_agent_config: req.new_agent_config,
                    max_runs: req.max_runs,
                    expires_at: req.expires_at,
                    archive_on_finish: req.archive_on_finish,
                    clear_max_runs: false,
                    clear_expires_at: false,
                },
            );
            match res {
                Ok(schedule) => {
                    send_session_json_pub(
                        &sender,
                        &LegacySlashOutbound::ScheduleUpdateResponse {
                            payload: json!({
                                "requestId": req.request_id,
                                "schedule": schedule,
                            }),
                        },
                    );
                }
                Err(err) => send_schedule_error(&sender, &req.request_id, "schedule/update", err),
            }
            true
        }
        _ => false,
    }
}

fn send_schedule_error(
    sender: &OutboundSender,
    request_id: &str,
    wire_tag: &str,
    err: ScheduleError,
) {
    send_rpc_error_pub(
        sender,
        request_id,
        Some(wire_tag),
        err.code(),
        &err.to_string(),
    );
}

// ---------------------------------------------------------------------------
// `schedules_*` MCP tool executor
// ---------------------------------------------------------------------------

/// Dispatches `schedules_*` tool calls from [`crate::tool_catalog::LyrelToolCatalog`].
pub fn execute_schedule_tool(
    service: &Arc<ScheduleService>,
    tool_name: &str,
    arguments: Value,
) -> Result<Value, String> {
    match tool_name {
        "schedules_list" => {
            let schedules = service.list().map_err(|e| e.to_string())?;
            Ok(json!({ "schedules": schedules }))
        }
        "schedules_inspect" => {
            let id = required_str(&arguments, "scheduleId")?;
            let schedule = service.inspect(id).map_err(|e| e.to_string())?;
            Ok(json!({ "schedule": schedule }))
        }
        "schedules_logs" => {
            let id = required_str(&arguments, "scheduleId")?;
            let logs = service.logs(id).map_err(|e| e.to_string())?;
            Ok(json!({ "scheduleId": id, "logs": logs }))
        }
        "schedules_create" => {
            let prompt = required_str(&arguments, "prompt")?.to_owned();
            let name = arguments
                .get("name")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let cadence = if let Some(cron) = arguments.get("cron").and_then(Value::as_str) {
                ScheduleCadence::Cron {
                    expression: cron.to_owned(),
                    timezone: arguments
                        .get("timezone")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                }
            } else if let Some(run_at) = arguments.get("runAt").and_then(Value::as_str) {
                ScheduleCadence::Once {
                    run_at: run_at.to_owned(),
                }
            } else if let Some(every_ms) = arguments.get("everyMs").and_then(Value::as_u64) {
                // COMPAT(scheduleEveryMs): remove after 2027-01-17.
                ScheduleCadence::EveryMs { every_ms }
            } else if let Some(raw_cadence) = arguments.get("cadence") {
                serde_json::from_value(raw_cadence.clone())
                    .map_err(|e| format!("invalid cadence: {e}"))?
            } else {
                return Err(
                    "one of 'cron', 'runAt', 'everyMs', or 'cadence' is required".to_owned(),
                );
            };
            let target = if let Some(raw_target) = arguments.get("target") {
                serde_json::from_value(raw_target.clone())
                    .map_err(|e| format!("invalid target: {e}"))?
            } else if let Some(agent_id) = arguments.get("agentId").and_then(Value::as_str) {
                ScheduleTarget::ExistingAgent {
                    agent_id: agent_id.to_owned(),
                }
            } else if let Some(cwd) = arguments.get("cwd").and_then(Value::as_str) {
                ScheduleTarget::NewAgent {
                    cwd: cwd.to_owned(),
                    provider: arguments
                        .get("provider")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    model: arguments
                        .get("model")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    mode_id: arguments
                        .get("modeId")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                }
            } else {
                return Err("either 'agentId', 'cwd', or 'target' is required".to_owned());
            };
            let run_on_create = arguments
                .get("runOnCreate")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let res = service
                .create(CreateScheduleInput {
                    name,
                    prompt,
                    cadence,
                    target,
                    max_runs: arguments.get("maxRuns").and_then(Value::as_u64),
                    expires_at: arguments
                        .get("expiresAt")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    archive_on_finish: arguments.get("archiveOnFinish").and_then(Value::as_bool),
                })
                .map_err(|e| e.to_string())?;
            if run_on_create {
                let svc = Arc::clone(service);
                let id = res.record.id.clone();
                let run_res = if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
                        tokio::task::block_in_place(|| handle.block_on(svc.run_once(&id)))
                    } else {
                        Err(ScheduleError::Invalid(
                            "runOnCreate requires multi-threaded runtime or WS schedule/create"
                                .to_owned(),
                        ))
                    }
                } else {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|e| e.to_string())?;
                    rt.block_on(svc.run_once(&id))
                }
                .map_err(|e| e.to_string())?;
                Ok(json!({
                    "schedule": run_res.record,
                    "run": run_res.run,
                    "deduplicated": res.deduplicated,
                }))
            } else {
                Ok(json!({
                    "schedule": res.record,
                    "deduplicated": res.deduplicated,
                }))
            }
        }
        "schedules_update" => {
            let id = required_str(&arguments, "scheduleId")?;
            let cadence = if let Some(raw) = arguments.get("cadence") {
                Some(
                    serde_json::from_value(raw.clone())
                        .map_err(|e| format!("invalid cadence: {e}"))?,
                )
            } else {
                arguments
                    .get("cron")
                    .and_then(Value::as_str)
                    .map(|expr| ScheduleCadence::Cron {
                        expression: expr.to_owned(),
                        timezone: arguments
                            .get("timezone")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                    })
            };
            let clear_max_runs = arguments.get("maxRuns") == Some(&Value::Null);
            let clear_expires_at = arguments.get("expiresAt") == Some(&Value::Null);
            let schedule = service
                .update(
                    id,
                    UpdateScheduleInput {
                        name: arguments
                            .get("name")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        prompt: arguments
                            .get("prompt")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        cadence,
                        new_agent_config: arguments.get("newAgentConfig").cloned(),
                        max_runs: arguments.get("maxRuns").and_then(Value::as_u64),
                        expires_at: arguments
                            .get("expiresAt")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        archive_on_finish: arguments
                            .get("archiveOnFinish")
                            .and_then(Value::as_bool),
                        clear_max_runs,
                        clear_expires_at,
                    },
                )
                .map_err(|e| e.to_string())?;
            Ok(json!({ "schedule": schedule }))
        }
        "schedules_pause" => {
            let id = required_str(&arguments, "scheduleId")?;
            let schedule = service.pause(id).map_err(|e| e.to_string())?;
            Ok(json!({ "schedule": schedule }))
        }
        "schedules_resume" => {
            let id = required_str(&arguments, "scheduleId")?;
            let schedule = service.resume(id).map_err(|e| e.to_string())?;
            Ok(json!({ "schedule": schedule }))
        }
        "schedules_delete" => {
            let id = required_str(&arguments, "scheduleId")?;
            let deleted = service.delete(id).map_err(|e| e.to_string())?;
            Ok(json!({ "scheduleId": id, "deleted": deleted }))
        }
        "schedules_run_once" => {
            let id = required_str(&arguments, "scheduleId")?.to_owned();
            let svc = Arc::clone(service);
            let res = if let Ok(handle) = tokio::runtime::Handle::try_current() {
                if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
                    tokio::task::block_in_place(|| handle.block_on(svc.run_once(&id)))
                } else {
                    return Err("schedules_run_once requires multi-threaded runtime or WS schedule/run-once".to_owned());
                }
            } else {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())?;
                rt.block_on(svc.run_once(&id))
            }
            .map_err(|e| e.to_string())?;
            Ok(json!({ "schedule": res.record, "run": res.run }))
        }
        other => Err(format!("unknown schedule tool: {other}")),
    }
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("'{key}' is required"))
}

/// Redacts credentials, bearer tokens, URL userinfo, and secret query/key-value pairs before logging.
fn redact_log_message(raw: &str) -> String {
    const SECRET_KEYS: &[&str] = &[
        "invite",
        "password",
        "token",
        "ticket",
        "secret",
        "api_key",
        "apikey",
        "authorization",
        "key",
    ];
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        // Redact URL userinfo credentials: `<scheme>://user:pass@host` -> `<scheme>://***@host`.
        if let Some(rest) = raw[i..].strip_prefix("://") {
            let auth_end = rest
                .find(|c: char| c == '/' || c == '?' || c == '#' || c.is_whitespace())
                .unwrap_or(rest.len());
            let authority = &rest[..auth_end];
            if let Some(at_pos) = authority.rfind('@') {
                out.push_str("://***@");
                i += 3 + at_pos + 1;
                continue;
            }
            out.push_str("://");
            i += 3;
            continue;
        }

        // Redact `Bearer <value>` (case-insensitive) at a word boundary.
        let prev_is_boundary = i == 0
            || !(bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'_'
                || bytes[i - 1] == b'-');
        if prev_is_boundary
            && raw[i..].len() >= 7
            && raw[i..i + 6].eq_ignore_ascii_case("bearer")
            && raw[i + 6..].starts_with(|c: char| c.is_ascii_whitespace())
        {
            out.push_str(&raw[i..i + 6]);
            i += 6;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                out.push(bytes[i] as char);
                i += 1;
            }
            let val_end = raw[i..]
                .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == ',' || c == '}')
                .unwrap_or(raw.len() - i);
            if val_end > 0 {
                out.push_str("[redacted]");
                i += val_end;
            }
            continue;
        }

        // Redact `key=value` / `key: value` / `?token=value` at a word boundary.
        if prev_is_boundary {
            let matched = SECRET_KEYS.iter().find_map(|k| {
                if raw[i..].len() > k.len() && raw[i..i + k.len()].eq_ignore_ascii_case(k) {
                    let after_key = &raw[i + k.len()..];
                    let trimmed = after_key.trim_start_matches([' ', '\t']);
                    if let Some(sep) = trimmed.chars().next().filter(|c| *c == '=' || *c == ':') {
                        let ws_len = after_key.len() - trimmed.len();
                        let after_sep = &trimmed[sep.len_utf8()..];
                        let post_ws_len =
                            after_sep.len() - after_sep.trim_start_matches([' ', '\t']).len();
                        let mut total = k.len() + ws_len + sep.len_utf8() + post_ws_len;
                        if k.eq_ignore_ascii_case("authorization") {
                            let val_start = &raw[i + total..];
                            for scheme in ["bearer", "basic"] {
                                if val_start.len() > scheme.len()
                                    && val_start[..scheme.len()].eq_ignore_ascii_case(scheme)
                                {
                                    let after_scheme = &val_start[scheme.len()..];
                                    let scheme_ws = after_scheme.len()
                                        - after_scheme.trim_start_matches([' ', '\t']).len();
                                    if scheme_ws > 0 {
                                        total += scheme.len() + scheme_ws;
                                        break;
                                    }
                                }
                            }
                        }
                        return Some(total);
                    }
                }
                None
            });
            if let Some(prefix_len) = matched {
                out.push_str(&raw[i..i + prefix_len]);
                i += prefix_len;
                let quote = raw[i..].chars().next().filter(|c| *c == '"' || *c == '\'');
                if let Some(q) = quote {
                    out.push(q);
                    i += 1;
                }
                let val_end = raw[i..]
                    .find(|c: char| {
                        c.is_whitespace()
                            || c == '&'
                            || c == '#'
                            || c == '"'
                            || c == '\''
                            || c == ','
                            || c == '}'
                    })
                    .unwrap_or(raw.len() - i);
                if val_end > 0 {
                    out.push_str("[redacted]");
                    i += val_end;
                }
                continue;
            }
        }

        let ch = raw[i..].chars().next().expect("valid utf-8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

#[cfg(test)]
mod redaction_tests {
    use super::redact_log_message;

    #[test]
    fn redacts_tokens_passwords_bearer_and_userinfo() {
        assert_eq!(
            redact_log_message(
                "failed calling https://alice:s3cr3t@example.com/hook?token=abc123&ok=1"
            ),
            "failed calling https://***@example.com/hook?token=[redacted]&ok=1"
        );
        assert_eq!(
            redact_log_message("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9"),
            "Authorization: Bearer [redacted]"
        );
        assert_eq!(
            redact_log_message("header Bearer sk-live-999"),
            "header Bearer [redacted]"
        );
        assert_eq!(
            redact_log_message("password=\"hunter2\" monkey=stays"),
            "password=\"[redacted]\" monkey=stays"
        );
    }
}
