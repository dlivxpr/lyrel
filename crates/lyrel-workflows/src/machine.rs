//! Pure deterministic workflow state machine engine.
//!
//! Injects narrow [`WorkflowStore`], [`WorkflowClock`], and [`WorkflowExecutor`] traits with
//! zero database, OS time, network, `tokio`, or closure dependencies.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::conflict::SubjectConflictPolicy;
use crate::expression::{
    ExprNode, ExpressionContext, GateEvalState, StepEvalState, SubjectEvalState,
    evaluate_expression, evaluate_string_expression, is_truthy,
};
use crate::ir::{
    AgentStepIR, GateChoiceIR, GateStepIR, IntegrationStepIR, PublishPayloadIR, SleepStepIR,
    StepIR, TerminalStatus, WaitWorkflowStepIR, WorkflowIR,
};
use crate::outcomes::{EngineResult, OutcomeCheck, StepEnding, check_agent_outcome};
use crate::routes::{TransitionResolution, resolve_transition};
use crate::validator::{Diagnostic, validate_workflow_ir};

/// Error returned by [`WorkflowMachine`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MachineError {
    InvalidWorkflow(Vec<Diagnostic>),
    WorkflowNotFound(String),
    RunNotFound(String),
    GateNotFound(String),
    InvalidState(String),
    Expression(String),
    Store(String),
}

impl fmt::Display for MachineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidWorkflow(diags) => write!(
                f,
                "invalid workflow: {}",
                diags
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Self::WorkflowNotFound(id) => write!(f, "workflow \"{id}\" is not registered"),
            Self::RunNotFound(id) => write!(f, "run \"{id}\" not found"),
            Self::GateNotFound(id) => write!(f, "gate \"{id}\" not found"),
            Self::InvalidState(msg) | Self::Expression(msg) | Self::Store(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for MachineError {}

/// Status of a workflow run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Queued,
    Running,
    Waiting,
    Paused,
    Done,
    Failed,
    Cancelled,
}

impl RunStatus {
    /// Returns `true` when the run has reached a terminal state.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

/// Lifecycle status of a step attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptStatus {
    Running,
    Waiting,
    Completed,
    TimedOut,
    Skipped,
    Failed,
    Cancelled,
}

/// Lifecycle status of a human-in-the-loop gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateStatus {
    Open,
    Resolved,
    Expired,
    Cancelled,
}

/// Reason a step attempt is suspended in [`AttemptStatus::Waiting`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WaitKind {
    Pending {
        reason: String,
        wake_at_ms: u64,
    },
    Sleep {
        wake_at_ms: u64,
    },
    Gate {
        gate_id: String,
        wake_at_ms: Option<u64>,
    },
    Integration {
        integration_id: String,
        step_name: String,
        wait_key: String,
        wake_at_ms: Option<u64>,
    },
    WaitWorkflow {
        workflow_id: String,
        output_key: String,
        wake_at_ms: Option<u64>,
    },
}

impl WaitKind {
    /// Return the scheduled wake/expiry timestamp in epoch milliseconds, if any.
    pub fn wake_at_ms(&self) -> Option<u64> {
        match self {
            Self::Pending { wake_at_ms, .. } | Self::Sleep { wake_at_ms } => Some(*wake_at_ms),
            Self::Gate { wake_at_ms, .. }
            | Self::Integration { wake_at_ms, .. }
            | Self::WaitWorkflow { wake_at_ms, .. } => *wake_at_ms,
        }
    }
}

/// Persisted record of a single execution attempt for a workflow step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepAttemptRecord {
    pub id: String,
    pub step_id: String,
    pub attempt: u32,
    pub execution_id: String,
    pub status: AttemptStatus,
    pub outcome: Option<String>,
    pub output: Option<Map<String, Value>>,
    pub error: Option<String>,
    pub wait: Option<WaitKind>,
    pub started_at_ms: u64,
    pub ended_at_ms: Option<u64>,
}

/// Snapshot of a workflow run persisted through [`WorkflowStore`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowRunSnapshot {
    pub id: String,
    pub workflow_id: String,
    pub status: RunStatus,
    pub paused_from_status: Option<RunStatus>,
    pub current_state: String,
    pub subject_key: Option<String>,
    pub subject_data: Map<String, Value>,
    pub inputs: BTreeMap<String, Value>,
    pub event_payload: Value,
    pub event_prompt: String,
    pub attempts: Vec<StepAttemptRecord>,
    pub last_gate: Option<GateEvalStateRecord>,
    pub terminal_reason: Option<String>,
    pub terminal_outputs: Option<Map<String, Value>>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

/// Serializable snapshot of the most recently resolved gate decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateEvalStateRecord {
    pub choice: Option<String>,
    pub note: Option<String>,
    pub actor: Option<String>,
}

/// Human-in-the-loop gate record persisted through [`WorkflowStore`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GateRecord {
    pub id: String,
    pub run_id: String,
    pub workflow_id: String,
    pub step_id: String,
    pub attempt_id: String,
    pub title: String,
    pub summary: Option<String>,
    pub recommended: Option<String>,
    pub choices: Vec<GateChoiceIR>,
    pub status: GateStatus,
    pub choice: Option<String>,
    pub note: Option<String>,
    pub actor: Option<String>,
    pub opened_at_ms: u64,
    pub expires_at_ms: Option<u64>,
    pub resolved_at_ms: Option<u64>,
}

/// Published output record consumed by `wait_workflow` steps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PublishedOutputRecord {
    pub workflow_id: String,
    pub output_key: String,
    pub payload: Map<String, Value>,
    pub published_at_ms: u64,
}

/// Input to [`WorkflowMachine::start`].
#[derive(Debug, Clone, PartialEq)]
pub struct StartWorkflowInput {
    pub workflow_id: String,
    pub subject_key: Option<String>,
    pub subject_data: Map<String, Value>,
    pub inputs: BTreeMap<String, Value>,
    pub event_payload: Value,
    pub event_prompt: String,
}

/// Request sent to [`WorkflowStore::accept_run`] to apply [`SubjectConflictPolicy`] atomically.
#[derive(Debug, Clone, PartialEq)]
pub struct AcceptRunRequest {
    pub workflow_id: String,
    pub initial_state: String,
    pub subject_key: Option<String>,
    pub subject_data: Map<String, Value>,
    pub on_conflict: Option<SubjectConflictPolicy>,
    pub inputs: BTreeMap<String, Value>,
    pub event_payload: Value,
    pub event_prompt: String,
    pub now_ms: u64,
}

/// Result returned by [`WorkflowStore::accept_run`].
#[derive(Debug, Clone, PartialEq)]
pub enum AcceptRunDecision {
    Started {
        run: WorkflowRunSnapshot,
    },
    Ignored {
        existing: WorkflowRunSnapshot,
    },
    Signal {
        existing: WorkflowRunSnapshot,
    },
    Queued {
        run: WorkflowRunSnapshot,
    },
    Replaced {
        run: WorkflowRunSnapshot,
        cancelled: Box<WorkflowRunSnapshot>,
    },
}

