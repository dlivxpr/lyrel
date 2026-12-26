//! Pure-data, zero-closure Durable Workflow IR matching Paseo `WorkflowIRSchema`.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::conflict::SubjectConflictPolicy;
use crate::expression::ExprNode;

/// Terminal status for a workflow run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalStatus {
    Done,
    Failed,
    Cancelled,
}

/// Destination of a transition route: either another state or a terminal status.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TransitionTargetIR {
    Next(NextTargetIR),
    Terminal(TerminalTargetIR),
}

/// Transition to another named state in `WorkflowIR::states`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NextTargetIR {
    pub next: String,
}

/// Transition ending the workflow run with a terminal status.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TerminalTargetIR {
    pub terminal: TerminalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outputs: Option<BTreeMap<String, ExprNode>>,
}

impl TransitionTargetIR {
    /// Construct a `{ next }` transition target.
    pub fn next(state_id: impl Into<String>) -> Self {
        Self::Next(NextTargetIR {
            next: state_id.into(),
        })
    }

    /// Construct a `{ terminal }` transition target.
    pub fn terminal(status: TerminalStatus) -> Self {
        Self::Terminal(TerminalTargetIR {
            terminal: status,
            reason: None,
            outputs: None,
        })
    }

    /// Return the target state id if this is a `{ next }` transition.
    pub fn as_next(&self) -> Option<&str> {
        match self {
            Self::Next(n) => Some(&n.next),
            Self::Terminal(_) => None,
        }
    }

    /// Return the terminal target if this is a `{ terminal }` transition.
    pub fn as_terminal(&self) -> Option<&TerminalTargetIR> {
        match self {
            Self::Terminal(t) => Some(t),
            Self::Next(_) => None,
        }
    }
}

/// Recurrence specification on a trigger binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TriggerRecurrenceIR {
    pub start: String,
    pub rule: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
}

/// Trigger binding for an event name in `WorkflowIR::on`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TriggerBindingIR {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filters: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recurrence: Option<TriggerRecurrenceIR>,
}

/// Primitive type allowed for workflow inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputType {
    String,
    Number,
    Boolean,
}

/// Input specification declared on `WorkflowIR::inputs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InputSpecIR {
    #[serde(rename = "type")]
    pub input_type: InputType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<Value>>,
}

/// Worktree mode for an agent step target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", deny_unknown_fields)]
pub enum WorktreeTargetIR {
    #[serde(rename = "branch-off", rename_all = "camelCase")]
    BranchOff {
        new_branch: ExprNode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
    #[serde(rename = "checkout-branch", rename_all = "camelCase")]
    CheckoutBranch { branch: ExprNode },
    #[serde(rename = "checkout-pr", rename_all = "camelCase")]
    CheckoutPr { pr_number: ExprNode },
}

/// Target execution location for an agent step.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentTargetIR {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeTargetIR>,
}

/// Agent provider configuration for an agent step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSpecIR {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_option_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Map<String, Value>>,
}

/// Agent continuation mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContinuationIR {
    pub mode: String,
}

/// Output policy entry under `allowOutputs`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AllowOutputIR {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
}

/// A selectable choice in a `gate` step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GateChoiceIR {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// A declared outcome name on an `agent` step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutcomeIR {
    pub id: String,
}

/// Common fields for all step types.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentStepIR {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<ExprNode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_loops: Option<u32>,
    pub on: BTreeMap<String, TransitionTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_max_loops_exceeded: Option<TransitionTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_skipped: Option<TransitionTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<AgentTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentSpecIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<ContinuationIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<ExprNode>,
    pub prompt: ExprNode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runtime_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_archive: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, ExprNode>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<BTreeMap<String, Map<String, Value>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcomes: Option<Vec<OutcomeIR>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_outputs: Option<BTreeMap<String, AllowOutputIR>>,
}

/// Timed integration step invoking `<integration>.<step>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IntegrationStepIR {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<ExprNode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_loops: Option<u32>,
    pub on: BTreeMap<String, TransitionTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_max_loops_exceeded: Option<TransitionTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_skipped: Option<TransitionTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_timeout: Option<TransitionTargetIR>,
    pub integration: String,
    pub step: String,
    pub input: BTreeMap<String, ExprNode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<BTreeMap<String, Map<String, Value>>>,
}

/// Timed wait step awaiting a published output from another workflow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WaitWorkflowStepIR {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<ExprNode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_loops: Option<u32>,
    pub on: BTreeMap<String, TransitionTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_max_loops_exceeded: Option<TransitionTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_skipped: Option<TransitionTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_timeout: Option<TransitionTargetIR>,
    pub workflow: String,
    pub output_key: ExprNode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_if_missing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<BTreeMap<String, ExprNode>>,
}

/// Timed human-in-the-loop gate step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GateStepIR {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<ExprNode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_loops: Option<u32>,
    pub on: BTreeMap<String, TransitionTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_max_loops_exceeded: Option<TransitionTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_skipped: Option<TransitionTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_timeout: Option<TransitionTargetIR>,
    pub title: ExprNode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<ExprNode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended: Option<String>,
    pub choices: Vec<GateChoiceIR>,
}

/// Untimed sleep step specifying either `durationMs` or `until` (mutually exclusive).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SleepStepIR {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<ExprNode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_loops: Option<u32>,
    pub on: BTreeMap<String, TransitionTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_max_loops_exceeded: Option<TransitionTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_skipped: Option<TransitionTargetIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<ExprNode>,
}

