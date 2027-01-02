//! Durable workflow runtime bridging `lyrel-workflows` into `lyrel-daemon`.
//!
//! Persists definitions, runs, step attempts, published outputs, gates, and monotonic ID counters
//! non-destructively inside the existing `agent_storage_meta` SQLite table under `workflow:*` key
//! prefixes (matching `heartbeat`). The locked 11-module / 28-table schema and
//! `min_reader_version` remain completely unchanged.

mod agent_step_executor;
mod directory_loader;
mod runtime;
mod sqlite_store;

pub(crate) use directory_loader::user_paseo_home;
pub use runtime::{
    AgentStepHandler, CancelExecutionHandler, DEFAULT_SCHEDULER_POLL_MS, IntegrationStepHandler,
    PARKED_RETRY_MS, SystemWorkflowClock, WorkflowClockSource, WorkflowRuntime,
    WorkflowRuntimeConfig, WorkflowRuntimeError,
};
pub(crate) use runtime::{map_conflict_policy, project_diagnostic};