/// Request dispatched to [`WorkflowExecutor::start_agent`].
#[derive(Debug, Clone, PartialEq)]
pub struct AgentExecutionRequest {
    pub run_id: String,
    pub workflow_id: String,
    pub step_id: String,
    pub attempt: u32,
    pub execution_id: String,
    pub prompt: String,
    pub title: Option<String>,
    pub env: BTreeMap<String, String>,
}

/// Result returned by [`WorkflowExecutor::start_agent`].
#[derive(Debug, Clone, PartialEq)]
pub enum AgentExecutionResult {
    Running {
        execution_id: String,
    },
    Pending {
        reason: String,
        retry_after_ms: u64,
    },
    Completed {
        outcome: Option<String>,
        output: Option<Map<String, Value>>,
    },
    Failed {
        error: String,
    },
}

/// Request dispatched to [`WorkflowExecutor::execute_integration`].
#[derive(Debug, Clone, PartialEq)]
pub struct IntegrationExecutionRequest {
    pub run_id: String,
    pub workflow_id: String,
    pub step_id: String,
    pub integration: String,
    pub step: String,
    pub input: Map<String, Value>,
}

/// Result returned by [`WorkflowExecutor::execute_integration`].
#[derive(Debug, Clone, PartialEq)]
pub enum IntegrationExecutionResult {
    Completed {
        outcome: String,
        output: Option<Map<String, Value>>,
    },
    Suspended {
        wait_key: String,
        timeout_ms: Option<u64>,
    },
    Failed {
        error: String,
    },
}

/// Narrow deterministic clock port injected into [`WorkflowMachine`].
pub trait WorkflowClock {
    /// Return the current monotonic/epoch timestamp in milliseconds.
    fn now_ms(&self) -> u64;
}

/// Narrow persistence port injected into [`WorkflowMachine`].
pub trait WorkflowStore {
    /// Allocate a deterministic unique id with the given prefix.
    fn next_id(&mut self, prefix: &str) -> String;
    /// Atomically accept or resolve conflicts for a new workflow run.
    fn accept_run(&mut self, request: AcceptRunRequest) -> Result<AcceptRunDecision, MachineError>;
    /// Load a run snapshot by id.
    fn load_run(&self, run_id: &str) -> Option<WorkflowRunSnapshot>;
    /// Persist an updated run snapshot.
    fn save_run(&mut self, run: WorkflowRunSnapshot) -> Result<(), MachineError>;
    /// List runs, optionally filtered by `workflow_id`.
    fn list_runs(&self, workflow_id: Option<&str>) -> Vec<WorkflowRunSnapshot>;
    /// Dequeue the next queued run for `(workflow_id, subject_key)` and mark it `Running`.
    fn dequeue_next_run(
        &mut self,
        workflow_id: &str,
        subject_key: &str,
    ) -> Option<WorkflowRunSnapshot>;

    /// Persist a newly opened gate.
    fn open_gate(&mut self, gate: GateRecord) -> Result<(), MachineError>;
    /// Load a gate record by id.
    fn get_gate(&self, gate_id: &str) -> Option<GateRecord>;
    /// Update an existing gate record.
    fn update_gate(&mut self, gate: GateRecord) -> Result<(), MachineError>;
    /// List open gates, optionally filtered by `workflow_id`.
    fn list_open_gates(&self, workflow_id: Option<&str>) -> Vec<GateRecord>;
    /// Cancel all open gates belonging to `run_id`.
    fn cancel_run_gates(&mut self, run_id: &str);

    /// Store a published workflow output keyed by `(workflow_id, output_key)`.
    fn publish_output(&mut self, record: PublishedOutputRecord);
    /// Lookup a previously published workflow output.
    fn find_output(&self, workflow_id: &str, output_key: &str) -> Option<PublishedOutputRecord>;
    /// Return run ids currently waiting on `(workflow_id, output_key)`.
    fn find_waiting_runs_for_output(&self, workflow_id: &str, output_key: &str) -> Vec<String>;
    /// Return run ids whose active wait has `wake_at_ms <= now_ms`.
    fn find_expired_waits(&self, now_ms: u64) -> Vec<String>;
}

/// Narrow execution port injected into [`WorkflowMachine`].
pub trait WorkflowExecutor {
    /// Start or synchronously complete an agent step.
    fn start_agent(&mut self, request: AgentExecutionRequest) -> AgentExecutionResult;
    /// Cancel an in-flight agent execution.
    fn cancel_execution(&mut self, execution_id: &str, reason: &str);
    /// Execute or suspend an integration step.
    fn execute_integration(
        &mut self,
        request: IntegrationExecutionRequest,
    ) -> IntegrationExecutionResult;
}

/// Pure deterministic workflow state machine driven by injected store, clock, and executor.
pub struct WorkflowMachine<S, C, E> {
    workflows: BTreeMap<String, WorkflowIR>,
    store: S,
    clock: C,
    executor: E,
}