/// Exact 5 step variants matching Paseo `StepIR`.
///
/// Only `Integration`, `WaitWorkflow`, and `Gate` accept `timeoutMs` and `onTimeout`.
/// `Agent` and `Sleep` reject them strictly at deserialization time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StepIR {
    Agent(Box<AgentStepIR>),
    Integration(IntegrationStepIR),
    WaitWorkflow(WaitWorkflowStepIR),
    Gate(GateStepIR),
    Sleep(SleepStepIR),
}

impl StepIR {
    /// Step identifier (must match its key in `WorkflowIR::states`).
    pub fn id(&self) -> &str {
        match self {
            Self::Agent(s) => &s.id,
            Self::Integration(s) => &s.id,
            Self::WaitWorkflow(s) => &s.id,
            Self::Gate(s) => &s.id,
            Self::Sleep(s) => &s.id,
        }
    }

    /// Optional guard expression evaluated before executing the step.
    pub fn when(&self) -> Option<&ExprNode> {
        match self {
            Self::Agent(s) => s.when.as_ref(),
            Self::Integration(s) => s.when.as_ref(),
            Self::WaitWorkflow(s) => s.when.as_ref(),
            Self::Gate(s) => s.when.as_ref(),
            Self::Sleep(s) => s.when.as_ref(),
        }
    }

    /// Optional maximum execution count before routing via `on_max_loops_exceeded`.
    pub fn max_loops(&self) -> Option<u32> {
        match self {
            Self::Agent(s) => s.max_loops,
            Self::Integration(s) => s.max_loops,
            Self::WaitWorkflow(s) => s.max_loops,
            Self::Gate(s) => s.max_loops,
            Self::Sleep(s) => s.max_loops,
        }
    }

    /// Outcome routing map (business outcomes and optional `*` wildcard).
    pub fn on(&self) -> &BTreeMap<String, TransitionTargetIR> {
        match self {
            Self::Agent(s) => &s.on,
            Self::Integration(s) => &s.on,
            Self::WaitWorkflow(s) => &s.on,
            Self::Gate(s) => &s.on,
            Self::Sleep(s) => &s.on,
        }
    }

    /// Dedicated engine route for `EngineResult::MaxLoopsExceeded`.
    pub fn on_max_loops_exceeded(&self) -> Option<&TransitionTargetIR> {
        match self {
            Self::Agent(s) => s.on_max_loops_exceeded.as_ref(),
            Self::Integration(s) => s.on_max_loops_exceeded.as_ref(),
            Self::WaitWorkflow(s) => s.on_max_loops_exceeded.as_ref(),
            Self::Gate(s) => s.on_max_loops_exceeded.as_ref(),
            Self::Sleep(s) => s.on_max_loops_exceeded.as_ref(),
        }
    }

    /// Dedicated engine route for `EngineResult::Skipped`.
    pub fn on_skipped(&self) -> Option<&TransitionTargetIR> {
        match self {
            Self::Agent(s) => s.on_skipped.as_ref(),
            Self::Integration(s) => s.on_skipped.as_ref(),
            Self::WaitWorkflow(s) => s.on_skipped.as_ref(),
            Self::Gate(s) => s.on_skipped.as_ref(),
            Self::Sleep(s) => s.on_skipped.as_ref(),
        }
    }

    /// Timeout duration in milliseconds (only on `Integration`, `WaitWorkflow`, `Gate`).
    pub fn timeout_ms(&self) -> Option<u64> {
        match self {
            Self::Integration(s) => s.timeout_ms,
            Self::WaitWorkflow(s) => s.timeout_ms,
            Self::Gate(s) => s.timeout_ms,
            Self::Agent(_) | Self::Sleep(_) => None,
        }
    }

    /// Dedicated engine route for `EngineResult::TimedOut` (only on timed steps).
    pub fn on_timeout(&self) -> Option<&TransitionTargetIR> {
        match self {
            Self::Integration(s) => s.on_timeout.as_ref(),
            Self::WaitWorkflow(s) => s.on_timeout.as_ref(),
            Self::Gate(s) => s.on_timeout.as_ref(),
            Self::Agent(_) | Self::Sleep(_) => None,
        }
    }

    /// Whether this step kind supports `timeoutMs` and `onTimeout`.
    pub fn is_timed(&self) -> bool {
        matches!(
            self,
            Self::Integration(_) | Self::WaitWorkflow(_) | Self::Gate(_)
        )
    }
}

/// Subject correlation and conflict policy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowSubjectIR {
    pub key: ExprNode,
    pub on_conflict: SubjectConflictPolicy,
}

/// Published output payload format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PublishPayloadIR {
    Expr(ExprNode),
    Map(BTreeMap<String, ExprNode>),
}

/// Output publication definition for `wait_workflow` consumers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowPublishIR {
    pub key: ExprNode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Map<String, Value>>,
    pub payload: PublishPayloadIR,
}

/// Top-level validated workflow intermediate representation (`version == 1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowIR {
    #[serde(deserialize_with = "deserialize_version_one")]
    pub version: u32,
    pub id: String,
    pub enabled: bool,
    pub on: BTreeMap<String, TriggerBindingIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intake: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<BTreeMap<String, InputSpecIR>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<BTreeMap<String, ExprNode>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<WorkflowSubjectIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runtime_ms: Option<u64>,
    pub initial: String,
    pub states: BTreeMap<String, StepIR>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish: Option<WorkflowPublishIR>,
}

fn deserialize_version_one<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let v = u32::deserialize(deserializer)?;
    if v != 1 {
        return Err(serde::de::Error::custom(format!(
            "unsupported workflow IR version {v}; expected 1"
        )));
    }
    Ok(v)
}
