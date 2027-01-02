//! Durable workflow state-machine runtime, scheduler loop, and run/gate projection.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lyrel_protocol::session::workflows::{
    WorkflowConflictPolicy, WorkflowDefinitionSource, WorkflowDefinitionSummary,
    WorkflowDiagnostic, WorkflowDiagnosticSeverity, WorkflowGateChoice, WorkflowGateStatus,
    WorkflowGateSummary, WorkflowRunStatus, WorkflowRunSummary, WorkflowStepAttemptSummary,
};
use lyrel_workflows::conflict::SubjectConflictPolicy;
use lyrel_workflows::ir::WorkflowIR;
use lyrel_workflows::machine::{
    AgentExecutionRequest, AgentExecutionResult, AttemptStatus, GateRecord, GateStatus,
    IntegrationExecutionRequest, IntegrationExecutionResult, MachineError, RunStatus,
    StartWorkflowInput, StepAttemptRecord, WaitKind, WorkflowClock, WorkflowMachine,
    WorkflowRunSnapshot, WorkflowStore,
};
use lyrel_workflows::validator::{Diagnostic, DiagnosticSeverity};
use lyrel_workflows::yaml::compile_workflow_yaml;
use rusqlite::params;
use serde_json::{Map, Value};
use thiserror::Error;
use tokio::sync::{Notify, broadcast};
use tokio_util::sync::CancellationToken;

use crate::agents::AgentManager;
use crate::database::{DaemonDatabase, DatabaseError};

use super::agent_step_executor::{
    AgentBridgeConfig, ClockAdapter, DaemonWorkflowExecutor, StepSpecsMap, record_step_specs,
};
use super::sqlite_store::{
    KEY_DEF_PREFIX, KEY_GATE_PREFIX, KEY_RUN_PREFIX, SqliteWorkflowStore, StoreShared,
    StoredWorkflowDefinition, meta_put,
};

/// Default parked-step retry delay (`60_000ms`).
pub const PARKED_RETRY_MS: u64 = 60_000;

/// Default scheduler polling interval (`1_000ms`).
pub const DEFAULT_SCHEDULER_POLL_MS: u64 = 1_000;

const UPDATE_CHANNEL_CAPACITY: usize = 256;

type PendingPublish = (String, String, Map<String, Value>);

thread_local! {
    static PUBLISH_ACTIVE: Cell<bool> = const { Cell::new(false) };
    static PUBLISH_QUEUE: RefCell<VecDeque<PendingPublish>> = const { RefCell::new(VecDeque::new()) };
}

struct PublishGuard;

impl Drop for PublishGuard {
    fn drop(&mut self) {
        PUBLISH_ACTIVE.with(|flag| flag.set(false));
    }
}

/// Configurable retry and scheduler intervals for [`WorkflowRuntime`].
#[derive(Debug, Clone, Copy)]
pub struct WorkflowRuntimeConfig {
    /// Retry delay applied to parked steps (default `PARKED_RETRY_MS = 60_000`).
    pub parked_retry_ms: u64,
    /// Background scheduler tick poll interval (default `1_000ms`).
    pub scheduler_poll_interval: Duration,
}

impl Default for WorkflowRuntimeConfig {
    fn default() -> Self {
        Self {
            parked_retry_ms: PARKED_RETRY_MS,
            scheduler_poll_interval: Duration::from_millis(DEFAULT_SCHEDULER_POLL_MS),
        }
    }
}

/// Pluggable clock source injected into [`WorkflowRuntime`] (epoch milliseconds).
pub trait WorkflowClockSource: Send + Sync {
    /// Returns current timestamp in epoch milliseconds.
    fn now_ms(&self) -> u64;
}

/// Production wall-clock implementation using [`SystemTime::now`].
#[derive(Debug, Default)]
pub struct SystemWorkflowClock;

impl WorkflowClockSource for SystemWorkflowClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }
}

/// Callback override for executing `agent` steps (useful for deterministic offline tests).
pub type AgentStepHandler =
    Arc<dyn Fn(AgentExecutionRequest) -> AgentExecutionResult + Send + Sync>;

