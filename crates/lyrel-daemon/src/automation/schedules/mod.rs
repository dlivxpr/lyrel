//! File-backed persistent **Schedules** engine (`/schedules/<8hex>.json`).
//!
//! Strictly distinct from in-session [`crate::heartbeat::HeartbeatStore`] (SQLite metadata
//! scoped to one agent session) and replaces any separate server-side `loop/` module via
//! `maxRuns` / `expiresAt` loop convergence.

mod cron_parser;
mod service;
mod storage;

pub use cron_parser::{
    MAX_CRON_SEARCH_DAYS, compute_next_run_at, next_cron_run_after, validate_cadence,
};
pub use service::{
    AgentManagerScheduleExecutor, CreateScheduleInput, CreateScheduleResult, DEFAULT_TICK_INTERVAL,
    MAX_SCHEDULE_LOG_ENTRIES, PluginsReadyGate, RecoveryReport, SCHEDULE_TARGET_GONE_ERROR,
    ScheduleClock, ScheduleError, ScheduleRunError, ScheduleRunResult, ScheduleService,
    ScheduleTargetExecutor, SystemScheduleClock, UpdateScheduleInput, execute_schedule_tool,
    target_identity,
};
pub use storage::{PersistedScheduleFile, SCHEDULE_FILE_VERSION, validate_schedule_id};