impl<S, C, E> WorkflowMachine<S, C, E>
where
    S: WorkflowStore,
    C: WorkflowClock,
    E: WorkflowExecutor,
{
    /// Construct a new machine with empty workflow registry.
    pub fn new(store: S, clock: C, executor: E) -> Self {
        Self {
            workflows: BTreeMap::new(),
            store,
            clock,
            executor,
        }
    }

    /// Borrow the underlying store.
    pub fn store(&self) -> &S {
        &self.store
    }

    /// Borrow the underlying clock mutably (useful for deterministic test drivers).
    pub fn clock_mut(&mut self) -> &mut C {
        &mut self.clock
    }

    /// Borrow the underlying executor.
    pub fn executor(&self) -> &E {
        &self.executor
    }

    /// Borrow the underlying executor mutably.
    pub fn executor_mut(&mut self) -> &mut E {
        &mut self.executor
    }

    /// Validate and register a [`WorkflowIR`].
    pub fn register_workflow(&mut self, workflow: WorkflowIR) -> Result<(), MachineError> {
        let report = validate_workflow_ir(&workflow, None);
        if !report.is_ok() {
            let errors = report
                .diagnostics
                .into_iter()
                .filter(|d| d.severity == crate::validator::DiagnosticSeverity::Error)
                .collect();
            return Err(MachineError::InvalidWorkflow(errors));
        }
        self.workflows.insert(workflow.id.clone(), workflow);
        Ok(())
    }

    /// Unregister a previously registered workflow definition from in-memory dispatch.
    pub fn unregister_workflow(&mut self, workflow_id: &str) -> bool {
        self.workflows.remove(workflow_id).is_some()
    }

    /// Start a workflow run, enforcing [`SubjectConflictPolicy`] if an active run shares `subject.key`.
    pub fn start(
        &mut self,
        input: StartWorkflowInput,
    ) -> Result<WorkflowRunSnapshot, MachineError> {
        let workflow = self
            .workflows
            .get(&input.workflow_id)
            .ok_or_else(|| MachineError::WorkflowNotFound(input.workflow_id.clone()))?
            .clone();

        let inputs = resolve_inputs_with_defaults(&workflow, input.inputs);
        let subject_key = match input.subject_key {
            Some(explicit) => Some(explicit),
            None => match &workflow.subject {
                Some(subject) => {
                    let ctx = ExpressionContext {
                        event: input.event_payload.clone(),
                        prompt: input.event_prompt.clone(),
                        inputs: inputs.clone(),
                        subject: SubjectEvalState {
                            key: None,
                            data: input.subject_data.clone(),
                        },
                        steps: BTreeMap::new(),
                        gate: GateEvalState::default(),
                        values: workflow.values.clone().unwrap_or_default(),
                        execution_id: None,
                    };
                    Some(
                        evaluate_string_expression(&subject.key, &ctx)
                            .map_err(|e| MachineError::Expression(e.to_string()))?,
                    )
                }
                None => None,
            },
        };

        let decision = self.store.accept_run(AcceptRunRequest {
            workflow_id: workflow.id.clone(),
            initial_state: workflow.initial.clone(),
            subject_key,
            subject_data: input.subject_data,
            on_conflict: workflow.subject.as_ref().map(|s| s.on_conflict),
            inputs,
            event_payload: input.event_payload,
            event_prompt: input.event_prompt,
            now_ms: self.clock.now_ms(),
        })?;

        match decision {
            AcceptRunDecision::Ignored { existing } | AcceptRunDecision::Signal { existing } => {
                Ok(existing)
            }
            AcceptRunDecision::Queued { run } => Ok(run),
            AcceptRunDecision::Replaced { run, cancelled } => {
                self.cleanup_superseded_run(&cancelled);
                self.advance(&run.id)
            }
            AcceptRunDecision::Started { run } => self.advance(&run.id),
        }
    }

    /// Drive a `Running` workflow run forward until it pauses, waits, or terminates.
    pub fn advance(&mut self, run_id: &str) -> Result<WorkflowRunSnapshot, MachineError> {
        loop {
            let mut run = self
                .store
                .load_run(run_id)
                .ok_or_else(|| MachineError::RunNotFound(run_id.to_string()))?;

            if run.status != RunStatus::Running {
                return Ok(run);
            }

            let workflow = self
                .workflows
                .get(&run.workflow_id)
                .ok_or_else(|| MachineError::WorkflowNotFound(run.workflow_id.clone()))?
                .clone();

            let Some(step) = workflow.states.get(&run.current_state).cloned() else {
                let msg = format!("unknown state \"{}\"", run.current_state);
                return self.finalize_terminal(
                    &workflow,
                    run,
                    TerminalStatus::Failed,
                    Some(msg),
                    None,
                );
            };

            let loop_counts = compute_loop_counts(&run);
            let executed = loop_counts.get(step.id()).copied().unwrap_or(0);
            if let Some(max_loops) = step.max_loops()
                && executed >= max_loops
            {
                let done = self.apply_transition(
                    &workflow,
                    run,
                    step.id(),
                    &StepEnding::EngineResult(EngineResult::MaxLoopsExceeded),
                )?;
                if done {
                    return self
                        .store
                        .load_run(run_id)
                        .ok_or_else(|| MachineError::RunNotFound(run_id.to_string()));
                }
                continue;
            }

            // Evaluate step guard `when` before creating an attempt.
            if let Some(when_expr) = step.when() {
                let ctx = build_expression_context(&workflow, &run, None);
                let allowed = evaluate_expression(when_expr, &ctx)
                    .map_err(|e| MachineError::Expression(e.to_string()))?;
                if !is_truthy(&allowed) {
                    let attempt_id = self.store.next_id("att");
                    let exec_id = self.store.next_id("exec");
                    let now_ms = self.clock.now_ms();
                    run.attempts.push(StepAttemptRecord {
                        id: attempt_id,
                        step_id: step.id().to_string(),
                        attempt: executed + 1,
                        execution_id: exec_id,
                        status: AttemptStatus::Skipped,
                        outcome: None,
                        output: None,
                        error: None,
                        wait: None,
                        started_at_ms: now_ms,
                        ended_at_ms: Some(now_ms),
                    });
                    run.updated_at_ms = now_ms;
                    self.store.save_run(run.clone())?;
                    let done = self.apply_transition(
                        &workflow,
                        run,
                        step.id(),
                        &StepEnding::EngineResult(EngineResult::Skipped),
                    )?;
                    if done {
                        return self
                            .store
                            .load_run(run_id)
                            .ok_or_else(|| MachineError::RunNotFound(run_id.to_string()));
                    }
                    continue;
                }
            }

            let attempt = StepAttemptRecord {
                id: self.store.next_id("att"),
                step_id: step.id().to_string(),
                attempt: executed + 1,
                execution_id: self.store.next_id("exec"),
                status: AttemptStatus::Running,
                outcome: None,
                output: None,
                error: None,
                wait: None,
                started_at_ms: self.clock.now_ms(),
                ended_at_ms: None,
            };
            run.attempts.push(attempt.clone());
            run.updated_at_ms = self.clock.now_ms();
            self.store.save_run(run.clone())?;

            let keep_going = match &step {
                StepIR::Agent(agent) => self.exec_agent(&workflow, run, agent, &attempt)?,
                StepIR::Integration(intg) => {
                    self.exec_integration(&workflow, run, intg, &attempt)?
                }
                StepIR::WaitWorkflow(wait) => {
                    self.exec_wait_workflow(&workflow, run, wait, &attempt)?
                }
                StepIR::Gate(gate) => self.exec_gate(&workflow, run, gate, &attempt)?,
                StepIR::Sleep(sleep) => self.exec_sleep(&workflow, run, sleep, &attempt)?,
            };

            if !keep_going {
                return self
                    .store
                    .load_run(run_id)
                    .ok_or_else(|| MachineError::RunNotFound(run_id.to_string()));
            }
        }
    }

    /// Complete a waiting agent step with the reported business outcome.
    pub fn complete_agent(
        &mut self,
        run_id: &str,
        outcome: &str,
        output: Option<Map<String, Value>>,
    ) -> Result<WorkflowRunSnapshot, MachineError> {
        let mut run = self
            .store
            .load_run(run_id)
            .ok_or_else(|| MachineError::RunNotFound(run_id.to_string()))?;
        let workflow = self
            .workflows
            .get(&run.workflow_id)
            .ok_or_else(|| MachineError::WorkflowNotFound(run.workflow_id.clone()))?
            .clone();
        let step_id = run.current_state.clone();
        let Some(StepIR::Agent(agent)) = workflow.states.get(&step_id).cloned() else {
            return Err(MachineError::InvalidState(format!(
                "step \"{step_id}\" is not an agent step"
            )));
        };

        let now_ms = self.clock.now_ms();
        let checked = check_agent_outcome(&agent, Some(outcome));
        let accepted = match checked {
            OutcomeCheck::Accepted(o) => o,
            OutcomeCheck::Refused(msg) => {
                if let Some(last) = run.attempts.last_mut() {
                    last.status = AttemptStatus::Failed;
                    last.error = Some(msg.clone());
                    last.ended_at_ms = Some(now_ms);
                }
                return self.finalize_terminal(
                    &workflow,
                    run,
                    TerminalStatus::Failed,
                    Some(msg),
                    None,
                );
            }
        };

        if let Some(last) = run.attempts.last_mut() {
            last.status = AttemptStatus::Completed;
            last.outcome = Some(accepted.clone());
            last.output = output;
            last.wait = None;
            last.ended_at_ms = Some(now_ms);
        }
        run.status = RunStatus::Running;
        run.updated_at_ms = now_ms;
        self.store.save_run(run.clone())?;

        self.apply_transition(&workflow, run, &step_id, &StepEnding::Outcome(accepted))?;
        self.advance(run_id)
    }

    /// Resolve an open gate with a valid choice id and advance the owning run.
    pub fn resolve_gate(
        &mut self,
        gate_id: &str,
        choice: &str,
        note: Option<&str>,
        actor: Option<&str>,
    ) -> Result<WorkflowRunSnapshot, MachineError> {
        let mut gate = self
            .store
            .get_gate(gate_id)
            .ok_or_else(|| MachineError::GateNotFound(gate_id.to_string()))?;
        if gate.status != GateStatus::Open {
            return Err(MachineError::InvalidState(format!(
                "gate \"{gate_id}\" is already {:?}",
                gate.status
            )));
        }
        if !gate.choices.iter().any(|c| c.id == choice) {
            return Err(MachineError::InvalidState(format!(
                "invalid gate choice \"{choice}\" for gate \"{gate_id}\""
            )));
        }

        let now_ms = self.clock.now_ms();
        gate.status = GateStatus::Resolved;
        gate.choice = Some(choice.to_string());
        gate.note = note.map(ToString::to_string);
        gate.actor = actor.map(ToString::to_string);
        gate.resolved_at_ms = Some(now_ms);
        let run_id = gate.run_id.clone();
        let step_id = gate.step_id.clone();
        let workflow_id = gate.workflow_id.clone();
        self.store.update_gate(gate)?;

        let mut run = self
            .store
            .load_run(&run_id)
            .ok_or_else(|| MachineError::RunNotFound(run_id.clone()))?;
        let gate_state = GateEvalStateRecord {
            choice: Some(choice.to_string()),
            note: note.map(ToString::to_string),
            actor: actor.map(ToString::to_string),
        };
        let mut output_map = Map::new();
        output_map.insert("choice".to_string(), Value::String(choice.to_string()));
        output_map.insert(
            "note".to_string(),
            gate_state.note.clone().map_or(Value::Null, Value::String),
        );
        output_map.insert(
            "actor".to_string(),
            gate_state.actor.clone().map_or(Value::Null, Value::String),
        );

        if let Some(last) = run.attempts.last_mut() {
            last.status = AttemptStatus::Completed;
            last.outcome = Some(choice.to_string());
            last.output = Some(output_map);
            last.wait = None;
            last.ended_at_ms = Some(now_ms);
        }
        run.last_gate = Some(gate_state);
        run.status = RunStatus::Running;
        run.updated_at_ms = now_ms;
        self.store.save_run(run.clone())?;

        let workflow = self
            .workflows
            .get(&workflow_id)
            .ok_or(MachineError::WorkflowNotFound(workflow_id))?
            .clone();
        self.apply_transition(
            &workflow,
            run,
            &step_id,
            &StepEnding::Outcome(choice.to_string()),
        )?;
        self.advance(&run_id)
    }

    /// Publish a workflow output and wake any runs waiting on `(workflow_id, output_key)`.
    pub fn publish_output(
        &mut self,
        workflow_id: &str,
        output_key: &str,
        payload: Map<String, Value>,
    ) -> Result<Vec<WorkflowRunSnapshot>, MachineError> {
        let now_ms = self.clock.now_ms();
        self.store.publish_output(PublishedOutputRecord {
            workflow_id: workflow_id.to_string(),
            output_key: output_key.to_string(),
            payload: payload.clone(),
            published_at_ms: now_ms,
        });

        let outcome = extract_published_outcome(&payload);
        let waiting_runs = self
            .store
            .find_waiting_runs_for_output(workflow_id, output_key);
        let mut resumed = Vec::new();

        for run_id in waiting_runs {
            let Some(mut run) = self.store.load_run(&run_id) else {
                continue;
            };
            if run.status != RunStatus::Waiting {
                continue;
            }
            let step_id = run.current_state.clone();
            if let Some(last) = run.attempts.last_mut() {
                last.status = AttemptStatus::Completed;
                last.outcome = Some(outcome.clone());
                last.output = Some(payload.clone());
                last.wait = None;
                last.ended_at_ms = Some(now_ms);
            }
            run.status = RunStatus::Running;
            run.updated_at_ms = now_ms;
            self.store.save_run(run.clone())?;

            let workflow = self
                .workflows
                .get(&run.workflow_id)
                .ok_or_else(|| MachineError::WorkflowNotFound(run.workflow_id.clone()))?
                .clone();
            self.apply_transition(
                &workflow,
                run,
                &step_id,
                &StepEnding::Outcome(outcome.clone()),
            )?;
            resumed.push(self.advance(&run_id)?);
        }

        Ok(resumed)
    }

    /// Pause a `Running` or `Waiting` run, cancelling any active agent execution.
    pub fn pause(&mut self, run_id: &str) -> Result<WorkflowRunSnapshot, MachineError> {
        let mut run = self
            .store
            .load_run(run_id)
            .ok_or_else(|| MachineError::RunNotFound(run_id.to_string()))?;
        if run.status == RunStatus::Paused {
            return Ok(run);
        }
        if !matches!(run.status, RunStatus::Running | RunStatus::Waiting) {
            return Err(MachineError::InvalidState(format!(
                "cannot pause run \"{run_id}\" in status {:?}",
                run.status
            )));
        }
        let now_ms = self.clock.now_ms();
        for attempt in &mut run.attempts {
            if attempt.status == AttemptStatus::Running {
                self.executor
                    .cancel_execution(&attempt.execution_id, "paused");
                attempt.status = AttemptStatus::Cancelled;
                attempt.error = Some("paused".to_string());
                attempt.ended_at_ms = Some(now_ms);
            }
        }
        run.paused_from_status = Some(run.status);
        run.status = RunStatus::Paused;
        run.updated_at_ms = now_ms;
        self.store.save_run(run.clone())?;
        Ok(run)
    }

    /// Resume a paused run.
    pub fn resume(&mut self, run_id: &str) -> Result<WorkflowRunSnapshot, MachineError> {
        let mut run = self
            .store
            .load_run(run_id)
            .ok_or_else(|| MachineError::RunNotFound(run_id.to_string()))?;
        if run.status != RunStatus::Paused {
            return Err(MachineError::InvalidState(format!(
                "cannot resume run \"{run_id}\" in status {:?}",
                run.status
            )));
        }
        let restore = run.paused_from_status.unwrap_or(RunStatus::Running);
        run.paused_from_status = None;
        run.status = restore;
        run.updated_at_ms = self.clock.now_ms();
        self.store.save_run(run.clone())?;
        if restore == RunStatus::Running {
            return self.advance(run_id);
        }
        Ok(run)
    }

    /// Cancel an active run, cancelling its open gates and active agent execution.
    pub fn cancel(
        &mut self,
        run_id: &str,
        reason: Option<&str>,
    ) -> Result<WorkflowRunSnapshot, MachineError> {
        let mut run = self
            .store
            .load_run(run_id)
            .ok_or_else(|| MachineError::RunNotFound(run_id.to_string()))?;
        if run.status.is_terminal() {
            return Ok(run);
        }
        let why = reason.unwrap_or("cancelled").to_string();
        let now_ms = self.clock.now_ms();
        for attempt in &mut run.attempts {
            if attempt.status == AttemptStatus::Running {
                self.executor.cancel_execution(&attempt.execution_id, &why);
                attempt.status = AttemptStatus::Cancelled;
                attempt.error = Some(why.clone());
                attempt.ended_at_ms = Some(now_ms);
            }
        }
        self.store.cancel_run_gates(run_id);
        let workflow = self
            .workflows
            .get(&run.workflow_id)
            .ok_or_else(|| MachineError::WorkflowNotFound(run.workflow_id.clone()))?
            .clone();
        self.finalize_terminal(&workflow, run, TerminalStatus::Cancelled, Some(why), None)
    }

    /// Advance all runs whose sleep timer, retry timer, or step timeout has expired.
    pub fn tick(&mut self) -> Result<Vec<WorkflowRunSnapshot>, MachineError> {
        let now_ms = self.clock.now_ms();
        let expired_ids = self.store.find_expired_waits(now_ms);
        let mut woken = Vec::new();

        for run_id in expired_ids {
            let Some(mut run) = self.store.load_run(&run_id) else {
                continue;
            };
            if run.status != RunStatus::Waiting {
                continue;
            }
            let Some(wait) = run.attempts.last().and_then(|a| a.wait.clone()) else {
                continue;
            };
            let step_id = run.current_state.clone();
            let workflow = self
                .workflows
                .get(&run.workflow_id)
                .ok_or_else(|| MachineError::WorkflowNotFound(run.workflow_id.clone()))?
                .clone();

            match wait {
                WaitKind::Pending { .. } => {
                    if let Some(last) = run.attempts.last_mut() {
                        last.wait = None;
                        last.status = AttemptStatus::Cancelled;
                        last.ended_at_ms = Some(now_ms);
                    }
                    run.status = RunStatus::Running;
                    run.updated_at_ms = now_ms;
                    self.store.save_run(run)?;
                    woken.push(self.advance(&run_id)?);
                }
                WaitKind::Sleep { .. } => {
                    if let Some(last) = run.attempts.last_mut() {
                        last.status = AttemptStatus::Completed;
                        last.outcome = Some("done".to_string());
                        last.wait = None;
                        last.ended_at_ms = Some(now_ms);
                    }
                    run.status = RunStatus::Running;
                    run.updated_at_ms = now_ms;
                    self.store.save_run(run.clone())?;
                    self.apply_transition(
                        &workflow,
                        run,
                        &step_id,
                        &StepEnding::Outcome("done".to_string()),
                    )?;
                    woken.push(self.advance(&run_id)?);
                }
                WaitKind::Gate { gate_id, .. } => {
                    if let Some(mut gate) = self.store.get_gate(&gate_id)
                        && gate.status == GateStatus::Open
                    {
                        gate.status = GateStatus::Expired;
                        self.store.update_gate(gate)?;
                    }
                    if let Some(last) = run.attempts.last_mut() {
                        last.status = AttemptStatus::TimedOut;
                        last.wait = None;
                        last.ended_at_ms = Some(now_ms);
                    }
                    run.status = RunStatus::Running;
                    run.updated_at_ms = now_ms;
                    self.store.save_run(run.clone())?;
                    self.apply_transition(
                        &workflow,
                        run,
                        &step_id,
                        &StepEnding::EngineResult(EngineResult::TimedOut),
                    )?;
                    woken.push(self.advance(&run_id)?);
                }
                WaitKind::Integration { .. } | WaitKind::WaitWorkflow { .. } => {
                    if let Some(last) = run.attempts.last_mut() {
                        last.status = AttemptStatus::TimedOut;
                        last.wait = None;
                        last.ended_at_ms = Some(now_ms);
                    }
                    run.status = RunStatus::Running;
                    run.updated_at_ms = now_ms;
                    self.store.save_run(run.clone())?;
                    self.apply_transition(
                        &workflow,
                        run,
                        &step_id,
                        &StepEnding::EngineResult(EngineResult::TimedOut),
                    )?;
                    woken.push(self.advance(&run_id)?);
                }
            }
        }

        Ok(woken)
    }

    /// Retrieve a run snapshot by id.
    pub fn get_run(&self, run_id: &str) -> Option<WorkflowRunSnapshot> {
        self.store.load_run(run_id)
    }

    /// List runs, optionally filtered by `workflow_id`.
    pub fn list_runs(&self, workflow_id: Option<&str>) -> Vec<WorkflowRunSnapshot> {
        self.store.list_runs(workflow_id)
    }

    /// List open gates, optionally filtered by `workflow_id`.
    pub fn list_open_gates(&self, workflow_id: Option<&str>) -> Vec<GateRecord> {
        self.store.list_open_gates(workflow_id)
    }

    fn exec_agent(
        &mut self,
        workflow: &WorkflowIR,
        mut run: WorkflowRunSnapshot,
        step: &AgentStepIR,
        attempt: &StepAttemptRecord,
    ) -> Result<bool, MachineError> {
        let ctx = build_expression_context(workflow, &run, Some(attempt));
        let prompt = evaluate_string_expression(&step.prompt, &ctx)
            .map_err(|e| MachineError::Expression(e.to_string()))?;
        let title = match &step.title {
            Some(expr) => Some(
                evaluate_string_expression(expr, &ctx)
                    .map_err(|e| MachineError::Expression(e.to_string()))?,
            ),
            None => None,
        };
        let mut env = BTreeMap::new();
        if let Some(env_map) = &step.env {
            for (k, v) in env_map {
                env.insert(
                    k.clone(),
                    evaluate_string_expression(v, &ctx)
                        .map_err(|e| MachineError::Expression(e.to_string()))?,
                );
            }
        }

        let result = self.executor.start_agent(AgentExecutionRequest {
            run_id: run.id.clone(),
            workflow_id: workflow.id.clone(),
            step_id: step.id.clone(),
            attempt: attempt.attempt,
            execution_id: attempt.execution_id.clone(),
            prompt,
            title,
            env,
        });

        let now_ms = self.clock.now_ms();
        match result {
            AgentExecutionResult::Running { execution_id } => {
                if let Some(last) = run.attempts.last_mut() {
                    last.execution_id = execution_id;
                    last.status = AttemptStatus::Running;
                }
                run.status = RunStatus::Waiting;
                run.updated_at_ms = now_ms;
                self.store.save_run(run)?;
                Ok(false)
            }
            AgentExecutionResult::Pending {
                reason,
                retry_after_ms,
            } => {
                if let Some(last) = run.attempts.last_mut() {
                    last.status = AttemptStatus::Waiting;
                    last.wait = Some(WaitKind::Pending {
                        reason,
                        wake_at_ms: now_ms.saturating_add(retry_after_ms),
                    });
                }
                run.status = RunStatus::Waiting;
                run.updated_at_ms = now_ms;
                self.store.save_run(run)?;
                Ok(false)
            }
            AgentExecutionResult::Failed { error } => {
                if let Some(last) = run.attempts.last_mut() {
                    last.status = AttemptStatus::Failed;
                    last.error = Some(error.clone());
                    last.ended_at_ms = Some(now_ms);
                }
                self.finalize_terminal(workflow, run, TerminalStatus::Failed, Some(error), None)?;
                Ok(false)
            }
            AgentExecutionResult::Completed { outcome, output } => {
                let checked = check_agent_outcome(step, outcome.as_deref());
                let accepted = match checked {
                    OutcomeCheck::Accepted(o) => o,
                    OutcomeCheck::Refused(msg) => {
                        if let Some(last) = run.attempts.last_mut() {
                            last.status = AttemptStatus::Failed;
                            last.error = Some(msg.clone());
                            last.ended_at_ms = Some(now_ms);
                        }
                        self.finalize_terminal(
                            workflow,
                            run,
                            TerminalStatus::Failed,
                            Some(msg),
                            None,
                        )?;
                        return Ok(false);
                    }
                };
                if let Some(last) = run.attempts.last_mut() {
                    last.status = AttemptStatus::Completed;
                    last.outcome = Some(accepted.clone());
                    last.output = output;
                    last.ended_at_ms = Some(now_ms);
                }
                run.updated_at_ms = now_ms;
                self.store.save_run(run.clone())?;
                let done =
                    self.apply_transition(workflow, run, &step.id, &StepEnding::Outcome(accepted))?;
                Ok(!done)
            }
        }
    }

    fn exec_integration(
        &mut self,
        workflow: &WorkflowIR,
        mut run: WorkflowRunSnapshot,
        step: &IntegrationStepIR,
        attempt: &StepAttemptRecord,
    ) -> Result<bool, MachineError> {
        let ctx = build_expression_context(workflow, &run, Some(attempt));
        let input = eval_expr_map(&step.input, &ctx)?;
        let result = self
            .executor
            .execute_integration(IntegrationExecutionRequest {
                run_id: run.id.clone(),
                workflow_id: workflow.id.clone(),
                step_id: step.id.clone(),
                integration: step.integration.clone(),
                step: step.step.clone(),
                input,
            });

        let now_ms = self.clock.now_ms();
        match result {
            IntegrationExecutionResult::Suspended {
                wait_key,
                timeout_ms,
            } => {
                let effective = timeout_ms.or(step.timeout_ms);
                let wake_at_ms = effective.map(|ms| now_ms.saturating_add(ms));
                if let Some(last) = run.attempts.last_mut() {
                    last.status = AttemptStatus::Waiting;
                    last.wait = Some(WaitKind::Integration {
                        integration_id: step.integration.clone(),
                        step_name: step.step.clone(),
                        wait_key,
                        wake_at_ms,
                    });
                }
                run.status = RunStatus::Waiting;
                run.updated_at_ms = now_ms;
                self.store.save_run(run)?;
                Ok(false)
            }
            IntegrationExecutionResult::Failed { error } => {
                if let Some(last) = run.attempts.last_mut() {
                    last.status = AttemptStatus::Failed;
                    last.error = Some(error.clone());
                    last.ended_at_ms = Some(now_ms);
                }
                self.finalize_terminal(workflow, run, TerminalStatus::Failed, Some(error), None)?;
                Ok(false)
            }
            IntegrationExecutionResult::Completed { outcome, output } => {
                if let Some(last) = run.attempts.last_mut() {
                    last.status = AttemptStatus::Completed;
                    last.outcome = Some(outcome.clone());
                    last.output = output;
                    last.ended_at_ms = Some(now_ms);
                }
                run.updated_at_ms = now_ms;
                self.store.save_run(run.clone())?;
                let done =
                    self.apply_transition(workflow, run, &step.id, &StepEnding::Outcome(outcome))?;
                Ok(!done)
            }
        }
    }

    fn exec_wait_workflow(
        &mut self,
        workflow: &WorkflowIR,
        mut run: WorkflowRunSnapshot,
        step: &WaitWorkflowStepIR,
        attempt: &StepAttemptRecord,
    ) -> Result<bool, MachineError> {
        let ctx = build_expression_context(workflow, &run, Some(attempt));
        let output_key = evaluate_string_expression(&step.output_key, &ctx)
            .map_err(|e| MachineError::Expression(e.to_string()))?;
        let now_ms = self.clock.now_ms();

        // Race-free cache hit check before registering suspension.
        if let Some(existing) = self.store.find_output(&step.workflow, &output_key) {
            let outcome = extract_published_outcome(&existing.payload);
            if let Some(last) = run.attempts.last_mut() {
                last.status = AttemptStatus::Completed;
                last.outcome = Some(outcome.clone());
                last.output = Some(existing.payload);
                last.ended_at_ms = Some(now_ms);
            }
            run.updated_at_ms = now_ms;
            self.store.save_run(run.clone())?;
            let done =
                self.apply_transition(workflow, run, &step.id, &StepEnding::Outcome(outcome))?;
            return Ok(!done);
        }

        let wake_at_ms = step.timeout_ms.map(|ms| now_ms.saturating_add(ms));
        if let Some(last) = run.attempts.last_mut() {
            last.status = AttemptStatus::Waiting;
            last.wait = Some(WaitKind::WaitWorkflow {
                workflow_id: step.workflow.clone(),
                output_key: output_key.clone(),
                wake_at_ms,
            });
        }
        run.status = RunStatus::Waiting;
        run.updated_at_ms = now_ms;
        let run_id = run.id.clone();
        self.store.save_run(run)?;

        if step.dispatch_if_missing == Some(true) {
            let child_inputs = match &step.inputs {
                Some(map) => eval_expr_btree(map, &ctx)?,
                None => BTreeMap::new(),
            };
            self.start(StartWorkflowInput {
                workflow_id: step.workflow.clone(),
                subject_key: None,
                subject_data: Map::new(),
                inputs: child_inputs,
                event_payload: Value::Null,
                event_prompt: String::new(),
            })?;
        }

        let reloaded = self
            .store
            .load_run(&run_id)
            .ok_or(MachineError::RunNotFound(run_id))?;
        Ok(reloaded.status == RunStatus::Running)
    }

    fn exec_gate(
        &mut self,
        workflow: &WorkflowIR,
        mut run: WorkflowRunSnapshot,
        step: &GateStepIR,
        attempt: &StepAttemptRecord,
    ) -> Result<bool, MachineError> {
        let ctx = build_expression_context(workflow, &run, Some(attempt));
        let title = evaluate_string_expression(&step.title, &ctx)
            .map_err(|e| MachineError::Expression(e.to_string()))?;
        let summary = match &step.summary {
            Some(expr) => Some(
                evaluate_string_expression(expr, &ctx)
                    .map_err(|e| MachineError::Expression(e.to_string()))?,
            ),
            None => None,
        };
        let now_ms = self.clock.now_ms();
        let expires_at_ms = step.timeout_ms.map(|ms| now_ms.saturating_add(ms));
        let gate_id = self.store.next_id("gate");

        self.store.open_gate(GateRecord {
            id: gate_id.clone(),
            run_id: run.id.clone(),
            workflow_id: workflow.id.clone(),
            step_id: step.id.clone(),
            attempt_id: attempt.id.clone(),
            title,
            summary,
            recommended: step.recommended.clone(),
            choices: step.choices.clone(),
            status: GateStatus::Open,
            choice: None,
            note: None,
            actor: None,
            opened_at_ms: now_ms,
            expires_at_ms,
            resolved_at_ms: None,
        })?;

        if let Some(last) = run.attempts.last_mut() {
            last.status = AttemptStatus::Waiting;
            last.wait = Some(WaitKind::Gate {
                gate_id,
                wake_at_ms: expires_at_ms,
            });
        }
        run.status = RunStatus::Waiting;
        run.updated_at_ms = now_ms;
        self.store.save_run(run)?;
        Ok(false)
    }

    fn exec_sleep(
        &mut self,
        workflow: &WorkflowIR,
        mut run: WorkflowRunSnapshot,
        step: &SleepStepIR,
        attempt: &StepAttemptRecord,
    ) -> Result<bool, MachineError> {
        let now_ms = self.clock.now_ms();
        let wake_at_ms = if let Some(dur) = step.duration_ms {
            now_ms.saturating_add(dur)
        } else if let Some(until_expr) = &step.until {
            let ctx = build_expression_context(workflow, &run, Some(attempt));
            let raw = evaluate_string_expression(until_expr, &ctx)
                .map_err(|e| MachineError::Expression(e.to_string()))?;
            match raw.trim().parse::<u64>() {
                Ok(ms) => ms,
                Err(_) => {
                    let msg = format!("invalid sleep.until epoch ms timestamp: {raw:?}");
                    if let Some(last) = run.attempts.last_mut() {
                        last.status = AttemptStatus::Failed;
                        last.error = Some(msg.clone());
                        last.ended_at_ms = Some(now_ms);
                    }
                    self.finalize_terminal(workflow, run, TerminalStatus::Failed, Some(msg), None)?;
                    return Ok(false);
                }
            }
        } else {
            now_ms
        };

        if wake_at_ms <= now_ms {
            if let Some(last) = run.attempts.last_mut() {
                last.status = AttemptStatus::Completed;
                last.outcome = Some("done".to_string());
                last.ended_at_ms = Some(now_ms);
            }
            run.updated_at_ms = now_ms;
            self.store.save_run(run.clone())?;
            let done = self.apply_transition(
                workflow,
                run,
                &step.id,
                &StepEnding::Outcome("done".to_string()),
            )?;
            return Ok(!done);
        }

        if let Some(last) = run.attempts.last_mut() {
            last.status = AttemptStatus::Waiting;
            last.wait = Some(WaitKind::Sleep { wake_at_ms });
        }
        run.status = RunStatus::Waiting;
        run.updated_at_ms = now_ms;
        self.store.save_run(run)?;
        Ok(false)
    }

    /// Apply a transition after a step ends. Returns `true` when the run became terminal.
    fn apply_transition(
        &mut self,
        workflow: &WorkflowIR,
        mut run: WorkflowRunSnapshot,
        current_state_id: &str,
        ending: &StepEnding,
    ) -> Result<bool, MachineError> {
        let loop_counts = compute_loop_counts(&run);
        match resolve_transition(&workflow.states, current_state_id, ending, &loop_counts) {
            TransitionResolution::Next { state_id } => {
                run.current_state = state_id;
                run.status = RunStatus::Running;
                run.updated_at_ms = self.clock.now_ms();
                self.store.save_run(run)?;
                Ok(false)
            }
            TransitionResolution::Terminal(term) => {
                let outputs = match &term.outputs {
                    Some(map) => {
                        let ctx = build_expression_context(workflow, &run, None);
                        Some(eval_expr_map(map, &ctx)?)
                    }
                    None => None,
                };
                self.finalize_terminal(workflow, run, term.terminal, term.reason, outputs)?;
                Ok(true)
            }
            TransitionResolution::Unhandled { reason } => {
                self.finalize_terminal(workflow, run, TerminalStatus::Failed, Some(reason), None)?;
                Ok(true)
            }
        }
    }

    fn finalize_terminal(
        &mut self,
        workflow: &WorkflowIR,
        mut run: WorkflowRunSnapshot,
        status: TerminalStatus,
        reason: Option<String>,
        outputs: Option<Map<String, Value>>,
    ) -> Result<WorkflowRunSnapshot, MachineError> {
        let now_ms = self.clock.now_ms();
        run.status = match status {
            TerminalStatus::Done => RunStatus::Done,
            TerminalStatus::Failed => RunStatus::Failed,
            TerminalStatus::Cancelled => RunStatus::Cancelled,
        };
        run.terminal_reason = reason;
        run.terminal_outputs = outputs;
        run.updated_at_ms = now_ms;
        self.store.save_run(run.clone())?;

        if status == TerminalStatus::Done
            && let Some(publish) = &workflow.publish
        {
            let ctx = build_expression_context(workflow, &run, None);
            let key = evaluate_string_expression(&publish.key, &ctx)
                .map_err(|e| MachineError::Expression(e.to_string()))?;
            let payload = match &publish.payload {
                PublishPayloadIR::Map(map) => eval_expr_map(map, &ctx)?,
                PublishPayloadIR::Expr(expr) => {
                    let val = evaluate_expression(expr, &ctx)
                        .map_err(|e| MachineError::Expression(e.to_string()))?;
                    match val {
                        Value::Object(map) => map,
                        other => {
                            let mut map = Map::new();
                            map.insert("value".to_string(), other);
                            map
                        }
                    }
                }
            };
            self.publish_output(&workflow.id, &key, payload)?;
        }

        if let Some(subject_key) = run.subject_key.as_deref()
            && let Some(next_queued) = self.store.dequeue_next_run(&workflow.id, subject_key)
        {
            self.advance(&next_queued.id)?;
        }

        Ok(run)
    }

    fn cleanup_superseded_run(&mut self, cancelled: &WorkflowRunSnapshot) {
        for attempt in &cancelled.attempts {
            if attempt.status == AttemptStatus::Running {
                self.executor
                    .cancel_execution(&attempt.execution_id, "superseded_by_new_run");
            }
        }
        self.store.cancel_run_gates(&cancelled.id);
    }
}