/// Callback override for cancelling an in-flight execution.
pub type CancelExecutionHandler = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// Callback override for executing external `integration` steps.
pub type IntegrationStepHandler =
    Arc<dyn Fn(IntegrationExecutionRequest) -> IntegrationExecutionResult + Send + Sync>;

/// Errors returned by [`WorkflowRuntime`].
#[derive(Debug, Error)]
pub enum WorkflowRuntimeError {
    /// Underlying workflow state machine error.
    #[error(transparent)]
    Machine(#[from] MachineError),
    /// Database persistence error.
    #[error(transparent)]
    Database(#[from] DatabaseError),
    /// JSON serialization error.
    #[error("Workflow serialization error: {0}")]
    Serialization(String),
}

impl WorkflowRuntimeError {
    /// Returns a stable wire error code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Machine(MachineError::InvalidWorkflow(_)) => "workflow_invalid",
            Self::Machine(MachineError::WorkflowNotFound(_)) => "workflow_not_found",
            Self::Machine(MachineError::RunNotFound(_)) => "workflow_run_not_found",
            Self::Machine(MachineError::GateNotFound(_)) => "workflow_gate_not_found",
            Self::Machine(MachineError::InvalidState(_)) => "workflow_invalid_state",
            Self::Machine(MachineError::Expression(_)) => "workflow_expression_error",
            Self::Machine(MachineError::Store(_)) => "workflow_store_error",
            Self::Database(_) => "workflow_store_error",
            Self::Serialization(_) => "workflow_serialization_error",
        }
    }
}

/// Durable daemon workflow runtime owning the [`WorkflowMachine`], non-destructive SQLite store,
/// retry scheduler, wakeable advance trigger, and `lyrel.workflow.run.update` broadcast channel.
pub struct WorkflowRuntime {
    config: WorkflowRuntimeConfig,
    pub(super) store_shared: Arc<Mutex<StoreShared>>,
    pub(super) machine:
        Mutex<WorkflowMachine<SqliteWorkflowStore, ClockAdapter, DaemonWorkflowExecutor>>,
    pub(super) step_specs: StepSpecsMap,
    updates_tx: broadcast::Sender<WorkflowRunSummary>,
    wake_notify: Notify,
    scheduler_started: AtomicBool,
}

impl WorkflowRuntime {
    /// Creates a new [`WorkflowRuntime`] backed non-destructively by `agent_storage_meta` in `db`.
    /// Reloads all previously persisted definitions, runs, gates, and published outputs.
    pub fn new(
        db: Arc<DaemonDatabase>,
        config: WorkflowRuntimeConfig,
    ) -> Result<Self, WorkflowRuntimeError> {
        let (store, store_shared) = SqliteWorkflowStore::open(db)?;
        let clock = ClockAdapter {
            source: Arc::new(SystemWorkflowClock),
        };
        let step_specs = Arc::new(Mutex::new(HashMap::new()));
        let executor = DaemonWorkflowExecutor {
            parked_retry_ms: config.parked_retry_ms,
            agent_handler: None,
            cancel_handler: None,
            integration_handler: None,
            agent_bridge: None,
        };
        let persisted_defs: Vec<WorkflowIR> =
            store.definitions.values().map(|d| d.ir.clone()).collect();
        let mut machine = WorkflowMachine::new(store, clock, executor);
        for ir in persisted_defs {
            record_step_specs(&step_specs, &ir);
            let _ = machine.register_workflow(ir);
        }
        let (updates_tx, _) = broadcast::channel(UPDATE_CHANNEL_CAPACITY);
        let runtime = Self {
            config,
            store_shared,
            machine: Mutex::new(machine),
            step_specs,
            updates_tx,
            wake_notify: Notify::new(),
            scheduler_started: AtomicBool::new(false),
        };
        let _ = runtime.recover_interrupted_runs();
        Ok(runtime)
    }

