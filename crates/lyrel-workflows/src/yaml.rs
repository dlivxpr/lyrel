//! YAML workflow compiler producing validated, pure-data `WorkflowIR` and structured diagnostics.
//!
//! Supports:
//! - Multi-state workflows (`initial` + `states`/`steps`)
//! - Single-state Hub trigger shorthand (`name` + `on` + `run`, default `on.ok -> done`)
//! - Both `snake_case` and `camelCase` keys plus Paseo aliases (`if`, `outputs`,
//!   `correlation_key`/`correlationKey`, `wait.workflow`, `<integration>.<step>`,
//!   `prompt` string or `{ text }[]`, transition shorthands, and duration strings).

use std::collections::BTreeMap;

use serde_json::{Map, Value as JsonValue};
use serde_yaml_ng::{Mapping, Value as YamlValue};

use crate::conflict::SubjectConflictPolicy;
use crate::duration::{parse_duration_f64, parse_duration_str};
use crate::expression::{ExprNode, parse_expression, parse_template_expression};
use crate::ir::{
    AgentSpecIR, AgentStepIR, AgentTargetIR, AllowOutputIR, ContinuationIR, GateChoiceIR,
    GateStepIR, InputSpecIR, InputType, IntegrationStepIR, NextTargetIR, OutcomeIR,
    PublishPayloadIR, SleepStepIR, StepIR, TerminalStatus, TerminalTargetIR, TransitionTargetIR,
    TriggerBindingIR, TriggerRecurrenceIR, WaitWorkflowStepIR, WorkflowIR, WorkflowPublishIR,
    WorkflowSubjectIR, WorktreeTargetIR,
};
use crate::outcomes::IntegrationOutcomeLookup;
use crate::validator::{Diagnostic, DiagnosticSeverity, validate_workflow_ir};

/// Output of compiling a workflow YAML document: validated IR plus non-fatal warnings.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledWorkflow {
    pub ir: WorkflowIR,
    pub warnings: Vec<Diagnostic>,
}

/// Compile a YAML workflow document into validated `WorkflowIR` and structured diagnostics.
pub fn compile_workflow_yaml(source: &str) -> Result<CompiledWorkflow, Vec<Diagnostic>> {
    compile_workflow_yaml_with_integrations(source, None)
}

/// Compile a YAML workflow document with optional integration outcome registry lookup.
pub fn compile_workflow_yaml_with_integrations(
    source: &str,
    integrations: Option<IntegrationOutcomeLookup<'_>>,
) -> Result<CompiledWorkflow, Vec<Diagnostic>> {
    let source = source.strip_prefix('\u{FEFF}').unwrap_or(source);
    let raw: YamlValue = serde_yaml_ng::from_str(source).map_err(|err| {
        let loc = err.location();
        vec![Diagnostic::error_at(
            "YAML_SYNTAX_ERROR",
            "$",
            loc.as_ref().map(|l| l.line()),
            loc.as_ref().map(|l| l.column()),
            err.to_string(),
        )]
    })?;

    let mut errors = Vec::new();
    let ir = compile_yaml_value(&raw, &mut errors);
    if !errors.is_empty() {
        return Err(errors);
    }
    let ir = ir.ok_or_else(|| {
        vec![Diagnostic::error(
            "INVALID_WORKFLOW",
            "$",
            "failed to compile workflow",
        )]
    })?;

    let report = validate_workflow_ir(&ir, integrations);
    if !report.is_ok() {
        return Err(report
            .diagnostics
            .into_iter()
            .filter(|d| d.severity == DiagnosticSeverity::Error)
            .collect());
    }

    let warnings = report
        .diagnostics
        .into_iter()
        .filter(|d| d.severity == DiagnosticSeverity::Warning)
        .collect();

    Ok(CompiledWorkflow { ir, warnings })
}

const KNOWN_AGENT_STEP_KEYS: &[&str] = &[
    "kind",
    "when",
    "if",
    "max_loops",
    "maxLoops",
    "target",
    "agent",
    "continuation",
    "title",
    "prompt",
    "max_runtime",
    "maxRuntime",
    "idle_timeout",
    "idleTimeout",
    "startup_timeout",
    "startupTimeout",
    "auto_archive",
    "autoArchive",
    "background",
    "env",
    "auth",
    "tools",
    "outcomes",
    "output",
    "outputs",
    "allow_outputs",
    "allowOutputs",
    "on",
    "on_max_loops_exceeded",
    "onMaxLoopsExceeded",
    "on_skipped",
    "onSkipped",
];

