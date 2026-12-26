//! Business outcome validation and strict isolation from `EngineResult`.

use std::collections::BTreeSet;

use crate::ir::{AgentStepIR, StepIR};
use crate::routes::outcome_route;
use crate::validator::Diagnostic;

/// Engine-decided step endings strictly isolated from business `on` outcomes and `*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineResult {
    TimedOut,
    Skipped,
    MaxLoopsExceeded,
}

/// How a step ended: either a reported business outcome or an engine-decided control result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepEnding {
    Outcome(String),
    EngineResult(EngineResult),
}

/// Result of validating a runtime-reported outcome against a step's allowed outcomes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutcomeCheck {
    Accepted(String),
    Refused(String),
}

/// Lookup callback mapping `(integration_id, step_name)` to its declared outcome list.
pub type IntegrationOutcomeLookup<'a> = &'a dyn Fn(&str, &str) -> Option<Vec<String>>;

/// Check a reported outcome against an explicit list of allowed outcomes.
pub fn check_outcome(step_id: &str, allowed: &[String], reported: Option<&str>) -> OutcomeCheck {
    if let Some(outcome) = reported
        && allowed.iter().any(|candidate| candidate == outcome)
    {
        return OutcomeCheck::Accepted(outcome.to_string());
    }
    OutcomeCheck::Refused(format!(
        "step \"{step_id}\": outcome must be one of: {}",
        allowed.join(", ")
    ))
}

/// Check a reported agent outcome. When `outcomes` is absent, the single outcome is `"ok"`.
pub fn check_agent_outcome(step: &AgentStepIR, reported: Option<&str>) -> OutcomeCheck {
    let allowed = agent_outcomes(step);
    let candidate = if step.outcomes.is_none() {
        Some(reported.unwrap_or("ok"))
    } else {
        reported
    };
    check_outcome(&step.id, &allowed, candidate)
}

/// Validate declared outcomes and `on` route coverage for a step.
///
/// Emits structured errors for reserved `*` outcomes, duplicate outcomes, unknown route keys,
/// and missing routes on closed outcome sets; emits structured warnings when `on.timeout` or
/// `on.skipped` is used in place of `on_timeout` / `on_skipped` on open outcome sets.
pub fn validate_outcome_routes(
    step: &StepIR,
    integrations: Option<IntegrationOutcomeLookup<'_>>,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    if let StepIR::Agent(agent) = step {
        validate_declared_agent_names(agent, &mut diagnostics);
    }

    let Some(outcomes) = outcomes_of(step, integrations) else {
        validate_open_routes(step, &mut diagnostics);
        return diagnostics;
    };

    for key in step.on().keys() {
        if key != "*" && !outcomes.iter().any(|o| o == key) {
            let hint = engine_route_hint(step, key);
            diagnostics.push(Diagnostic::error(
                "UNKNOWN_OUTCOME_ROUTE",
                format!("states.{}.on.{key}", step.id()),
                format!(
                    "step \"{}\": \"{key}\" is not a declared outcome{hint}",
                    step.id()
                ),
            ));
        }
    }

    for outcome in &outcomes {
        if outcome_route(step.on(), outcome).is_none() {
            diagnostics.push(Diagnostic::error(
                "MISSING_OUTCOME_ROUTE",
                format!("states.{}.on", step.id()),
                format!("step \"{}\": outcome \"{outcome}\" has no route", step.id()),
            ));
        }
    }

    diagnostics
}

fn agent_outcomes(step: &AgentStepIR) -> Vec<String> {
    match &step.outcomes {
        Some(list) if !list.is_empty() => list.iter().map(|o| o.id.clone()).collect(),
        _ => vec!["ok".to_string()],
    }
}

fn outcomes_of(
    step: &StepIR,
    integrations: Option<IntegrationOutcomeLookup<'_>>,
) -> Option<Vec<String>> {
    match step {
        StepIR::Agent(a) => Some(agent_outcomes(a)),
        StepIR::Integration(i) => {
            let lookup = integrations?;
            let list = lookup(&i.integration, &i.step)?;
            if list.is_empty() {
                Some(vec!["ok".to_string()])
            } else {
                Some(list)
            }
        }
        StepIR::Gate(g) => Some(g.choices.iter().map(|c| c.id.clone()).collect()),
        StepIR::Sleep(_) => Some(vec!["done".to_string()]),
        StepIR::WaitWorkflow(_) => None,
    }
}

fn validate_declared_agent_names(step: &AgentStepIR, diagnostics: &mut Vec<Diagnostic>) {
    let mut seen = BTreeSet::new();
    for outcome in step.outcomes.as_deref().unwrap_or(&[]) {
        if outcome.id == "*" {
            diagnostics.push(Diagnostic::error(
                "RESERVED_OUTCOME_NAME",
                format!("states.{}.outcomes", step.id),
                format!(
                    "step \"{}\": \"*\" is the catch-all route, not an outcome name",
                    step.id
                ),
            ));
        }
        if !seen.insert(outcome.id.as_str()) {
            diagnostics.push(Diagnostic::error(
                "DUPLICATE_OUTCOME",
                format!("states.{}.outcomes", step.id),
                format!("step \"{}\": duplicate outcome \"{}\"", step.id, outcome.id),
            ));
        }
    }
}

fn validate_open_routes(step: &StepIR, diagnostics: &mut Vec<Diagnostic>) {
    if step.timeout_ms().is_some()
        && step.on_timeout().is_none()
        && step.on().contains_key("timeout")
    {
        diagnostics.push(Diagnostic::warning(
            "ENGINE_ROUTE_IN_ON",
            format!("states.{}.on.timeout", step.id()),
            format!(
                "step \"{}\": \"on\" routes outcomes; route a timeout with on_timeout",
                step.id()
            ),
        ));
    }
    if step.when().is_some() && step.on_skipped().is_none() && step.on().contains_key("skipped") {
        diagnostics.push(Diagnostic::warning(
            "ENGINE_ROUTE_IN_ON",
            format!("states.{}.on.skipped", step.id()),
            format!(
                "step \"{}\": \"on\" routes outcomes; route a skipped step with on_skipped",
                step.id()
            ),
        ));
    }
}

fn engine_route_hint(step: &StepIR, key: &str) -> &'static str {
    match key {
        "timeout" if step.is_timed() => "; route a timeout with on_timeout",
        "skipped" => "; route a skipped step with on_skipped",
        "max_loops_exceeded" => "; route the loop limit with on_max_loops_exceeded",
        _ => "",
    }
}