    /// Recovers workflow runs whose in-flight execution (`AttemptStatus::Running` or
    /// `RunStatus::Running`) was interrupted by a daemon restart, without disturbing
    /// durably parked waits (`Gate`, `Sleep`, `WaitWorkflow`, `Integration`, `Pending`).
    pub fn recover_interrupted_runs(&self) -> Result<usize, WorkflowRuntimeError> {
        let (recovered_count, updates) = {
            let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
            let now_ms = m.clock_mut().now_ms();
            let interrupted: Vec<WorkflowRunSnapshot> = {
                let s = self.store_shared.lock().unwrap_or_else(|e| e.into_inner());
                s.runs
                    .values()
                    .filter(|r| {
                        !r.status.is_terminal()
                            && (r.status == RunStatus::Running
                                || r.attempts
                                    .iter()
                                    .any(|a| a.status == AttemptStatus::Running))
                    })
                    .cloned()
                    .collect()
            };
            if interrupted.is_empty() {
                return Ok(0);
            }
            let db = m.store().db();
            let mut count = 0usize;
            let mut subject_keys_to_dequeue: Vec<(String, String)> = Vec::new();
            let mut recovered_summaries = Vec::new();

            for mut run in interrupted {
                for attempt in &mut run.attempts {
                    if attempt.status == AttemptStatus::Running {
                        attempt.status = AttemptStatus::Failed;
                        attempt.error = Some("Interrupted by daemon restart".to_owned());
                        attempt.ended_at_ms = Some(now_ms);
                    }
                }
                run.status = RunStatus::Failed;
                run.terminal_reason = Some("interrupted_by_restart".to_owned());
                run.updated_at_ms = now_ms;

                let key = format!("{KEY_RUN_PREFIX}{}", run.id);
                let json = serde_json::to_string(&run)
                    .map_err(|e| WorkflowRuntimeError::Serialization(e.to_string()))?;
                meta_put(&db, key, json)?;
                {
                    let mut s = self.store_shared.lock().unwrap_or_else(|e| e.into_inner());
                    s.runs.insert(run.id.clone(), run.clone());
                }
                // Close any open gates belonging to the failed run.
                let open_gate_ids: Vec<String> = m
                    .list_open_gates(Some(&run.workflow_id))
                    .into_iter()
                    .filter(|g| g.run_id == run.id)
                    .map(|g| g.id)
                    .collect();
                for gid in open_gate_ids {
                    if let Ok(Some(raw)) = db.read(|conn| {
                        Ok(conn
                            .query_row(
                                "SELECT value FROM agent_storage_meta WHERE key = ?1",
                                params![format!("{KEY_GATE_PREFIX}{gid}")],
                                |r| r.get::<_, String>(0),
                            )
                            .ok())
                    }) && let Ok(mut gate) = serde_json::from_str::<GateRecord>(&raw)
                    {
                        gate.status = GateStatus::Cancelled;
                        if let Ok(gjson) = serde_json::to_string(&gate) {
                            let _ = meta_put(&db, format!("{KEY_GATE_PREFIX}{gid}"), gjson);
                        }
                    }
                }
                if let Some(ref sk) = run.subject_key {
                    subject_keys_to_dequeue.push((run.workflow_id.clone(), sk.clone()));
                }
                recovered_summaries.push(project_run(m.store(), &run));
                count += 1;
            }

            // Dequeue next queued runs behind recovered runs when their workflow is registered.
            for (wf_id, sk) in subject_keys_to_dequeue {
                let next_queued = {
                    let s = self.store_shared.lock().unwrap_or_else(|e| e.into_inner());
                    s.runs
                        .values()
                        .filter(|r| {
                            r.workflow_id == wf_id
                                && r.subject_key.as_deref() == Some(sk.as_str())
                                && r.status == RunStatus::Queued
                        })
                        .min_by_key(|r| (r.created_at_ms, r.id.clone()))
                        .cloned()
                };
                if let Some(mut next_run) = next_queued {
                    next_run.status = RunStatus::Running;
                    next_run.updated_at_ms = now_ms;
                    if let Ok(json) = serde_json::to_string(&next_run) {
                        let _ = meta_put(&db, format!("{KEY_RUN_PREFIX}{}", next_run.id), json);
                    }
                    {
                        let mut s = self.store_shared.lock().unwrap_or_else(|e| e.into_inner());
                        s.runs.insert(next_run.id.clone(), next_run.clone());
                    }
                    if let Ok(advanced) = m.advance(&next_run.id) {
                        recovered_summaries.push(project_run(m.store(), &advanced));
                    }
                }
            }
            (count, recovered_summaries)
        };
        if !updates.is_empty() {
            self.broadcast_updates(updates);
        }
        Ok(recovered_count)
    }