/// Build the read-only [`ExpressionContext`] seen by workflow expressions for a run/attempt.
pub fn build_expression_context(
    workflow: &WorkflowIR,
    run: &WorkflowRunSnapshot,
    current_attempt: Option<&StepAttemptRecord>,
) -> ExpressionContext {
    let mut steps: BTreeMap<String, StepEvalState> = BTreeMap::new();
    for attempt in &run.attempts {
        let entry = steps.entry(attempt.step_id.clone()).or_default();
        entry.attempts = entry.attempts.max(attempt.attempt);
        if matches!(
            attempt.status,
            AttemptStatus::Completed | AttemptStatus::TimedOut
        ) {
            entry.outcome = attempt.outcome.clone();
            entry.outputs = attempt.output.clone();
        }
    }

    let gate = run
        .last_gate
        .as_ref()
        .map_or_else(GateEvalState::default, |g| GateEvalState {
            choice: g.choice.clone(),
            note: g.note.clone(),
            actor: g.actor.clone(),
        });

    ExpressionContext {
        event: run.event_payload.clone(),
        prompt: run.event_prompt.clone(),
        inputs: run.inputs.clone(),
        subject: SubjectEvalState {
            key: run.subject_key.clone(),
            data: run.subject_data.clone(),
        },
        steps,
        gate,
        values: workflow.values.clone().unwrap_or_default(),
        execution_id: current_attempt
            .map(|a| a.execution_id.clone())
            .or_else(|| Some(run.id.clone())),
    }
}

