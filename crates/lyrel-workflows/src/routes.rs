//! Pure outcome and engine-result routing utilities.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{StepIR, TerminalTargetIR, TransitionTargetIR};
use crate::outcomes::{EngineResult, StepEnding};

/// Named route entry belonging to a step.
#[derive(Debug, Clone, PartialEq)]
pub struct StepRoute<'a> {
    pub path: String,
    pub target: &'a TransitionTargetIR,
}

/// Resolution result of advancing across a transition edge.
#[derive(Debug, Clone, PartialEq)]
pub enum TransitionResolution {
    Next { state_id: String },
    Terminal(TerminalTargetIR),
    Unhandled { reason: String },
}

/// Lookup a business outcome route in `on`: exact key first, then `*` wildcard.
pub fn outcome_route<'a>(
    on: &'a BTreeMap<String, TransitionTargetIR>,
    outcome: &str,
) -> Option<&'a TransitionTargetIR> {
    on.get(outcome).or_else(|| on.get("*"))
}

/// Return the dedicated `on_timeout` route (only `integration`, `wait_workflow`, `gate`).
pub fn timeout_route(step: &StepIR) -> Option<&TransitionTargetIR> {
    step.on_timeout()
}

/// Enumerate all transition routes leaving a step (both business outcomes and engine routes).
pub fn routes_of(step: &StepIR) -> Vec<StepRoute<'_>> {
    let mut routes: Vec<StepRoute<'_>> = step
        .on()
        .iter()
        .map(|(outcome, target)| StepRoute {
            path: format!("on.{outcome}"),
            target,
        })
        .collect();
    if let Some(target) = timeout_route(step) {
        routes.push(StepRoute {
            path: "on_timeout".to_string(),
            target,
        });
    }
    if let Some(target) = step.on_skipped() {
        routes.push(StepRoute {
            path: "on_skipped".to_string(),
            target,
        });
    }
    if let Some(target) = step.on_max_loops_exceeded() {
        routes.push(StepRoute {
            path: "on_max_loops_exceeded".to_string(),
            target,
        });
    }
    routes
}

/// Pure transition resolver respecting strict `outcome` vs `EngineResult` isolation.
///
/// If the destination state has reached its `max_loops` budget, follows its
/// `on_max_loops_exceeded` route recursively (guarded against re-visiting the same state).
pub fn resolve_transition(
    states: &BTreeMap<String, StepIR>,
    current_state_id: &str,
    ending: &StepEnding,
    loop_counts: &BTreeMap<String, u32>,
) -> TransitionResolution {
    let target = states
        .get(current_state_id)
        .and_then(|step| route_for(step, ending));
    let Some(target) = target else {
        return TransitionResolution::Unhandled {
            reason: unhandled_reason(current_state_id, ending),
        };
    };

    let mut visited = BTreeSet::new();
    follow_target(states, target, loop_counts, &mut visited)
}

fn route_for<'a>(step: &'a StepIR, ending: &StepEnding) -> Option<&'a TransitionTargetIR> {
    match ending {
        StepEnding::Outcome(outcome) => outcome_route(step.on(), outcome),
        StepEnding::EngineResult(EngineResult::TimedOut) => timeout_route(step),
        StepEnding::EngineResult(EngineResult::Skipped) => step.on_skipped(),
        StepEnding::EngineResult(EngineResult::MaxLoopsExceeded) => step.on_max_loops_exceeded(),
    }
}

fn unhandled_reason(step_id: &str, ending: &StepEnding) -> String {
    match ending {
        StepEnding::Outcome(outcome) => {
            format!("unhandled outcome \"{outcome}\" on step \"{step_id}\"")
        }
        StepEnding::EngineResult(EngineResult::TimedOut) => {
            format!("step \"{step_id}\" timed out and has no on_timeout route")
        }
        StepEnding::EngineResult(EngineResult::Skipped) => {
            format!("step \"{step_id}\" was skipped and has no on_skipped route")
        }
        StepEnding::EngineResult(EngineResult::MaxLoopsExceeded) => {
            format!(
                "step \"{step_id}\" reached its loop limit and has no on_max_loops_exceeded route"
            )
        }
    }
}

fn follow_target(
    states: &BTreeMap<String, StepIR>,
    target: &TransitionTargetIR,
    loop_counts: &BTreeMap<String, u32>,
    visited: &mut BTreeSet<String>,
) -> TransitionResolution {
    match target {
        TransitionTargetIR::Terminal(term) => TransitionResolution::Terminal(term.clone()),
        TransitionTargetIR::Next(next) => {
            let Some(next_step) = states.get(&next.next) else {
                return TransitionResolution::Unhandled {
                    reason: format!("unknown state \"{}\"", next.next),
                };
            };
            let executed = loop_counts.get(next_step.id()).copied().unwrap_or(0);
            if let Some(max_loops) = next_step.max_loops()
                && executed >= max_loops
            {
                let Some(exceeded) = next_step.on_max_loops_exceeded() else {
                    return TransitionResolution::Unhandled {
                        reason: unhandled_reason(
                            next_step.id(),
                            &StepEnding::EngineResult(EngineResult::MaxLoopsExceeded),
                        ),
                    };
                };
                if !visited.insert(next_step.id().to_string()) {
                    return TransitionResolution::Unhandled {
                        reason: unhandled_reason(
                            next_step.id(),
                            &StepEnding::EngineResult(EngineResult::MaxLoopsExceeded),
                        ),
                    };
                }
                return follow_target(states, exceeded, loop_counts, visited);
            }
            TransitionResolution::Next {
                state_id: next_step.id().to_string(),
            }
        }
    }
}