    /// Overrides the clock source (used for deterministic retry/sleep/expiry testing).
    pub fn with_clock(self, clock: Arc<dyn WorkflowClockSource>) -> Self {
        {
            let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
            m.clock_mut().source = clock;
        }
        self
    }

    /// Overrides the `agent` step execution handler.
    pub fn with_agent_handler(self, handler: AgentStepHandler) -> Self {
        {
            let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
            m.executor_mut().agent_handler = Some(handler);
        }
        self
    }

    /// Installs or replaces the `integration` step execution handler.
    pub fn set_integration_handler(&self, handler: IntegrationStepHandler) {
        let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
        m.executor_mut().integration_handler = Some(handler);
    }

    /// Attaches [`AgentManager`] so `agent` steps dispatch real internal background sessions.
    pub fn attach_agent_manager(self: &Arc<Self>, agents: Arc<AgentManager>, default_cwd: PathBuf) {
        let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
        m.executor_mut().agent_bridge = Some(AgentBridgeConfig {
            agents,
            default_cwd,
            runtime_ref: Arc::downgrade(self),
            exec_to_agent: Arc::new(Mutex::new(HashMap::new())),
            step_specs: Arc::clone(&self.step_specs),
        });
    }

    /// Subscribes to live `lyrel.workflow.run.update` snapshots.
    pub fn subscribe(&self) -> broadcast::Receiver<WorkflowRunSummary> {
        self.updates_tx.subscribe()
    }

