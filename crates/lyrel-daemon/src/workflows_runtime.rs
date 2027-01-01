//! Durable workflow runtime bridging `lyrel-workflows` into `lyrel-daemon`.
//!
//! Persists definitions, runs, step attempts, published outputs, gates, and monotonic ID counters
//! non-destructively inside the existing `agent_storage_meta` SQLite table under `workflow:*` key
//! prefixes (matching `heartbeat.rs`). The locked 11-module / 28-table schema and
//! `min_reader_version` remain completely unchanged.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lyrel_protocol::compat::validate_lyrel_extension_tag;
use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::workflows::{
    WorkflowConflictPolicy, WorkflowDefinitionSaveResponsePayload, WorkflowDefinitionSource,
    WorkflowDefinitionSummary, WorkflowDefinitionsListResponsePayload, WorkflowDiagnostic, WorkflowDiagnosticSeverity,
    WorkflowGateChoice, WorkflowGateResolveResponsePayload, WorkflowGateStatus,
    WorkflowGateSummary, WorkflowRunCancelResponsePayload, WorkflowRunInspectResponsePayload,
    WorkflowRunStatus, WorkflowRunSummary, WorkflowRunTriggerResponsePayload,
    WorkflowRunUpdatePayload, WorkflowRunsListResponsePayload, WorkflowStepAttemptSummary,
    WorkflowYamlValidateResponsePayload, WorkflowsInbound, WorkflowsOutbound, decode_inbound,
};
use lyrel_workflows::conflict::SubjectConflictPolicy;
use lyrel_workflows::ir::WorkflowIR;
use lyrel_workflows::machine::{
    AcceptRunDecision, AcceptRunRequest, AgentExecutionRequest, AgentExecutionResult,
    AttemptStatus, GateRecord, GateStatus, IntegrationExecutionRequest, IntegrationExecutionResult,
    MachineError, PublishedOutputRecord, RunStatus, StartWorkflowInput, StepAttemptRecord,
    WaitKind, WorkflowClock, WorkflowExecutor, WorkflowMachine, WorkflowRunSnapshot, WorkflowStore,
};
use lyrel_workflows::validator::{Diagnostic, DiagnosticSeverity};
use lyrel_workflows::yaml::compile_workflow_yaml;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;
use tokio::sync::{Notify, broadcast};
use tokio_util::sync::CancellationToken;

use crate::agent_manager::{AgentManager, AgentManagerEvent, CreateAgentInput};
use crate::agent_types::{AgentPromptInput, AgentStatus, ToolPolicy};
use crate::authorization::{ResourceTarget, SessionAuthorization};
use crate::database::{DaemonDatabase, DatabaseError};
use crate::file_guard::CODE_PATH_FORBIDDEN;
use crate::http_server::SharedDaemonState;
use crate::triggers::{
    MAX_TRIGGER_YAML_BYTES, TriggerSourceDir, delete_trigger, deploy_trigger,
    is_forbidden_trigger_project_root, resolve_triggers_dir, validate_trigger_file_name,
};
use crate::ws_transport::{OutboundSender, send_rpc_error_pub, send_session_json_pub};

/// Default parked-step retry delay (`60_000ms`).
pub const PARKED_RETRY_MS: u64 = 60_000;

/// Default scheduler polling interval (`1_000ms`).
pub const DEFAULT_SCHEDULER_POLL_MS: u64 = 1_000;

const KEY_DEF_PREFIX: &str = "workflow:def:";
const KEY_RUN_PREFIX: &str = "workflow:run:";
const KEY_GATE_PREFIX: &str = "workflow:gate:";
const KEY_OUTPUT_PREFIX: &str = "workflow:output:";
const KEY_SEQ: &str = "workflow:seq";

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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredWorkflowDefinition {
    ir: WorkflowIR,
    source: WorkflowDefinitionSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    raw_yaml: Option<String>,
    registered_at_ms: u64,
}

fn output_meta_key(workflow_id: &str, output_key: &str) -> String {
    format!(
        "{KEY_OUTPUT_PREFIX}{}:{workflow_id}:{output_key}",
        workflow_id.len()
    )
}

