//! Static workflow IR validation and cycle-safety theorem checker.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::expression::{ExprNode, ExprPath, collect_expr_paths};
use crate::ir::{PublishPayloadIR, StepIR, TransitionTargetIR, WorkflowIR, WorktreeTargetIR};
use crate::outcomes::{IntegrationOutcomeLookup, validate_outcome_routes};
use crate::routes::routes_of;

/// Severity level for a structured workflow diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
}

/// Structured diagnostic produced by YAML compilation or IR validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: DiagnosticSeverity,
    pub code: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    pub message: String,
}

impl Diagnostic {
    /// Construct an error diagnostic without source coordinates.
    pub fn error(
        code: impl Into<String>,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            severity: DiagnosticSeverity::Error,
            code: code.into(),
            path: path.into(),
            line: None,
            column: None,
            message: message.into(),
        }
    }

    /// Construct an error diagnostic with optional 1-indexed line/column coordinates.
    pub fn error_at(
        code: impl Into<String>,
        path: impl Into<String>,
        line: Option<usize>,
        column: Option<usize>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            severity: DiagnosticSeverity::Error,
            code: code.into(),
            path: path.into(),
            line,
            column,
            message: message.into(),
        }
    }

    /// Construct a warning diagnostic without source coordinates.
    pub fn warning(
        code: impl Into<String>,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            severity: DiagnosticSeverity::Warning,
            code: code.into(),
            path: path.into(),
            line: None,
            column: None,
            message: message.into(),
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(line) = self.line {
            write!(
                f,
                "[{}] {} (line {line}): {}",
                self.code, self.path, self.message
            )
        } else {
            write!(f, "[{}] {}: {}", self.code, self.path, self.message)
        }
    }
}

/// Collection of errors and warnings returned by `validate_workflow_ir`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ValidationReport {
    pub diagnostics: Vec<Diagnostic>,
}

impl ValidationReport {
    /// Returns `true` when zero error diagnostics were emitted (warnings are allowed).
    pub fn is_ok(&self) -> bool {
        !self
            .diagnostics
            .iter()
            .any(|d| d.severity == DiagnosticSeverity::Error)
    }

    /// Iterate over error diagnostics only.
    pub fn errors(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Error)
    }

    /// Iterate over warning diagnostics only.
    pub fn warnings(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Warning)
    }
}

/// Validate a `WorkflowIR` structurally and statically (including cycle safety).
pub fn validate_workflow_ir(
    ir: &WorkflowIR,
    integrations: Option<IntegrationOutcomeLookup<'_>>,
) -> ValidationReport {
    let mut diagnostics = Vec::new();

    if ir.version != 1 {
        diagnostics.push(Diagnostic::error(
            "UNSUPPORTED_VERSION",
            "version",
            format!("unsupported workflow IR version {}; expected 1", ir.version),
        ));
    }
    if ir.id.trim().is_empty() {
        diagnostics.push(Diagnostic::error(
            "EMPTY_WORKFLOW_ID",
            "id",
            "workflow id must be non-empty",
        ));
    }
    if ir.states.is_empty() {
        diagnostics.push(Diagnostic::error(
            "EMPTY_STATES",
            "states",
            "workflow must declare at least one state",
        ));
    } else if !ir.states.contains_key(&ir.initial) {
        diagnostics.push(Diagnostic::error(
            "UNKNOWN_INITIAL_STATE",
            "initial",
            format!("initial state \"{}\" does not exist in states", ir.initial),
        ));
    }

    for (key, step) in &ir.states {
        validate_step_definition(key, step, integrations, &mut diagnostics);
    }

    diagnostics.extend(validate_state_graph(&ir.states));
    validate_expression_references(ir, &mut diagnostics);

    ValidationReport { diagnostics }
}

/// Validate transition targets and the bounded-cycle safety theorem:
///
/// 1. Every `{ next }` target must exist in `states`.
/// 2. `on_max_loops_exceeded` cannot target itself.
/// 3. Removing all guarded states (`max_loops >= 1 && on_max_loops_exceeded.is_some()`)
///    must leave a DAG (verified via 3-color DFS).
pub fn validate_state_graph(states: &BTreeMap<String, StepIR>) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();

    for (state_id, step) in states {
        for route in routes_of(step) {
            if let TransitionTargetIR::Next(next) = route.target
                && !states.contains_key(&next.next)
            {
                diagnostics.push(Diagnostic::error(
                    "UNKNOWN_TRANSITION_TARGET",
                    format!("states.{state_id}.{}", route.path),
                    format!(
                        "transition target \"{}\" does not exist in states",
                        next.next
                    ),
                ));
            }
        }

        if let Some(TransitionTargetIR::Next(exceeded)) = step.on_max_loops_exceeded()
            && exceeded.next == *state_id
        {
            diagnostics.push(Diagnostic::error(
                "SELF_LOOP_MAX_LOOPS_EXCEEDED",
                format!("states.{state_id}.on_max_loops_exceeded"),
                format!("on_max_loops_exceeded on \"{state_id}\" cannot target itself"),
            ));
        }
    }

    let guarded: BTreeSet<&str> = states
        .iter()
        .filter(|(_, step)| {
            step.max_loops().is_some_and(|n| n >= 1) && step.on_max_loops_exceeded().is_some()
        })
        .map(|(id, _)| id.as_str())
        .collect();

    if let Some(cycle) = find_cycle(states, &guarded) {
        diagnostics.push(Diagnostic::error(
            "UNGUARDED_CYCLE",
            format!("states.{}", cycle[0]),
            format!(
                "unguarded cycle detected ({}): at least one state in every cycle must declare both maxLoops and onMaxLoopsExceeded",
                cycle.join(" -> ")
            ),
        ));
    }

    diagnostics
}