    /// Starts the idempotent background retry/sleep/expiry scheduler bound to `shutdown`.
    pub fn start_scheduler(self: &Arc<Self>, shutdown: CancellationToken) {
        if self.scheduler_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.scheduler_started.store(false, Ordering::Release);
            return;
        };
        let rt = Arc::clone(self);
        let poll = self
            .config
            .scheduler_poll_interval
            .max(Duration::from_millis(5));
        handle.spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = rt.wake_notify.notified() => {}
                    _ = tokio::time::sleep(poll) => {}
                }
                let _ = rt.tick_now();
            }
        });
    }

    /// Registers a validated daemon-owned [`WorkflowIR`] and persists it non-destructively.
    pub fn register_daemon_workflow(&self, ir: WorkflowIR) -> Result<(), WorkflowRuntimeError> {
        self.register_workflow_with_source(ir, WorkflowDefinitionSource::Daemon, None)
    }

    /// Compiles and persists a daemon-owned workflow from raw YAML, preserving `raw_yaml` for editing.
    pub fn register_daemon_workflow_yaml(
        &self,
        yaml: &str,
        overwrite: bool,
    ) -> Result<WorkflowDefinitionSummary, WorkflowRuntimeError> {
        let compiled = compile_workflow_yaml(yaml).map_err(MachineError::InvalidWorkflow)?;
        let id = compiled.ir.id.clone();
        if !overwrite && self.load_persisted_definition(&id)?.is_some() {
            return Err(WorkflowRuntimeError::Machine(MachineError::InvalidState(
                format!("Workflow '{id}' already exists"),
            )));
        }
        self.register_workflow_with_source_yaml(
            compiled.ir.clone(),
            WorkflowDefinitionSource::Daemon,
            None,
            Some(yaml.to_owned()),
        )?;
        Ok(WorkflowDefinitionSummary {
            id: id.clone(),
            name: Some(id),
            source: WorkflowDefinitionSource::Daemon,
            source_path: None,
            on_conflict: compiled
                .ir
                .subject
                .as_ref()
                .map(|s| map_conflict_policy(s.on_conflict)),
            valid: true,
            diagnostics: compiled
                .warnings
                .into_iter()
                .map(project_diagnostic)
                .collect(),
        })
    }

    /// Registers a validated [`WorkflowIR`] with explicit origin metadata.
    pub fn register_workflow_with_source(
        &self,
        ir: WorkflowIR,
        source: WorkflowDefinitionSource,
        source_path: Option<String>,
    ) -> Result<(), WorkflowRuntimeError> {
        self.register_workflow_with_source_yaml(ir, source, source_path, None)
    }

    /// Registers a validated [`WorkflowIR`] with explicit origin metadata and optional raw YAML.
    pub fn register_workflow_with_source_yaml(
        &self,
        ir: WorkflowIR,
        source: WorkflowDefinitionSource,
        source_path: Option<String>,
        raw_yaml: Option<String>,
    ) -> Result<(), WorkflowRuntimeError> {
        let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
        let now_ms = m.clock_mut().now_ms();
        m.register_workflow(ir.clone())?;
        record_step_specs(&self.step_specs, &ir);
        let def = StoredWorkflowDefinition {
            ir,
            source,
            source_path,
            raw_yaml,
            registered_at_ms: now_ms,
        };
        let key = format!("{KEY_DEF_PREFIX}{}", def.ir.id);
        let json = serde_json::to_string(&def)
            .map_err(|e| WorkflowRuntimeError::Serialization(e.to_string()))?;
        let db = m.store().db();
        meta_put(&db, key, json)?;
        Ok(())
    }

    pub fn trigger(
        &self,
        workflow_id: &str,
        subject_key: Option<String>,
        subject_data: Map<String, Value>,
        inputs: BTreeMap<String, Value>,
        event_payload: Value,
        event_prompt: String,
    ) -> Result<(WorkflowRunSummary, &'static str), WorkflowRuntimeError> {
        let (summary, decision, updates) = {
            let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
            let snapshot = m.start(StartWorkflowInput {
                workflow_id: workflow_id.to_owned(),
                subject_key,
                subject_data,
                inputs,
                event_payload,
                event_prompt,
            })?;
            let decision = self
                .store_shared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .last_accept_decision
                .unwrap_or("started");
            let summary = project_run(m.store(), &snapshot);
            let updates = self.drain_dirty_summaries(m.store());
            (summary, decision, updates)
        };
        let mut all_updates = updates;
        if !all_updates.iter().any(|u| u.id == summary.id) {
            all_updates.push(summary.clone());
        }
        self.broadcast_updates(all_updates);
        self.wake_notify.notify_one();
        Ok((summary, decision))
    }

    /// Lists persisted runs filtered by optional `workflow_id`, `status`, and `limit`.
    pub fn list_runs(
        &self,
        workflow_id: Option<&str>,
        status: Option<WorkflowRunStatus>,
        limit: Option<u32>,
    ) -> Vec<WorkflowRunSummary> {
        let m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
        let mut runs: Vec<WorkflowRunSummary> = m
            .list_runs(workflow_id)
            .into_iter()
            .map(|r| project_run(m.store(), &r))
            .filter(|r| status.is_none_or(|s| r.status == s))
            .collect();
        if let Some(max) = limit {
            runs.truncate(max as usize);
        }
        runs
    }

    /// Returns a full projected run snapshot including attempts and open gates.
    pub fn inspect_run(&self, run_id: &str) -> Option<WorkflowRunSummary> {
        let m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
        m.get_run(run_id).map(|r| project_run(m.store(), &r))
    }

    /// Cancels an active run and closes any open gates belonging to it.
    pub fn cancel_run(
        &self,
        run_id: &str,
        reason: Option<&str>,
    ) -> Result<WorkflowRunSummary, WorkflowRuntimeError> {
        let summary = {
            let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
            let snap = m.cancel(run_id, reason)?;
            project_run(m.store(), &snap)
        };
        self.broadcast_updates(vec![summary.clone()]);
        Ok(summary)
    }

    /// Resolves an open human gate and advances its owning run.
    pub fn resolve_gate(
        &self,
        gate_id: &str,
        choice: &str,
        note: Option<&str>,
        actor: Option<&str>,
    ) -> Result<(WorkflowGateSummary, WorkflowRunSummary), WorkflowRuntimeError> {
        let (gate_summary, run_summary, updates) = {
            let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
            let snap = m.resolve_gate(gate_id, choice, note, actor)?;
            let gate = m
                .store()
                .get_gate(gate_id)
                .ok_or_else(|| MachineError::GateNotFound(gate_id.to_owned()))?;
            let run_summary = project_run(m.store(), &snap);
            let updates = self.drain_dirty_summaries(m.store());
            (project_gate(&gate), run_summary, updates)
        };
        let mut all_updates = updates;
        if !all_updates.iter().any(|u| u.id == run_summary.id) {
            all_updates.push(run_summary.clone());
        }
        self.broadcast_updates(all_updates);
        self.wake_notify.notify_one();
        Ok((gate_summary, run_summary))
    }

    /// Completes a waiting `agent` step with a business outcome.
    pub fn complete_agent(
        &self,
        run_id: &str,
        outcome: &str,
        output: Option<Map<String, Value>>,
    ) -> Result<WorkflowRunSummary, WorkflowRuntimeError> {
        let summary = {
            let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
            let snap = m.complete_agent(run_id, outcome, output)?;
            project_run(m.store(), &snap)
        };
        self.broadcast_updates(vec![summary.clone()]);
        self.wake_notify.notify_one();
        Ok(summary)
    }

    /// Parks a waiting `agent` step for retry after `retry_after_ms`.
    pub fn fail_or_park_agent(
        &self,
        run_id: &str,
        reason: &str,
        retry_after_ms: u64,
    ) -> Result<WorkflowRunSummary, WorkflowRuntimeError> {
        let summary = {
            let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
            let now_ms = m.clock_mut().now_ms();
            let Some(mut run) = m.get_run(run_id) else {
                return Err(MachineError::RunNotFound(run_id.to_owned()).into());
            };
            if run.status != RunStatus::Waiting {
                return Ok(project_run(m.store(), &run));
            }
            let retry_ms = if retry_after_ms == 0 {
                self.config.parked_retry_ms
            } else {
                retry_after_ms
            };
            if let Some(last) = run.attempts.last_mut() {
                last.status = AttemptStatus::Waiting;
                last.error = Some(reason.to_owned());
                last.wait = Some(WaitKind::Pending {
                    reason: reason.to_owned(),
                    wake_at_ms: now_ms.saturating_add(retry_ms),
                });
            }
            run.updated_at_ms = now_ms;
            let key = format!("{KEY_RUN_PREFIX}{}", run.id);
            let json = serde_json::to_string(&run)
                .map_err(|e| WorkflowRuntimeError::Serialization(e.to_string()))?;
            let db = m.store().db();
            meta_put(&db, key, json)?;
            {
                let mut s = self.store_shared.lock().unwrap_or_else(|e| e.into_inner());
                s.runs.insert(run.id.clone(), run.clone());
            }
            project_run(m.store(), &run)
        };
        self.broadcast_updates(vec![summary.clone()]);
        self.wake_notify.notify_one();
        Ok(summary)
    }

    /// Publishes a workflow output with a synchronous re-entrancy guard.
    ///
    /// Nested same-thread calls (e.g. triggered from an executor callback or chained workflow)
    /// are queued and drained iteratively instead of deadlocking or panicking.
    pub fn publish_output(
        &self,
        workflow_id: &str,
        output_key: &str,
        payload: Map<String, Value>,
    ) -> Result<Vec<WorkflowRunSummary>, WorkflowRuntimeError> {
        let already_active = PUBLISH_ACTIVE.with(|flag| flag.get());
        if already_active {
            PUBLISH_QUEUE.with(|q| {
                q.borrow_mut()
                    .push_back((workflow_id.to_owned(), output_key.to_owned(), payload));
            });
            return Ok(Vec::new());
        }

        PUBLISH_ACTIVE.with(|flag| flag.set(true));
        let _guard = PublishGuard;
        PUBLISH_QUEUE.with(|q| {
            q.borrow_mut()
                .push_back((workflow_id.to_owned(), output_key.to_owned(), payload));
        });

        let mut all_resumed = Vec::new();
        loop {
            let next_item = PUBLISH_QUEUE.with(|q| q.borrow_mut().pop_front());
            let Some((wf_id, out_key, out_payload)) = next_item else {
                break;
            };
            let batch_updates = {
                let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
                let resumed = m.publish_output(&wf_id, &out_key, out_payload)?;
                resumed
                    .iter()
                    .map(|snap| project_run(m.store(), snap))
                    .collect::<Vec<_>>()
            };
            all_resumed.extend(batch_updates);
        }

        self.broadcast_updates(all_resumed.clone());
        self.wake_notify.notify_one();
        Ok(all_resumed)
    }

    /// Immediately ticks all expired sleep timers, parked retries, gate timeouts, and wait timeouts.
    pub fn tick_now(&self) -> Result<Vec<WorkflowRunSummary>, WorkflowRuntimeError> {
        let updates = {
            let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
            let woken = m.tick()?;
            woken
                .iter()
                .map(|snap| project_run(m.store(), snap))
                .collect::<Vec<_>>()
        };
        self.broadcast_updates(updates.clone());
        Ok(updates)
    }

    /// Wakeable advance trigger: runs any due timer ticks, advances `run_id`, and wakes the
    /// background scheduler loop promptly.
    pub fn advance(&self, run_id: &str) -> Result<WorkflowRunSummary, WorkflowRuntimeError> {
        let (summary, woken) = {
            let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
            let woken = m
                .tick()?
                .iter()
                .map(|s| project_run(m.store(), s))
                .collect::<Vec<_>>();
            let snap = m.advance(run_id)?;
            (project_run(m.store(), &snap), woken)
        };
        let mut updates = woken;
        if !updates.iter().any(|u| u.id == summary.id) {
            updates.push(summary.clone());
        }
        self.broadcast_updates(updates);
        self.wake_notify.notify_one();
        Ok(summary)
    }

    fn broadcast_updates(&self, updates: Vec<WorkflowRunSummary>) {
        for run in updates {
            let _ = self.updates_tx.send(run);
        }
    }

    fn drain_dirty_summaries(&self, store: &SqliteWorkflowStore) -> Vec<WorkflowRunSummary> {
        let dirty_ids = {
            let mut s = self.store_shared.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut s.dirty_run_ids)
        };
        dirty_ids
            .iter()
            .filter_map(|id| store.load_run(id).map(|r| project_run(store, &r)))
            .collect()
    }

    pub(super) fn load_persisted_definitions(
        &self,
    ) -> Result<Vec<StoredWorkflowDefinition>, WorkflowRuntimeError> {
        let db = self
            .store_shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .db
            .clone();
        let rows: Vec<String> = db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT value FROM agent_storage_meta WHERE key LIKE 'workflow:def:%' ORDER BY key ASC",
            )?;
            let mapped = stmt
                .query_map([], |r| r.get::<_, String>(0))?
                .filter_map(|r| r.ok())
                .collect();
            Ok(mapped)
        })?;
        Ok(rows
            .into_iter()
            .filter_map(|s| serde_json::from_str::<StoredWorkflowDefinition>(&s).ok())
            .collect())
    }

    pub(super) fn load_persisted_definition(
        &self,
        workflow_id: &str,
    ) -> Result<Option<StoredWorkflowDefinition>, WorkflowRuntimeError> {
        let db = self
            .store_shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .db
            .clone();
        let key = format!("{KEY_DEF_PREFIX}{workflow_id}");
        let raw: Option<String> = db.read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT value FROM agent_storage_meta WHERE key = ?1",
                    params![key],
                    |r| r.get::<_, String>(0),
                )
                .ok())
        })?;
        Ok(raw.and_then(|s| serde_json::from_str::<StoredWorkflowDefinition>(&s).ok()))
    }
}