fn compile_yaml_value(raw: &YamlValue, errors: &mut Vec<Diagnostic>) -> Option<WorkflowIR> {
    let Some(map) = raw.as_mapping() else {
        errors.push(Diagnostic::error(
            "INVALID_DOCUMENT",
            "$",
            "workflow document must be a YAML mapping",
        ));
        return None;
    };

    let id =
        read_opt_str(map, "id", "$", errors).or_else(|| read_opt_str(map, "name", "$", errors));
    let id = match id {
        Some(s) if !s.trim().is_empty() => s,
        _ => {
            errors.push(Diagnostic::error(
                "MISSING_WORKFLOW_ID",
                "$",
                "workflow requires a non-empty \"id\" or \"name\"",
            ));
            return None;
        }
    };

    let enabled = read_opt_bool(map, "enabled", "$", errors).unwrap_or(true);
    let on = parse_on_record(get_key(map, "on"), "on", errors);
    let intake = get_key(map, "intake").and_then(|v| yaml_to_json_object(v, "intake", errors));
    let inputs = parse_opt_inputs(get_key(map, "inputs"), "inputs", errors);
    let values = get_key(map, "values").and_then(|v| parse_expr_record(v, "values", errors));
    let max_runtime_ms = get_first(map, &["max_runtime", "maxRuntime"])
        .and_then(|v| parse_yaml_duration(v, "max_runtime", errors));

    let run_val = get_key(map, "run");
    let states_val = get_key(map, "states");
    let steps_val = get_key(map, "steps");
    let has_run = run_val.is_some();
    let has_states = states_val.is_some() || steps_val.is_some();

    if has_run && has_states {
        errors.push(Diagnostic::error(
            "MUTUALLY_EXCLUSIVE_RUN_AND_STATES",
            "$",
            "workflow cannot declare both \"run\" and \"states\"/\"steps\"",
        ));
        return None;
    }

    let (initial, states) = if let Some(run) = run_val {
        let Some(run_map) = run.as_mapping() else {
            errors.push(Diagnostic::error(
                "INVALID_RUN",
                "run",
                "\"run\" must be a mapping",
            ));
            return None;
        };
        let mut states = BTreeMap::new();
        if let Some(step) = parse_agent_step("run", run_map, "run", true, errors) {
            states.insert("run".to_string(), StepIR::Agent(Box::new(step)));
        }
        ("run".to_string(), states)
    } else {
        let Some(raw_states) = states_val.or(steps_val).and_then(YamlValue::as_mapping) else {
            errors.push(Diagnostic::error(
                "MISSING_STATES",
                "$",
                "workflow must declare \"states\" (or 1-state \"run\")",
            ));
            return None;
        };
        let Some(initial) = read_opt_str(map, "initial", "$", errors) else {
            errors.push(Diagnostic::error(
                "MISSING_INITIAL",
                "$",
                "multi-state workflow requires \"initial\"",
            ));
            return None;
        };
        let mut states = BTreeMap::new();
        for (k, v) in raw_states {
            let Some(state_id) = k.as_str() else {
                errors.push(Diagnostic::error(
                    "INVALID_STATE_KEY",
                    "states",
                    "state keys must be strings",
                ));
                continue;
            };
            let path = format!("states.{state_id}");
            if let Some(step) = parse_step(state_id, v, &path, errors) {
                states.insert(state_id.to_string(), step);
            }
        }
        (initial, states)
    };

    let subject = parse_opt_subject(get_key(map, "subject"), "subject", errors);
    let publish = parse_opt_publish(get_key(map, "publish"), "publish", errors);

    if !errors.is_empty() {
        return None;
    }

    Some(WorkflowIR {
        version: 1,
        id,
        enabled,
        on,
        intake,
        inputs,
        values,
        subject,
        max_runtime_ms,
        initial,
        states,
        publish,
    })
}