fn validate_step_definition(
    key: &str,
    step: &StepIR,
    integrations: Option<IntegrationOutcomeLookup<'_>>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if step.id() != key {
        diagnostics.push(Diagnostic::error(
            "STEP_ID_MISMATCH",
            format!("states.{key}.id"),
            format!("step id \"{}\" must match state key \"{key}\"", step.id()),
        ));
    }

    if let Some(max_loops) = step.max_loops() {
        if max_loops < 1 {
            diagnostics.push(Diagnostic::error(
                "INVALID_MAX_LOOPS",
                format!("states.{key}.maxLoops"),
                "maxLoops must be >= 1",
            ));
        }
        if step.on_max_loops_exceeded().is_none() {
            diagnostics.push(Diagnostic::error(
                "MISSING_ON_MAX_LOOPS_EXCEEDED",
                format!("states.{key}"),
                format!("step \"{key}\": max_loops needs on_max_loops_exceeded"),
            ));
        }
    }

    match step {
        StepIR::Gate(gate) => {
            if gate.choices.is_empty() {
                diagnostics.push(Diagnostic::error(
                    "EMPTY_GATE_CHOICES",
                    format!("states.{key}.choices"),
                    "gate step requires at least one choice",
                ));
            }
            let mut seen = BTreeSet::new();
            for choice in &gate.choices {
                if !seen.insert(choice.id.as_str()) {
                    diagnostics.push(Diagnostic::error(
                        "DUPLICATE_GATE_CHOICE",
                        format!("states.{key}.choices"),
                        format!("duplicate gate choice id \"{}\"", choice.id),
                    ));
                }
            }
            if let Some(rec) = &gate.recommended
                && !seen.contains(rec.as_str())
            {
                diagnostics.push(Diagnostic::error(
                    "UNKNOWN_RECOMMENDED_CHOICE",
                    format!("states.{key}.recommended"),
                    format!("recommended choice \"{rec}\" is not in choices"),
                ));
            }
        }
        StepIR::Sleep(sleep) => {
            if sleep.duration_ms.is_some() == sleep.until.is_some() {
                diagnostics.push(Diagnostic::error(
                    "INVALID_SLEEP_SPEC",
                    format!("states.{key}"),
                    "sleep step must specify exactly one of durationMs or until",
                ));
            }
        }
        StepIR::Agent(_) | StepIR::Integration(_) | StepIR::WaitWorkflow(_) => {}
    }

    diagnostics.extend(validate_outcome_routes(step, integrations));
}