fn meta_put(db: &DaemonDatabase, key: String, value: String) -> Result<(), MachineError> {
    db.write(move |tx| {
        tx.execute(
            "INSERT INTO agent_storage_meta (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    })
    .map_err(|e| MachineError::Store(e.to_string()))
}

fn meta_put_batch(db: &DaemonDatabase, pairs: Vec<(String, String)>) -> Result<(), MachineError> {
    db.write(move |tx| {
        for (key, value) in pairs {
            tx.execute(
                "INSERT INTO agent_storage_meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?;
        }
        Ok(())
    })
    .map_err(|e| MachineError::Store(e.to_string()))
}

fn meta_delete(db: &DaemonDatabase, key: String) -> Result<bool, MachineError> {
    db.write(move |tx| {
        let count = tx.execute("DELETE FROM agent_storage_meta WHERE key = ?1", params![key])?;
        Ok(count > 0)
    })
    .map_err(|e| MachineError::Store(e.to_string()))
}

struct StoreShared {
    db: Arc<DaemonDatabase>,
    runs: BTreeMap<String, WorkflowRunSnapshot>,
    dirty_run_ids: Vec<String>,
    last_accept_decision: Option<&'static str>,
}

struct SqliteWorkflowStore {
    shared: Arc<Mutex<StoreShared>>,
    seq: u64,
    definitions: BTreeMap<String, StoredWorkflowDefinition>,
    gates: BTreeMap<String, GateRecord>,
    outputs: HashMap<(String, String), PublishedOutputRecord>,
}

impl SqliteWorkflowStore {
    fn open(db: Arc<DaemonDatabase>) -> Result<(Self, Arc<Mutex<StoreShared>>), DatabaseError> {
        let rows: Vec<(String, String)> = db.read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT key, value FROM agent_storage_meta WHERE key LIKE 'workflow:%' ORDER BY key ASC",
            )?;
            let mapped = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .filter_map(|r| r.ok())
                .collect();
            Ok(mapped)
        })?;

        let mut seq = 0u64;
        let mut definitions = BTreeMap::new();
        let mut runs = BTreeMap::new();
        let mut gates = BTreeMap::new();
        let mut outputs = HashMap::new();

        for (key, val) in rows {
            if key == KEY_SEQ {
                seq = val.trim().parse::<u64>().unwrap_or(0);
            } else if key.starts_with(KEY_DEF_PREFIX) {
                if let Ok(def) = serde_json::from_str::<StoredWorkflowDefinition>(&val) {
                    definitions.insert(def.ir.id.clone(), def);
                }
            } else if key.starts_with(KEY_RUN_PREFIX) {
                if let Ok(run) = serde_json::from_str::<WorkflowRunSnapshot>(&val) {
                    runs.insert(run.id.clone(), run);
                }
            } else if key.starts_with(KEY_GATE_PREFIX) {
                if let Ok(gate) = serde_json::from_str::<GateRecord>(&val) {
                    gates.insert(gate.id.clone(), gate);
                }
            } else if key.starts_with(KEY_OUTPUT_PREFIX)
                && let Ok(out) = serde_json::from_str::<PublishedOutputRecord>(&val)
            {
                outputs.insert((out.workflow_id.clone(), out.output_key.clone()), out);
            }
        }

        let shared = Arc::new(Mutex::new(StoreShared {
            db,
            runs,
            dirty_run_ids: Vec::new(),
            last_accept_decision: None,
        }));
        Ok((
            Self {
                shared: Arc::clone(&shared),
                seq,
                definitions,
                gates,
                outputs,
            },
            shared,
        ))
    }

    fn mark_dirty(&self, run_id: &str) {
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if !s.dirty_run_ids.iter().any(|id| id == run_id) {
            s.dirty_run_ids.push(run_id.to_owned());
        }
    }

    fn db(&self) -> Arc<DaemonDatabase> {
        Arc::clone(&self.shared.lock().unwrap_or_else(|e| e.into_inner()).db)
    }

    fn open_gates_for_run(&self, run_id: &str) -> Vec<GateRecord> {
        self.gates
            .values()
            .filter(|g| g.run_id == run_id && g.status == GateStatus::Open)
            .cloned()
            .collect()
    }

    fn build_run_snapshot_from_request(
        &mut self,
        request: AcceptRunRequest,
        status: RunStatus,
    ) -> WorkflowRunSnapshot {
        let id = self.next_id("run");
        WorkflowRunSnapshot {
            id,
            workflow_id: request.workflow_id,
            status,
            paused_from_status: None,
            current_state: request.initial_state,
            subject_key: request.subject_key,
            subject_data: request.subject_data,
            inputs: request.inputs,
            event_payload: request.event_payload,
            event_prompt: request.event_prompt,
            attempts: Vec::new(),
            last_gate: None,
            terminal_reason: None,
            terminal_outputs: None,
            created_at_ms: request.now_ms,
            updated_at_ms: request.now_ms,
        }
    }
}

impl WorkflowStore for SqliteWorkflowStore {
    fn next_id(&mut self, prefix: &str) -> String {
        self.seq = self.seq.saturating_add(1);
        let db = self.db();
        let _ = meta_put(&db, KEY_SEQ.to_owned(), self.seq.to_string());
        format!("{prefix}_{:08}", self.seq)
    }

    fn accept_run(&mut self, request: AcceptRunRequest) -> Result<AcceptRunDecision, MachineError> {
        let active_existing = request.subject_key.as_deref().and_then(|sk| {
            let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            s.runs
                .values()
                .filter(|r| {
                    r.workflow_id == request.workflow_id
                        && r.subject_key.as_deref() == Some(sk)
                        && !r.status.is_terminal()
                })
                .min_by_key(|r| (r.status == RunStatus::Queued, r.created_at_ms))
                .cloned()
        });

        let Some(existing) = active_existing else {
            let run = self.build_run_snapshot_from_request(request, RunStatus::Running);
            self.save_run(run.clone())?;
            self.shared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .last_accept_decision = Some("started");
            return Ok(AcceptRunDecision::Started { run });
        };

        let policy = request.on_conflict.unwrap_or(SubjectConflictPolicy::Ignore);
        match policy {
            SubjectConflictPolicy::Ignore => {
                self.shared
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .last_accept_decision = Some("ignored");
                Ok(AcceptRunDecision::Ignored { existing })
            }
            SubjectConflictPolicy::Signal => {
                self.shared
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .last_accept_decision = Some("signal");
                Ok(AcceptRunDecision::Signal { existing })
            }
            SubjectConflictPolicy::Queue => {
                let run = self.build_run_snapshot_from_request(request, RunStatus::Queued);
                self.save_run(run.clone())?;
                self.shared
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .last_accept_decision = Some("queued");
                Ok(AcceptRunDecision::Queued { run })
            }
            SubjectConflictPolicy::CancelPrevious => {
                let now_ms = request.now_ms;
                let mut cancelled = existing;
                cancelled.status = RunStatus::Cancelled;
                cancelled.terminal_reason = Some("superseded_by_new_run".to_owned());
                cancelled.updated_at_ms = now_ms;
                self.cancel_run_gates(&cancelled.id);
                let run = self.build_run_snapshot_from_request(request, RunStatus::Running);

                let batch = vec![
                    (
                        format!("{KEY_RUN_PREFIX}{}", cancelled.id),
                        serde_json::to_string(&cancelled)
                            .map_err(|e| MachineError::Store(e.to_string()))?,
                    ),
                    (
                        format!("{KEY_RUN_PREFIX}{}", run.id),
                        serde_json::to_string(&run)
                            .map_err(|e| MachineError::Store(e.to_string()))?,
                    ),
                ];
                let db = self.db();
                meta_put_batch(&db, batch)?;
                {
                    let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
                    if !s.dirty_run_ids.iter().any(|id| id == &cancelled.id) {
                        s.dirty_run_ids.push(cancelled.id.clone());
                    }
                    if !s.dirty_run_ids.iter().any(|id| id == &run.id) {
                        s.dirty_run_ids.push(run.id.clone());
                    }
                    s.runs.insert(cancelled.id.clone(), cancelled.clone());
                    s.runs.insert(run.id.clone(), run.clone());
                    s.last_accept_decision = Some("replaced");
                }
                Ok(AcceptRunDecision::Replaced {
                    run,
                    cancelled: Box::new(cancelled),
                })
            }
        }
    }

    fn load_run(&self, run_id: &str) -> Option<WorkflowRunSnapshot> {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .runs
            .get(run_id)
            .cloned()
    }

    fn save_run(&mut self, run: WorkflowRunSnapshot) -> Result<(), MachineError> {
        let key = format!("{KEY_RUN_PREFIX}{}", run.id);
        let json = serde_json::to_string(&run).map_err(|e| MachineError::Store(e.to_string()))?;
        let db = self.db();
        meta_put(&db, key, json)?;
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if !s.dirty_run_ids.iter().any(|id| id == &run.id) {
            s.dirty_run_ids.push(run.id.clone());
        }
        s.runs.insert(run.id.clone(), run);
        Ok(())
    }

    fn list_runs(&self, workflow_id: Option<&str>) -> Vec<WorkflowRunSnapshot> {
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let mut items: Vec<WorkflowRunSnapshot> = s
            .runs
            .values()
            .filter(|r| workflow_id.is_none_or(|id| r.workflow_id == id))
            .cloned()
            .collect();
        items.sort_by(|a, b| {
            b.updated_at_ms
                .cmp(&a.updated_at_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        items
    }

    fn dequeue_next_run(
        &mut self,
        workflow_id: &str,
        subject_key: &str,
    ) -> Option<WorkflowRunSnapshot> {
        let mut next = {
            let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            s.runs
                .values()
                .filter(|r| {
                    r.workflow_id == workflow_id
                        && r.subject_key.as_deref() == Some(subject_key)
                        && r.status == RunStatus::Queued
                })
                .min_by_key(|r| (r.created_at_ms, r.id.clone()))
                .cloned()?
        };
        next.status = RunStatus::Running;
        if self.save_run(next.clone()).is_ok() {
            Some(next)
        } else {
            None
        }
    }

    fn open_gate(&mut self, gate: GateRecord) -> Result<(), MachineError> {
        let key = format!("{KEY_GATE_PREFIX}{}", gate.id);
        let json = serde_json::to_string(&gate).map_err(|e| MachineError::Store(e.to_string()))?;
        let db = self.db();
        meta_put(&db, key, json)?;
        self.mark_dirty(&gate.run_id);
        self.gates.insert(gate.id.clone(), gate);
        Ok(())
    }

    fn get_gate(&self, gate_id: &str) -> Option<GateRecord> {
        self.gates.get(gate_id).cloned()
    }

    fn update_gate(&mut self, gate: GateRecord) -> Result<(), MachineError> {
        let key = format!("{KEY_GATE_PREFIX}{}", gate.id);
        let json = serde_json::to_string(&gate).map_err(|e| MachineError::Store(e.to_string()))?;
        let db = self.db();
        meta_put(&db, key, json)?;
        self.mark_dirty(&gate.run_id);
        self.gates.insert(gate.id.clone(), gate);
        Ok(())
    }

    fn list_open_gates(&self, workflow_id: Option<&str>) -> Vec<GateRecord> {
        self.gates
            .values()
            .filter(|g| {
                g.status == GateStatus::Open && workflow_id.is_none_or(|id| g.workflow_id == id)
            })
            .cloned()
            .collect()
    }

    fn cancel_run_gates(&mut self, run_id: &str) {
        let mut updates = Vec::new();
        let mut changed_ids = Vec::new();
        for gate in self.gates.values() {
            if gate.run_id == run_id && gate.status == GateStatus::Open {
                let mut cancelled = gate.clone();
                cancelled.status = GateStatus::Cancelled;
                if let Ok(json) = serde_json::to_string(&cancelled) {
                    updates.push((format!("{KEY_GATE_PREFIX}{}", cancelled.id), json));
                    changed_ids.push(cancelled);
                }
            }
        }
        let db = self.db();
        if !updates.is_empty() && meta_put_batch(&db, updates).is_ok() {
            for gate in changed_ids {
                self.mark_dirty(&gate.run_id);
                self.gates.insert(gate.id.clone(), gate);
            }
        }
    }

    fn publish_output(&mut self, record: PublishedOutputRecord) {
        let key = output_meta_key(&record.workflow_id, &record.output_key);
        let db = self.db();
        if let Ok(json) = serde_json::to_string(&record)
            && meta_put(&db, key, json).is_ok()
        {
            self.outputs.insert(
                (record.workflow_id.clone(), record.output_key.clone()),
                record,
            );
        }
    }

    fn find_output(&self, workflow_id: &str, output_key: &str) -> Option<PublishedOutputRecord> {
        self.outputs
            .get(&(workflow_id.to_owned(), output_key.to_owned()))
            .cloned()
    }

    fn find_waiting_runs_for_output(&self, workflow_id: &str, output_key: &str) -> Vec<String> {
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        s.runs
            .values()
            .filter(|r| {
                r.status == RunStatus::Waiting
                    && matches!(
                        r.attempts.last().and_then(|a| a.wait.as_ref()),
                        Some(WaitKind::WaitWorkflow {
                            workflow_id: wf,
                            output_key: ok,
                            ..
                        }) if wf == workflow_id && ok == output_key
                    )
            })
            .map(|r| r.id.clone())
            .collect()
    }

    fn find_expired_waits(&self, now_ms: u64) -> Vec<String> {
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        s.runs
            .values()
            .filter(|r| {
                r.status == RunStatus::Waiting
                    && r.attempts
                        .last()
                        .and_then(|a| a.wait.as_ref())
                        .and_then(WaitKind::wake_at_ms)
                        .is_some_and(|wake| wake <= now_ms)
            })
            .map(|r| r.id.clone())
            .collect()
    }
}

struct ClockAdapter {
    source: Arc<dyn WorkflowClockSource>,
}

impl WorkflowClock for ClockAdapter {
    fn now_ms(&self) -> u64 {
        self.source.now_ms()
    }
}

struct AgentBridgeConfig {
    agents: Arc<AgentManager>,
    default_cwd: PathBuf,
    runtime_ref: std::sync::Weak<WorkflowRuntime>,
    exec_to_agent: Arc<Mutex<HashMap<String, String>>>,
    step_specs: StepSpecsMap,
}

type StepSpec = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);
type StepSpecsMap = Arc<Mutex<HashMap<(String, String), StepSpec>>>;

struct DaemonWorkflowExecutor {
    parked_retry_ms: u64,
    agent_handler: Option<AgentStepHandler>,
    cancel_handler: Option<CancelExecutionHandler>,
    integration_handler: Option<IntegrationStepHandler>,
    agent_bridge: Option<AgentBridgeConfig>,
}

impl WorkflowExecutor for DaemonWorkflowExecutor {
    fn start_agent(&mut self, request: AgentExecutionRequest) -> AgentExecutionResult {
        if let Some(handler) = &self.agent_handler {
            let result = handler(request);
            return match result {
                AgentExecutionResult::Pending {
                    reason,
                    retry_after_ms,
                } => AgentExecutionResult::Pending {
                    reason,
                    retry_after_ms: if retry_after_ms == 0 {
                        self.parked_retry_ms
                    } else {
                        retry_after_ms
                    },
                },
                other => other,
            };
        }

        let Some(bridge) = &self.agent_bridge else {
            return AgentExecutionResult::Pending {
                reason: "agent_manager_unavailable".to_owned(),
                retry_after_ms: self.parked_retry_ms,
            };
        };

        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return AgentExecutionResult::Pending {
                reason: "tokio_runtime_unavailable".to_owned(),
                retry_after_ms: self.parked_retry_ms,
            };
        };

        let Some(runtime_arc) = bridge.runtime_ref.upgrade() else {
            return AgentExecutionResult::Pending {
                reason: "workflow_runtime_dropped".to_owned(),
                retry_after_ms: self.parked_retry_ms,
            };
        };

        let (provider_opt, model_opt, mode_opt, cwd_opt) = bridge
            .step_specs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(request.workflow_id.clone(), request.step_id.clone()))
            .cloned()
            .unwrap_or((None, None, None, None));

        let provider = provider_opt.unwrap_or_else(|| "mock".to_owned());
        let cwd = cwd_opt.unwrap_or_else(|| bridge.default_cwd.to_string_lossy().into_owned());
        let execution_id = request.execution_id.clone();
        let exec_id_for_task = execution_id.clone();
        let exec_map = Arc::clone(&bridge.exec_to_agent);
        let agents = Arc::clone(&bridge.agents);
        let parked_retry_ms = self.parked_retry_ms;

        handle.spawn(async move {
            let create = CreateAgentInput {
                id: None,
                provider,
                cwd,
                workspace_id: None,
                title: request.title.clone(),
                model: model_opt,
                mode: mode_opt,
                thinking: None,
                provider_options: BTreeMap::new(),
                tool_policy: ToolPolicy::default(),
                background: true,
                internal: true,
                parent_agent_id: None,
            };
            let agent = match agents.create_agent(create).await {
                Ok(rec) => rec,
                Err(err) => {
                    let _ = runtime_arc.fail_or_park_agent(
                        &request.run_id,
                        &format!("agent_create_failed: {err}"),
                        parked_retry_ms,
                    );
                    return;
                }
            };
            exec_map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(exec_id_for_task.clone(), agent.id.clone());

            let mut rx = agents.subscribe();
            let prompt = AgentPromptInput {
                text: request.prompt.clone(),
                client_message_id: Some(format!("wf:{}:{}", request.run_id, exec_id_for_task)),
                attachments: Vec::new(),
                source_agent_id: None,
                author: None,
            };
            if let Err(err) = agents.send_message(&agent.id, prompt, None).await {
                exec_map
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&exec_id_for_task);
                let _ = runtime_arc.fail_or_park_agent(
                    &request.run_id,
                    &format!("agent_send_failed: {err}"),
                    parked_retry_ms,
                );
                return;
            }

            loop {
                match rx.recv().await {
                    Ok(AgentManagerEvent::AgentStatus { agent_id, status })
                        if agent_id == agent.id =>
                    {
                        match status {
                            AgentStatus::Idle => {
                                let _ = runtime_arc.complete_agent(&request.run_id, "ok", None);
                                break;
                            }
                            AgentStatus::Closed | AgentStatus::Error => {
                                let _ = runtime_arc.fail_or_park_agent(
                                    &request.run_id,
                                    "agent_terminated_before_completion",
                                    parked_retry_ms,
                                );
                                break;
                            }
                            _ => {}
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) | Ok(_) => {
                        if matches!(
                            agents.get_agent(&agent.id),
                            Ok(Some(rec)) if rec.status == AgentStatus::Idle
                        ) {
                            let _ = runtime_arc.complete_agent(&request.run_id, "ok", None);
                            break;
                        }
                    }
                }
            }
            exec_map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&exec_id_for_task);
        });

        AgentExecutionResult::Running { execution_id }
    }

    fn cancel_execution(&mut self, execution_id: &str, reason: &str) {
        if let Some(handler) = &self.cancel_handler {
            handler(execution_id, reason);
        }
        if let Some(bridge) = &self.agent_bridge
            && let Some(agent_id) = bridge
                .exec_to_agent
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(execution_id)
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let agents = Arc::clone(&bridge.agents);
            handle.spawn(async move {
                let _ = agents.interrupt_agent(&agent_id).await;
            });
        }
    }

    fn execute_integration(
        &mut self,
        request: IntegrationExecutionRequest,
    ) -> IntegrationExecutionResult {
        if let Some(handler) = &self.integration_handler {
            return handler(request);
        }
        IntegrationExecutionResult::Failed {
            error: format!(
                "integration_not_available: unknown external integration step '{}.{}' (waiting for Slice 8 plugin runtime)",
                request.integration, request.step
            ),
        }
    }
}