fn compute_loop_counts(run: &WorkflowRunSnapshot) -> BTreeMap<String, u32> {
    let mut counts = BTreeMap::new();
    for attempt in &run.attempts {
        if attempt.status != AttemptStatus::Skipped {
            *counts.entry(attempt.step_id.clone()).or_insert(0) += 1;
        }
    }
    counts
}

fn resolve_inputs_with_defaults(
    workflow: &WorkflowIR,
    mut inputs: BTreeMap<String, Value>,
) -> BTreeMap<String, Value> {
    if let Some(specs) = &workflow.inputs {
        for (name, spec) in specs {
            if !inputs.contains_key(name)
                && let Some(default) = &spec.default
            {
                inputs.insert(name.clone(), default.clone());
            }
        }
    }
    inputs
}

fn eval_expr_map(
    map: &BTreeMap<String, ExprNode>,
    ctx: &ExpressionContext,
) -> Result<Map<String, Value>, MachineError> {
    let mut out = Map::new();
    for (k, node) in map {
        let val =
            evaluate_expression(node, ctx).map_err(|e| MachineError::Expression(e.to_string()))?;
        out.insert(k.clone(), val);
    }
    Ok(out)
}

fn eval_expr_btree(
    map: &BTreeMap<String, ExprNode>,
    ctx: &ExpressionContext,
) -> Result<BTreeMap<String, Value>, MachineError> {
    let mut out = BTreeMap::new();
    for (k, node) in map {
        let val =
            evaluate_expression(node, ctx).map_err(|e| MachineError::Expression(e.to_string()))?;
        out.insert(k.clone(), val);
    }
    Ok(out)
}