fn validate_expression_references(ir: &WorkflowIR, diagnostics: &mut Vec<Diagnostic>) {
    let declared_values: BTreeSet<&str> = ir
        .values
        .as_ref()
        .map(|v| v.keys().map(String::as_str).collect())
        .unwrap_or_default();

    let mut check_expr = |expr: &ExprNode, location: &str| {
        for path in collect_expr_paths(expr) {
            match path {
                ExprPath::Steps { step_id, .. } if !ir.states.contains_key(step_id) => {
                    diagnostics.push(Diagnostic::error(
                        "UNKNOWN_STEP_REF",
                        location,
                        format!("expression references unknown step \"{step_id}\""),
                    ));
                }
                ExprPath::Values { name } if !declared_values.contains(name.as_str()) => {
                    diagnostics.push(Diagnostic::error(
                        "UNDECLARED_VALUE_REF",
                        location,
                        format!("expression references undeclared value \"{name}\""),
                    ));
                }
                _ => {}
            }
        }
    };

    if let Some(subject) = &ir.subject {
        check_expr(&subject.key, "subject.key");
    }
    if let Some(values) = &ir.values {
        for (name, expr) in values {
            check_expr(expr, &format!("values.{name}"));
        }
    }
    if let Some(publish) = &ir.publish {
        check_expr(&publish.key, "publish.key");
        match &publish.payload {
            PublishPayloadIR::Expr(expr) => check_expr(expr, "publish.payload"),
            PublishPayloadIR::Map(map) => {
                for (field, expr) in map {
                    check_expr(expr, &format!("publish.payload.{field}"));
                }
            }
        }
    }

    for (state_id, step) in &ir.states {
        let prefix = format!("states.{state_id}");
        if let Some(when) = step.when() {
            check_expr(when, &format!("{prefix}.when"));
        }
        for route in routes_of(step) {
            if let TransitionTargetIR::Terminal(term) = route.target
                && let Some(outputs) = &term.outputs
            {
                for (out_key, out_expr) in outputs {
                    check_expr(
                        out_expr,
                        &format!("{prefix}.{}.outputs.{out_key}", route.path),
                    );
                }
            }
        }
        match step {
            StepIR::Agent(agent) => {
                if let Some(title) = &agent.title {
                    check_expr(title, &format!("{prefix}.title"));
                }
                check_expr(&agent.prompt, &format!("{prefix}.prompt"));
                if let Some(wt) = agent.target.as_ref().and_then(|t| t.worktree.as_ref()) {
                    match wt {
                        WorktreeTargetIR::BranchOff { new_branch, .. } => {
                            check_expr(new_branch, &format!("{prefix}.target.worktree.newBranch"));
                        }
                        WorktreeTargetIR::CheckoutBranch { branch } => {
                            check_expr(branch, &format!("{prefix}.target.worktree.branch"));
                        }
                        WorktreeTargetIR::CheckoutPr { pr_number } => {
                            check_expr(pr_number, &format!("{prefix}.target.worktree.prNumber"));
                        }
                    }
                }
                if let Some(env) = &agent.env {
                    for (env_key, env_expr) in env {
                        check_expr(env_expr, &format!("{prefix}.env.{env_key}"));
                    }
                }
            }
            StepIR::Integration(intg) => {
                for (in_key, in_expr) in &intg.input {
                    check_expr(in_expr, &format!("{prefix}.input.{in_key}"));
                }
            }
            StepIR::WaitWorkflow(wait) => {
                check_expr(&wait.output_key, &format!("{prefix}.outputKey"));
                if let Some(inputs) = &wait.inputs {
                    for (in_key, in_expr) in inputs {
                        check_expr(in_expr, &format!("{prefix}.inputs.{in_key}"));
                    }
                }
            }
            StepIR::Gate(gate) => {
                check_expr(&gate.title, &format!("{prefix}.title"));
                if let Some(summary) = &gate.summary {
                    check_expr(summary, &format!("{prefix}.summary"));
                }
            }
            StepIR::Sleep(sleep) => {
                if let Some(until) = &sleep.until {
                    check_expr(until, &format!("{prefix}.until"));
                }
            }
        }
    }
}

/// 3-color DFS cycle detection over the subgraph induced by `states \ guarded`.
fn find_cycle(states: &BTreeMap<String, StepIR>, guarded: &BTreeSet<&str>) -> Option<Vec<String>> {
    // 0 = white (unvisited), 1 = gray (on stack), 2 = black (finished)
    let mut color: BTreeMap<&str, u8> = BTreeMap::new();
    let mut stack: Vec<&str> = Vec::new();

    for state_id in states.keys() {
        let id = state_id.as_str();
        if guarded.contains(id) || color.get(id).copied().unwrap_or(0) != 0 {
            continue;
        }
        if let Some(cycle) = dfs_cycle(id, states, guarded, &mut color, &mut stack) {
            return Some(cycle);
        }
    }
    None
}

fn dfs_cycle<'a>(
    node: &'a str,
    states: &'a BTreeMap<String, StepIR>,
    guarded: &BTreeSet<&str>,
    color: &mut BTreeMap<&'a str, u8>,
    stack: &mut Vec<&'a str>,
) -> Option<Vec<String>> {
    color.insert(node, 1);
    stack.push(node);

    if let Some(step) = states.get(node) {
        for route in routes_of(step) {
            let TransitionTargetIR::Next(next) = route.target else {
                continue;
            };
            let Some((next_key, _)) = states.get_key_value(&next.next) else {
                continue;
            };
            let next_id = next_key.as_str();
            if guarded.contains(next_id) {
                continue;
            }
            match color.get(next_id).copied().unwrap_or(0) {
                1 => {
                    let start = stack.iter().position(|&s| s == next_id).unwrap_or(0);
                    let mut cycle: Vec<String> =
                        stack[start..].iter().map(|s| (*s).to_string()).collect();
                    cycle.push(next_id.to_string());
                    return Some(cycle);
                }
                0 => {
                    if let Some(cycle) = dfs_cycle(next_id, states, guarded, color, stack) {
                        return Some(cycle);
                    }
                }
                _ => {}
            }
        }
    }

    stack.pop();
    color.insert(node, 2);
    None
}