/// Durable daemon workflow runtime owning the [`WorkflowMachine`], non-destructive SQLite store,
/// retry scheduler, wakeable advance trigger, and `lyrel.workflow.run.update` broadcast channel.
pub struct WorkflowRuntime {
    config: WorkflowRuntimeConfig,
    store_shared: Arc<Mutex<StoreShared>>,
    machine: Mutex<WorkflowMachine<SqliteWorkflowStore, ClockAdapter, DaemonWorkflowExecutor>>,
    step_specs: StepSpecsMap,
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
                                || r.attempts.iter().any(|a| a.status == AttemptStatus::Running))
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

    /// Overrides the cancellation handler.
    pub fn with_cancel_handler(self, handler: CancelExecutionHandler) -> Self {
        {
            let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
            m.executor_mut().cancel_handler = Some(handler);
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

    /// Retrieves the editable YAML source and summary for a workflow definition.
    pub fn get_definition_yaml(
        &self,
        workflow_id: &str,
        project_root: Option<&Path>,
    ) -> Result<Option<(WorkflowDefinitionSummary, String)>, WorkflowRuntimeError> {
        if let Some(root) = project_root
            && let Some((source_dir, dir_path)) = resolve_triggers_dir(root)
            && let Ok(entries) = fs::read_dir(&dir_path)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() || !meta.is_file() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if validate_trigger_file_name(&name).is_err() {
                    continue;
                }
                let Ok(raw_yaml) = fs::read_to_string(&path) else {
                    continue;
                };
                let yaml = raw_yaml.strip_prefix('\u{FEFF}').unwrap_or(&raw_yaml).to_owned();
                let rel_path = format!("{}/{}", source_dir.relative_path(), name);
                let source = match source_dir {
                    TriggerSourceDir::Lyrel => WorkflowDefinitionSource::LyrelTriggers,
                    TriggerSourceDir::PaseoCompat => WorkflowDefinitionSource::PaseoTriggers,
                };
                match compile_workflow_yaml(&yaml) {
                    Ok(compiled) if compiled.ir.id == workflow_id => {
                        return Ok(Some((
                            WorkflowDefinitionSummary {
                                id: compiled.ir.id.clone(),
                                name: Some(compiled.ir.id),
                                source,
                                source_path: Some(rel_path),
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
                            },
                            yaml,
                        )));
                    }
                    Err(diags) if name == workflow_id => {
                        return Ok(Some((
                            WorkflowDefinitionSummary {
                                id: name.clone(),
                                name: Some(name),
                                source,
                                source_path: Some(rel_path),
                                on_conflict: None,
                                valid: false,
                                diagnostics: diags.into_iter().map(project_diagnostic).collect(),
                            },
                            yaml,
                        )));
                    }
                    _ => {}
                }
            }
        }

        if let Some(def) = self.load_persisted_definition(workflow_id)?
            && let Some(yaml) = def.raw_yaml
        {
            let summary = WorkflowDefinitionSummary {
                id: def.ir.id.clone(),
                name: Some(def.ir.id),
                source: def.source,
                source_path: def.source_path,
                on_conflict: def
                    .ir
                    .subject
                    .as_ref()
                    .map(|s| map_conflict_policy(s.on_conflict)),
                valid: true,
                diagnostics: Vec::new(),
            };
            return Ok(Some((summary, yaml)));
        }

        Ok(None)
    }

    /// Deletes a workflow definition from daemon storage and (when `project_root` is provided)
    /// removes any matching `.lyrel/triggers/*.yml` / `.paseo/triggers/*.yml` file.
    pub fn delete_definition(
        &self,
        workflow_id: &str,
        project_root: Option<&Path>,
    ) -> Result<bool, WorkflowRuntimeError> {
        let persisted = self.load_persisted_definition(workflow_id)?;
        let mut removed = false;

        if let Some(root) = project_root {
            if let Some(ref def) = persisted
                && let Some(ref sp) = def.source_path
                && let Some(file_name) = Path::new(sp).file_name().and_then(|s| s.to_str())
                && delete_trigger(root, file_name).unwrap_or(false)
            {
                removed = true;
            }
            if validate_trigger_file_name(workflow_id).is_ok()
                && delete_trigger(root, workflow_id).unwrap_or(false)
            {
                removed = true;
            }
            if !removed
                && let Some((_, dir_path)) = resolve_triggers_dir(root)
                && let Ok(entries) = fs::read_dir(&dir_path)
            {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Ok(meta) = fs::symlink_metadata(&path) else {
                        continue;
                    };
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if validate_trigger_file_name(&name).is_err() {
                        continue;
                    }
                    let Ok(raw_yaml) = fs::read_to_string(&path) else {
                        continue;
                    };
                    let yaml = raw_yaml.strip_prefix('\u{FEFF}').unwrap_or(&raw_yaml);
                    if let Ok(compiled) = compile_workflow_yaml(yaml)
                        && compiled.ir.id == workflow_id
                        && delete_trigger(root, &name).unwrap_or(false)
                    {
                        removed = true;
                        break;
                    }
                }
            }
        }

        let db_removed = {
            let mut m = self.machine.lock().unwrap_or_else(|e| e.into_inner());
            let unregistered = m.unregister_workflow(workflow_id);
            let db = m.store().db();
            let deleted_meta = meta_delete(&db, format!("{KEY_DEF_PREFIX}{workflow_id}"))?;
            unregistered || deleted_meta
        };

        self.step_specs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(wf, _), _| wf != workflow_id);

        Ok(removed || db_removed)
    }

    /// Lists all registered definitions plus optional project triggers from `.lyrel/triggers/`
    /// (falling back to `.paseo/triggers/` when absent), registering valid project definitions.
    pub fn list_definitions(
        &self,
        project_root: Option<&Path>,
    ) -> Result<Vec<WorkflowDefinitionSummary>, WorkflowRuntimeError> {
        let mut by_id: BTreeMap<String, WorkflowDefinitionSummary> = BTreeMap::new();
        let mut extras: Vec<WorkflowDefinitionSummary> = Vec::new();

        // Load persisted definitions from agent_storage_meta.
        // When `project_root` is provided, only keep Daemon definitions unconditionally;
        // trigger-sourced definitions are verified against the active project directory below
        // so deleted `.lyrel/triggers/*.yml` files never remain as stale ghosts.
        let persisted = self.load_persisted_definitions()?;
        for def in persisted {
            if project_root.is_some() && def.source != WorkflowDefinitionSource::Daemon {
                continue;
            }
            by_id.insert(
                def.ir.id.clone(),
                WorkflowDefinitionSummary {
                    id: def.ir.id.clone(),
                    name: Some(def.ir.id.clone()),
                    source: def.source,
                    source_path: def.source_path,
                    on_conflict: def
                        .ir
                        .subject
                        .as_ref()
                        .map(|s| map_conflict_policy(s.on_conflict)),
                    valid: true,
                    diagnostics: Vec::new(),
                },
            );
        }

        if let Some(root) = project_root
            && let Some((source_dir, dir_path)) = resolve_triggers_dir(root)
        {
            let source = match source_dir {
                TriggerSourceDir::Lyrel => WorkflowDefinitionSource::LyrelTriggers,
                TriggerSourceDir::PaseoCompat => WorkflowDefinitionSource::PaseoTriggers,
            };
            if let Ok(entries) = fs::read_dir(&dir_path) {
                let mut files: Vec<(String, PathBuf)> = entries
                    .filter_map(|e| e.ok())
                    .filter_map(|e| {
                        let path = e.path();
                        let meta = fs::symlink_metadata(&path).ok()?;
                        if meta.file_type().is_symlink() || !meta.is_file() {
                            return None;
                        }
                        let name = e.file_name().to_string_lossy().into_owned();
                        if validate_trigger_file_name(&name).is_ok() {
                            Some((name, path))
                        } else {
                            None
                        }
                    })
                    .collect();
                files.sort_by(|a, b| a.0.cmp(&b.0));

                for (name, path) in files {
                    let rel_path = format!("{}/{}", source_dir.relative_path(), name);
                    let Ok(bytes) = fs::read(&path) else {
                        continue;
                    };
                    if bytes.len() > MAX_TRIGGER_YAML_BYTES {
                        extras.push(WorkflowDefinitionSummary {
                            id: name.clone(),
                            name: Some(name),
                            source,
                            source_path: Some(rel_path),
                            on_conflict: None,
                            valid: false,
                            diagnostics: vec![WorkflowDiagnostic {
                                severity: WorkflowDiagnosticSeverity::Error,
                                code: "TRIGGER_TOO_LARGE".to_owned(),
                                path: "$".to_owned(),
                                line: None,
                                column: None,
                                message: format!(
                                    "trigger YAML exceeds {MAX_TRIGGER_YAML_BYTES} bytes"
                                ),
                            }],
                        });
                        continue;
                    }
                    let Ok(raw_yaml) = String::from_utf8(bytes) else {
                        continue;
                    };
                    let yaml = raw_yaml
                        .strip_prefix('\u{FEFF}')
                        .unwrap_or(&raw_yaml)
                        .to_owned();
                    match compile_workflow_yaml(&yaml) {
                        Ok(compiled) => {
                            let id = compiled.ir.id.clone();
                            let on_conflict = compiled
                                .ir
                                .subject
                                .as_ref()
                                .map(|s| map_conflict_policy(s.on_conflict));
                            let warnings = compiled
                                .warnings
                                .into_iter()
                                .map(project_diagnostic)
                                .collect();
                            let _ = self.register_workflow_with_source_yaml(
                                compiled.ir,
                                source,
                                Some(rel_path.clone()),
                                Some(yaml),
                            );
                            by_id.insert(
                                id.clone(),
                                WorkflowDefinitionSummary {
                                    id: id.clone(),
                                    name: Some(id),
                                    source,
                                    source_path: Some(rel_path),
                                    on_conflict,
                                    valid: true,
                                    diagnostics: warnings,
                                },
                            );
                        }
                        Err(diags) => {
                            extras.push(WorkflowDefinitionSummary {
                                id: name.clone(),
                                name: Some(name),
                                source,
                                source_path: Some(rel_path),
                                on_conflict: None,
                                valid: false,
                                diagnostics: diags.into_iter().map(project_diagnostic).collect(),
                            });
                        }
                    }
                }
            }
        }

        let mut out: Vec<WorkflowDefinitionSummary> = by_id.into_values().collect();
        out.extend(extras);
        Ok(out)
    }

    /// Triggers a registered workflow definition and returns `(run_summary, decision)`.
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

    fn load_persisted_definitions(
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

    fn load_persisted_definition(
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

fn record_step_specs(step_specs: &StepSpecsMap, ir: &WorkflowIR) {
    let mut guard = step_specs.lock().unwrap_or_else(|e| e.into_inner());
    for (step_id, step) in &ir.states {
        if let lyrel_workflows::ir::StepIR::Agent(agent) = step {
            let provider = agent.agent.as_ref().map(|a| a.provider.clone());
            let model = agent.agent.as_ref().and_then(|a| a.model.clone());
            let mode = agent.agent.as_ref().and_then(|a| a.mode.clone());
            let cwd = agent.target.as_ref().and_then(|t| t.cwd.clone());
            guard.insert(
                (ir.id.clone(), step_id.clone()),
                (provider, model, mode, cwd),
            );
        }
    }
}

fn project_diagnostic(d: Diagnostic) -> WorkflowDiagnostic {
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

fn map_conflict_policy(p: SubjectConflictPolicy) -> WorkflowConflictPolicy {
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

fn user_paseo_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
        .map(|home| PathBuf::from(home).join(".paseo"))
}

fn allows_workflow_read(authz: &SessionAuthorization) -> bool {
    authz.allows_permission_for(DaemonPermission::WorkspaceRead, &ResourceTarget::Global)
        || authz.allows_permission_for(DaemonPermission::DaemonRead, &ResourceTarget::Global)
        || authz.allows_permission_for(DaemonPermission::AutomationManage, &ResourceTarget::Global)
}

fn allows_workflow_manage(authz: &SessionAuthorization) -> bool {
    authz.allows_permission_for(DaemonPermission::AutomationManage, &ResourceTarget::Global)
}

/// Spawns a live forwarder broadcasting `lyrel.workflow.run.update` events to a connected session.
pub fn spawn_workflow_event_forwarder(
    state: Arc<SharedDaemonState>,
    sender: OutboundSender,
    stop: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    let mut rx = state.workflows.subscribe();
    let close = sender.hard_close_token();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = close.cancelled() => break,
                res = rx.recv() => {
                    match res {
                        Ok(run) => {
                            send_session_json_pub(
                                &sender,
                                &WorkflowsOutbound::RunUpdate {
                                    payload: WorkflowRunUpdatePayload { run },
                                },
                            );
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    })
}

/// Checks and dispatches all 7 inbound `lyrel.workflow.*` extension Session RPC tags before
/// standard protocol decoding. Returns `true` when the message belonged to `lyrel.workflow.*`.
pub fn try_handle_lyrel_workflow_extension(
    raw_json: &Value,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !tag.starts_with("lyrel.workflow.") {
        return false;
    }
    let request_id = raw_json
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if let Err(err) = validate_lyrel_extension_tag(tag) {
        send_rpc_error_pub(sender, &request_id, Some(tag), "invalid_message", err);
        return true;
    }

    match tag {
        "lyrel.workflow.definition.get.request" => {
            if !allows_workflow_read(authz) {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "permission_denied",
                    "workspace.read, daemon.read, or automation.manage permission is required",
                );
                return true;
            }
            let Some(workflow_id) = raw_json
                .get("workflowId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_message",
                    "workflowId is required",
                );
                return true;
            };
            let project_root = match validate_optional_project_root(
                raw_json.get("projectRoot").and_then(Value::as_str),
                &request_id,
                tag,
                state,
                sender,
            ) {
                Ok(root) => root,
                Err(()) => return true,
            };
            match state
                .workflows
                .get_definition_yaml(workflow_id, project_root.as_deref())
            {
                Ok(Some((definition, yaml))) => send_session_json_pub(
                    sender,
                    &serde_json::json!({
                        "type": "lyrel.workflow.definition.get.response",
                        "payload": {
                            "requestId": request_id,
                            "definition": definition,
                            "yaml": yaml,
                        }
                    }),
                ),
                Ok(None) => send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "workflow_not_found",
                    &format!("Workflow definition '{workflow_id}' not found or has no editable YAML"),
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    err.code(),
                    &err.to_string(),
                ),
            }
            return true;
        }
        "lyrel.workflow.definition.delete.request" => {
            if !allows_workflow_manage(authz) {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "permission_denied",
                    "automation.manage permission is required to delete workflow definitions",
                );
                return true;
            }
            let Some(workflow_id) = raw_json
                .get("workflowId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    "invalid_message",
                    "workflowId is required",
                );
                return true;
            };
            let project_root = match validate_optional_project_root(
                raw_json.get("projectRoot").and_then(Value::as_str),
                &request_id,
                tag,
                state,
                sender,
            ) {
                Ok(root) => root,
                Err(()) => return true,
            };
            match state
                .workflows
                .delete_definition(workflow_id, project_root.as_deref())
            {
                Ok(deleted) => send_session_json_pub(
                    sender,
                    &serde_json::json!({
                        "type": "lyrel.workflow.definition.delete.response",
                        "payload": {
                            "requestId": request_id,
                            "workflowId": workflow_id,
                            "deleted": deleted,
                        }
                    }),
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &request_id,
                    Some(tag),
                    err.code(),
                    &err.to_string(),
                ),
            }
            return true;
        }
        _ => {}
    }

    let raw_str = raw_json.to_string();
    let msg = match decode_inbound(tag, &raw_str) {
        Ok(Some(msg)) => msg,
        Ok(None) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some(tag),
                "unknown_message",
                "Unknown lyrel.workflow operation",
            );
            return true;
        }
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some(tag),
                "invalid_message",
                &err.to_string(),
            );
            return true;
        }
    };

    match msg {
        WorkflowsInbound::DefinitionsListRequest(req) => {
            if !allows_workflow_read(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "workspace.read, daemon.read, or automation.manage permission is required",
                );
                return true;
            }
            let project_root = match req
                .project_root
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw) => {
                    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(tag),
                            "invalid_trigger_path",
                            "projectRoot must not contain control characters",
                        );
                        return true;
                    }
                    let path = Path::new(raw);
                    let paseo_home = user_paseo_home();
                    if is_forbidden_trigger_project_root(
                        path,
                        &state.file_guard,
                        &state.lyrel_home,
                        paseo_home.as_deref(),
                    ) {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(tag),
                            CODE_PATH_FORBIDDEN,
                            "projectRoot path is forbidden",
                        );
                        return true;
                    }
                    if !path.is_dir() {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(tag),
                            "invalid_trigger_path",
                            "projectRoot must refer to an existing directory",
                        );
                        return true;
                    }
                    Some(path)
                }
                None => None,
            };
            match state.workflows.list_definitions(project_root) {
                Ok(definitions) => send_session_json_pub(
                    sender,
                    &WorkflowsOutbound::DefinitionsListResponse {
                        payload: WorkflowDefinitionsListResponsePayload {
                            request_id: req.request_id,
                            definitions,
                        },
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkflowsInbound::DefinitionSaveRequest(req) => {
            if !allows_workflow_manage(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "automation.manage permission is required to save workflow definitions",
                );
                return true;
            }
            let raw_root = req.project_root.trim();
            if raw_root.bytes().any(|b| b < 0x20 || b == 0x7f) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "invalid_trigger_path",
                    "projectRoot must not contain control characters",
                );
                return true;
            }
            if req.yaml.len() > MAX_TRIGGER_YAML_BYTES {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "trigger_too_large",
                    &format!("workflow YAML exceeds {MAX_TRIGGER_YAML_BYTES} bytes"),
                );
                return true;
            }
            if raw_root.is_empty() {
                if let Err(diags) = compile_workflow_yaml(&req.yaml) {
                    let msg = diags
                        .first()
                        .map(|d| d.message.clone())
                        .unwrap_or_else(|| "invalid workflow YAML".to_owned());
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(tag),
                        "invalid_workflow_yaml",
                        &msg,
                    );
                    return true;
                }
                match state
                    .workflows
                    .register_daemon_workflow_yaml(&req.yaml, req.overwrite)
                {
                    Ok(summary) => send_session_json_pub(
                        sender,
                        &WorkflowsOutbound::DefinitionSaveResponse {
                            payload: WorkflowDefinitionSaveResponsePayload {
                                request_id: req.request_id,
                                definition: summary,
                            },
                        },
                    ),
                    Err(WorkflowRuntimeError::Machine(MachineError::InvalidState(msg))) => {
                        send_rpc_error_pub(
                            sender,
                            &req.request_id,
                            Some(tag),
                            "already_exists",
                            &msg,
                        );
                    }
                    Err(err) => send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(tag),
                        err.code(),
                        &err.to_string(),
                    ),
                }
                return true;
            }

            let filename = req.filename.trim();
            if validate_trigger_file_name(filename).is_err() {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "invalid_trigger_path",
                    "filename must be a safe single segment ending in .yml or .yaml",
                );
                return true;
            }
            let compiled = match compile_workflow_yaml(&req.yaml) {
                Ok(c) => c,
                Err(diags) => {
                    let msg = diags
                        .first()
                        .map(|d| d.message.clone())
                        .unwrap_or_else(|| "invalid workflow YAML".to_owned());
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(tag),
                        "invalid_workflow_yaml",
                        &msg,
                    );
                    return true;
                }
            };
            let root_path = Path::new(raw_root);
            let paseo_home = user_paseo_home();
            if is_forbidden_trigger_project_root(
                root_path,
                &state.file_guard,
                &state.lyrel_home,
                paseo_home.as_deref(),
            ) || !root_path.is_dir()
            {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    CODE_PATH_FORBIDDEN,
                    "projectRoot must be an existing allowed project directory",
                );
                return true;
            }
            let target_path = root_path.join(".lyrel").join("triggers").join(filename);
            if target_path.exists() && !req.overwrite {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "already_exists",
                    &format!("Workflow file '{filename}' already exists"),
                );
                return true;
            }
            if let Err(err) = deploy_trigger(root_path, filename, &req.yaml) {
                let code = match err {
                    crate::triggers::TriggerError::InvalidPath(_) => CODE_PATH_FORBIDDEN,
                    crate::triggers::TriggerError::TooLarge => "trigger_too_large",
                    crate::triggers::TriggerError::ValidationFailed { .. } => {
                        "invalid_workflow_yaml"
                    }
                    _ => "io_error",
                };
                send_rpc_error_pub(sender, &req.request_id, Some(tag), code, &err.to_string());
                return true;
            }
            let rel_path = format!(".lyrel/triggers/{filename}");
            let summary = WorkflowDefinitionSummary {
                id: compiled.ir.id.clone(),
                name: Some(compiled.ir.id.clone()),
                source: WorkflowDefinitionSource::LyrelTriggers,
                source_path: Some(rel_path.clone()),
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
            };
            let _ = state.workflows.register_workflow_with_source_yaml(
                compiled.ir,
                WorkflowDefinitionSource::LyrelTriggers,
                Some(rel_path),
                Some(req.yaml),
            );
            send_session_json_pub(
                sender,
                &WorkflowsOutbound::DefinitionSaveResponse {
                    payload: WorkflowDefinitionSaveResponsePayload {
                        request_id: req.request_id,
                        definition: summary,
                    },
                },
            );
        }
        WorkflowsInbound::YamlValidateRequest(req) => {
            if !allows_workflow_read(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "workspace.read, daemon.read, or automation.manage permission is required",
                );
                return true;
            }
            let payload = if req.yaml.len() > MAX_TRIGGER_YAML_BYTES {
                WorkflowYamlValidateResponsePayload {
                    request_id: req.request_id,
                    valid: false,
                    workflow_id: None,
                    diagnostics: vec![WorkflowDiagnostic {
                        severity: WorkflowDiagnosticSeverity::Error,
                        code: "TRIGGER_TOO_LARGE".to_owned(),
                        path: "$".to_owned(),
                        line: None,
                        column: None,
                        message: format!("workflow YAML exceeds {MAX_TRIGGER_YAML_BYTES} bytes"),
                    }],
                }
            } else {
                match compile_workflow_yaml(&req.yaml) {
                    Ok(compiled) => WorkflowYamlValidateResponsePayload {
                        request_id: req.request_id,
                        valid: true,
                        workflow_id: Some(compiled.ir.id),
                        diagnostics: compiled
                            .warnings
                            .into_iter()
                            .map(project_diagnostic)
                            .collect(),
                    },
                    Err(diags) => WorkflowYamlValidateResponsePayload {
                        request_id: req.request_id,
                        valid: false,
                        workflow_id: None,
                        diagnostics: diags.into_iter().map(project_diagnostic).collect(),
                    },
                }
            };
            send_session_json_pub(sender, &WorkflowsOutbound::YamlValidateResponse { payload });
        }
        WorkflowsInbound::RunsListRequest(req) => {
            if !allows_workflow_read(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "workspace.read, daemon.read, or automation.manage permission is required",
                );
                return true;
            }
            let runs = state
                .workflows
                .list_runs(req.workflow_id.as_deref(), req.status, req.limit);
            send_session_json_pub(
                sender,
                &WorkflowsOutbound::RunsListResponse {
                    payload: WorkflowRunsListResponsePayload {
                        request_id: req.request_id,
                        runs,
                    },
                },
            );
        }
        WorkflowsInbound::RunsInspectRequest(req) => {
            if !allows_workflow_read(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "workspace.read, daemon.read, or automation.manage permission is required",
                );
                return true;
            }
            match state.workflows.inspect_run(&req.run_id) {
                Some(run) => send_session_json_pub(
                    sender,
                    &WorkflowsOutbound::RunsInspectResponse {
                        payload: WorkflowRunInspectResponsePayload {
                            request_id: req.request_id,
                            run,
                        },
                    },
                ),
                None => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "workflow_run_not_found",
                    &format!("Workflow run '{}' not found", req.run_id),
                ),
            }
        }
        WorkflowsInbound::RunsTriggerRequest(req) => {
            if !allows_workflow_manage(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "automation.manage permission is required to trigger workflows",
                );
                return true;
            }
            let subject_data = match req.subject_data {
                Some(Value::Object(map)) => map,
                Some(Value::Null) | None => Map::new(),
                Some(_) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(tag),
                        "invalid_message",
                        "subjectData must be a JSON object",
                    );
                    return true;
                }
            };
            let inputs = match req.inputs {
                Some(Value::Object(map)) => map.into_iter().collect(),
                Some(Value::Null) | None => BTreeMap::new(),
                Some(_) => {
                    send_rpc_error_pub(
                        sender,
                        &req.request_id,
                        Some(tag),
                        "invalid_message",
                        "inputs must be a JSON object",
                    );
                    return true;
                }
            };
            match state.workflows.trigger(
                &req.workflow_id,
                req.subject_key,
                subject_data,
                inputs,
                req.event_payload.unwrap_or(Value::Null),
                req.event_prompt.unwrap_or_default(),
            ) {
                Ok((run, decision)) => {
                    let accepted = decision != "ignored";
                    send_session_json_pub(
                        sender,
                        &WorkflowsOutbound::RunsTriggerResponse {
                            payload: WorkflowRunTriggerResponsePayload {
                                request_id: req.request_id,
                                accepted,
                                decision: decision.to_owned(),
                                run: Some(run),
                            },
                        },
                    );
                }
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkflowsInbound::RunsCancelRequest(req) => {
            if !allows_workflow_manage(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "automation.manage permission is required to cancel workflows",
                );
                return true;
            }
            match state.workflows.cancel_run(&req.run_id, None) {
                Ok(run) => send_session_json_pub(
                    sender,
                    &WorkflowsOutbound::RunsCancelResponse {
                        payload: WorkflowRunCancelResponsePayload {
                            request_id: req.request_id,
                            run,
                        },
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
        WorkflowsInbound::GateResolveRequest(req) => {
            if !allows_workflow_manage(authz) {
                send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    "permission_denied",
                    "automation.manage permission is required to resolve workflow gates",
                );
                return true;
            }
            match state.workflows.resolve_gate(
                &req.gate_id,
                &req.choice,
                req.note.as_deref(),
                req.actor.as_deref(),
            ) {
                Ok((gate, run)) => send_session_json_pub(
                    sender,
                    &WorkflowsOutbound::GateResolveResponse {
                        payload: Box::new(WorkflowGateResolveResponsePayload {
                            request_id: req.request_id,
                            gate,
                            run,
                        }),
                    },
                ),
                Err(err) => send_rpc_error_pub(
                    sender,
                    &req.request_id,
                    Some(tag),
                    err.code(),
                    &err.to_string(),
                ),
            }
        }
    }
    true
}

fn validate_optional_project_root(
    raw_opt: Option<&str>,
    request_id: &str,
    tag: &str,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> Result<Option<PathBuf>, ()> {
    let Some(raw) = raw_opt.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        send_rpc_error_pub(
            sender,
            request_id,
            Some(tag),
            "invalid_trigger_path",
            "projectRoot must not contain control characters",
        );
        return Err(());
    }
    let path = PathBuf::from(raw);
    let paseo_home = user_paseo_home();
    if is_forbidden_trigger_project_root(
        &path,
        &state.file_guard,
        &state.lyrel_home,
        paseo_home.as_deref(),
    ) {
        send_rpc_error_pub(
            sender,
            request_id,
            Some(tag),
            CODE_PATH_FORBIDDEN,
            "projectRoot path is forbidden",
        );
        return Err(());
    }
    if !path.is_dir() {
        send_rpc_error_pub(
            sender,
            request_id,
            Some(tag),
            "invalid_trigger_path",
            "projectRoot must refer to an existing directory",
        );
        return Err(());
    }
    Ok(Some(path))
}