pub(crate) fn project_diagnostic(d: Diagnostic) -> WorkflowDiagnostic {
    WorkflowDiagnostic {
        severity: match d.severity {
            DiagnosticSeverity::Error => WorkflowDiagnosticSeverity::Error,
            DiagnosticSeverity::Warning => WorkflowDiagnosticSeverity::Warning,
        },
        code: d.code,
        path: d.path,
        line: d.line,
        column: d.column,
        message: d.message,
    }
}

pub(crate) fn map_conflict_policy(p: SubjectConflictPolicy) -> WorkflowConflictPolicy {
    match p {
        SubjectConflictPolicy::Signal => WorkflowConflictPolicy::Signal,
        SubjectConflictPolicy::Queue => WorkflowConflictPolicy::Queue,
        SubjectConflictPolicy::Ignore => WorkflowConflictPolicy::Ignore,
        SubjectConflictPolicy::CancelPrevious => WorkflowConflictPolicy::CancelPrevious,
    }
}

fn map_run_status(s: RunStatus) -> WorkflowRunStatus {
    match s {
        RunStatus::Queued => WorkflowRunStatus::Queued,
        RunStatus::Running => WorkflowRunStatus::Running,
        RunStatus::Waiting => WorkflowRunStatus::Waiting,
        RunStatus::Paused => WorkflowRunStatus::Paused,
        RunStatus::Done => WorkflowRunStatus::Done,
        RunStatus::Failed => WorkflowRunStatus::Failed,
        RunStatus::Cancelled => WorkflowRunStatus::Cancelled,
    }
}