fn parse_on_record(
    value: Option<&YamlValue>,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> BTreeMap<String, TriggerBindingIR> {
    let mut out = BTreeMap::new();
    let Some(map) = value.and_then(YamlValue::as_mapping) else {
        errors.push(Diagnostic::error(
            "INVALID_TRIGGERS",
            path,
            "\"on\" must be a mapping of event names to trigger bindings",
        ));
        return out;
    };
    for (k, v) in map {
        let Some(event_name) = k.as_str() else {
            errors.push(Diagnostic::error(
                "INVALID_TRIGGER_KEY",
                path,
                "trigger event names must be strings",
            ));
            continue;
        };
        let item_path = format!("{path}.{event_name}");
        if v.is_null() {
            out.insert(event_name.to_string(), TriggerBindingIR::default());
            continue;
        }
        let Some(binding_map) = v.as_mapping() else {
            errors.push(Diagnostic::error(
                "INVALID_TRIGGER_BINDING",
                item_path,
                "trigger binding must be a mapping",
            ));
            continue;
        };
        let connection = read_opt_str(binding_map, "connection", &item_path, errors);
        let filters = get_key(binding_map, "filters")
            .and_then(|f| yaml_to_json_object(f, &format!("{item_path}.filters"), errors));
        let recurrence = get_key(binding_map, "recurrence").and_then(|rec| {
            let rec_path = format!("{item_path}.recurrence");
            let Some(rec_map) = rec.as_mapping() else {
                errors.push(Diagnostic::error(
                    "INVALID_RECURRENCE",
                    rec_path,
                    "recurrence must be a mapping",
                ));
                return None;
            };
            let start = read_req_str(rec_map, "start", &rec_path, errors)?;
            let rule = read_req_str(rec_map, "rule", &rec_path, errors)?;
            let timezone = read_opt_str(rec_map, "timezone", &rec_path, errors);
            Some(TriggerRecurrenceIR {
                start,
                rule,
                timezone,
            })
        });
        out.insert(
            event_name.to_string(),
            TriggerBindingIR {
                connection,
                filters,
                recurrence,
            },
        );
    }
    out
}

fn parse_step(
    state_id: &str,
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<StepIR> {
    let Some(map) = raw.as_mapping() else {
        errors.push(Diagnostic::error(
            "INVALID_STEP",
            path,
            "step definition must be a mapping",
        ));
        return None;
    };
    let kind = read_req_str(map, "kind", path, errors)?;
    match kind.as_str() {
        "agent" => {
            parse_agent_step(state_id, map, path, false, errors).map(|s| StepIR::Agent(Box::new(s)))
        }
        "wait.workflow" | "wait_workflow" => {
            parse_wait_workflow_step(state_id, map, path, errors).map(StepIR::WaitWorkflow)
        }
        "gate" => parse_gate_step(state_id, map, path, errors).map(StepIR::Gate),
        "sleep" => parse_sleep_step(state_id, map, path, errors).map(StepIR::Sleep),
        "integration" => {
            let integration = read_req_str(map, "integration", path, errors)?;
            let step_name = read_req_str(map, "step", path, errors)?;
            parse_integration_step(state_id, &integration, &step_name, map, path, errors)
                .map(StepIR::Integration)
        }
        other => {
            if let Some((integration, step_name)) = other.split_once('.')
                && !integration.is_empty()
                && !step_name.is_empty()
            {
                return parse_integration_step(state_id, integration, step_name, map, path, errors)
                    .map(StepIR::Integration);
            }
            errors.push(Diagnostic::error(
                "UNSUPPORTED_STEP_KIND",
                format!("{path}.kind"),
                format!("unsupported step kind \"{other}\""),
            ));
            None
        }
    }
}

fn refuse_untimed_fields(kind: &str, map: &Mapping, path: &str, errors: &mut Vec<Diagnostic>) {
    for key in [
        "on_timeout",
        "onTimeout",
        "timeout",
        "timeout_ms",
        "timeoutMs",
    ] {
        if get_key(map, key).is_some() {
            errors.push(Diagnostic::error(
                "UNTIMED_STEP_TIMEOUT",
                format!("{path}.{key}"),
                format!(
                    "{kind} step cannot time out; {key} is only for gate, integration, and wait_workflow steps"
                ),
            ));
        }
    }
}

fn parse_agent_step(
    state_id: &str,
    map: &Mapping,
    path: &str,
    is_shorthand: bool,
    errors: &mut Vec<Diagnostic>,
) -> Option<AgentStepIR> {
    refuse_untimed_fields("agent", map, path, errors);

    let when = get_first(map, &["when", "if"])
        .and_then(|v| parse_opt_condition(v, &format!("{path}.when"), errors));
    let max_loops = get_first(map, &["max_loops", "maxLoops"])
        .and_then(|v| parse_positive_u32(v, &format!("{path}.max_loops"), errors));
    let target = get_key(map, "target")
        .and_then(|v| parse_agent_target(v, &format!("{path}.target"), errors));
    let agent =
        get_key(map, "agent").and_then(|v| parse_agent_spec(v, &format!("{path}.agent"), errors));
    let continuation = get_key(map, "continuation")
        .and_then(|v| parse_continuation(v, &format!("{path}.continuation"), errors));
    let title = read_opt_str(map, "title", path, errors)
        .and_then(|s| parse_tpl(&s, &format!("{path}.title"), errors));
    let prompt = get_key(map, "prompt")
        .and_then(|v| parse_prompt_field(v, &format!("{path}.prompt"), errors));
    if get_key(map, "prompt").is_none() {
        errors.push(Diagnostic::error(
            "MISSING_PROMPT",
            format!("{path}.prompt"),
            "agent step requires a string \"prompt\"",
        ));
    }
    let max_runtime_ms = get_first(map, &["max_runtime", "maxRuntime"])
        .and_then(|v| parse_yaml_duration(v, &format!("{path}.max_runtime"), errors));
    let idle_timeout_ms = get_first(map, &["idle_timeout", "idleTimeout"])
        .and_then(|v| parse_yaml_duration(v, &format!("{path}.idle_timeout"), errors));
    let startup_timeout_ms = get_first(map, &["startup_timeout", "startupTimeout"])
        .and_then(|v| parse_yaml_duration(v, &format!("{path}.startup_timeout"), errors));
    let auto_archive = get_first(map, &["auto_archive", "autoArchive"])
        .and_then(|v| read_bool_val(v, &format!("{path}.auto_archive"), errors));
    let background = read_opt_bool(map, "background", path, errors);
    let env = get_key(map, "env")
        .and_then(|v| parse_string_expr_record(v, &format!("{path}.env"), errors));
    let auth = parse_step_auth(map, path, KNOWN_AGENT_STEP_KEYS, errors);
    let tools = get_key(map, "tools")
        .and_then(|v| yaml_to_json_object(v, &format!("{path}.tools"), errors))
        .map(|m| m.into_iter().collect());
    let outcomes = get_key(map, "outcomes")
        .and_then(|v| parse_outcomes(v, &format!("{path}.outcomes"), errors));
    let output_schema = get_key(map, "output")
        .and_then(|v| parse_output_schema(v, &format!("{path}.output"), errors));
    let allow_outputs = get_first(map, &["allow_outputs", "allowOutputs", "outputs"])
        .and_then(|v| parse_allow_outputs(v, &format!("{path}.outputs"), errors));
    let on = parse_agent_transitions(
        get_key(map, "on"),
        path,
        is_shorthand && outcomes.is_none(),
        errors,
    );
    let (on_max_loops_exceeded, on_skipped) = parse_engine_routes(map, path, errors);

    let prompt = prompt?;
    Some(AgentStepIR {
        id: state_id.to_string(),
        when,
        max_loops,
        on,
        on_max_loops_exceeded,
        on_skipped,
        target,
        agent,
        continuation,
        title,
        prompt,
        max_runtime_ms,
        idle_timeout_ms,
        startup_timeout_ms,
        auto_archive,
        background,
        env,
        auth,
        tools,
        outcomes,
        output_schema,
        allow_outputs,
    })
}

fn parse_integration_step(
    state_id: &str,
    integration: &str,
    step_name: &str,
    map: &Mapping,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<IntegrationStepIR> {
    let when = get_first(map, &["when", "if"])
        .and_then(|v| parse_opt_condition(v, &format!("{path}.when"), errors));
    let max_loops = get_first(map, &["max_loops", "maxLoops"])
        .and_then(|v| parse_positive_u32(v, &format!("{path}.max_loops"), errors));
    let input = get_key(map, "input")
        .and_then(|v| parse_expr_record(v, &format!("{path}.input"), errors))
        .unwrap_or_default();
    let auth =
        get_key(map, "auth").and_then(|v| parse_explicit_auth(v, &format!("{path}.auth"), errors));
    let timeout_ms = get_first(map, &["timeout", "timeout_ms", "timeoutMs"])
        .and_then(|v| parse_yaml_duration(v, &format!("{path}.timeout"), errors));
    let on = parse_transitions_opt(get_key(map, "on"), &format!("{path}.on"), errors);
    let (on_max_loops_exceeded, on_skipped) = parse_engine_routes(map, path, errors);
    let on_timeout = get_first(map, &["on_timeout", "onTimeout"])
        .and_then(|v| parse_transition_target(v, &format!("{path}.on_timeout"), errors));

    Some(IntegrationStepIR {
        id: state_id.to_string(),
        when,
        max_loops,
        on,
        on_max_loops_exceeded,
        on_skipped,
        timeout_ms,
        on_timeout,
        integration: integration.to_string(),
        step: step_name.to_string(),
        input,
        auth,
    })
}

fn parse_wait_workflow_step(
    state_id: &str,
    map: &Mapping,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<WaitWorkflowStepIR> {
    let when = get_first(map, &["when", "if"])
        .and_then(|v| parse_opt_condition(v, &format!("{path}.when"), errors));
    let max_loops = get_first(map, &["max_loops", "maxLoops"])
        .and_then(|v| parse_positive_u32(v, &format!("{path}.max_loops"), errors));
    let workflow = read_req_str(map, "workflow", path, errors)?;
    let output_key_raw = read_first_str(
        map,
        &[
            "output_key",
            "outputKey",
            "correlation_key",
            "correlationKey",
        ],
        path,
        errors,
    );
    let Some(output_key_raw) = output_key_raw else {
        errors.push(Diagnostic::error(
            "MISSING_OUTPUT_KEY",
            path,
            "wait.workflow step requires \"output_key\" or \"correlation_key\"",
        ));
        return None;
    };
    let output_key = parse_tpl(&output_key_raw, &format!("{path}.output_key"), errors)?;
    let dispatch_if_missing = get_first(map, &["dispatch_if_missing", "dispatchIfMissing"])
        .and_then(|v| read_bool_val(v, &format!("{path}.dispatch_if_missing"), errors));
    let inputs = get_key(map, "inputs")
        .and_then(|v| parse_expr_record(v, &format!("{path}.inputs"), errors));
    let timeout_ms = get_first(map, &["timeout", "timeout_ms", "timeoutMs"])
        .and_then(|v| parse_yaml_duration(v, &format!("{path}.timeout"), errors));
    let on = parse_transitions_opt(get_key(map, "on"), &format!("{path}.on"), errors);
    let (on_max_loops_exceeded, on_skipped) = parse_engine_routes(map, path, errors);
    let on_timeout = get_first(map, &["on_timeout", "onTimeout"])
        .and_then(|v| parse_transition_target(v, &format!("{path}.on_timeout"), errors));

    Some(WaitWorkflowStepIR {
        id: state_id.to_string(),
        when,
        max_loops,
        on,
        on_max_loops_exceeded,
        on_skipped,
        timeout_ms,
        on_timeout,
        workflow,
        output_key,
        dispatch_if_missing,
        inputs,
    })
}

fn parse_gate_step(
    state_id: &str,
    map: &Mapping,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<GateStepIR> {
    let when = get_first(map, &["when", "if"])
        .and_then(|v| parse_opt_condition(v, &format!("{path}.when"), errors));
    let max_loops = get_first(map, &["max_loops", "maxLoops"])
        .and_then(|v| parse_positive_u32(v, &format!("{path}.max_loops"), errors));
    let title_raw = read_req_str(map, "title", path, errors)?;
    let title = parse_tpl(&title_raw, &format!("{path}.title"), errors)?;
    let summary = read_opt_str(map, "summary", path, errors)
        .and_then(|s| parse_tpl(&s, &format!("{path}.summary"), errors));
    let recommended = read_opt_str(map, "recommended", path, errors);
    let Some(raw_choices) = get_key(map, "choices").and_then(YamlValue::as_sequence) else {
        errors.push(Diagnostic::error(
            "MISSING_GATE_CHOICES",
            format!("{path}.choices"),
            "gate step requires a non-empty choices array",
        ));
        return None;
    };
    if raw_choices.is_empty() {
        errors.push(Diagnostic::error(
            "EMPTY_GATE_CHOICES",
            format!("{path}.choices"),
            "gate step requires a non-empty choices array",
        ));
        return None;
    }
    let mut choices = Vec::with_capacity(raw_choices.len());
    for (idx, item) in raw_choices.iter().enumerate() {
        let choice_path = format!("{path}.choices[{idx}]");
        let Some(cmap) = item.as_mapping() else {
            errors.push(Diagnostic::error(
                "INVALID_GATE_CHOICE",
                choice_path,
                "gate choice must be a mapping",
            ));
            continue;
        };
        let Some(cid) = read_req_str(cmap, "id", &choice_path, errors) else {
            continue;
        };
        let Some(label) = read_req_str(cmap, "label", &choice_path, errors) else {
            continue;
        };
        let description = read_opt_str(cmap, "description", &choice_path, errors);
        choices.push(GateChoiceIR {
            id: cid,
            label,
            description,
        });
    }
    let timeout_ms = get_first(map, &["timeout", "timeout_ms", "timeoutMs"])
        .and_then(|v| parse_yaml_duration(v, &format!("{path}.timeout"), errors));
    let on = parse_transitions_opt(get_key(map, "on"), &format!("{path}.on"), errors);
    let (on_max_loops_exceeded, on_skipped) = parse_engine_routes(map, path, errors);
    let on_timeout = get_first(map, &["on_timeout", "onTimeout"])
        .and_then(|v| parse_transition_target(v, &format!("{path}.on_timeout"), errors));

    Some(GateStepIR {
        id: state_id.to_string(),
        when,
        max_loops,
        on,
        on_max_loops_exceeded,
        on_skipped,
        timeout_ms,
        on_timeout,
        title,
        summary,
        recommended,
        choices,
    })
}

fn parse_sleep_step(
    state_id: &str,
    map: &Mapping,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<SleepStepIR> {
    refuse_untimed_fields("sleep", map, path, errors);

    let when = get_first(map, &["when", "if"])
        .and_then(|v| parse_opt_condition(v, &format!("{path}.when"), errors));
    let max_loops = get_first(map, &["max_loops", "maxLoops"])
        .and_then(|v| parse_positive_u32(v, &format!("{path}.max_loops"), errors));
    let duration_ms = get_first(map, &["duration", "duration_ms", "durationMs"])
        .and_then(|v| parse_yaml_duration(v, &format!("{path}.duration"), errors));
    let until = read_opt_str(map, "until", path, errors)
        .and_then(|s| parse_tpl(&s, &format!("{path}.until"), errors));
    let on = parse_transitions_opt(get_key(map, "on"), &format!("{path}.on"), errors);
    let (on_max_loops_exceeded, on_skipped) = parse_engine_routes(map, path, errors);

    Some(SleepStepIR {
        id: state_id.to_string(),
        when,
        max_loops,
        on,
        on_max_loops_exceeded,
        on_skipped,
        duration_ms,
        until,
    })
}

fn parse_agent_transitions(
    raw_on: Option<&YamlValue>,
    path: &str,
    is_shorthand_default: bool,
    errors: &mut Vec<Diagnostic>,
) -> BTreeMap<String, TransitionTargetIR> {
    if let Some(val) = raw_on {
        return parse_transitions(val, &format!("{path}.on"), errors);
    }
    let mut map = BTreeMap::new();
    if is_shorthand_default {
        map.insert(
            "ok".to_string(),
            TransitionTargetIR::terminal(TerminalStatus::Done),
        );
    }
    map
}

fn parse_engine_routes(
    map: &Mapping,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> (Option<TransitionTargetIR>, Option<TransitionTargetIR>) {
    let on_max = get_first(map, &["on_max_loops_exceeded", "onMaxLoopsExceeded"])
        .and_then(|v| parse_transition_target(v, &format!("{path}.on_max_loops_exceeded"), errors));
    let on_skipped = get_first(map, &["on_skipped", "onSkipped"])
        .and_then(|v| parse_transition_target(v, &format!("{path}.on_skipped"), errors));
    (on_max, on_skipped)
}

fn parse_transitions_opt(
    raw: Option<&YamlValue>,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> BTreeMap<String, TransitionTargetIR> {
    match raw {
        Some(v) => parse_transitions(v, path, errors),
        None => BTreeMap::new(),
    }
}

fn parse_transitions(
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> BTreeMap<String, TransitionTargetIR> {
    let mut out = BTreeMap::new();
    let Some(map) = raw.as_mapping() else {
        errors.push(Diagnostic::error(
            "INVALID_TRANSITIONS",
            path,
            "\"on\" transitions must be a mapping",
        ));
        return out;
    };
    for (k, v) in map {
        let Some(outcome) = k.as_str() else {
            errors.push(Diagnostic::error(
                "INVALID_TRANSITION_KEY",
                path,
                "transition outcome keys must be strings",
            ));
            continue;
        };
        if let Some(target) = parse_transition_target(v, &format!("{path}.{outcome}"), errors) {
            out.insert(outcome.to_string(), target);
        }
    }
    out
}

fn parse_transition_target(
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<TransitionTargetIR> {
    if let Some(s) = raw.as_str() {
        return Some(match s {
            "done" | "succeeded" => TransitionTargetIR::terminal(TerminalStatus::Done),
            "failed" => TransitionTargetIR::terminal(TerminalStatus::Failed),
            "cancelled" => TransitionTargetIR::terminal(TerminalStatus::Cancelled),
            other => TransitionTargetIR::next(other),
        });
    }
    let Some(map) = raw.as_mapping() else {
        errors.push(Diagnostic::error(
            "INVALID_TRANSITION_TARGET",
            path,
            "transition target must be a state name or target mapping",
        ));
        return None;
    };
    if get_key(map, "next").is_some() {
        let next = read_req_str(map, "next", path, errors)?;
        return Some(TransitionTargetIR::Next(NextTargetIR { next }));
    }
    if get_key(map, "terminal").is_some() {
        let raw_status = read_req_str(map, "terminal", path, errors)?;
        let status = match raw_status.as_str() {
            "done" | "succeeded" => TerminalStatus::Done,
            "failed" => TerminalStatus::Failed,
            "cancelled" => TerminalStatus::Cancelled,
            other => {
                errors.push(Diagnostic::error(
                    "INVALID_TERMINAL_STATUS",
                    format!("{path}.terminal"),
                    format!("invalid terminal status \"{other}\""),
                ));
                return None;
            }
        };
        let reason = read_opt_str(map, "reason", path, errors);
        let outputs = get_key(map, "outputs")
            .and_then(|v| parse_expr_record(v, &format!("{path}.outputs"), errors));
        return Some(TransitionTargetIR::Terminal(TerminalTargetIR {
            terminal: status,
            reason,
            outputs,
        }));
    }
    errors.push(Diagnostic::error(
        "INVALID_TRANSITION_TARGET",
        path,
        "transition target requires \"next\" or \"terminal\"",
    ));
    None
}

fn parse_prompt_field(
    value: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<ExprNode> {
    if let Some(s) = value.as_str() {
        return parse_tpl(s, path, errors);
    }
    if let Some(seq) = value.as_sequence() {
        let mut blocks = Vec::with_capacity(seq.len());
        for (i, item) in seq.iter().enumerate() {
            if let Some(text) = item
                .as_mapping()
                .and_then(|m| get_key(m, "text"))
                .and_then(YamlValue::as_str)
            {
                blocks.push(text.to_string());
            } else {
                errors.push(Diagnostic::error(
                    "INVALID_PROMPT_BLOCK",
                    format!("{path}[{i}]"),
                    "prompt array blocks must be { text: string }",
                ));
                return None;
            }
        }
        return parse_tpl(&blocks.join("\n"), path, errors);
    }
    errors.push(Diagnostic::error(
        "INVALID_PROMPT",
        path,
        "agent step requires a string \"prompt\"",
    ));
    None
}

fn parse_step_auth(
    map: &Mapping,
    path: &str,
    known_keys: &[&str],
    errors: &mut Vec<Diagnostic>,
) -> Option<BTreeMap<String, Map<String, JsonValue>>> {
    let mut combined = BTreeMap::new();
    if let Some(auth_val) = get_key(map, "auth")
        && let Some(explicit) = parse_explicit_auth(auth_val, &format!("{path}.auth"), errors)
    {
        combined.extend(explicit);
    }

    for (k, v) in map {
        let Some(key) = k.as_str() else {
            continue;
        };
        if known_keys.contains(&key) {
            continue;
        }
        if let Some(obj) = v.as_mapping()
            && get_key(obj, "connection")
                .and_then(YamlValue::as_str)
                .is_some()
            && let Some(json_obj) = yaml_to_json_object(v, &format!("{path}.{key}"), errors)
        {
            combined.insert(key.to_string(), json_obj);
            continue;
        }
        errors.push(Diagnostic::error(
            "UNKNOWN_STEP_PROPERTY",
            format!("{path}.{key}"),
            format!("unknown agent step property \"{key}\""),
        ));
    }

    if combined.is_empty() {
        None
    } else {
        Some(combined)
    }
}

fn parse_explicit_auth(
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<BTreeMap<String, Map<String, JsonValue>>> {
    let Some(map) = raw.as_mapping() else {
        errors.push(Diagnostic::error(
            "INVALID_AUTH",
            path,
            "\"auth\" must be a mapping of integration id to auth grant",
        ));
        return None;
    };
    let mut out = BTreeMap::new();
    for (k, v) in map {
        let Some(id) = k.as_str() else {
            continue;
        };
        if let Some(obj) = yaml_to_json_object(v, &format!("{path}.{id}"), errors) {
            out.insert(id.to_string(), obj);
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

fn parse_agent_target(
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<AgentTargetIR> {
    let Some(map) = raw.as_mapping() else {
        errors.push(Diagnostic::error(
            "INVALID_TARGET",
            path,
            "target must be a mapping",
        ));
        return None;
    };
    let daemon = read_opt_str(map, "daemon", path, errors);
    let cwd = read_opt_str(map, "cwd", path, errors);
    let environment = read_opt_str(map, "environment", path, errors);
    let worktree = get_key(map, "worktree")
        .and_then(|v| parse_worktree_target(v, &format!("{path}.worktree"), errors));
    Some(AgentTargetIR {
        daemon,
        cwd,
        environment,
        worktree,
    })
}

fn parse_worktree_target(
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<WorktreeTargetIR> {
    let Some(map) = raw.as_mapping() else {
        errors.push(Diagnostic::error(
            "INVALID_WORKTREE",
            path,
            "worktree must be a mapping",
        ));
        return None;
    };
    let mode = read_req_str(map, "mode", path, errors)?;
    match mode.as_str() {
        "branch-off" => {
            let new_branch = read_first_str(map, &["newBranch", "new_branch"], path, errors)?;
            let base = read_opt_str(map, "base", path, errors);
            Some(WorktreeTargetIR::BranchOff {
                new_branch: parse_tpl(&new_branch, &format!("{path}.newBranch"), errors)?,
                base,
            })
        }
        "checkout-branch" => {
            let branch = read_req_str(map, "branch", path, errors)?;
            Some(WorktreeTargetIR::CheckoutBranch {
                branch: parse_tpl(&branch, &format!("{path}.branch"), errors)?,
            })
        }
        "checkout-pr" => {
            let pr_val = get_first(map, &["prNumber", "pr_number"])?;
            let pr_number = if let Some(n) = pr_val.as_f64() {
                ExprNode::Literal {
                    value: serde_json::json!(n),
                }
            } else if let Some(s) = pr_val.as_str() {
                parse_tpl(s, &format!("{path}.prNumber"), errors)?
            } else {
                errors.push(Diagnostic::error(
                    "INVALID_PR_NUMBER",
                    format!("{path}.prNumber"),
                    "prNumber must be a number or expression",
                ));
                return None;
            };
            Some(WorktreeTargetIR::CheckoutPr { pr_number })
        }
        other => {
            errors.push(Diagnostic::error(
                "UNSUPPORTED_WORKTREE_MODE",
                format!("{path}.mode"),
                format!("unsupported worktree mode \"{other}\""),
            ));
            None
        }
    }
}

fn parse_agent_spec(
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<AgentSpecIR> {
    let Some(map) = raw.as_mapping() else {
        errors.push(Diagnostic::error(
            "INVALID_AGENT_SPEC",
            path,
            "agent must be a mapping",
        ));
        return None;
    };
    let provider = read_req_str(map, "provider", path, errors)?;
    let model = read_opt_str(map, "model", path, errors);
    let mode = read_opt_str(map, "mode", path, errors);
    let thinking_option_id = read_first_str(
        map,
        &["thinkingOptionId", "thinking_option_id"],
        path,
        errors,
    );
    let options = get_key(map, "options")
        .and_then(|v| yaml_to_json_object(v, &format!("{path}.options"), errors));
    Some(AgentSpecIR {
        provider,
        model,
        mode,
        thinking_option_id,
        options,
    })
}

fn parse_continuation(
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<ContinuationIR> {
    let Some(map) = raw.as_mapping() else {
        errors.push(Diagnostic::error(
            "INVALID_CONTINUATION",
            path,
            "continuation must be a mapping",
        ));
        return None;
    };
    let mode = read_req_str(map, "mode", path, errors)?;
    Some(ContinuationIR { mode })
}

fn parse_outcomes(
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<Vec<OutcomeIR>> {
    let Some(seq) = raw.as_sequence() else {
        errors.push(Diagnostic::error(
            "INVALID_OUTCOMES",
            path,
            "outcomes must be a list of names",
        ));
        return None;
    };
    let mut out = Vec::with_capacity(seq.len());
    for item in seq {
        let Some(name) = item.as_str() else {
            errors.push(Diagnostic::error(
                "INVALID_OUTCOMES",
                path,
                "outcomes must be a list of non-empty strings",
            ));
            return None;
        };
        if name.is_empty() {
            errors.push(Diagnostic::error(
                "INVALID_OUTCOMES",
                path,
                "outcome names must be non-empty",
            ));
            return None;
        }
        out.push(OutcomeIR {
            id: name.to_string(),
        });
    }
    if out.is_empty() { None } else { Some(out) }
}

fn parse_output_schema(
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<Map<String, JsonValue>> {
    let Some(map) = raw.as_mapping() else {
        errors.push(Diagnostic::error(
            "INVALID_OUTPUT_SCHEMA",
            path,
            "output must be a mapping",
        ));
        return None;
    };
    let schema = get_key(map, "schema").unwrap_or(raw);
    yaml_to_json_object(schema, &format!("{path}.schema"), errors)
}

fn parse_allow_outputs(
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<BTreeMap<String, AllowOutputIR>> {
    let mut out = BTreeMap::new();
    if let Some(seq) = raw.as_sequence() {
        for (i, item) in seq.iter().enumerate() {
            let item_path = format!("{path}[{i}]");
            let Some(map) = item.as_mapping() else {
                errors.push(Diagnostic::error(
                    "INVALID_ALLOW_OUTPUTS",
                    item_path,
                    "allow_outputs entry must be a mapping",
                ));
                continue;
            };
            let Some(kind) = read_req_str(map, "type", &item_path, errors) else {
                continue;
            };
            let max = get_key(map, "max")
                .and_then(|v| parse_positive_u32(v, &format!("{item_path}.max"), errors));
            let required = read_opt_bool(map, "required", &item_path, errors);
            out.insert(kind, AllowOutputIR { max, required });
        }
        return Some(out);
    }
    if let Some(map) = raw.as_mapping() {
        for (k, v) in map {
            let Some(event_type) = k.as_str() else {
                continue;
            };
            let item_path = format!("{path}.{event_type}");
            if v.is_null() {
                out.insert(event_type.to_string(), AllowOutputIR::default());
                continue;
            }
            let Some(entry) = v.as_mapping() else {
                errors.push(Diagnostic::error(
                    "INVALID_ALLOW_OUTPUTS",
                    item_path,
                    "output policy must be a mapping",
                ));
                continue;
            };
            let max = get_key(entry, "max")
                .and_then(|m| parse_positive_u32(m, &format!("{item_path}.max"), errors));
            let required = read_opt_bool(entry, "required", &item_path, errors);
            out.insert(event_type.to_string(), AllowOutputIR { max, required });
        }
        return Some(out);
    }
    errors.push(Diagnostic::error(
        "INVALID_ALLOW_OUTPUTS",
        path,
        "outputs must be a mapping or array",
    ));
    None
}

fn parse_opt_subject(
    raw: Option<&YamlValue>,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<WorkflowSubjectIR> {
    let raw = raw?;
    let Some(map) = raw.as_mapping() else {
        errors.push(Diagnostic::error(
            "INVALID_SUBJECT",
            path,
            "subject must be a mapping",
        ));
        return None;
    };
    let key_raw = read_req_str(map, "key", path, errors)?;
    let key = parse_tpl(&key_raw, &format!("{path}.key"), errors)?;
    let on_conflict = match get_first(map, &["on_conflict", "onConflict"]) {
        None => SubjectConflictPolicy::Ignore,
        Some(v) => match v.as_str() {
            Some("signal") => SubjectConflictPolicy::Signal,
            Some("queue") => SubjectConflictPolicy::Queue,
            Some("ignore") => SubjectConflictPolicy::Ignore,
            Some("cancel_previous") => SubjectConflictPolicy::CancelPrevious,
            _ => {
                errors.push(Diagnostic::error(
                    "INVALID_CONFLICT_POLICY",
                    format!("{path}.on_conflict"),
                    format!("invalid subject conflict policy {v:?}"),
                ));
                return None;
            }
        },
    };
    Some(WorkflowSubjectIR { key, on_conflict })
}

fn parse_opt_publish(
    raw: Option<&YamlValue>,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<WorkflowPublishIR> {
    let raw = raw?;
    let Some(map) = raw.as_mapping() else {
        errors.push(Diagnostic::error(
            "INVALID_PUBLISH",
            path,
            "publish must be a mapping",
        ));
        return None;
    };
    let key_raw = read_req_str(map, "key", path, errors)?;
    let key = parse_tpl(&key_raw, &format!("{path}.key"), errors)?;
    let schema = get_key(map, "schema")
        .and_then(|v| yaml_to_json_object(v, &format!("{path}.schema"), errors));
    let Some(payload_val) = get_key(map, "payload") else {
        errors.push(Diagnostic::error(
            "MISSING_PUBLISH_PAYLOAD",
            format!("{path}.payload"),
            "publish requires a payload",
        ));
        return None;
    };
    let payload = if payload_val.is_mapping() {
        PublishPayloadIR::Map(parse_expr_record(
            payload_val,
            &format!("{path}.payload"),
            errors,
        )?)
    } else {
        PublishPayloadIR::Expr(parse_yaml_expr_value(
            payload_val,
            &format!("{path}.payload"),
            errors,
        )?)
    };
    Some(WorkflowPublishIR {
        key,
        schema,
        payload,
    })
}

fn parse_opt_inputs(
    raw: Option<&YamlValue>,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<BTreeMap<String, InputSpecIR>> {
    let raw = raw?;
    let Some(map) = raw.as_mapping() else {
        errors.push(Diagnostic::error(
            "INVALID_INPUTS",
            path,
            "inputs must be a mapping",
        ));
        return None;
    };
    let mut out = BTreeMap::new();
    for (k, v) in map {
        let Some(name) = k.as_str() else {
            continue;
        };
        let entry_path = format!("{path}.{name}");
        let Some(entry) = v.as_mapping() else {
            errors.push(Diagnostic::error(
                "INVALID_INPUT_SPEC",
                entry_path,
                "input spec must be a mapping",
            ));
            continue;
        };
        let input_type = match get_key(entry, "type").and_then(YamlValue::as_str) {
            Some("string") => InputType::String,
            Some("number") => InputType::Number,
            Some("boolean") => InputType::Boolean,
            _ => {
                errors.push(Diagnostic::error(
                    "INVALID_INPUT_TYPE",
                    format!("{entry_path}.type"),
                    "input type must be \"string\", \"number\", or \"boolean\"",
                ));
                continue;
            }
        };
        let required = read_opt_bool(entry, "required", &entry_path, errors);
        let default = get_key(entry, "default")
            .and_then(|d| yaml_to_json_value(d, &format!("{entry_path}.default"), errors));
        let choices = get_key(entry, "choices").and_then(|c| {
            let seq = c.as_sequence()?;
            seq.iter()
                .map(|item| yaml_to_json_value(item, &format!("{entry_path}.choices"), errors))
                .collect::<Option<Vec<_>>>()
        });
        out.insert(
            name.to_string(),
            InputSpecIR {
                input_type,
                required,
                default,
                choices,
            },
        );
    }
    Some(out)
}

fn parse_opt_condition(
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<ExprNode> {
    let Some(s) = raw.as_str() else {
        errors.push(Diagnostic::error(
            "INVALID_CONDITION",
            path,
            "condition must be a string expression",
        ));
        return None;
    };
    match parse_expression(s) {
        Ok(node) => Some(node),
        Err(err) => {
            errors.push(Diagnostic::error(
                "INVALID_EXPRESSION",
                path,
                err.to_string(),
            ));
            None
        }
    }
}

fn parse_tpl(s: &str, path: &str, errors: &mut Vec<Diagnostic>) -> Option<ExprNode> {
    match parse_template_expression(s) {
        Ok(node) => Some(node),
        Err(err) => {
            errors.push(Diagnostic::error(
                "INVALID_EXPRESSION",
                path,
                err.to_string(),
            ));
            None
        }
    }
}

fn parse_expr_record(
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<BTreeMap<String, ExprNode>> {
    let Some(map) = raw.as_mapping() else {
        errors.push(Diagnostic::error(
            "INVALID_MAPPING",
            path,
            "must be a mapping",
        ));
        return None;
    };
    let mut out = BTreeMap::new();
    for (k, v) in map {
        let Some(key) = k.as_str() else {
            continue;
        };
        if let Some(expr) = parse_yaml_expr_value(v, &format!("{path}.{key}"), errors) {
            out.insert(key.to_string(), expr);
        }
    }
    Some(out)
}

fn parse_string_expr_record(
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<BTreeMap<String, ExprNode>> {
    let Some(map) = raw.as_mapping() else {
        errors.push(Diagnostic::error(
            "INVALID_MAPPING",
            path,
            "must be a mapping",
        ));
        return None;
    };
    let mut out = BTreeMap::new();
    for (k, v) in map {
        let Some(key) = k.as_str() else {
            continue;
        };
        let Some(s) = v.as_str() else {
            errors.push(Diagnostic::error(
                "INVALID_ENV_VALUE",
                format!("{path}.{key}"),
                "must be a string or template",
            ));
            continue;
        };
        if let Some(expr) = parse_tpl(s, &format!("{path}.{key}"), errors) {
            out.insert(key.to_string(), expr);
        }
    }
    Some(out)
}

fn parse_yaml_expr_value(
    value: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<ExprNode> {
    if let Some(s) = value.as_str() {
        return parse_tpl(s, path, errors);
    }
    let json = yaml_to_json_value(value, path, errors)?;
    Some(ExprNode::Literal { value: json })
}

fn parse_yaml_duration(raw: &YamlValue, path: &str, errors: &mut Vec<Diagnostic>) -> Option<u64> {
    if let Some(s) = raw.as_str() {
        return match parse_duration_str(s) {
            Ok(ms) => Some(ms),
            Err(err) => {
                errors.push(Diagnostic::error("INVALID_DURATION", path, err.to_string()));
                None
            }
        };
    }
    if let Some(n) = raw.as_f64() {
        return match parse_duration_f64(n) {
            Ok(ms) => Some(ms),
            Err(err) => {
                errors.push(Diagnostic::error("INVALID_DURATION", path, err.to_string()));
                None
            }
        };
    }
    errors.push(Diagnostic::error(
        "INVALID_DURATION",
        path,
        "duration must be a string or positive number of ms",
    ));
    None
}

fn parse_positive_u32(raw: &YamlValue, path: &str, errors: &mut Vec<Diagnostic>) -> Option<u32> {
    if let Some(u) = raw.as_u64()
        && u >= 1
        && let Ok(val) = u32::try_from(u)
    {
        return Some(val);
    }
    errors.push(Diagnostic::error(
        "INVALID_POSITIVE_INT",
        path,
        "must be a positive integer",
    ));
    None
}

fn yaml_to_json_value(
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<JsonValue> {
    match serde_json::to_value(raw) {
        Ok(val) => Some(val),
        Err(err) => {
            errors.push(Diagnostic::error(
                "INVALID_JSON_VALUE",
                path,
                err.to_string(),
            ));
            None
        }
    }
}

fn yaml_to_json_object(
    raw: &YamlValue,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<Map<String, JsonValue>> {
    match yaml_to_json_value(raw, path, errors)? {
        JsonValue::Object(map) => Some(map),
        _ => {
            errors.push(Diagnostic::error(
                "INVALID_JSON_OBJECT",
                path,
                "must be a plain JSON object",
            ));
            None
        }
    }
}

fn get_key<'a>(map: &'a Mapping, key: &str) -> Option<&'a YamlValue> {
    map.get(YamlValue::String(key.to_string()))
}

fn get_first<'a>(map: &'a Mapping, keys: &[&str]) -> Option<&'a YamlValue> {
    for key in keys {
        if let Some(val) = get_key(map, key) {
            return Some(val);
        }
    }
    None
}

fn read_opt_str(
    map: &Mapping,
    key: &str,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<String> {
    let val = get_key(map, key)?;
    match val.as_str() {
        Some(s) => Some(s.to_string()),
        None => {
            errors.push(Diagnostic::error(
                "INVALID_STRING",
                format!("{path}.{key}"),
                format!("\"{key}\" must be a string"),
            ));
            None
        }
    }
}

fn read_req_str(
    map: &Mapping,
    key: &str,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<String> {
    match get_key(map, key).and_then(YamlValue::as_str) {
        Some(s) if !s.is_empty() => Some(s.to_string()),
        _ => {
            errors.push(Diagnostic::error(
                "MISSING_REQUIRED_STRING",
                format!("{path}.{key}"),
                format!("required non-empty string \"{key}\""),
            ));
            None
        }
    }
}

fn read_first_str(
    map: &Mapping,
    keys: &[&str],
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<String> {
    for key in keys {
        if let Some(val) = get_key(map, key) {
            return match val.as_str() {
                Some(s) => Some(s.to_string()),
                None => {
                    errors.push(Diagnostic::error(
                        "INVALID_STRING",
                        format!("{path}.{key}"),
                        format!("\"{key}\" must be a string"),
                    ));
                    None
                }
            };
        }
    }
    None
}

fn read_opt_bool(
    map: &Mapping,
    key: &str,
    path: &str,
    errors: &mut Vec<Diagnostic>,
) -> Option<bool> {
    let val = get_key(map, key)?;
    read_bool_val(val, &format!("{path}.{key}"), errors)
}

fn read_bool_val(val: &YamlValue, path: &str, errors: &mut Vec<Diagnostic>) -> Option<bool> {
    match val.as_bool() {
        Some(b) => Some(b),
        None => {
            errors.push(Diagnostic::error(
                "INVALID_BOOLEAN",
                path,
                "must be a boolean",
            ));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::compile_workflow_yaml;

    #[test]
    fn compile_workflow_yaml_strips_utf8_bom() {
        let yaml = "\u{FEFF}id: bom-flow\non:\n  manual: {}\ninitial: ask\nstates:\n  ask:\n    kind: gate\n    title: \"BOM gate\"\n    choices:\n      - id: ok\n        label: \"OK\"\n    on:\n      ok: done\n";
        let compiled = compile_workflow_yaml(yaml).expect("BOM-prefixed YAML should compile");
        assert_eq!(compiled.ir.id, "bom-flow");
    }
}