fn extract_published_outcome(payload: &Map<String, Value>) -> String {
    if let Some(v) = payload.get("verdict").and_then(Value::as_str) {
        return v.to_string();
    }
    if let Some(o) = payload.get("outcome").and_then(Value::as_str) {
        return o.to_string();
    }
    "done".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::yaml::compile_workflow_yaml;
    use std::collections::HashMap;

    #[derive(Default)]
    struct MemStore {
        seq: u64,
        runs: HashMap<String, WorkflowRunSnapshot>,
        gates: HashMap<String, GateRecord>,
        outputs: HashMap<(String, String), PublishedOutputRecord>,
    }

    impl WorkflowStore for MemStore {
        fn next_id(&mut self, prefix: &str) -> String {
            self.seq += 1;
            format!("{prefix}_{}", self.seq)
        }
        fn accept_run(&mut self, req: AcceptRunRequest) -> Result<AcceptRunDecision, MachineError> {
            let run = WorkflowRunSnapshot {
                id: self.next_id("run"),
                workflow_id: req.workflow_id,
                status: RunStatus::Running,
                paused_from_status: None,
                current_state: req.initial_state,
                subject_key: req.subject_key,
                subject_data: req.subject_data,
                inputs: req.inputs,
                event_payload: req.event_payload,
                event_prompt: req.event_prompt,
                attempts: Vec::new(),
                last_gate: None,
                terminal_reason: None,
                terminal_outputs: None,
                created_at_ms: req.now_ms,
                updated_at_ms: req.now_ms,
            };
            self.runs.insert(run.id.clone(), run.clone());
            Ok(AcceptRunDecision::Started { run })
        }
        fn load_run(&self, run_id: &str) -> Option<WorkflowRunSnapshot> {
            self.runs.get(run_id).cloned()
        }
        fn save_run(&mut self, run: WorkflowRunSnapshot) -> Result<(), MachineError> {
            self.runs.insert(run.id.clone(), run);
            Ok(())
        }
        fn list_runs(&self, workflow_id: Option<&str>) -> Vec<WorkflowRunSnapshot> {
            self.runs
                .values()
                .filter(|r| workflow_id.is_none_or(|id| r.workflow_id == id))
                .cloned()
                .collect()
        }
        fn dequeue_next_run(&mut self, _: &str, _: &str) -> Option<WorkflowRunSnapshot> {
            None
        }
        fn open_gate(&mut self, gate: GateRecord) -> Result<(), MachineError> {
            self.gates.insert(gate.id.clone(), gate);
            Ok(())
        }
        fn get_gate(&self, gate_id: &str) -> Option<GateRecord> {
            self.gates.get(gate_id).cloned()
        }
        fn update_gate(&mut self, gate: GateRecord) -> Result<(), MachineError> {
            self.gates.insert(gate.id.clone(), gate);
            Ok(())
        }
        fn list_open_gates(&self, workflow_id: Option<&str>) -> Vec<GateRecord> {
            self.gates
                .values()
                .filter(|g| {
                    g.status == GateStatus::Open
                        && workflow_id.is_none_or(|id| g.workflow_id == id)
                })
                .cloned()
                .collect()
        }
        fn cancel_run_gates(&mut self, run_id: &str) {
            for gate in self.gates.values_mut() {
                if gate.run_id == run_id && gate.status == GateStatus::Open {
                    gate.status = GateStatus::Cancelled;
                }
            }
        }
        fn publish_output(&mut self, record: PublishedOutputRecord) {
            self.outputs
                .insert((record.workflow_id.clone(), record.output_key.clone()), record);
        }
        fn find_output(&self, wf: &str, key: &str) -> Option<PublishedOutputRecord> {
            self.outputs.get(&(wf.to_owned(), key.to_owned())).cloned()
        }
        fn find_waiting_runs_for_output(&self, _: &str, _: &str) -> Vec<String> {
            Vec::new()
        }
        fn find_expired_waits(&self, _: u64) -> Vec<String> {
            Vec::new()
        }
    }

    struct FixedClock;
    impl WorkflowClock for FixedClock {
        fn now_ms(&self) -> u64 {
            1_000
        }
    }

    struct NoopExec;
    impl WorkflowExecutor for NoopExec {
        fn start_agent(&mut self, req: AgentExecutionRequest) -> AgentExecutionResult {
            AgentExecutionResult::Running {
                execution_id: req.execution_id,
            }
        }
        fn cancel_execution(&mut self, _: &str, _: &str) {}
        fn execute_integration(&mut self, _: IntegrationExecutionRequest) -> IntegrationExecutionResult {
            IntegrationExecutionResult::Completed {
                outcome: "ok".to_owned(),
                output: None,
            }
        }
    }

    #[test]
    fn unregister_workflow_removes_definition_from_dispatch() {
        let compiled = compile_workflow_yaml(
            "id: temp-wf\non:\n  manual: {}\ninitial: step\nstates:\n  step:\n    kind: agent\n    prompt: hi\n    on:\n      ok: done\n",
        )
        .unwrap();
        let mut machine = WorkflowMachine::new(MemStore::default(), FixedClock, NoopExec);
        machine.register_workflow(compiled.ir).unwrap();
        assert!(machine.unregister_workflow("temp-wf"));
        assert!(!machine.unregister_workflow("temp-wf"));
        let err = machine
            .start(StartWorkflowInput {
                workflow_id: "temp-wf".to_owned(),
                subject_key: None,
                subject_data: Map::new(),
                inputs: BTreeMap::new(),
                event_payload: Value::Null,
                event_prompt: String::new(),
            })
            .unwrap_err();
        assert_eq!(err, MachineError::WorkflowNotFound("temp-wf".to_owned()));
    }
}