fn map_gate_status(s: GateStatus) -> WorkflowGateStatus {
    match s {
        GateStatus::Open => WorkflowGateStatus::Open,
        GateStatus::Resolved => WorkflowGateStatus::Resolved,
        GateStatus::Expired => WorkflowGateStatus::Expired,
        GateStatus::Cancelled => WorkflowGateStatus::Cancelled,
    }
}

fn project_gate(gate: &GateRecord) -> WorkflowGateSummary {
    WorkflowGateSummary {
        id: gate.id.clone(),
        run_id: gate.run_id.clone(),
        workflow_id: gate.workflow_id.clone(),
        step_id: gate.step_id.clone(),
        title: gate.title.clone(),
        summary: gate.summary.clone(),
        recommended: gate.recommended.clone(),
        choices: gate
            .choices
            .iter()
            .map(|c| WorkflowGateChoice {
                id: c.id.clone(),
                label: c.label.clone(),
            })
            .collect(),
        status: map_gate_status(gate.status),
        choice: gate.choice.clone(),
        note: gate.note.clone(),
        actor: gate.actor.clone(),
        opened_at_ms: gate.opened_at_ms,
        expires_at_ms: gate.expires_at_ms,
        resolved_at_ms: gate.resolved_at_ms,
    }
}

/// Projects a step attempt while keeping business `outcome` strictly distinct from `engine_result`.
fn project_attempt(a: &StepAttemptRecord) -> WorkflowStepAttemptSummary {
    let (status_str, outcome, engine_result) = match a.status {
        AttemptStatus::Running => ("running", None, None),
        AttemptStatus::Waiting => ("waiting", None, None),
        AttemptStatus::Completed => ("completed", a.outcome.clone(), None),
        AttemptStatus::TimedOut => ("timed_out", None, Some("timed_out".to_owned())),
        AttemptStatus::Skipped => ("skipped", None, Some("skipped".to_owned())),
        AttemptStatus::Failed => {
            let er = a
                .error
                .as_deref()
                .filter(|msg| msg.contains("loop limit") || msg.contains("max_loops_exceeded"))
                .map(|_| "max_loops_exceeded".to_owned());
            ("failed", None, er)
        }
        AttemptStatus::Cancelled => ("cancelled", None, None),
    };
    WorkflowStepAttemptSummary {
        id: a.id.clone(),
        step_id: a.step_id.clone(),
        attempt: a.attempt,
        status: status_str.to_owned(),
        outcome,
        engine_result,
        error: a.error.clone(),
        started_at_ms: a.started_at_ms,
        ended_at_ms: a.ended_at_ms,
    }
}

fn project_run(store: &SqliteWorkflowStore, run: &WorkflowRunSnapshot) -> WorkflowRunSummary {
    let open_gates = store
        .open_gates_for_run(&run.id)
        .iter()
        .map(project_gate)
        .collect();
    WorkflowRunSummary {
        id: run.id.clone(),
        workflow_id: run.workflow_id.clone(),
        status: map_run_status(run.status),
        current_state: run.current_state.clone(),
        subject_key: run.subject_key.clone(),
        terminal_reason: run.terminal_reason.clone(),
        attempts: run.attempts.iter().map(project_attempt).collect(),
        open_gates,
        created_at_ms: run.created_at_ms,
        updated_at_ms: run.updated_at_ms,
    }
}
